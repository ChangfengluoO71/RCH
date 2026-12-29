# 复审记录（12-27 P1/P2 任务）

## 2026-12-27 独立只读复审（历史结论，来自 CURRENT_STATE/HANDOVER）

结论：不通过（静态发现三类问题），合并与发布冻结。随后 P1 第二批针对三项问题做了修复（续扫 rebind、缺失 ledger generation 遮蔽、非永久错误/存储失败 fenced 持久化），但独立复审未复跑。

## 2026-12-28 本轮接手审查（只读子代理 + 本轮复现）

### A. p2-core-review（fresh-context 只读）结论：不通过

10 条静态发现（阻断 P2 合入）：
1. 多 pass 目录（页预算 20）前面页的 significant 子目录/压缩包封面任务丢失，末页仍以完整目录收口，且能 ENUMERATED/Succeeded。
2. 目录 asset_kind/content_fingerprint 按单页/末 pass 覆盖：末页 plain/空使 ContainerDir/ImageFolder 退化；末页哈希被当目录指纹导致 upsert_listing_on unchanged 误判，前页新增书不写入 library_index。
3. migrate 每次启动无条件 `UPDATE remote_scan_listing_stage SET directory_complete=1 WHERE directory_complete=0`，重启把半截目录标完整并发布；旧 build 忽略新列也可发布半截行；无 schema 版本门控。
4. 游标未随页事务落库（只在内存队列；注释声称的 durable spill 实际未调用）；重启重建前沿跳过 directory_complete=0 的目录自身；pending_count>0 时完全跳过 staged 子目录重建；pass 重建 engine 后 active_scan=None 无法认领 pending（可忙等）；new_logical_scan 复制 pending 丢 cursor/resumed_pages 且重复入队。
5. 取消/回滚边界不成立：stage_listing_page 拆 stage/preview/finalize 三事务；取消/暂停不清理 stage/preview/pending/cover_stage/cover_job；discard_staged_generation 死代码；P2 运行中写正式 library_index；暂停写 Failed/paused 导致续扫判定走新 generation 复制路径。
6. completion_verified 只写不读，remote_listing_state 列永远默认 0；非权威分页 provider 仍按完整元数据发布（设计口径应记证明位但终态保持 ENUMERATED）。
7. catalog directory_view_on 忽略 directory_complete 恒报 listing_complete=false；新 generation 不复制 preview 可能空目录。
8. stage_directory already_partial 硬编码 true；预览追加不清理重列旧项；stage/preview/first-index 多事务。
9. 页级/目录级只 bump revision 不通知订阅者。
10. 现有测试仅手工单页/单目录 staging 与平铺假源计数，未覆盖重启/迁移/游标/多 pass/取消/跨页分类。

### B. tests-gap-review（fresh-context 只读）结论

- P2 原测试都是直接调用 persistence，无真实 SqliteScanSink/engine/worker/重启/取消/迁移测试；e2e 假夸克仅 ignored 且默认单页。
- remote_scan_contract.rs 有 4 处断言被放宽：Forbidden/NotFound 仅 assert Ok；missing child reconcile 改 (1,0)；provider tombstone 正向断言反转并 `if false` 成死代码。
- run-tests-isolated.ps1 仅隔离 APPDATA，未隔离 LOCALAPPDATA/TEMP/CARGO_TARGET_DIR，无 --offline；默认 Scope=lib 非全量。
- 三份 Dart FFI smoke 硬编码 rust/target/debug DLL，无 runner/fake server；不校验 DLL 来源。

### C. p1-ffi-review（fresh-context 只读）结论

子代理因 ACCOUNT_QUOTA(402) 启动后失败，未产生结论（如实记为 NOT_RUN；P1 本轮由主代理复核并加严测试）。

### D. 本轮修复对应

