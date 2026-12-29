# P2 逐页暂存收敛设计（2026-12-28，待独立只读复审）

状态：设计稿，尚未合入/验收。对应任务 `12-27-p1-remote-safety`；P1 安全边界不放宽。
本文件基于对 HEAD（2a53464，含 cc6d8d1 的 P1/P2 改动）的静态复核与独立只读子代理审查（p2-core-review，10 条发现），不修改已发布版本、不触碰用户真实数据库/设备。

## 1. 结论与范围

P2 原型“每页 fenced 事务折进暂存并推进游标、末页收口、预览逐页追加、旧 sink 保持整目录”未成立，合并与发布继续冻结。本轮收敛只做 P2 及其与 P1 边界的修复，不扩展到封面预算/失效条目状态机、不发布、不推送。

已确认的阻断项（按复审严重度归并）：

1. **多 pass 丢失**：`engine.rs` 的 `significant` 是单次 `list_pages` 局部变量；页预算截断后只重排 cursor 任务，前面页发现的子目录/压缩包封面任务全部丢失；末页仍以完整目录收口。
2. **目录分类与指纹按末页/单 pass 覆盖**：`stage_incremental_page_fenced` 用当前页 `classify_directory`/`fingerprint` 覆盖；多页目录最后一页为空或普通文件时目录 `asset_kind` 变回 `PlainDir`；`upsert_listing_on` 的 `unchanged` 快路径因此误判，漏写前页新增条目。
3. **迁移破坏半成品**：`persistence::migrate` 每次启动无条件执行 `UPDATE remote_scan_listing_stage SET directory_complete=1 WHERE directory_complete=0`，重启把半截目录标为完整；旧 build 又忽略新列，可直接发布半截行。无 schema 版本门控。
4. **游标未持久化、断点续扫丢前沿**：cursor 只在内存队列；`spill_directory` 未在分页提交时调用；重启时只从 stage 的子目录重建且把 `directory_complete=0` 的目录本身排除；`pending_count>0` 时完全跳过重建；pass 重建 engine 后 `active_scan=None` 无法认领 durable pending（可能忙等）；new_logical_scan 复制 pending 时丢掉 cursor/resumed_pages 且与重建任务重复。
5. **取消/回滚边界缺失**：`stage_listing_page` 拆成 stage、preview、finalize 三个独立事务；`remote_scan_cancel`/`pause` 只改状态，不清理 stage/preview/progress/pending/cover_stage/cover_job；`discard_staged_generation` 全仓无调用者；P2 运行中就把目录写入正式 `library_index`，取消后留下半代际发布。
6. **`completion_verified` 只写不读**：`remote_listing_state.completion_verified` 从未写入；非权威分页 provider 仍被当作完整 `ENUMERATED`。按 P1 已批准决策，本阶段所有远程上限**硬性 ENUMERATED**，不从零证明推 `VERIFIED`；但要持久化证明位，供后续阶段和审计使用，并让测试明确该口径。
7. **catalog 预览状态**：`directory_view_on` 忽略 `directory_complete` 且 staged 期间恒报 `listing_complete=false`；新 generation 不复制/重建 preview 时可能返回空目录。
8. **旧整目录路径**：`stage_directory` 中 `already_partial` 硬编码 true，完整重列无法 replace；preview 追加不清理重列旧项；stage/preview/first-index 多事务。
9. **唤醒时机**：页级/目录级只 bump revision，不通知订阅者；终态才发 wake。每页提交后需在 commit 成功后通知一次。
10. **测试缺口**：仅手工单页 staging、平铺假源计数；缺重启/迁移/游标/多 pass 子目录/取消回滚/跨页 kind 与指纹用例。

## 2. 设计决策

### D1 Schema：把“未完成页”移出旧版本可读表

`remote_scan_listing_stage` 对旧 build 的契约是“每行 = 一个完整目录的暂存”。为同时获得可回滚兼容与分页持久化：

- **保留旧表语义**：`remote_scan_listing_stage` 只写完整目录行（`directory_complete=1`）；旧 build 即使忽略新增列，也只会看到完整行。
- **新增两张仅新代码使用的表**：
  - `remote_scan_dir_progress(source_id, generation, logical_path, session_epoch, incremental, force_recheck, asset_kind, page_count, next_cursor, resumed_pages, updated_at, PRIMARY KEY(source_id,generation,logical_path))`：目录级进度与累计分类。
  - `remote_scan_listing_pages(source_id, generation, logical_path, page_index, page_fingerprint, entries_json, created_at, PRIMARY KEY(source_id,generation,logical_path,page_index))`：每页原始条目（不合并重写整目录），目录完成时一次性按页合并。
