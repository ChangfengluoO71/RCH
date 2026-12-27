# 115 订阅（EH 订阅 → 115 云下载）长任务排障与常驻选项

## 改动
- 115 保存目录从高级选项移到「常驻选项」，和 EH 种子保存目录/下载方式并列；高级选项只保留筛选规则、115 清理策略、手动批次与 Cookie 书源选择。
  - `_EhResidentOptionsCard` 新增 `115 保存目录`（展示路径 + ID + 选择目录按钮）；拾取逻辑委托给 `_CookieBtPreflightBlockState.chooseTargetFolderFromResident()`，不展开高级也能用；偏好变更通过 `onSelectionPreferencesChanged` 回写。
  - 高级区移除原目标目录行；`batchConfigurationIssue` 文案同步改为常驻选项。
- 修复 115 批次结束后的崩溃：设置页 `compact-settings` 共享 PageStorage 桶里，滚动偏移(double) 被新挂载的「批次结果」ExpansionTile 当 bool? 读取（`type 'double' is not a subtype of type 'bool?'`），长任务完成时必现红屏。
  - EH 面板 3 个 ExpansionTile 增加独立 `PageStorageKey`（高级选项、115 写入与安全说明、批次结果）；`eh_pending_delete_section` 内部 ListView 同样增加独立 key；`_BtPreflightFact` 从 SelectableText 改为 Text 避免内层 Scrollable 读到 bool。
  - 新增回归：滚动设置容器后展开高级/跑批次展示报告单元格不抛异常。
- 115 任务列表解析健壮化：
  - 真实账号任务列表 2467 项（25 页），原 page_size=30 / 10 页上限（300 项）导致查询与监视固定报“超过安全查询上限”；改为 page_size=100、预算 50 页（5000 项），并在超限文案给出真实总数与页数。
  - `state` 兼容 true/1/"true"/"1" 等语义；`count`/`page_count` 兼容字符串；空列表允许 `tasks:null/缺失`；`page_count` 缺失时由 count 与页大小推导。
  - 新增 `json_boolish`/`json_u64ish`/`json_shape` 单元测试。
- 修复「查询 BT 任务」对 `not_found` 的误报：仅 `state == found` 才要求 targetFolderId 匹配，`not_found` 正常显示“任务列表未找到”。
- EH 长扫描（30+ 页）可靠性：
  - EH HTTP 请求对瞬时超时/连接失败/502/503/504/429 自动按请求间隔重试 2 次（403 挑战不重试）。
  - 搜索中间页失败且有候选时保留已发现候选继续；元数据批失败、下载数查询失败、种子下载失败均跳过该项/批并继续，结果摘要列出失败计数与原因，不再一处瞬时失败整轮作废。
  - 新增 `Client::retryable_error` 分类测试。

## 验证
- MuMu 实测（115 真实账号 102779144，目标目录 /艺术/漫画/源：E站）：
  - 常驻选项直接显示并可选 115 保存目录；高级选项不再重复。
  - 修复前：批次结束后红屏 PageStorage 崩溃；任务列表报“超过 300 项安全查询上限”；查询未找到时报“任务状态与当前 Torrent 或目标目录不一致”。
  - 修复后：批次报告正常展示；任务列表读完全部 2467 项（25 页）返回“任务列表未找到”，无异常。
  - EH 直连/系统网络在本机 MuMu 无法访问 e-hentai.org（DNS/SNI 阻断），多次试运行记录到 `EH 请求连接失败（DNS、代理、TCP 或 TLS）`；已用 hosts 注入 IP 仍 TLS 不通，因此长扫描真实网络链路未能在本环境端到端跑通，相关重试/跳过逻辑由单测与代码审计覆盖。
- 回归：Rust 618 通过 / 6 忽略；Flutter 664 通过 / 1 跳过；flutter analyze 无异常；Android/Windows debug 构建成功。
- 清理：删除测试用 synthetic torrent/manifest、测试 ledger 行和 monitor DB 行；恢复模拟器 hosts 与目录状态。

## 代理可用后的 35 页长任务实测（2026-12-23 19:12–20:02）
- 环境：MuMu 已连代理（e-hentai.org 解析到代理 fake-ip，可正常访问）；扫描页数 35。
- 第一轮：35 页搜索 + 875 项元数据完成；筛选第 58 项保存首个 Torrent 后报 `manifest write failed: Invalid argument (os error 22)`。
  - 根因：`atomic_write_manifest` 已完成同目录 rename/回读校验，但 `sync_manifest_parent` 对 Android 共享存储（FUSE）目录 fd 调 `sync_all()` 返回 EINVAL；却把已成功的提交当失败返回。
  - 修复：`sync_manifest_parent` 仅忽略 EINVAL(22)/EOPNOTSUPP(95)，其它目录同步错误仍返回；新增 `directory_sync_error_is_ignorable_only_for_einval_and_eopnotsupp`。