- 1/2/8/9 → D3 新页表 + commit_listing_page_fenced 单事务 + 末页全页合并 fingerprint/累计 kind + StagedDirectorySummary + preview/revision 通知；stage_directory 复用同一事务函数；contract 新增 multi_pass、跨页 plain 末页、unchanged 漏书测试。
- 3/4 → D1/D2 新表隔离 + 一次性 marker + 仅新增列时提升旧行 + 原型半成品清除 + 降级行再提升；D4 durable progress cursor/rebuild_resume_frontier_on/activate_frontier/worker pass 路由重注册；新增迁移/跨 epoch 页/前沿/cursor 测试。
- 5 → D5 persist_stop 同事务取消清理（含 cover_job blocked）、暂停保留状态/进度；取消/暂停单测；discard 接入新表。
- 6 → D6 completion_verified 写入 stage 与 listing_state（含 unchanged 快路径）；终态仍硬性 ENUMERATED/PARTIAL；多 pass 测试断言 proof=1 与终态 ENUMERATED、contract p1 断言 proof 持久化。
- 7 → D7 catalog 区分 in-progress progress（false）与完整 stage（true），新 generation 复制 stage+preview；更新 directory_view_contract 对完整 stage preview 的断言并通过。
- 测试弱化 → remote_scan_contract 增强失败记录/typed 断言、移除 if false 死代码并改名；正向 tombstone path/dependency 由 persistence.rs cfg(test) 单测覆盖（不改安全默认）；Dart FFI smoke 支持 RCH_RUST_LIB_PATH 并新增 run_ffi_smoke.py 假源 runner。

## 2026-12-28 第一轮实施后独立只读复审（fresh-context，p2-independent-review）

**结论：Status FAIL / Spec Compliance FAIL / Chain Integrity FAIL / Test Evidence INCOMPLETE；可合入：否；可发布：否。**

阻断项（已证实）：
1. Critical：`migrate` 在 marker 分支之后每次启动仍无条件把 legacy stage `directory_complete=0` 改为 1；且旧公开写入函数仍可主动写 partial 行 → 半截目录可被升格/发布。
2. Critical：`record_directory_failure_on` 对 Retryable/AuthPaused 写 `waiting_retry` 行，成功重列后无生产代码清除（`clear_directory_failure_on` 无调用者），finalize 把非 failed 行计入 pending，永久阻塞收口。
3. Critical：暂停把 scan_state 写成小写 paused，`persist_stop` 无论 label 先要求 Running，暂停后的扫描无法取消清理。
4. Important：opaque provider 子目录 `remote_scan_directory_route` 无生产写入者（`remember_directory_provider_path` 无调用者），非渐进重扫的新目录在 pass 重建/重试后可能解析回根。
5. Important：`discard_staged_generation_on` 仍是死代码，取消 SQL 在 API 重复。
6. Important：`run_ffi_smoke.py` 使用 setdefault 继承真实 APPDATA/LOCALAPPDATA/TEMP/TMP，不具备 fail-closed 隔离。
7. Medium：marker 首次执行仅 !added 分支清 pending 游标；new_logical_scan staged_count=0 不清理旧代际；非首次扫描仍更新 scan_state checkpoint；changed 忽略 listing_complete；progress incremental 未读取；重建同深度未按路径排序；源码在复审期间变更导致旧日志证据过期；缺少故障注入/真实崩溃恢复/暂停取消/复制 preview 等测试。

### 对第一轮 FAIL 的修复

见 [implement.md](implement.md) 第 6 节；针对 1–7 全部修改，并新增对应契约/单测：
- migrate 改为真正一次性（无 marker 后无条件 promote；新列 DEFAULT 1；legacy writer 拒绝 partial）；测试覆盖 marker 后再出现 0 行不被改写。
- commit 末页成功收口调用 `clear_directory_failure_on`；测试 waiting_retry → 重列清除 → ENUMERATED。
- persist_stop 取消允许 paused/interrupted 且校验当前 epoch；public cancel 支持重启后无内存 job 的 durable fallback；测试 pause → 丢 job → cancel 清理。
- commit 页事务持久化子目录 provider_path 到 `remote_scan_directory_route`；start_job/pass 重建加载 asset_route+directory_route 并注册 root 别名；测试断言路由落库。
- persist_stop 取消复用 `discard_staged_generation_on`；FFI runner 强制覆盖并校验隔离目录；copy helper 统一复制/清理；checkpoint 仅渐进首次发布写入；changed 检查 listing_complete；progress 读取自身 incremental；排序加路径次键；新表加入孤儿/删源清理与 proof invalidation；library 预览 predicate 接受 progress 证明。
- 新增原子性故障注入（preview/stage trigger 回滚）、崩溃后 durable cursor 恢复、非权威 proof=0 终态、新 generation preview 复制/无完整 stage 清理等测试。

修复后隔离验证（本轮最终快照，日志见 [verify.md](verify.md)）：Rust 822 passed / 0 failed / 7 ignored / 12 filtered；Flutter 676 passed / 1 skipped；假夸克 500 本/50 页两轮含 429 38.50s 通过；DLL sha256 `b24e2a6caf91c83606bfcf70124c17054d0851042450034571dd22be6dd19f4c`。

## 第二轮独立只读复审（fresh-context，p2-rereview）