- 新表对旧 build 不可见；在下载旧版本时，未完成目录不会出现在旧 build 的 stage 中，旧 build 重列该目录是安全退化，不会发布半截快照。
- `remote_scan_listing_stage` 增加 `force_recheck INTEGER NOT NULL DEFAULT 0`、`descend_children INTEGER NOT NULL DEFAULT 1`；`completion_verified` 保留并在完整行写入。
- 新表/新列只通过一次性、有标记的 schema 迁移创建；不使用 `PRAGMA user_version` 以免与未知外部使用者冲突，使用新表 `remote_scan_schema_migrations(name TEXT PRIMARY KEY, applied_at INTEGER NOT NULL)`。

### D2 迁移与旧库兼容（含原型库）

`persistence::migrate` 保持幂等，但：

1. 旧库首次新增 `remote_scan_listing_stage.directory_complete` 时（仅本次 ALTER 成功的分支）把既有行置 `directory_complete=1`（旧代码只写整目录完整行）。此后永不再无条件刷新。
2. 迁移标记 `p2-page-stage-v1` 仅在首次执行：
   - 若 `directory_complete` 列在本次之前已存在（P2 原型库），其中 `directory_complete=0` 的行是不可信半成品，**删除**而不是转为完整；不尝试恢复原型游标（原型未持久化 cursor）。
   - 清空 `remote_scan_pending.cursor/resumed_pages`（原型游标语义不可靠），保留 pending 任务让前沿重建从头重列。
   - 清理 `remote_scan_listing_stage` 中缺少完整证明的旧原型行后，后续扫描由重建前沿安全重列。
3. 新库/旧库/原型库三种夹具都要断言：旧完整行保留为完整；新半成品跨 `migrate` 再启动不被改写；原型半成品被移出旧表；迁移重复执行无副作用。
4. 降级边界（写入文档与测试）：回到旧版时看到的旧表只有完整目录行，不会发布半截目录；旧版可能无法续扫新版未完成目录（需重列），这是可接受的保守退化。升级回来由一次性迁移与前沿重建继续。

### D3 每页一个 fenced 事务（暂存 + 累计分类 + 预览 + 游标）

新持久化入口 `commit_listing_page_fenced` 在**同一 IMMEDIATE 事务**内完成并校验 `(source,generation,epoch,status=Running)`：

1. 首次尝试（`overlap=false`）：删除该路径旧 progress/pages 与（同代际）旧完整 stage 行及该目录 preview 子/后裔行；写入 page_index=0。
2. 续页/续扫（`overlap=true`）：按现有 progress.page_count 追加 `page_index`；若存在 progress 则继承其累计 `asset_kind`，用合并规则（ContainerDir > ImageFolder > PlainDir）合并本页累计 kind，**不按末页覆盖**。
3. 插入本页原始条目到 `remote_scan_listing_pages`；更新 progress 的 `page_count/resumed_pages/next_cursor/session_epoch/force_recheck/incremental/asset_kind`。
4. 同事务把本页条目 upsert 进 `remote_scan_preview`（追加；fresh attempt 已在步骤 1 清理旧预览），并更新父目录预览卡 kind/fingerprint；bump view revision。
5. 末页（`directory_complete=true`）同事务：
   - 按 page_index 读出全部页，按逻辑路径首次观察去重合并为完整条目；计算**整目录** `fingerprint(&merged)` 与累计 kind（不再用末页 hash/kind）；
   - 写 `remote_scan_listing_stage` 完整行（带 completion_verified、force_recheck、descend_children = !incremental || force_recheck || changed）；
   - 删除该目录 progress 与 pages；
   - 仅当首次扫描渐进发布开关开启（无完整 baseline）时，在本事务内投影 `library_index`/`remote_listing_state`/`remote_scan_state(Running,checkpoint)`；已有 baseline 的增量/全量重扫在运行期间**不**改正式 `library_index`/`remote_listing_state`，只在终态原子发布；
   - 返回 `StagedDirectorySummary { significant_entries(全部页的 dirs/ArchiveFile/ImageFile), directory_fingerprint, asset_kind, changed }` 给引擎，用于子目录入队、压缩包/图片夹封面任务、增量下钻判断。