- 第二轮（修复后）：35 页 → 875 项元数据 → 51 个新增 + 1 个已存（共 52）全部落盘；筛选摘要：评分不足 594、标记排除 202、3 天内跳过 3、下载数不达标 19、映射未确认 17、本轮新增 51。
  - 52 项 115 批量提交：48 项 `duplicate_found`（115 拒绝码 10008，只读任务列表确认所选目录已有同哈希），4 项 `duplicate_lookup_unknown`。
  - 4 项根因：115 任务列表存在同 Infohash，但缺少目标目录字段或位于其它目录；监视器标记 `destination_unverified` 保留本地种子。
  - 修复展示：`read_task_status` 的未知状态文案带上目标目录 ID/“缺少目标目录信息”；批次结果直接展示该说明；只有真正失败/安全门禁暂停才写 `最近错误`，待核对不再显示为红色错误。
  - 顺手验证：此前任务列表上限修复生效，完整 2467+ 项（25 页）只读查询可正常完成；监视周期 48 found / 4 unknown，下一次核对 5 分钟后。
- 第三轮（重建后重复运行）：35 页扫描本轮新增 0；52 项全部只读核对，48 found / 4 unknown；无红屏、无红色“最近错误”、manifest 无报错；批次与监视保持幂等不重发。
- 结论：当前 52 个种子均已在用户 115 账号任务列表/其它目录存在，因此本轮 52 项全部被 115 去重拒绝，没有产生新的云端下载任务；真实“新哈希受理（ACCEPTED）”分支未在本轮产生，仅由单测覆盖。
- 最终回归：Rust 619 passed / 6 ignored（新增目录同步分类测试）；Flutter 664 passed / 1 skipped；analyze 无问题；Android/Windows debug 构建成功。扫描页数已恢复为 10，模拟器上保留用户真实订阅产物（52 个种子 + manifest + 账本/监视记录）。

## 50 页长任务 + 归档/快照优化（2026-12-23 20:27–20:45）
- 批量任务查询改为单次任务列表快照：`cloud115SnapshotBackedTaskQuery` 首次需要查重时读取一次完整任务列表，本地构造 found / elsewhere / not_found；UI 与 Daily workflow 都注入该查询，单测覆盖一次快照服务 28 项。
- 新终态 `duplicate_elsewhere`：同哈希任务在其它目录或缺目标目录信息时归档为已存在（保留本地种子），不再重复核对、不再计入待核对、监视器不再轮询。
- 归档终态集合 `submitted / duplicate_found / duplicate_elsewhere / local_torrent_removed / rejected`：批次候选与每日工作流不再处理；单测验证第二轮不读取任务快照。UI 分开“全部有效种子（预检/待清理）”和“待提交候选（去归档）”，修复归档过滤误把 76 个种子显示成未通过校验的问题。
- 监视器：`_monitorableStates` 与 Rust `monitorable_ledger_state` 移除 duplicate_found/local_torrent_removed；监控摘要/认领 SQL 只统计当前可监视状态；reconcile 会删除已归档条目的旧监视行（新增 Rust 测试 `cloud115_monitor_reconcile_prunes_rows_that_became_terminal`）。
- MuMu 50 页实测：50/50 页、1250 项元数据（评分不足 850、标记排除 277、3 天内跳过 3、下载数不达标 22、映射未确认 34），新增 24 个种子；批次候选 28（24 新 + 4 历史待核对，48 个旧归档已排除）。批处理约 75 秒完成：14 duplicate_found、13 duplicate_elsewhere、1 submitted（`677c9f3d…` 被 115 受理），0 待核对/0 失败；监视显示关联 1 项、任务列表发现 1 项、待确认 0 项。
- 重复运行验证：页数设为 1 再跑完整工作流，本轮新增 0，115 阶段 0 项直接完成（“没有可提交的已校验 Torrent”），不会重新提交已归档种子。
- 最终回归：Rust 620 passed / 6 ignored；Flutter 665 passed / 1 skipped；analyze 无问题；Windows debug 构建成功。扫描页数已恢复为 10；MuMu 保留 76 个真实种子、manifest、账本和 1 条 115 受理任务。

## 自动清理与 E 站流程优化评估（2026-12-23 21:00）
- 自动清理：
  - 账本新增持久化设置 `autoCleanupArchived`（默认关闭），UI 高级区新增开关「自动清理已归档种子」。
  - 清理范围按用户澄清：已被 115 处理过的归档种子 `submitted` / `duplicate_found` / `duplicate_elsewhere`；保留 `unknown_remote_state` / `duplicate_lookup_unknown` / 失败 / `rejected` 项和 manifest 历史记录，后续扫描不会重复下载。
  - 触发点：批次完成后、无候选的完整工作流结束时、每日自动云阶段结束/无候选时；手动打开开关时立即清理一次。
  - 设备验证：MuMu 开关打开后提示“已自动清理 76 个已归档种子”，目录只剩 manifest.json（清理前 76 个 .torrent）；开关在账本中持久化为 true；单测覆盖仅删除 3 个已处理状态、保留未确认/拒绝文件。
