# 实施记录

## 2026-12-22

- 任务立项，按方案分阶段实施：阅读器缓存归一与趋势预取 → 扫描凭据/节流/TTL/封面解耦 → 断点续扫与验收。

## 阅读器预取与缓存归一（已完成）

- `Document::uses_render_width`：仅 PDF 为 true；其余格式（folder/zip/epub/mobi/remote_folder 等）在 `Reader::cache_width` 归一为 None，512 宽页预览与正式宽度共享 L1/磁盘键，避免重复远端读取与双份预取。
- Rust `Reader` 增加方向趋势预取：
  - `prefetch_offsets` 按方向/连续翻页 streak 排序（未知/远跳 ±1 交替；连续同向方向侧扩到 4 页、反向 1 页）；
  - `prefetch_plan` generation 取消旧锚点预取；`foreground_demand` 与 guard 让排队中的预取在前台需要该页时直接放弃，不再阻塞前台；
  - 预取在 governor 许可前后检查 generation/demand，过期任务不进入网络。
- 新增 FRB API `book_set_prefetch_plan`，Dart `ReaderPage` 在翻页、PageView 滑动、跳页、条漫翻页时报告方向/streak；Dart 页面队列排序加入方向对齐；条漫滚动翻页时主动 `_ensureWebtoonWindow`。
- 新增 Rust 单测：方向/streak 顺序、非宽度文档缓存共享、stale/demand 预取不触发文档读取；新增 Flutter 测试：分页前进/后退报告方向与 streak。旧 reader/fullscreen 测试全部通过。

## 扫描侧优化（已完成）

- `upsert_source_on` 拆分为身份变更（type/path/url/username/port/root_id）与凭据变更；cookie/password/refresh_token 轮换保留 baseline/epoch，身份变更仍失效；更新既有 Rust 回归测试。
- `RemoteScanCoordinator` 自动扫描默认节流改为 15 分钟；`restoreStatuses` 从持久化 `lastSuccess` 恢复最近完成时间，重启后短时间内进入/预热自动扫描直接跳过；手动 rescan 不受限；新增 Dart 回归测试。
- 目录 TTL 自适应：`remote_listing_state` 新增 `unchanged_streak`，未变化目录按 15m→30m→1h→2h→4h→8h（上限 12h）退避并加稳定路径 ±10% jitter；`directory_recheck_due`/force_recheck 语义保留；新增迁移与测试。
- 封面阶段解耦：`visible_scan_status` 对正常完成的目录扫描直接暴露终态（封面 worker 仍由独立进度监控），仅 panic worker 保留等封面退出；新扫描开始不再被正常完成但仍在跑封面的 worker 挡住。
- 已 ready 且 key/revision/profile 相同的封面在 discovery 与 publish 阶段跳过 upsert/状态重写；publish 只对齐新 generation/session，不再重复 bump revision（无新封面时）。
- 引擎去重改为 HashSet（`list_complete`/`normalize_entries`），去掉大目录 O(n²)。
- 全量扫描 interrupted（Snapshot）断点续扫：启动新 generation 时复制旧 generation 的 staged listing/cover 到新 generation/session，删除旧 generation 暂存，并从已完成 listing 的目录条目重建未 staged 子目录 BFS 前沿；已全部列完但未发布时可直接发布。`remote_scan_pending` 旧项一并转成恢复任务。
- 验证：Rust lib 单线程 604 通过/4 忽略；Flutter 全量 656 通过/1 跳过；`flutter analyze --no-pub` 无问题；Windows debug 与 Android x86_64 debug APK 构建成功；本机 Quark gen338 自动扫描 13 秒完成，目录 `unchanged_streak` 已写入、子目录 recheck_after 已晋升到约 30 分钟并带错峰。

## 待后续

- Android 真机/大库（115 671 目录）实际首次全量/中断续扫/自适应 TTL 复测；真实云端阅读前后翻页与远跳的帧等待对比测量。
- 可选：进一步把封面 discovery/publish 的剩余 DB 写入批量化，以及按 provider 实测提升目录列举并发/批量 API。

## 真机（Windows 桌面）夸克实测与修复（2026-12-22）

