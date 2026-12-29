# 实施与验证记录（P1 + P2 收敛）

状态（2026-12-28，Asia/Shanghai）：**工作树已实施、未提交/未推送/未发布/未验收；第六轮 fresh-context 独立只读复审结论为 PASS（Status/Spec Compliance/Chain Integrity/Test Evidence 均 PASS，仅限声明的隔离自动化范围；无 Critical/Important，仅 2 项文档精度 Minor 已回填）。前五轮 FAIL（含 R1–R8）全部代码级修复已完成，v6 为最终验证快照；不可发布，真实设备/Provider、规模、安装包与真实恢复链路均 NOT_RUN；详见 [review.md](review.md) 与 [verify.md](verify.md)。**
基线：HEAD `2a53464`（包含 2026-12-27 P1/P2 原型的 `cc6d8d1` 快照）；本轮 P2 收敛改动全部在工作树未提交变更中。历史 P1 批准计划保留在 [design.md](design.md)，P2 设计见 [p2-design.md](p2-design.md)。

## 1. P1 已实施内容（沿用 12-27 已复核部分，本轮未放宽）

- legacy 整源替换仅允许明确 `local` 缺席删除；远程/未知/缺失 source fail closed，拒绝远程显式墓碑；输入校验与 upsert/缺席删除在同一事务，错误无部分写入（`db/mod.rs`、`api/db.rs`，单测在 `db/mod.rs` 的 `legacy_replace_remote_matrix...`）。
- 正常/部分终态收口并入受 `source/generation/epoch` 校验的单一事务，错误传播、不吞错；永久失败目录留证并参与 PARTIAL 判定。
- 续扫同一逻辑扫描时在事务内 rebind pending/stage/cover_stage/cover_job（本轮新增 `remote_scan_dir_progress` 与 preview epoch 同步）；旧 epoch worker 写入被拒；缺失 ledger 时回退新 generation 绑定。
- 非永久错误与终态存储失败 fenced 持久化；`record_interrupted_fenced` 保留 `WAITING_RETRY/BLOCKED` 运行账本状态不被 PAUSED 覆盖；worker 在可恢复错误后移出内存 job 表，允许 `remote_scan_recover_due`/重登恢复。
- `record_directory_failure` 仅把 `Permanent` 类记为永久失败；`AuthPaused` 与 `Retryable` 作为阻塞/等待重试处理。

## 2. P2 收敛改动（按 p2-design.md D1-D7）

