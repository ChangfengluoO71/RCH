# 实施记录

- 2026-12-22：建立任务，按确认方案实现扫描/封面快路径。

## 已实现（2026-12-22）

- 目录指纹稳定化：`remote_scan::model::fingerprint` 对目录条目忽略 size/mtime，仅按路径/名称/类型/资产种类参与；文件仍保留 size/mtime。避免网盘目录 mtime 波动导致每次误判“有变化”并整树重列。
- 自动增量浅扫：`RemoteScanEngine` 在父目录指纹未变时不再按 TTL 下钻；只有父目录 changed 才进入子目录。
- 12 小时深扫兜底：新增 `persistence::deep_sweep_due_on`（按非根目录最新 last_checked_at 判定）；自动增量超过 12h 无深扫时升级为 `force_recheck` 整树深扫；手动刷新/全量始终深扫。
- 启动预热不自动扫目录：Dart `RemoteScanCoordinator.warmUpSessions` 期间抑制 session-success 触发的自动 `ensureForSession`（仍显式通知 Rust session ready 唤醒封面/恢复会话），事件派发完成后解除。
- 未变化目录快路径：`upsert_listing_on` 指纹未变时只更新 listing_state 并批量对齐 route generation/session/provider_file_id，跳过 library_index 重写、目录封面重写与 `bump_view_revision`。
- ready 封面快路径：`SqliteScanSink::enqueue_cover` 发现同 key 已 ready 时只对齐 generation/session 与兼容依赖状态，不写 stage、不逐条唤醒封面 worker；`remote_cover_request` 对 ready 同 key 直接返回，不 upsert/bump revision/wake。
- 修复封面可用数 memo：`cover_progress::apply_cover_availability` 缓存键加入 ready 集合签名，避免浅扫不 bump revision 时沿用 running 阶段“0 可用”的缓存导致终态显示可用 0/等待 284。
- 验证：
  - Rust 隔离全量 613 通过 / 6 忽略；Flutter 全量 661 通过 / 1 跳过；flutter analyze 无问题。
  - MuMu 实测：冷启动只有 `startup_session_warmup`，无 `scan_terminal`（不再启动即扫）；打开夸克书源后浅扫 gen7 同一秒完成（running→complete），状态栏恢复“已检查 1 个，已发现 284 本；封面可用 284/284”。
  - 首次换指纹方案会触发一次 5 秒深扫（gen6），之后稳定为浅扫；封面 stage=0、依赖保持 partial_ready、cover job updated_at 未被重写。

## 追加：云端封面速度 + 海报墙顺序（2026-12-23）

- 封面队列按海报墙自然序排序：`CoverTask` 携带目录内 `queue_order`（provider 列表本已按“目录优先 + 自然序”）；`remote_cover_stage` 增加 `queue_order`（additive migration）；后台任务优先级 `COVER_PRIORITY_BACKGROUND_BASE - queue_order`，可见请求 `COVER_PRIORITY_VISIBLE = 10_000_000` 始终压过后台；旧 `visible priority=300` 在 migrate 时抬到新档；后台重排不再被旧 `MAX` 卡住，但 visible 保持最高。
- 每源封面并发从 1 提到 2（`COVER_WORKERS_PER_SOURCE = 2`，槽位键 `source:session` / `source:session#2`，lease owner 区分槽位），仍受 provider/CDN 闸、阅读活跃期背景让路约束；退出屏障/停止确认仍按 source 等待全部槽位退出。
- ZIP/EPUB 封面快通道 `first_image_bytes_via_central_directory` 改用 `read_entry_bytes_tracked`，local header 与图片数据合并为一次 Range 读，少一次远端往返。
- 验证：Rust 隔离全量 616 通过 / 6 忽略；MuMu 实测 10 本 EPUB 重置待抓：2 个 worker 并发（成对完成），完成顺序严格按自然序 2→10（1/2 首轮几乎同时），10 本约 8 秒全部 ready，attempt 全为 1；旧基线约 2.3 秒/本（11 分钟/284 本），现约 1.0–1.3 本/秒，约 2.5–3×。Windows/Android debug 构建成功。

## 追加：书源小卡片精简 + 115 清缓存实测（2026-12-23）

- 书源列表小卡片只保留“名称 + N 本漫画”，移除可读/凭据状态行和扫描/封面进度面板；完整状态改在「书源详情」查看（`source_tree.dart` 删除 `_compactSubtitle` 与 `_sourceAvailabilityLabel`，更新 `mobile_tags_sources_test.dart` 断言小卡片不再出现明细）。
- 115 清空全部缓存后实测（MuMu，新加 115 书源）：
  - 首次全量扫描 358 个目录 / 353 本漫画，耗时约 5m21s（115 API 1.5 req/s 门控下约 1.4 目录/秒；无失败）。
  - 发现并修复既有发布档位 bug：`publish_staged_generation` 里封面任务写死 `340x480@1`，与当前设置档 `170x240@1` 不一致，发布时为每本额外创建一条 340 待抓任务，导致终态统计被最新 pending 覆盖（实测完成瞬间从 94/278 掉回 3/353）并浪费抓取。
    - 发布改用 `cover_quality_profile_on(&tx)` 当前档；
    - `refresh_status_counts` 只统计当前档任务（`AND profile=?3`）；
    - 封面 worker 认领（`claim_next_job_for_source_session_on`）增加当前档过滤，旧的其它档 pending 不会被抓取/计数。
  - 修复后同一 115 数据：完成态显示“可用 158 / 共 353 本，等待 193，进行中 2，失败 0”，不再掉回个位数；清缓存后封面从 0 持续恢复到 123→151→158，双 worker 并行。
- 回归：Rust 616 通过/6 忽略；Android/Windows debug 构建成功。