6. `SqliteScanSink::stage_listing_page` 不再拆多个事务；`stage_directory`（初始根目录整包）复用同一提交函数，也走单事务，修复 `already_partial` 与多事务窗口。
7. commit 成功后（事务外）仅通知一次 revision wake；不提前在事务内发通知。

页事务不依赖内存累计；`significant` 列表在末页由已提交页重建并返回，修复多 pass 丢子目录/封面，同时保持“内存只保留子目录/压缩包/图片条目”的边界。plain files 只在页表/合并时短暂存在，不进入引擎长期内存。

### D4 断点续扫与前沿重建

- 游标随每页事务写入 `remote_scan_dir_progress.next_cursor/resumed_pages`（目录内进度本身就是 durable frontier），不再依赖内存队列或原型 `pending.cursor`。
- 重启/暂停恢复（同一逻辑扫描）：旋转 epoch 后在**同一事务**重挂 pending、完整 stage、progress（及其更新徽标）、cover_stage、cover_job 的 session_epoch；随后调用统一的 `rebuild_resume_frontier_on`：
  - 已完成目录集合 = 当前代际完整 stage 行；
  - 进行中目录 = progress 行，按 `next_cursor/resumed_pages` 恢复为带 cursor 的任务；若同时有 pending 行，把 progress 游标回填 pending 后再交给 durable 队列；
  - 从**所有**完整 stage 行（含根）的条目发现子目录：不在已完成/进行中/待处理/已入队集合的子目录都入队；根目录若不在任何集合则作为新任务入队；
  - 子任务继承父目录的 `incremental/force_recheck` 语义；只在 `!incremental || force_recheck || descend_children` 时下钻；按目录深度（浅层优先）再路径排序，保持 BFS 行为。
- 新 logical scan（上一代 Failed 等）复制完整 stage 行与完整/预览行到新 generation，清掉旧代际未提交的 progress/pages/pending/cover_stage；不复制原型半成品。若没有完整 stage 行则等同全新扫描，从根开始。
- Engine 增加显式 `activate_frontier(source_id,generation)`（或等价入口），durable pending 的认领不再要求内存队列先入队；worker 每次 pass 重建 engine 后都必须重新激活 frontier 并绑定 epoch，修复 `active_scan=None` 时忙等/丢前沿。新增测试：`pages_per_pass=1` 的多页目录 + 多 pass + 重启恢复能完成并生成子目录/封面任务，且不会假完成。
- 恢复/重试不再从 stage 孤儿推断“半成品已完成”；本设计下旧表永远只有完整行。

### D5 取消/暂停/失败回滚边界

- **取消（用户显式放弃）**：`persist_stop(label=cancelled)` 在同一 IMMEDIATE fenced 事务内：
  - 标记 `remote_scan_state=Failed(cancelled)`、`remote_scan_config=cancelled`、`remote_scan_run=CANCELLED`；
  - 删除该 generation 的 progress/pages、完整 stage 行、pending、cover_stage、preview；
  - 把该 generation 处于 pending/running/retry_wait 的 `remote_cover_job` 置 cancelled 并清 lease；
  - 已提交的“首次扫描渐进发布”目录（listing_state/library_index 的已发布行及 ready 封面）视为已提交事实保留，不删书、不破坏引用；未完成目录只存在 preview/progress，全部回滚。已有 baseline 的非首次扫描运行期间不发布正式索引，取消即完全回到旧完整列表。
- **暂停（用户可继续）**：不丢弃 progress/pages/stage/preview；只写暂停终态与 run=PAUSED，epoch 不变，worker 看到 token/状态后停止；`remote_scan_resume` 走 snapshot_continue 旋转 epoch + rebind + 前沿重建，继续同一逻辑扫描。成功后按终态发布，取消后续仍可清理。
- **终态失败（非取消）**：`finalize_scan_fenced` 单事务发布已完整暂存目录（partial 也发布已完成目录）+ 写 PARTIAL/ENUMERATED 结论；失败则整个终态事务回滚，保留 stage/progress/pending 供恢复；先前已渐进发布的首次扫描目录仍为已提交事实，不声称回滚。内存态仅在 fenced 持久化失败时降级为 degraded，重启按 interrupted 恢复。
- `discard_staged_generation` 不再死代码：由取消事务调用/合并；补充取消后表残留、cover job 取消、重启后无假完成的断言。