- **schema/迁移（D1/D2）**：`persistence::migrate` 新增 `remote_scan_schema_migrations`、`remote_scan_dir_progress`、`remote_scan_listing_pages`；仍未完成页只写新表，旧 `remote_scan_listing_stage` 只写完整目录行（新增 `force_recheck/descend_children`）。旧 schema 仅在新加 `directory_complete` 列的那次迁移把旧完整行提升为完整（新列默认 1）；一次性 marker `p2-page-stage-v1` 在原型库丢弃旧表半成品并清空不可靠 pending 游标，之后旧表只保留完整行（legacy writer 拒绝 partial）；降级兼容限制：仅开发原型库的旧列默认仍为 0，降级回旧 build 再升级的 legacy 完整行不会被再次 promote（原型未发布；真实/旧 schema 升级列默认 1，不受影响）。
- **每页单事务（D3）**：删除原 `stage_incremental_page_*`、`materialize_preview_page_fenced`、`finalize_incremental_directory_fenced` 多事务原型，替换为 `persistence::commit_listing_page_fenced`：同一 IMMEDIATE 事务内校验 epoch、写 `remote_scan_listing_pages` 页行、累计目录 `asset_kind`、推进 `next_cursor/resumed_pages`、追加 preview、bump revision；末页一次性合并所有页（按逻辑路径首次观察去重）计算整目录指纹、写完整 legacy stage 行、清理 progress/pages；仅首次扫描渐进发布开关为真时同事务投影 `library_index/remote_listing_state`；已有 baseline 的运行中重扫只写暂存/preview，终态事务才原子发布。
- **完整分类与多 pass（D3）**：`asset_kind` 以 ContainerDir > ImageFolder > PlainDir 跨页累计；`content_fingerprint` 为全目录合并结果；完整性位 `completion_verified` 真实写入 stage/listing_state（终态本阶段仍硬性 ENUMERATED/PARTIAL，不升级 VERIFIED）。`stage_listing_page` 在末页返回 `StagedDirectorySummary`（全部页的 dirs/ArchiveFile/ImageFile + 整目录指纹/分类/changed），修复多 pass 丢子目录/封面及末页覆盖分类/指纹。
- **断点续扫（D4）**：游标随页事务持久化在 `remote_scan_dir_progress`；`rebuild_resume_frontier_on` 统一重建前沿：已完成目录不重列，进行中目录带游标恢复（并回填已有 pending 行），遍历所有完整 stage 条目发现未访问子目录，根目录仅在缺失时入队，按深度浅层优先；pending 行由 durable 队列认领。`RemoteScanEngine::activate_frontier` + worker 每次 pass 重建 engine 后重新绑定 epoch/激活前沿，修复 `active_scan=None` 忙等；pass 重建 adapter 时重注册 `remote_asset_route`/`remote_scan_directory_route`。
- **取消/暂停边界（D5）**：`persist_stop` 在 fenced 事务内写状态并设 run CANCELLED/PAUSED；取消允许 Running/paused/interrupted/WaitingRetry 的当前 epoch 代际，并通过 `discard_staged_generation_on` 同一事务清除 pages/progress/listing_stage/pending/cover_stage/preview、取消 pending/running/retry_wait/blocked 的 cover_job、清空目录失败账本，保留已渐进发布的首次扫描目录（已提交事实）；暂停保留全部暂存，恢复同一逻辑扫描旋转 epoch 后继续。公开 `remote_scan_cancel` 在重启后内存无 job 时从 durable state 重建最小 job 快照后清理 paused/interrupted 代际。
- **目录视图/通知（D7）**：`catalog::directory_view_on` 区分进行中 progress（preview、`listing_complete=false`）与完整 legacy stage（preview、`listing_complete=true`），否则走已发布 `library_index`；SQL 页提交在事务 commit 成功后通知 revision。新 logical scan 复制完整 stage + preview 到新 generation 后再重建前沿。
- **测试断言修复**：`remote_scan_contract.rs` 增强目录失败必须被 sink 记录且无 commit、失败/NotFound 类型化断言；清理 tombstone 测试的 `if false` 死代码并改名明确“无 evidence 不删除”，正向 tombstone path/dependency 覆盖仍在 `persistence.rs` cfg(test) 单测；`remote_directory_view_contract.rs` 区分完整 stage preview（true）与进行中（false）。三份 Dart FFI smoke 支持 `RCH_RUST_LIB_PATH` 指向隔离构建 DLL；新增任务自有 `run_ffi_smoke.py` 假 Quark 运行器（127.0.0.1:0，假 cookie，支持 429 注入）。

## 3. 验证结果（全部使用隔离环境，未触碰真实数据）

环境：`APPDATA/LOCALAPPDATA/TEMP/TMP=D:\rch-p2-home\*`、`CARGO_TARGET_DIR=D:\rch-p2-target`、`PUB_CACHE=C:\Users\cfl\AppData\Local\Pub\Cache`（只读缓存，`flutter pub get --offline` 解析项目依赖）、离线 Cargo；假 Quark 只绑定 127.0.0.1。