### 阅读翻页（3.epub，夸克，198 页，真实远端 EPUB）
- 前进 4 次：每屏 2 页耗时 10–53ms；后退 4 次：Dart 缓存命中、无新增远端页读取。
- 远跳 2→150：首屏 322ms + 490ms；随后前进两次为 8ms/30ms、9ms/28ms；后退命中缓存。
- 远跳 150→50：首屏 371ms + 408ms；随后后退两次 3ms/17ms、12ms/38ms。
- 发现并修复：双页/跨页读取相邻第二页时 `Reader::record_foreground_navigation` 会推进锚点/递增 generation，导致当前预取被取消。改为相邻页（|index-anchor|<=1）视为同一屏，不取消预取计划；超出相邻范围仍更新锚点。修复前远跳后首次前进为 176/308ms，修复后同场景 8/30ms。新增 Rust 回归测试。
- 发现并修复：自适应 TTL 下增量扫描可能只重查根目录，`refresh_status_counts` 按当前 generation 统计导致书源页显示「已发现 0 本 / 封面 0」。终态改为统计该源全部可见漫画及每个资产最新封面状态（运行中仍按 generation 展示进度）。本机复测显示「已检查 1 个，已发现 284 本，封面可用 40/共 284」。
- 扫描实测：gen338 自动增量 13s（8 目录）；gen339 自动增量 10s（8 目录）；gen340 在子目录 TTL 未到期时只重查根目录，0–1 秒完成；子目录 `unchanged_streak` 升到 2，`recheck_after` 错峰在约 1 小时后（09:29–09:32），根目录 30 分钟后（09:18）。
- 回归：Rust lib 隔离单线程 605 通过/4 忽略；Flutter 此前 656 通过/1 跳过；Windows debug 构建含最终修复。

### 中间页快速来回找情节实测（清空 3.epub 页缓存后，Windows 桌面/夸克）
- A 跳到 100 后每 350ms 前进 5 次（100→110-111，共 10 新页）：跳页首屏 531ms（163+290）；动作跨度 1402ms；最后翻页后 93ms 全部加载完；从第一次翻页到 10 页全可用 1495ms；远端加载 2–44ms。
- B 跳到 90 后每 350ms 后退 5 次（90→80-81）：跳页 531ms（310+376）；动作跨度 1402ms；尾 87ms；总计 1489ms；两次慢加载 233/263ms，其余 11–116ms。
- C 跳到 60 后每 300ms 前后混合（RRRLRLLRRR，60→68-69，共 10 页）：跳页 539ms；动作跨度 2703ms；尾 75ms；总计 2778ms；仅 1 次 173ms 慢加载，其余 10–108ms。
- D 跳到 120 后每 200ms 快速前后（RRRRLLLLRRRRR，120→130-131，10 新页）：跳页 582ms；动作跨度 2405ms；尾 76ms；总计 2481ms；前 8 页在 924ms 内后台补齐（其中 5 次 115–299ms），来回翻时命中已加载页，末屏 10/39ms。
- 结论：350ms 间隔顺序翻 10 页全部预取命中（尾 <100ms）；200ms 极速来回也能在 0.9s 内补齐中间 8 页，没有超过 300ms 的长停顿。

### 多本书实测（清空 page 缓存后，Windows 桌面/夸克 EPUB）
- 1.epub（230 页，86.9MB）
  - 跳到 115 后 350ms/次前进 5 次（到 124-125）：跳页 566ms（271+335）；动作 1402ms；尾 267ms；总 1669ms；3 次慢页 190/276/231ms，其余 9–66ms。
  - 跳到 140 后 300ms/次前后混合（到 148-149）：跳页 544ms；动作 2702ms；尾 80ms；总 2782ms；4 次 199–357ms，末屏 14/43ms。
- 2.epub（198 页，78.9MB）
  - 跳到 100 后 350ms/次前进 5 次（到 110-111）：跳页 916ms（595+716）；动作 1401ms；尾 442ms；总 1843ms；4 次慢页 268–389ms，其余 10–100ms。
  - 跳到 140 后 300ms/次前后混合（到 148-149）：跳页 665ms（328+463）；动作 2704ms；尾 69ms；总 2773ms；4 次 214–432ms，末屏 11/44ms。
- 3.epub 此前结果：跳页 531–539ms；350ms 顺序前进 10 页总 1495ms/尾 93ms；300ms 前后混合总 2778ms/尾 75ms。
- 结论：3 本不同 EPUB 在 300–350ms 节奏下都能跟住，翻完 10 页后 70–450ms 全部出图；网络慢页会到 0.3–0.45s，但没有超过 0.5s 的单页等待。2.epub 的网络波动更明显（跳页接近 0.9s、个别翻页 389/432ms），前后混合时因缓存复用尾延迟回落到 69ms。
- 额外尝试夸克 PDF 卷 1.pdf（230 页）：首屏/跳页明显更慢（同一轮观测到单页 0.4–1.2s，清缓存后首次打开页 13s），不作为本次 EPUB 多书结论；PDF 属宽度感知路径，建议后续单独做 PDF 渲染/缓存分析。

## 发布收口

- 2026-12-22 随 v0.7.2 发布；移动云盘书源并行纳入同版本（见 `12-22-mobile139-book-source`）。