- E 站流程优化（仅实现第一项，未做前后对比；其余仅评估）：
  - 已实现低风险：`torrents_all_known` — 画廊内全部 Torrent Infohash 已在本地 manifest 时，跳过 `gallerytorrents.php` 下载数探测和种子下载；单测 `torrents_all_known_skips_only_when_every_valid_hash_is_known`。
- 回归：Rust 621 passed / 6 ignored；Flutter 666 passed / 1 skipped；analyze 无问题；Android debug 构建并安装验证。

## 增量扫描 + 全量默认 50（2026-12-23 21:30–21:45）
- 规则新增 `scan_policy_version`（默认 1）、`incremental_scan`（默认 true）、`full_scan_interval_days`（默认 7）；`pages` 默认从 10 改为 50（界面改为「全量页数」，仍可修改 1–500）。
- 前端迁移：旧规则缺少 `scan_policy_version` 时，若 `pages==10`（旧默认）升级为 50，其它显式值保留；写入版本字段。页面提示「增量扫描连续 2 页无新画廊时提前结束；每 7 天做一次全量（全量页数可修改）」。
- Rust 扫描状态 `eh_scan_state.json`（与规则同目录，应用支持目录）：保存 filter signature、已见 gid 集合、上次全量时间。签名包含搜索语法、host、out_dir、评分、标记、分档、pages、增量开关、全量间隔；任一变化自动触发全量并重建状态。
- 增量逻辑：从第 1 页顺序搜索；连续 2 页全部 gid 已在已知集合时提前结束；本轮已扫描页的 gid 与本轮新增种子照常进入元数据/筛选；gdata 全已知画廊跳过 gallerytorrents 探测（方案 1）。全量只在搜索完整结束时更新 `last_full_scan_at`；中断/失败不推进全量时间。
- 设备实测（MuMu，50 页全量 + 增量各一轮）：
  - 迁移生效：rules 自动补 `scan_policy_version=1 / pages=50 / incremental_scan=true / full_scan_interval_days=7`，UI 显示全量页数 50。
  - 首次全量（当日状态无记录）：搜索 50/50、处理 1250/1250，约 7 分钟；本轮新增 0；摘要显示「本轮全量扫描 50/50 页」，状态文件写入 1250 gids + last_full。
  - 第二次增量：搜索 2/50 页、处理 50/50 项，25 秒内完成；摘要「本轮增量扫描 2/50 页…」，零新种子，无批次。
- 回归：Rust 624 passed / 6 ignored；Flutter 667 passed / 1 skipped；analyze 无问题；Android/Windows debug 构建成功。

## 增量扫描代码审查 + 页龄实测 + 多轮试运行（2026-12-23 21:45–22:00）
- 代码审查：检查增量状态签名/已知 gid 合并/提前停止/失败不推进全量时间/自动清理触发点/快照单次查询。收紧自动清理 source 匹配（有选中书源时要求 ledger record 的 source 也一致，避免跨源误删）；其余逻辑未发现阻塞问题。
- 页龄实测（当前搜索 `language:chinese$ uncensored`，每页 25 条，2026-12-23）：
  - 第 1 页：2026-12-23 09:52 → 2026-12-21 17:13
  - 第 30 页末条：2026-10-19 16:42（约 65 天前；第 30 页顶 10-22）
  - 第 50 页末条：2026-09-08 10:33（约 106 天前；第 50 页顶 09-09）
  - 第 35 页末条约 10-07（约 77 天前）；每页约 2.2–2.5 天。
  - 50 页测试比 35 页多保存的 24 个种子即来自 36–50 页（约 65–106 天前），说明 50 页覆盖有实际收益；全量间隔按 7 天（兼顾 7/14/30 天下载阶梯复核与每周约 7 分钟成本）保留。
- 试运行：
  - 恢复备份状态后重启应用再跑增量：2/50 页、50/50 项、26 秒内完成，稳定。
  - 规则全量页数改为 3（签名变化）：自动触发全量 3/3 页、75 项并更新状态；恢复 50 页与 50 页状态后保持 1250 gids / last_full，自动清理仍开启，目录只剩 manifest.json。
  - 回归：Rust 624 passed / 6 ignored；Flutter 667 passed / 1 skipped；analyze 无问题；Android/Windows debug 构建成功。

## 自动清理默认值（2026-12-23 22:10）
- 账本缺少 `autoCleanupArchived` 设置时默认改为 true；显式设为 false 的旧/新账本仍保持关闭。
- 新增单测 `auto cleanup defaults on and explicit off persists`；Flutter 668 passed / 1 skipped，analyze 无问题；Android/Windows debug 构建并安装成功。