- Rust 全量串行（lib + 全部集成 target，第二轮复审修复后最终快照）：`cargo test --tests --locked --offline -j 1 -- --test-threads=1` → **824 passed / 0 failed / 7 ignored / 12 filtered**（lib 651 passed/6 ignored；集成 173 passed + 1 ignored）；`remote_scan_contract` 19、`remote_scan_p1_contract` 22 passed/1 ignored、`remote_directory_view_contract` 4、`remote_cover_nested_wake_contract` 5 等全部通过。
- 假夸克端到端（显式 `--ignored` 单独进程，本地假源）：`RCH_E2E_QUARK_BOOKS=30 RCH_QUARK_PAGE_SIZE=2` → 通过 4.18s；`RCH_E2E_QUARK_BOOKS=500 RCH_QUARK_PAGE_SIZE=10`（500 本/50 页两轮含 429 重试，最终快照）→ 通过 39.41s。
- Flutter（最终快照）：`flutter analyze --no-pub` No issues found；`flutter test --no-pub`（任务自有假夸克 runner 强制隔离并启动）→ **676 passed / 1 skipped / 0 failed**，三份真实 DLL FFI smoke（EH daily rules、EH manifest、remote scan）全部通过；DLL 为当前工作树构建的 `D:\rch-p2-target\debug\rust_lib_app.dll`（sha256 `3214571d167110dfa44def10222a8d84531760d850f48c89195731d4f366027b`）。
- 关键原始日志（会话临时目录）：`/tmp/rch-itest-v3.log`、`/tmp/rch-e2e-v3.log`、`/tmp/rch-flutter-v3.log`、`/tmp/rch-analyze-v3.log`；汇总见 [verify.md](verify.md)。

## 4. NOT_RUN / 限制（不得算 PASS）

- 独立只读复审（fresh-context）：第一轮 FAIL 的 3C/3I/Medium 已修复；第二轮 FAIL 的 2 个新 Critical（opaque 逻辑父路径与永久失败残留 progress）及 R3/R4/R5 已修复并补回归测试/文档更正；第三轮独立复审待回填。此前 P1/FFI 复审子代理因账户配额失败，未形成结论。
- 10,000/100,000 条规模端到端：**NOT_RUN**（本轮只验证到 500 本/50 页；P2 页表消除了每页重写整目录 JSON 的 O(n²) 写放大，但 directory_view 的 SQL 分页仍未完全流式化等后续项不在本轮）。
- 真机/真实 Provider：Android 真机、MuMu、115/夸克/139 真实账号、Windows 安装包/隔离窗口实机复验均 **NOT_RUN**。
- 实际 kill -9/断电后重启的端到端 worker 验证：**NOT_RUN**（已由前沿重建/迁移/取消/暂停单测与契约覆盖内部状态机；未做真实进程强杀）。
- 429 后 worker 退出再由 `remote_scan_recover_due` 自动恢复的端到端测试：**NOT_RUN**（本轮 FFI smoke/假夸克 e2e 走的是客户端/引擎重试成功路径；等待重试状态账本有单测）。
- 构建：未重新构建 Android/Windows 安装包；`flutter test` 的 DLL 是 debug cdylib，非发布产物。

## 5. 回滚边界

本轮改动未提交、未推送；回滚仅按文件补丁人工反向隔离，禁止 reset/clean。新表只由新代码读写；回到旧版本时旧表只有完整目录行，旧版本不会发布半截目录（可能重列新版未完成目录，属保守退化）。取消/回滚逻辑以事务清理未提交暂存为边界；已渐进发布的首次扫描目录保留为已提交事实，不删除 `library_index` 已有书籍与封面引用。

## 6. 第一轮独立复审 FAIL 修复记录（2026-12-28）

