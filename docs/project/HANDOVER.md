# RCH 项目接管指令（2026-12-27 版）

> 交给任何要接手 RCH 的 Agent 或人。先读本文件，再读 `AGENTS.md`、`.trellis/workflow.md` 与
> `docs/project/CURRENT_STATE.md`。本文件只描述**现在**的仓库状态与下一阶段的边界，历史过程见
> `.trellis/tasks/` 下各任务目录。

## 1. 项目与仓库（2026-12-27 实测）

- 唯一活跃工作树：`D:/Projects/RCH-v071`（Flutter + Rust；Windows / Android 桌面与移动端漫画阅读器 RCH）。
- git：本地仓库是 2026-12-27 从 GitHub master 0a96cd4 的源码压缩包重建的（原仓库 `.git` 被误删，提交历史未恢复）：
  - `cc6d8d1` restore: master 0a96cd4 snapshot（v0.7.6 全部内容 + 12-27 的 P1/P2 改动）
  - `17b22e6` docs: 文档整理（活文档 / docs/archive）
  - `7a42406` docs: 修正归档后 research 引用路径
  - `origin` = https://github.com/ChangfengluoO71/RCH.git。**未推送**；远端 master 仍是 0a96cd4。
- 备份目录（确认可删后删除）：`D:/Projects/RCH-v071-worktree-save`（删除前工作树原样 + 独立 git）、
  `D:/Projects/RCH-v071-backup-20261227`（src/lib/docs/.trellis 纯拷贝）。
- 其它：`D:/rch-p1-work`（6 MB，旧隔离 stage）、`/d/Cache/rust-target` 已删（首次跑 Rust 需冷编，约 6 分钟）。

## 2. 治理与文档

- 任务记录在 `.trellis/tasks/<MM-DD-name>/`：每个任务一份 `prd.md` / `design.md` / `implement.md` /
  `review.md` / `task.json`。**开工前**先确认对应任务目录存在或按流程创建新任务（需用户同意）。
- 活文档：`docs/README.md`（入口）、`docs/project/CURRENT_STATE.md`（唯一状态入口）、
  `docs/project/CHANGELOG.md`、`docs/project/catalog-production-invariants.md`、`docs/user-guide.md`、
  `docs/architecture.md`、`docs/development/setup.md`。
- 归档（只读，不再更新）：`docs/archive/{project,releases,superpowers,research,reports}`。
- 发布信息以 GitHub Release 为准；功能/验收分层以 CURRENT_STATE 为准。

## 3. 当前版本与已落地能力（简）

- 当前发布 **v0.7.6**（pubspec `0.7.6+100706`）。v0.7.1–v0.7.6 连续发布：平板 UI、139 登录、扫描/阅读速度、
  收藏、115 重登封面恢复、添加书源即自动扫描、BFS + 首次扫描渐进写索引、启动续扫 interrupted。
- 验证口径：本地 Rust lib 隔离 636 通过/6 忽略；Flutter 675 通过/1 跳过；真机 115 6541 页 ZIP 流式跳页、
  条漫 4997/4998 无转圈；其余 NOT_RUN 见 CURRENT_STATE。

## 4. 进行中的改造：远程大书源（P1 安全 + P2 逐页暂存）

任务目录：`.trellis/tasks/12-27-p1-remote-safety/`（design.md = 第一阶段修复计划，implement.md = 已实施内容）。
**状态：已实施、未推送、未发布、未验收；独立只读复审判为不通过（静态发现），合并与发布冻结。**

已实施（见 CURRENT_STATE 2026-12-27 段）：
- P1 第一阶段：legacy 整源替换只允许 local 缺席删除、远程/未知 fail closed、拒绝远程显式墓碑；
  终态（正常/部分）并入单一 fenced 写事务、不吞错；永久失败目录不回 pending 热重试。
- P1 第二批：续扫 rebind（同逻辑扫描旧 epoch 行在事务内改挂新 epoch，旧 worker 被拒）；缺失 ledger 时
  generation 不再被遮蔽；非永久错误/终态存储失败 fenced 持久化（DB 不可写时仅内存 degraded）。
- P2 原型：引擎逐页持久化（每页 fenced 事务折进暂存并推进游标），目录总条数不受 20,000 累计上限约束；
  预览逐页追加、末页收口（listing_state / library_index / 首次扫描索引）；内存只保留子目录、压缩包、
  图片条目。旧 sink（测试用 recording sink）保持原整目录路径（`commits_pages_incrementally() == false`）。

验证现状（Rust 全量串行、隔离 APPDATA/TEMP、离线）：
- 645 passed / 0 failed / 6 ignored；remote_scan_contract 19、remote_scan_p1_contract 12（1 ignored）、
  remote_cover_nested_wake_contract 5 通过。
- 假夸克源端到端（`tests/remote_scan_p1_contract.rs::e2e_fake_quark`，`#[ignore]`，需 `RCH_E2E_QUARK_BOOKS`）：
  30 条 3s；500 条/250 页 58s；2,500 条/10 页 39s；10,000 条（100/页、100 页）一轮 383s、二轮含 429 重试通过；
  **100,000 条一轮 1500s 内未完成（NOT_RUN，超时）**。
- 未做：P2 设计复审（分页暂存 schema/迁移/回滚边界、断点续扫游标语义、旧 schema 兼容）、Dart→DLL FFI 回归、
  隔离窗口复验、Android 真机、封面预算/失效条目等后续阶段。

## 5. 接手后第一件事（按顺序）

1. `git status` 应为干净、`git log --oneline` 见上面 3 个提交；读 `CURRENT_STATE.md` 与任务目录。
2. 先读独立复审结论（`.trellis/tasks/12-27-p1-remote-safety/` 与聊天记录里的 review），不要在没有复核
   的情况下放宽旧 worker fencing 或改测试断言来换取通过。
3. 决定 P2 是否按设计评审意见收敛（断点续扫、取消/回滚、旧数据迁移），再谈合入；合入前需要：全量串行、
   契约、Dart→DLL 真实调用、隔离窗口、独立只读复审、真机/规模证据（NOT_RUN 不得算 PASS）。
4. 如需历史提交追溯，远端 GitHub master 仍有 0a96cd4 及之前全部提交；本地已无历史。

## 6. 红线

- 不碰用户真实数据：`C:/Users/cfl/AppData/Roaming/RCH/database.db`、MuMu 内 RCH 数据、真实书源凭据。
  测试只用隔离 APPDATA/LOCALAPPDATA/TEMP/CARGO_TARGET_DIR 与假源（`RCH_QUARK_API_BASE` 指本地假服务器）。
- 不 `git reset --hard`/`git clean` 别人未提交的工作；不删未见过的目录（2026-12-27 误删 `RCH-source` 的教训：
  `RCH-v071` 曾是挂在 `RCH-source/.git/worktrees/RCH-v071` 的 worktree，删父目录会连仓库一起删）。
- 发布走版本边界：README/CHANGELOG/CURRENT_STATE/release notes 同步更新；大改动先独立只读复审。
- 报告用中文，先说整体状态，再说改了什么、为什么；限制与未验证项如实标 NOT_RUN。