**结论：Status FAIL / Spec Compliance FAIL / Chain Integrity FAIL / Test Evidence INCOMPLETE；不可合入、不可发布。**

确认前次 C1、C3、I5、I6、marker cursor、copy cleanup、checkpoint 范围、changed listing_complete、progress incremental、排序、library progress 预览、旧日志过期等已修复；C2 waiting_retry 原复现已解决（末页成功清行），但相关路径仍有阻塞。新发现：

- **R1 Critical**：`SqliteScanSink::resolve_task_path` 返回 raw provider id；`SessionRemoteAdapter::list_page` 同时用它作 provider_path 与 `map_page` 的 logical parent，导致 opaque provider 任意嵌套子目录的子项逻辑路径变成 `/fid-sub/...`，预览 parent/最终 library_index/目录视图层级错位（扁平根 E2E 漏检）。
- **R2 Critical**：目录第 1 页成功提交 progress/pages 后，后续页永久失败（403/404/HttpStatus/Malformed）时 `record_directory_failure` 永久分支只写 failed dir_task/删 pending，不清 progress/pages；`finalize_scan_fenced` pending 恒 >0 → worker 只能 degraded/scanStorage，而非 PARTIAL；修复后 resume 还会从父目录重新入队（需跳过 failed dir_task）。
- **R3 Medium**：降级兼容文档不符（旧 build 在开发原型库默认 0 的 legacy 行不会再次 promote；原型未发布）。
- **R4 Minor**：FFI runner 先 makedirs 后校验 forbidden；取消匹配 `waitingretry` 与 `waiting_retry` 不一致。
- **R5 Medium-low**：`SqliteScanSink::stage_directory` 硬编码 force_recheck=false 未转发。
- 测试不足：缺 opaque 两层真实/等价映射+重建集成测试、缺部分页后永久失败→PARTIAL 测试、E2E saw_waiting 未断言、verify 缺最终 analyze 证据。

### 对第二轮 FAIL 的修复

见 [implement.md](implement.md) 第 7 节与最终 [verify.md](verify.md)：
- R1：`resolve_task_path` 返回归一化逻辑路径；adapter root 别名与 asset/directory 路由在每次重建重注册；新增 `opaque_nested_directory_keeps_logical_hierarchy_across_worker_rebuild`（等价 opaque 映射 + 真实 SqliteScanSink，两层 /0/sub/book.txt，模拟丢弃首 worker 后重建，断言请求路径、stage、preview parent、finalize ENUMERATED、directory_view 与 library 行）。
- R2：`record_directory_failure` 永久分支同事务清除该目录 pending、pages、progress、子/后裔 preview；`rebuild_resume_frontier_on` 把当前 logical scan failed dir_task 加入 queued 防再入队；新增 `permanent_failure_after_partial_pages_clears_progress_and_finalizes_partial` 断言 progress/pages/preview=0、failed=1、resume_tasks 为空、finalize PARTIAL/partialDirectories。
- R3：implement.md/CURRENT_STATE 更正降级兼容说明，不再声称默认 0 行自动 promote。
- R4：runner 先校验全部隔离路径再创建目录并移除继承 TEMP 的提前删除；取消状态匹配兼容 `waiting_retry`/`waitingretry`。
- R5：stage_directory 转发 `directory.force_recheck`。
- 最终快照隔离验证：Rust 824 passed / 0 failed / 7 ignored / 12 filtered（lib 651 passed/6 ignored；p1_contract 22 passed/1 ignored）；假夸克 500 本/50 页两轮含 429 39.41s 通过；Flutter analyze No issues；Flutter 676 passed / 1 skipped；DLL sha256 `3214571d167110dfa44def10222a8d84531760d850f48c89195731d4f366027b`；日志 `/tmp/rch-itest-v3.log`、`/tmp/rch-e2e-v3.log`、`/tmp/rch-flutter-v3.log`、`/tmp/rch-analyze-v3.log`。

## 第三轮独立只读复审（fresh-context，p2-rereview-3）：FAIL（R6 Critical，R7/R8）

- **R6 Critical**：engine 把除限流/瞬态/401 外的所有错误归为 Permanent 并无条件调用 record_directory_failure，导致 Cancelled（暂停竞态）与 Io(storage) 等非目录级错误写 failed 目录、删除已提交 progress/pages/preview，恢复时跳过该目录，破坏暂停语义并可能假 PARTIAL。
- **R7 Important/Medium**：预览后代 LIKE 前缀未转义，`/foo_bar` 误配 `/foo/bar/` 删除兄弟子树预览。
- **R8 Medium-low**：永久失败清理删除 preview 后未 bump view revision / notify。
- R1-R5 已核验解决（R1 限制为等价 opaque adapter，未跑真实 Provider；R4/R5 静态解决缺专测）；证据链/哈希/时间顺序一致，但覆盖不足。