- **C1 migrate 无条件 promote**：删除 marker 之后的无条件 `UPDATE ... directory_complete=1`；新列定义改为 `DEFAULT 1`（旧 schema ALTER 时既有完整行直接为 1）；仅一次性 ALTER 分支保留保护性 UPDATE；`stage_listing_replace_verified/stage_listing_page_verified` 拒绝 `directory_complete=false`，旧表在代码层成为 complete-only 不变量；新增“marker 之后再出现 0 行 migrate 不改写”和 legacy writer 拒绝 partial 断言。
- **C2 waiting_retry 永久阻塞 finalize**：`commit_listing_page_fenced` 末页成功收口时调用 `clear_directory_failure_on` 清除该目录的 waiting_retry/failed 行；新增 retry 失败行 → 成功重列清除 → finalize ENUMERATED 契约测试。
- **C3 暂停后无法取消**：`persist_stop("cancelled")` 校验当前 epoch 且允许 Running/paused/interrupted/WaitingRetry；公开 `remote_scan_cancel` 支持重启后无内存 job 时从 book_sources/state/epoch 重建最小 job 快照并清理；新增 pause → drop job → public cancel 清理契约测试。
- **I4 opaque provider 目录路由**：`commit_listing_page_fenced` 在每页预览同事务内对带 `provider_path` 的子目录调用 `remember_directory_provider_path` 写 `remote_scan_directory_route`；`start_job` 与每次 pass 重建 adapter 后从 asset_route + directory_route 重注册并重注册 root 别名；多 pass 契约断言 `/sub → fid-sub` 路由落库。
- **I5 discard 死代码**：`persist_stop` 取消分支改为调用 `discard_staged_generation_on` 单一助手，再清理 dir_task。
- **I6 FFI runner 隔离**：`run_ffi_smoke.py` 不再 `setdefault` 继承真实 APPDATA；强制覆盖并校验 APPDATA/LOCALAPPDATA/TEMP/TMP 到 `RCH_P2_ISOLATED_HOME`（默认 `D:\rch-p2-home`），拒绝落在用户真实 RCH 目录内，并在强制 TEMP 确定后初始化 429 控制文件。
- **Medium 修复**：marker 首次执行无条件清空不可靠 pending cursor/resumed_pages；`copy_completed_generation_on` 统一复制完整 stage/cover_stage/preview 并无论 staged_count 是否为 0 都清理旧代际 pages/progress/pending/stage/cover_stage/preview（start_job 调用）；非 progressive 收口不再写 remote_scan_state checkpoint；`changed` 校验前态 `listing_complete=1`；progress 恢复读取自身 incremental；前沿重建同深度按 logical_path 次排序；`REMOTE_SOURCE_SCOPED_TABLES` 增加 6 张新表，`invalidate_source_proof_on` 清除 pages/progress/cover_stage/preview；library 预览可读 predicate 接受 `remote_scan_dir_progress` 证明，进行中页的 ArchiveFile 预览进入随机/搜索候选（新增单测）。
- **新增契约测试**：页事务故障注入（preview 插入失败、末页 stage 插入失败全部回滚后重试成功）、崩溃丢弃引擎后由 durable progress cursor 恢复合并两页并继续子目录/封面、非权威 provider 终态 proof=0 + ENUMERATED、新 generation 复制 stage+preview 目录视图立即可见/无完整 stage 时清旧行、waiting_retry 清除后 finalize、pause→cancel 重启清理。

## 7. 第二轮独立复审 FAIL 修复记录（2026-12-28，最终快照）

- **R1 Critical opaque 嵌套目录层级错位**：`SqliteScanSink::resolve_task_path` 改为返回归一化逻辑路径（不再返回原始 provider id）；`SessionRemoteAdapter` 接收逻辑 parent，通过 `register_path` 映射 provider id 并用同一逻辑 parent 生成子项 logical path；worker 首启/每次 pass 重建继续重注册 asset_route + directory_route + root 别名。新增 api 单测 `opaque_nested_directory_keeps_logical_hierarchy_across_worker_rebuild`：等价 opaque adapter 经过真实 `SqliteScanSink` 两层 `/0 -> /0/sub -> /0/sub/book.txt`，模拟丢弃首个 worker 后重建 adapter/前沿，断言请求路径为逻辑 `/0/sub`、stage 子项路径、preview parent_asset_id、finalize ENUMERATED、directory_view(`/0/sub`) 及最终 library 行全部正确。
- **R2 Critical 部分页后永久失败阻塞 finalize**：`SqliteScanSink::record_directory_failure` 永久失败分支在同一事务内清除该目录的 pending、listing_pages、dir_progress 及该目录子/后裔 preview 行（保留父页目录卡片）；`rebuild_resume_frontier_on` 读取当前 logical scan 的 failed dir_task 并加入 queued 集合，恢复时绝不再入队永久失败目录。新增 api 单测 `permanent_failure_after_partial_pages_clears_progress_and_finalizes_partial`：页 1 成功、页 2 Forbidden → progress/pages/preview 清零、failed dir_task=1、resume_tasks 为空、finalize 返回 PARTIAL 且 FAILED/partialDirectories、不再扫描循环。
- **R3 降级兼容文档**：更正 implement.md §2 与 CURRENT_STATE 声明；仅开发原型库旧列默认 0 在降级后不会再次 promote（原型未发布；新/旧 schema 列默认 1 不受影响）。
- **R4 Minor**：`run_ffi_smoke.py` 先校验全部隔离路径禁止真实 RCH 目录再创建目录，移除使用继承 TEMP 的提前 `os.remove`；取消状态匹配同时接受 `waiting_retry` 与 `waitingretry`（`lower(status)` 兼容）。
- **R5**：`SqliteScanSink::stage_directory` 转发 `directory.force_recheck` 到提交函数，不再硬编码 false。
- **最终快照证据**：Rust 全量 824 passed / 0 failed / 7 ignored / 12 filtered（lib 651 passed/6 ignored；p1_contract 22 passed/1 ignored）；假夸克 500 本/50 页两轮含 429 通过 39.41s；Flutter analyze 无问题、Flutter 全量 676 passed/1 skipped；DLL sha256 `3214571d167110dfa44def10222a8d84531760d850f48c89195731d4f366027b`；日志 `/tmp/rch-itest-v3.log`、`/tmp/rch-e2e-v3.log`、`/tmp/rch-flutter-v3.log`、`/tmp/rch-analyze-v3.log`。

