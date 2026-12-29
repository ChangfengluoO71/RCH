# RCH 项目接管指令（2026-12-29 更新）

> 交给任何要接手 RCH 的 Agent 或人。先读本文件，再读 `AGENTS.md`、`.trellis/workflow.md` 与
> `docs/project/CURRENT_STATE.md`。本文件只描述**现在**的仓库状态与下一阶段的边界，历史过程见
> `.trellis/tasks/` 下各任务目录。
>
> **2026-12-29 更新**：v0.7.7 已发布（tag `v0.7.7`，GitHub Release 工作流产出正式签名的 Windows 安装包与 Android 分 ABI APK）。
> 下面 2026-12-27 版中“未推送/未发布/冻结”等状态已被 v0.7.7 发布取代，仅保留为历史背景。

## 1. 项目与仓库（2026-12-29 更新）

- 唯一活跃工作树：`D:/Projects/RCH-v071`（Flutter + Rust；Windows / Android 桌面与移动端漫画阅读器 RCH）。
- git：本地仓库的 `cc6d8d1` 是 2026-12-27 从 GitHub master `0a96cd4` 的源码压缩包重建的快照（v0.7.6 全部内容 + 12-27 的 P1/P2 改动），原始提交历史当时未恢复；v0.7.7 发布时已把本地快照历史与远端 master（含 `0a96cd4` 及之前全部历史）合并接回，**没有 force-push**，原先的本地提交 `cc6d8d1` / `17b22e6` / `7a42406` / `2a53464` 以及 v0.7.7 发布提交均保留在 `master` 上。
- `origin` = https://github.com/ChangfengluoO71/RCH.git。`master` 已推送 v0.7.7 发布提交；annotated tag `v0.7.7` 已推送，发布页：https://github.com/ChangfengluoO71/RCH/releases/tag/v0.7.7 。
- 备份目录（确认可删后删除）：`D:/Projects/RCH-v071-worktree-save`（删除前工作树原样 + 独立 git）、
  `D:/Projects/RCH-v071-backup-20261227`（src/lib/docs/.trellis 纯拷贝）。
- 其它：`D:/rch-p1-work`（6 MB，旧隔离 stage）、`/d/Cache/rust-target` 已删（首次跑 Rust 需冷编，约 6 分钟）。

## 2. 治理与文档

- 任务记录在 `.trellis/tasks/<MM-DD-name>/`：每个任务一份 `prd.md` / `design.md` / `implement.md` /
  `review.md` / `task.json`。**开工前**先确认对应任务目录存在或按流程创建新任务（需用户同意）。
- 活文档：`docs/README.md`（入口）、`docs/project/CURRENT_STATE.md`（唯一状态入口）、
  `docs/project/CHANGELOG.md`、`docs/project/catalog-production-invariants.md`、`docs/user-guide.md`、
  `docs/architecture.md`、`docs/development/setup.md`。当前版本的发布说明放 `docs/releases/`（Release 工作流读取 `docs/releases/release_notes_${tag}.md`）。
- 归档（只读，不再更新）：`docs/archive/{project,releases,superpowers,research,reports}`。
- 发布信息以 GitHub Release 为准；功能/验收分层以 CURRENT_STATE 为准。

## 3. 当前版本与已落地能力（简）

- 当前发布 **v0.7.7**（`app/pubspec.yaml` 为 `0.7.7+100707`，tag `v0.7.7`，Android versionCode `100707`）。
  v0.7.7 包含：远程大书源扫描 P1 安全修复 + P2 逐页暂存收敛（独立进度/页表、末页整目录收口与指纹、断点续扫/暂停/取消 fencing、迁移与完成证明口径保持 ENUMERATED/PARTIAL）；opaque 云端源影子索引清理与跨书源搜索修复；跨书源搜索 UI 改版（真实总数/历史最多 12 条/手机直达与 token/宽屏双列卡片与空输入历史浮层）；Windows 桌面退出行为与系统托盘；继承 v0.7.6 的添加书源即自动扫描、浅层优先 BFS、首次扫描渐进索引、预览与续扫。
