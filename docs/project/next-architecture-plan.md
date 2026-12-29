# 下一轮长期结构优化方案（2026-12-29）

## 结论
v0.7.7 已完成远程大书源逐页暂存收敛、opaque 云端索引去重与搜索体验修复，但未完成长期结构优化。原 M8 任务不能按 M8-M1 到 M8-M6 原样重启：当前代码已经有 CatalogSnapshot/CatalogAssetContext、成熟 catalog-only parser、scrape queue/proposal、projection/materialization 和标签生产约束。下一轮应从“现状审计→最小边界修复→可观测性→有证据才迁移 canonical identity”开始。

## 当前事实
- 远程扫描已有 source/generation/epoch fencing、逐页 progress/pages、末页收口和 ENUMERATED/PARTIAL 语义；不重写 Engine。
- parser 明确不接 ByteSource/downloader/source session；RemoteOnly 由持久化 library_index 快照进入解析。
- proposal/materialization 已有本地事务、stale/conflict/review-required、sync-dirty 和中文标签投影；旧 M8 里“proposal→canonical”表述与现状不完全一致。
- 当前长期债务仍是：sync 建连失败没有 sync_history attempt；Repository/Use-case 覆盖不完整；SQLite 单连接锁等待未量化；旧 Downloader 职责边界不清。
- 关键未验证仍包括 10k/100k 规模、真实 Provider、强杀恢复端到端；不能用单元测试代替。

## 下一轮目标
明确并固化四个边界：远程目录索引、持久化 catalog snapshot、刮削 working state、确认后的本地元数据/同步传输。优先修复可观测性和入口边界，避免为了结构而重写已稳定的扫描/解析实现。

## 详细执行顺序
### A. 现状审计与决策（先做）
1. 画出 remote_scan → library_index → catalog_context → scraper → scrape queue/proposal → projection → sync_dirty 的调用图和状态机。
2. 以 v0.7.7 合同测试为证据，列 PASS/NOT_RUN/证据不足；冻结 fencing、RemoteOnly 零远程 I/O、proposal 不自动确认、confirm 不调用 transport 等红线。
3. 对 canonical identity 做迁移矩阵：book_key/asset_key、阅读进度、收藏/标签、同步 merge、删除/tombstone、重复资产、旧库升级。矩阵未通过前不创建 works/work_links schema。

### B. 两个最小结构修复
1. sync 连接失败写入 sync_history attempt，并区分连接失败、业务失败、取消、重试和成功；补回归合同。
2. 统一 catalog scrape 的 use-case 入口，保留现有 API 兼容层；UI 不再新增直接 SQL 编排。补重复入队、重复确认、过期 proposal、RemoteOnly 零请求、confirm 零 transport spy。

### C. 建立量化基线
记录 DB busy/lock wait、scrape queue 等待、remote scan page commit、dedupe hit；在隔离环境跑 500/10k/100k 分层压测。真实 Provider、强杀恢复继续标 NOT_RUN，不能宣称完成。

### D. canonical identity（条件执行）
只有迁移矩阵和 B/C 证据通过，才建立独立 migration ledger、works/work_external_ids/work_links。按 shadow/read-only → dual-write → 切读路径推进，每步保留旧 book_key 回滚和真实旧库副本验证。

## 可执行任务拆分

| 阶段 | 交付物 | 主要代码边界 | 完成证据 |
|---|---|---|---|
| A1 现状审计 | 数据流图、状态机、迁移矩阵 | remote_scan、library_index、scraper、sync | 文档 + 现有合同测试清单 |
| B1 同步审计 | sync_history attempt 记录 | app/lib/store/sync_engine.dart、app/rust/src/sync | 连接失败/取消/重试/成功测试 |
| B2 刮削入口 | CatalogScrapeUseCase 兼容入口 | app/rust/src/api/scraper.rs、Dart store | 去重、过期、零远程 I/O、零 transport spy |
| C1 指标基线 | 本地结构化指标与报告 | DB busy、queue、page commit、dedupe | 500/10k/100k 隔离运行报告 |
| D1 身份迁移（条件） | shadow/dual-write 设计与 migration | 独立 migration ledger；不改 book_metas.work_id | 旧库升级、回滚、删除/同步矩阵 |

阶段依赖：A1 → B1/B2 → C1 → D1；D1 在 A1 迁移矩阵或 B/C 证据不足时必须 STOP，而不是继续扩展 schema。每阶段完成后更新 CURRENT_STATE 的 PASS/NOT_RUN，不把规划状态当实现状态。

## 验收门禁
- Rust/Flutter 全量回归与隔离 APPDATA 通过。
- 跨模块/API/schema/persistence 变化经过独立只读 review gate。
- CURRENT_STATE/HANDOVER 只记录实际完成项；NOT_RUN 保持显式。
- 不改弱断言、不扩大豁免、不把旧 M8 planning 状态当作实现证据。

## 不做
不重写 RemoteScanEngine；不接更多 Provider；不引入 OS 后台服务；不自动确认 proposal；不做 Repository 全量重构；不直接给 book_metas 加 work_id。
