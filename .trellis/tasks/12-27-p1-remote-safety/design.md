# Approved design and decisions

The following plan was confirmed for implementation. Use its recommended decisions and stop for material unsafe conflicts.

# P1 第一小阶段修复计划（待确认，未实施）

2026-12-27；工作树 HEAD `0a96cd495ac219420a90a07ce3b8c7c6a5e0229b`，存在既有大量未提交及未跟踪文件。本计划为只读核查，不是授权、实现或测试通过。先堵 legacy 整源缺席删除，再处理正常/部分终态写错吞掉；其他 provider 协议、恢复代际 bug 和 P2 大目录改造不纳入本阶段，仍阻止总门禁通过。

## 已核实调用链与判定

- Dart `app/lib/store/library_index_service.dart:583-607,610-659,678-688` 的 `refreshSourceIndex` 对 `source.isLocalFs` 走本地扫描，否则必须提供 `listRemote`，调用 `crawlRemoteSource` 后调用 `frb.dbReplaceSourceLibraryIndex`，紧接着另写 source snapshot。`models.dart:148` 的 `isLocalFs` 仅为 `type == 'local'`。
- 真正的远端调用点：`app/lib/ui/source_browser.dart:1305-1322` 的 `_rebuildIndexFull` 在会话可用时传目录回调；它确有抵达整源替换的代码路径，但本轮未验证任何具体源的 UI 是否显示该入口、未运行真实 FRB。`sync_engine.dart:442-460` 本地走 refresh，远端走 `buildIndexFromSnapshots`；`library_index_service.dart:218-243` 同样只对本地走 refresh。不能把后两条误称直接执行远程全源替换。
- 绑定链：`lib/src/rust/api/db.dart:224-227` → `rust/src/frb_generated.rs:3533-3560` → `api/db.rs:751-774` → 唯一生产 Rust 直接调用 `db/mod.rs:4227`；同一函数另有本文件内测试直接调用。公开 FRB 不代表所有客户端调用均已知。
- `db/mod.rs:4233-4256` 先 upsert 后按 `book_sources.type` 将 `webdav/sftp/baidu/115/quark/139` 排除缺席删除；其他类型进入软删及 cleanup (`:4258-4269`)。实际扫描类型清单 `api/source.rs:1169-1173` 含 `smb/ftp/s3`，所以类型清单不一致；这不是可复用的通用权威分类器（它是私有的「支持远程扫描」能力判定，不等于是否可安全删除）。缺失 source 记录或未知类型也落进缺席删除，另有输入 upsert 在类型查询之前，需明确失败的原子语义。`api/db.rs:747-750` 文档描述对远程已不准确。
- 终态：`api/remote_scan.rs:3933` 是 `finalize_enumeration` 唯一调用；`:4053-4085` 计数错误默认 0、发布和 run 状态错误丢弃，空完整 stage 可推导 VERIFIED；`:3937` 清 error，随后封面及 baseline（`:3958-3988`）。`:4024` 忽略 `finalize_partial` 的 Result，其内部 `:4112-4126` 也丢弃发布和状态写错误。`persist_terminal :1721-1747` 丢弃 mark 状态错误，但 complete 时仍触发封面 reconcile；`persist_config_status :1797-1803` 也忽略更新失败。不可仅在 finalize 加 `?` 而继续调用这些完成副作用。
- `persistence.rs:2326-2338,2476-2505` 的 publish 自开事务并 commit 后通知；`set_scan_run_state_on :967-997` 是无 epoch 条件 UPSERT；`mark_scan_status :1333-1363` 只依据 generation/current source proof，终态吸收，未接收 worker 的 session epoch；`current_generation_is_active_with_epoch :477` 已存在。简单把现有 publish 放进另一个 transaction 会触发嵌套事务问题，不能声称原子。

## 必须先确认的设计决策（建议值）