### D6 完成证明与终态口径

- `remote_listing_state.completion_verified` 和完整 stage 行的 `completion_verified` 都真实写入；`upsert_listing_on` 在 unchanged 快路径也更新该位。
- 终态本阶段保持硬性 `ENUMERATED`（正常）/`PARTIAL`（永久目录失败）；不因所有目录 `completion_verified=1` 就升级 `VERIFIED`。测试明确：非权威分页 provider 的 listing_complete=1 但 run_state=ENUMERATED，且 `remote_listing_state.completion_verified=0`；权威 provider 证明位为 1 但终态仍 ENUMERATED（后续版本再评估 VERIFIED 门）。
- 永久目录失败仍为 PARTIAL；重试/认证暂停不写 failed 目录行（修正 `record_directory_failure` 把 AuthPaused 当 permanent、以及重试后 run 状态被覆盖为 PAUSED 的问题，保证 `WAITING_RETRY/BLOCKED` 语义可恢复）。
- `finalize_scan_fenced` pending 计数包含 progress 行与 pending/未决目录任务、foreign epoch 检查也覆盖 progress。

### D7 目录视图/预览与唤醒

- `catalog::directory_view_on`：当前运行 generation 下，若存在 `remote_scan_dir_progress` 行 → 查 preview，`listing_complete=false`；否则若存在完整 stage 行 → 查 preview，`listing_complete=true`（目录已完成，预览已完整）；否则走已发布 `library_index` 路径。新增 Running+完整 stage、Running+progress、新 generation 复制后的目录视图契约测试。
- 新 generation 复制时同步复制 `remote_scan_preview`（重写 generation/session_epoch），避免重扫刚开始出现空目录。
- 每页/每个完整目录事务 commit 成功后通知 cover/view revision 订阅者一次；终态保持原有一次 wake 语义，不重复。

## 3. 测试与验收计划

实施后新增/更新（全部隔离 APPDATA/LOCALAPPDATA/TEMP/CARGO_TARGET_DIR，假源，不跑 ignored 真实服务）：
1. 迁移矩阵：旧 schema 完整行升级保留；P2 原型半成品被清理；新半成品重启后 migrate 不改写；二次 migrate 幂等；降级可见旧表只有完整行。
2. 单页事务：注入 preview/insert/update 失败无部分行；epoch 过期/旧 worker 被拒；页面提交后 crash 再恢复从 cursor 继续且不丢子目录/封面；恢复后页不重复、不缺失；目录 kind 跨页累计（首页 archive/末页 plain），fingerprint 为整目录（仅改首页第二轮不被误判 unchanged，新增书进入 library_index）。
3. 多 pass：`with_pages_per_pass(1)`（或小页预算）含子目录+压缩包+图片目录，断言子目录任务、ArchiveFile/ImageFolder 封面任务、终态完整，修复多 pass 丢失。
4. 取消/暂停：取消清理 progress/pages/stage/pending/cover_stage/preview、取消 cover job、已渐进发布首次目录保留；暂停→resume 同一逻辑扫描继续并终态发布；取消后重启不假完成。
5. 前沿重建/worker：pending_count>0 时 pass 重建能认领 durable pending（无忙等）；progress 游标恢复；new logical scan 复制不重复任务；AuthPaused/RateLimited 不被误记永久失败并可恢复。
6. 完成证明：非权威/权威 provider 的 completion_verified 写入与 ENUMERATED 终态断言。
7. 既有全量 Rust 串行、remote_scan_contract、remote_scan_p1_contract、remote_cover_nested_wake_contract，Dart→DLL 真实 FFI 冒烟/隔离窗口，独立只读复审；规模 10k/100k 与真机项在未实际运行前保持 NOT_RUN。

## 4. 未验证与回滚

本设计尚未实施，所有验证均 NOT_RUN。回滚只针对本任务的未推送代码提交，用补丁反向人工隔离；不 reset/clean 他人工作；不触碰真实数据。若实施后发现旧表仍可被旧版本读出不完整行或存在假完成/误删，立即停测并保留证据，撤回迁移改动，维持合并冻结。