## 8. 第三轮独立复审 FAIL 修复记录（2026-12-28，v4 最终快照）

- **R6 Critical 非目录级错误误触发永久失败清理**：`engine.rs` 新增 `is_directory_scoped_failure`（仅 DirectoryForbidden/Forbidden/NotFound/MalformedResponse/HttpStatus）；抓取错误分支中 `Cancelled` 直接传播，`Permanent && !directory_scoped`（Io/storage、Unsupported、Provider 等）直接传播，不 spill、不写 failed、不清 progress/pages/preview；只有 Retryable/AuthPaused 与真正的 directory-scoped 永久错误进入 sink 记录器。`record_directory_failure` 也加防御性 guard，非 directory-scoped 的 Permanent 返回 Ok(()) 不写任何行。新增 `cancel_and_storage_errors_keep_partial_progress_for_resume`：页 1 成功后注入 Cancelled 与 Io(storage) → 无 failed 行、pages/progress/preview 保留、恢复前沿返回原目录且 cursor 不变。`remote_scan_contract` provider matrix 同步断言 RangeUnavailable 不写 failed 目录（非目录级错误不污染前沿）。
- **R7 LIKE 通配符**：`persistence::preview_descendant_like_prefix` 转义 `\`、`%`、`_`；`commit_listing_page_fenced` fresh-attempt、`materialize_preview_listing` 与 `record_directory_failure` 永久清理全部使用 `LIKE ? ESCAPE '\\'`；新增 `failed_directory_cleanup_escapes_like_and_bumps_view_revision` 验证 `/foo_bar` 清理不误删 `/foo/bar/` 兄弟预览。
- **R8 清理通知**：永久失败清理若删除 preview 行，同事务 `bump_view_revision_on`，commit 后 `notify_cover_revision`；同一测试断言 view_revision 增加。
- **v4 证据**：Rust lib 653 passed/6 ignored + 全部集成 target，总 **826 passed / 0 failed / 7 ignored / 12 filtered**；假夸克 500 本/50 页两轮含 429 通过 **38.65s**；Flutter analyze 无问题、Flutter **676 passed / 1 skipped**；DLL sha256 `ae19799cb891ae9c9cdf8704a8bb9327e6abb71b6b70570159762b94df23fbd2`；日志 `/tmp/rch-itest-v4.log`、`/tmp/rch-e2e-v4.log`、`/tmp/rch-analyze-v4.log`、`/tmp/rch-flutter-v4.log`；源码哈希见 [verify.md](verify.md)。

## 9. 第四轮独立复审 FAIL 修复记录（2026-12-28，v5 快照）

- **R6 残留 Critical worker 终态**：新增 `WorkerFailureDecision`/`worker_failure_decision`，worker 终态仅 `engine::is_directory_scoped_failure` 为真的错误进入 `forced_partial → finalize_scan_fenced`；Io/storage、Cancelled、Unsupported、Provider（含 request_queue_full）、RangeUnavailable、限流/瞬态/401 全部走 interrupted/degraded 并保留正确 error_code 与全部暂存，不再假 PARTIAL 或误记 scanStorage。新增单测 `worker_failure_decision_only_directory_scoped_errors_become_partial` 与 `worker_non_directory_errors_keep_progress_or_empty_root_and_resume_without_partial`（3 类错误 × 有/无 progress：无 failed、pages/progress/preview 保留、finalize 被拒、旋转 epoch 后前沿恢复原目录与 cursor）。
- **R7 大小写敏感清理**：三处预览后代清理不再使用 LIKE（SQLite LIKE 默认大小写不敏感），改用 `preview_descendant_prefix` 精确前缀与 `substr(logical_path,1,length(?prefix))=?prefix AND logical_path<>?self`（BINARY 精确、区分大小写、不解释 %/_/反斜杠）。扩展测试覆盖 /foo_bar 对 /foo/bar、/Foo_bar 大小写兄弟、/pct%dir 对 /pctXdir、materialize_preview_listing，并断言 notify 恰 1 次（wake_decided_count）与 view_revision 增长。
- **v5 证据**：Rust 全量 **828 passed / 0 failed / 7 ignored / 12 filtered**（lib 655 passed/6 ignored；remote_scan_contract 19；remote_scan_p1_contract 22 passed/1 ignored）；假夸克 500 本/50 页两轮含 429 通过 **39.21s**；Flutter analyze 无问题、Flutter **676 passed / 1 skipped**；DLL sha256 `42c999bb9cd22af21ad04dd6176fc083cdaa629f529c45e4359830d4f2aef836`；日志 `/tmp/rch-itest-v5.log`、`/tmp/rch-e2e-v5.log`、`/tmp/rch-analyze-v5.log`、`/tmp/rch-flutter-v5.log`；源码/测试哈希见 [verify.md](verify.md)。

## 10. 第五轮独立复审 FAIL 修复记录（2026-12-28，v6 最终快照）

- **Important R6 证据缺口**：worker 终态代码从闭包抽为真实调用的 `finalize_worker_outcome(job, generation, session_epoch, outcome)`（api/remote_scan.rs），worker 线程直接调用该函数；单测 `worker_non_directory_errors_keep_progress_or_empty_root_and_resume_without_partial` 改为实际调用该函数（Provider/Unsupported/RangeUnavailable × 有/无已提交 progress），插入 jobs 表、模拟 worker 完成标记后断言：内存 job status=degraded 且 error_code 正确、jobs 保留可见 job、remote_scan_status DTO status=degraded/error_code/源状态为空（非 PARTIAL/ENUMERATED）/failed_directories=0/discovery_complete=false、DB scan_state=interrupted+正确 error_code、run=PAUSED、无 failed dir_task、listing_pages/progress/preview 精确为 (1,1,1) 或 (0,0,0) 保留、legacy stage=0（证明未进入 finalize/publish）、finalize 显式调用仍被拒、旋转 epoch 后重建前沿恢复根目录与 cursor。
- **Minor 文档/清理**：verify.md 更正三份 Dart FFI smoke 哈希与 runner 哈希分列；删除未使用的 `escape_like_pattern`；CURRENT_STATE/verify.md 不再声称 E2E `saw_waiting` 已解决，明确列为 NOT_RUN。
- **v6 证据**：Rust 全量 **828 passed / 0 failed / 7 ignored / 12 filtered**（lib 655 passed/6 ignored；remote_scan_contract 19；remote_scan_p1_contract 22 passed/1 ignored）；假夸克 500 本/50 页两轮含 429 通过 **40.14s**；Flutter analyze 无问题（15.8s）、Flutter **676 passed / 1 skipped**；DLL sha256 `e7c23c2f78afe1ca2ef473c31a12da464af5c10142744cc374e34e46b3535f37`；日志 /tmp/rch-itest-v6.log、/tmp/rch-e2e-v6.log、/tmp/rch-analyze-v6.log、/tmp/rch-flutter-v6.log。