1. **类型策略**：建议仅明确 `local` 有权通过该 legacy API 做缺席删除，所有其它类型（包括现存及未来类型）无删除/cleanup；找不到 source 或无法读取类型则返回错误且不写任何行。需确认未知类型是允许 upsert-only 还是整个调用拒绝；推荐未知/缺失均拒绝，避免错误请求制造不可追踪索引。对已知远程允许增改并保留旧缺席行，确认接受离线目录暂留失效项。
2. **已有输入墓碑**：当前 upsert 使用调用者传入的 `deleted` 字段（`api/db.rs:770-771`），本次仅关「缺席触发」是否足够？建议远程 legacy API 拒绝 `deleted=true` 的输入并在任何写入之前检查，防止调用者直接软删；需确认兼容性及调用方是否确需传显式墓碑。不得影响同步/显式删源独立语义。
3. **终态原子边界与错误表现**：建议把统计/完整性检查、发布、run 状态以及必要的 `remote_scan_state`/config 成功终态置于一个受当前 source/generation/**调用者 epoch** fenced 的 SQLite 写事务中；提交后才对内存显示 complete、发 revision/wake、执行封面 reconcile/baseline。明确失败时展示 storage/degraded，保留 stage/frontier 以便恢复；如果 DB 已不可写，不承诺 durable 失败态，启动按 interrupted 恢复，不伪造成功。需要确认是否包括 config/baseline 在同一事务，以及现有终态吸收约束如何调整；不可先标 Failed 再期望同 generation 无条件改成功。
4. **完成条件**：无失败且存在已完成 root 及无 pending/retry/blocked 等待任务才可 ENUMERATED；真实空目录必须由一次有效 root 完成证明，而非空 stage。此阶段所有远程上限建议硬性 ENUMERATED，不从零 unverified 推 VERIFIED；永久失败为 PARTIAL。确认任务表状态枚举及根路径对特殊 opaque provider 的兼容后冻结 SQL。若无法证明无待处理任务，保守不完成而非猜测。
5. **部分发布策略**：永久失败是否继续发布其他已完成目录（当前行为）？建议保留，但发布和 PARTIAL 原子成功；失败即回滚此次发布，保留 stage。不把 S3/139/SFTP 此阶段未修复视为安全结束。

## 最小实施范围（需批准后）

1. `app/rust/src/db/mod.rs`：先查书源类型并验证输入，再于一个短事务执行 upsert 与仅 local 的缺席删除；谨慎处理函数现有调用上下文，复用借用事务辅助函数而非嵌套；保留 local 原有 tombstone/cleanup。远程缺席不删、未知或缺失 fail closed。`app/rust/src/api/db.rs` 只更新契约注释，如输入错误需要映射仍保留现有签名；不必改 FRB 生成代码。
2. `app/rust/src/remote_scan/persistence.rs`：将现有 publish 拆成借用同一连接/事务的内部实现与兼容封装，确保 revision notify 在成功 commit 之后且一次；通过事务内 CAS/epoch 条件进行验权、统计、发布与结论（不得在校验之后事务外出现 fencing 窗口）。保留 cover nested wake 合同。不要对每个目录发布拆成新事务冒充整体原子。
3. `app/rust/src/api/remote_scan.rs`：正常及 partial finalizer 返回可观察 Result，调用处在失败时停止完成链、避免 baseline/cover success/reconcile；梳理 `persist_terminal` 与 `persist_config_status` 错误以及 UI 内存态更新先后，不能只记录日志或静默恢复。完成状态与失败状态要防旧 worker 覆盖新 epoch。按决策选择必要的 API 内部辅助函数，不扩大其它扫描分支行为。
4. 测试优先扩展 `app/rust/src/db/mod.rs` 内存数据库隔离单测、`app/rust/tests/remote_scan_contract.rs` / `remote_scan_p1_contract.rs`，需要覆盖私有 finalizer 可用 `api/remote_scan.rs` 的 cfg(test) 测试；视实际断言仅在必要时增加 Flutter adapter 假测试。新增测试夹具应优先采用项目现有安全隔离设施，不修改生成文件、用户数据或真实设备。禁止修改无关 dirty 文件。

## 回归方案（均 NOT_RUN）

在临时工作副本和本任务专属的全新 APPDATA/LOCALAPPDATA/TEMP、独立 cargo target、内存或临时库、无真实账号环境运行；先审查项目现有隔离启动脚本，确认测试库绝不定位用户缓存/设备，保留脚本、环境、源文件哈希、日志和退出码；只读本阶段不运行。

- source matrix：`local`、webdav/smb/sftp/ftp/s3/baidu/115/quark/139、未知类型、缺 source 记录；输入含现有 A/B 再仅 A、空列表、新增 A、失败中途。远程 B 仍 visible、无 tombstone、无索引关联 cleanup/封面与缓存回收、其他 source 不变；local B 保留既有软删/清理行为。跨源同 key、deleted=true 输入、缺类型、SQL 注入故障覆盖；异常时无部分 upsert。使用隔离数据断言实际触达表和文件，不只比总数。
- 终态：注入计数读失败、stage JSON 错、publish 中途写失败、run/terminal/config/baseline 写入失败、commit 失败；断言无 complete/VERIFIED/Succeeded/full-baseline、无提前封面 reconcile/wake，stage/frontier 按约定保留，重启可重试。明确内存态与 durable 态分别断言。根目录空与无 root、pending/failed/重试状态、正常和 PARTIAL 分别覆盖；真实空根应结束为 ENUMERATED 而不是 VERIFIED。
- 同 generation 不同 epoch 的旧 worker，在统计前、发布前、提交前和取消/恢复竞态不得写终态、删除 stage 或清理新 frontier；失败事务无部分结果。commit 后通知仅一次；重复 finalization 幂等或显式拒绝且不重复唤醒。
- 跑相关现有测试 `remote_scan_contract`、`remote_scan_p1_contract`、`remote_cover_nested_wake_contract`、db 定向和全量串行套件；ignored 项单独注明，不能算 PASS。随后隔离真实 Dart→Rust FFI 和离线重建链验证，必须确认 native DLL/库来源；真实设备、provider 异常及 kill/restart 后续单列，不因此阶段单元测试通过而算总门禁完成。

## 验收与回滚门槛

通过须同时有：类型全覆盖且本地行为无回归；注入故障和双 epoch 无假完成/误删；事务与 wake 合同通过；独立只读评审；原始日志和运行源码指纹；未运行项目明确 NOT_RUN。发现误删、错误成功、旧 epoch 写入成功、事务部分提交、环境指向用户数据，即停止测试/发布并保留证据，不做破坏性清理。

回滚只针对本阶段经过隔离核对的代码变更，禁止对已有 dirty 工作树使用 reset/clean；先保存补丁并人工隔离反向变更，不能恢复不安全旧行为后仍放开合入。若实施涉及 schema/写入真实库，代码回滚不等于数据回滚：需事先验证一致备份与用户写入合并；否则冻结并升级处理，不覆盖用户库。当前无代码更改、无迁移和无测试。