### 对第三轮 FAIL 的修复（v4）

- `engine.rs` 新增 `is_directory_scoped_failure`；Cancelled 直接传播，`Permanent && !directory_scoped`（Io/storage、Unsupported、Provider 等）直接传播，不 spill、不写 failed、不清暂存；仅 Retryable/AuthPaused 与真正 directory-scoped 永久错误进入 sink 记录器；`record_directory_failure` 加同款防御 guard。
- `persistence::preview_descendant_like_prefix` 转义 `\`、`%`、`_`；commit fresh-attempt、materialize_preview_listing、永久失败清理统一使用 `LIKE ? ESCAPE '\\'`。
- 永久失败清理删除 preview 时同事务 bump view_revision，commit 后 notify_cover_revision。
- 新增 `cancel_and_storage_errors_keep_partial_progress_for_resume` 与 `failed_directory_cleanup_escapes_like_and_bumps_view_revision` 单测，加严 provider matrix（RangeUnavailable 不得写 failed 目录）。
- v4 证据：Rust 全量 826 passed/0 failed/7 ignored/12 filtered（lib 653 passed/6 ignored；p1_contract 22/1 ignored；scan_contract 19）、假夸克 500 本/50 页两轮含 429 38.65s、Flutter analyze 无问题、Flutter 676 passed/1 skipped、DLL sha256 `ae19799cb891ae9c9cdf8704a8bb9327e6ebb71b6b70570159762b94df23fbd2`（日志 /tmp/rch-itest-v4.log、/tmp/rch-e2e-v4.log、/tmp/rch-analyze-v4.log、/tmp/rch-flutter-v4.log）。

## 第四轮独立只读复审（fresh-context，p2-rereview-4）：FAIL（R6 worker 残留 Critical、R7 大小写、Minor）

- **R6 Critical（残留）**：engine/sink 边界已不再写 failed，但 worker `forced_partial` 仍仅排除 Io，把 Provider/Unsupported/RangeUnavailable/Cancelled 当作目录永久失败送入 finalize，产生假 PARTIAL（或已有 progress 时误记 scanStorage）；新测试只到 engine 未经过 worker/finalize。
- **R7 Important**：元字符已转义，但 SQLite LIKE 默认 ASCII 大小写不敏感，`/Books/%` 仍误删 `/books/...` 兄弟预览；三处清理均依赖 LIKE。
- **Minor/证据**：R7 测试只覆盖 `_` 与 fresh/record，未覆盖 `%`、大小写、materialize 与 notify 计数；E2E `saw_waiting` 未断言。
- Chain：R1-R5 未回归；R8 静态正确；证据哈希/时间与 v4 日志一致；仍需修复 R6 残留/R7 后重跑并复审。

### 对第四轮 FAIL 的修复（v5）

- worker 新增 `worker_failure_decision`，仅真正 directory-scoped 错误（DirectoryForbidden/Forbidden/NotFound/MalformedResponse/HttpStatus）进入 partial；Provider/Unsupported/RangeUnavailable/Io/Cancelled/限流/瞬态/401 均 interrupted/degraded 并保留进度。新增两条单测：决策枚举全覆盖；Provider/Unsupported/RangeUnavailable × 有/无 progress → 不写 failed、progress/pages/preview 保留、finalize 被拒、旋转 epoch 后前沿仍恢复原目录与 cursor。
- 三处预览后代清理改为精确前缀 `substr(logical_path,1,length(?prefix))=?prefix AND logical_path<>?self`（去掉 LIKE）；测试覆盖 `_`、`%`、大小写兄弟、materialize 路径，并断言 notify 1 次 + revision 增长。
- v5 证据：Rust 全量 828 passed/0 failed/7 ignored/12 filtered（lib 655 passed/6 ignored；p1_contract 22/1 ignored；scan_contract 19）；假夸克 500 本/50 页两轮含 429 39.21s；Flutter analyze 无问题、Flutter 676 passed/1 skipped；DLL sha256 `42c999bb9cd22af21ad04dd6176fc083cdaa629f529c45e4359830d4f2aef836`；日志 /tmp/rch-itest-v5.log、/tmp/rch-e2e-v5.log、/tmp/rch-analyze-v5.log、/tmp/rch-flutter-v5.log。

## 第五轮独立只读复审（fresh-context，p2-rereview-5）：FAIL（仅 Important 证据缺口，无 Critical 代码缺陷）

- 结论：Status FAIL / Spec Compliance PASS（行为/设计要求层面）/ Chain Integrity UNVERIFIED / Test Evidence INCOMPLETE；不可合入/发布。R7 精确前缀（BINARY 区分大小写、不解释元字符）与 R8 通知/修订号经 SQL 语义与测试核验成立；R1-R5 未回归；v5 两处热点修复静态成立。
- **Important R6 验证缺口**：`worker_non_directory_errors_keep_progress_or_empty_root_and_resume_without_partial` 仅调用纯函数 `worker_failure_decision` 后手工调用 `record_interrupted_fenced`/finalize，未执行 worker 闭包真实终态路径；未断言 preview 保留；内存 degraded/DB status/DTO/source_state/不进入 finalize 未被实际测试保护。
- **Minor**：E2E `saw_waiting` 未断言应如实 NOT_RUN（文档不得称“全部发现已修复”）；verify.md Dart 哈希行不准确（只写了 runner 哈希）；`escape_like_pattern` 无调用残留。

### 对第五轮 FAIL 的修复（v6）

- 抽出 worker 实际调用的 `finalize_worker_outcome`；回归测试改为真实调用该函数，覆盖 Provider/Unsupported/RangeUnavailable × 有/无 progress，断言内存 degraded/error_code、jobs 保留、DTO degraded/source_state 空/failed_directories=0/discovery_complete=false、DB interrupted/PAUSED、无 failed 行、pages/progress/preview 精确保留、stage=0 未 finalize、finalize 显式被拒、旋转 epoch 后恢复根与 cursor。
- 删除未使用 `escape_like_pattern`；verify.md 分列三份 Dart 哈希与 runner 哈希；CURRENT_STATE 明确 E2E saw_waiting/worker 退出由 recover_due 恢复仍 NOT_RUN。
- v6 证据：Rust 全量 828 passed/0 failed/7 ignored/12 filtered（lib 655 passed/6 ignored；p1_contract 22/1 ignored；scan_contract 19）；假夸克 500/50 页 429 40.14s；Flutter analyze 无问题（15.8s）、Flutter 676 passed/1 skipped；DLL sha256 `e7c23c2f78afe1ca2ef473c31a12da464af5c10142744cc374e34e46b3535f37`；日志 /tmp/rch-itest-v6.log、/tmp/rch-e2e-v6.log、/tmp/rch-analyze-v6.log、/tmp/rch-flutter-v6.log。

## 第六轮独立只读复审（fresh-context，p2-rereview-6）：PASS（仅限隔离自动化范围）

- **结论：Status PASS / Spec Compliance PASS / Chain Integrity PASS / Test Evidence PASS（仅限已声明的隔离自动化范围）；Critical 无、Important 无、Minor 2 项文档精度（implement 顶部旧状态指针、verify 补充唯一 skip 名称与 indexed 仅第一轮断言，均已回填）。**
- R6 第五轮 Important 已 RESOLVED：worker 闭包无条件调用 `finalize_worker_outcome`（生产中唯一 worker 终态入口），共享分类复用 `is_directory_scoped_failure`；新测试实际执行该终态函数覆盖 Provider/Unsupported/RangeUnavailable × 有/无 progress，断言内存 degraded/error_code、jobs 保留、DTO degraded/source_state 空/failed_directories=0/discovery_complete=false、DB interrupted/PAUSED、无 dir_task 行、pages/progress/preview 精确 (1,1,1)/(0,0,0)、stage=0 未进入 finalize、显式 finalize 被拒、旋转 epoch 后恢复根与 cursor；复审确认该测试能抓住 v5 错误逻辑的两条变异路径（无 progress 假 PARTIAL / 有 progress 误记 scanStorage）。
- R1–R5/R7/R8 无回归；`escape_like_pattern` 无残留；DLL 与所有源码/测试/runner SHA-256 逐项匹配；v6 日志哈希/时间链一致；隔离核对通过（假源仅 127.0.0.1、空索引、`git diff --check` 0）。
- 合入/发布建议：**不阻断提交/合入，可交控制方完成文档回填与提交；不可发布。** 当前仍未提交/未推送/未发布/未验收；NOT_RUN 见 verify.md（真实设备/Provider、opaque 真实深层账号、10k/100k、真实 kill -9、429 worker 退出 recover_due 自动恢复端到端、E2E saw_waiting 强断言、12 filtered、6 lib ignored、P1/FFI 独立复审配额失败、发布构建、真实 worker 线程级故障注入）。