- v0.7.7 验证口径：`flutter analyze --no-pub` 无问题；Flutter 全量 **689 passed / 1 skipped**；Rust `RUSTFLAGS=-D warnings cargo check --locked --all-targets` 通过；Rust 全量串行 lib **658 passed / 6 ignored** 且全部集成测试通过；Windows/Android debug 构建完成，MuMu 实测夸克在线重连/全量扫描/封面/随机/流式阅读/重启持久化、115/夸克影子行清理（1594→1049 行，非规范 0）与跨书源搜索去重；Windows 宽屏历史浮层实拍 OCR 与点击外部收起。
- NOT_RUN（截至发布）：收敛后 P2 的 10,000/100,000 条规模压测、真实 Provider 与真实进程强杀恢复端到端、Windows 托盘菜单人工点击/实拍、正式签名安装包/Release APK 的安装验收。发布说明见 [release_notes_v0.7.7.md](../releases/release_notes_v0.7.7.md)，完整状态见 [CURRENT_STATE.md](CURRENT_STATE.md)。

## 4. 已并入 v0.7.7 的改造（原 12-27 / 12-28 任务，保留为证据）

- **远程大书源（P1 安全 + P2 逐页暂存收敛）**：任务目录 `.trellis/tasks/12-27-p1-remote-safety/`。已实施并纳入 v0.7.7；第六轮 fresh-context 独立只读复审 PASS 仅限隔离自动化范围（无 Critical/Important），真实 Provider/真机、10 万条规模、真实恢复链路等 NOT_RUN。后续工作仍不得放宽旧 worker fencing、预览/终态口径，也不得改测试断言换取通过。
- **Windows 桌面退出行为/托盘 + MuMu 全链路**：任务目录 `.trellis/tasks/12-28-desktop-tray-mumu-qa/`。退出行为设置、首次退出弹窗、系统托盘与真实退出流程已并入；MuMu 夸克在线全链路、115/夸克影子行修复与跨书源搜索修复、搜索 UI 改版及宽屏历史浮层已并入并记录在该目录（`search-ui-redesign/`）。Windows 托盘菜单人工点击/实拍 NOT_RUN。

## 5. 接手后第一件事（按顺序）

1. `git fetch origin` 后确认 `git status` 干净、`git log --oneline --decorate -10` 可见 `release: v0.7.7 …` 提交与 `tag: v0.7.7`，且本地 `master` 与 `origin/master` 一致；发布结果看 GitHub Actions Release 工作流与 Release 页资产。
2. 读 `CURRENT_STATE.md` 顶部 v0.7.7 小节及“v0.7.7 版本基线”，再按任务读 `.trellis/tasks/12-27-p1-remote-safety/` 与 `.trellis/tasks/12-28-desktop-tray-mumu-qa/` 的设计、实施、验证与复审记录。
3. 先列清 NOT_RUN 与限制，再决定下一步；未验证的大改继续建任务目录、保留隔离证据并在合入前独立只读复审。发布新版本按 `docs/development/setup.md`「发布」章节：升 `app/pubspec.yaml` → 提交并等 `master` CI 全绿 → 写 `docs/releases/release_notes_vX.Y.Z.md` → annotated tag → push tag → 核对 Release 资产。
4. 历史提交追溯可直接用远端 GitHub 或已合并接回历史的本地 `master`。

## 6. 红线

- 不碰用户真实数据：`C:/Users/cfl/AppData/Roaming/RCH/database.db`、MuMu 内 RCH 数据、真实书源凭据。
  测试只用隔离 APPDATA/LOCALAPPDATA/TEMP/CARGO_TARGET_DIR 与假源（`RCH_QUARK_API_BASE` 指本地假服务器）。
- 不 `git reset --hard`/`git clean` 别人未提交的工作；不删未见过的目录（2026-12-27 误删 `RCH-source` 的教训：
  `RCH-v071` 曾是挂在 `RCH-source/.git/worktrees/RCH-v071` 的 worktree，删父目录会连仓库一起删）。
- 发布走版本边界：README/CHANGELOG/CURRENT_STATE/release notes 同步更新；大改动先独立只读复审。
- 报告用中文，先说整体状态，再说改了什么、为什么；限制与未验证项如实标 NOT_RUN。
