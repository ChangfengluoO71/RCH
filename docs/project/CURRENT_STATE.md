# RCH 当前项目状态

## 2026-12-30 v0.7.8 已发布（第一阶段收口）

状态：**v0.7.8 已创建 GitHub Release 并上传 Android Release APK**。实现、自动化测试和 Android Studio AVD 验收已完成；真实手机硬件、旧正式包升级中断和部分真实 provider 链路保持 `UNVERIFIED`，不能等同正式硬件放行。

- GitHub Release：`v0.7.8`；提交：`1b78ecb`（版本文档）及 `4e43a1c`（第一阶段实现）；Release 地址：`https://github.com/ChangfengluoO71/RCH/releases/tag/v0.7.8`。
- APK：`app-release.apk`，`versionName=0.7.8`，`versionCode=100708`。
- Android Studio AVD：SDK/AVD 在 `D:\Android`；手机 `emulator-5554` 与平板 `emulator-5556` 均安装并启动 v0.7.8。
- 自动化：退出保存、扫描恢复、Rust DB/同步回归通过；手机/平板 AVD 集成探针按当前 `task_indicator_bar + Semantics` 契约均 10/10。
- Android 验收：清缓存后用户数据/阅读进度保留；受控低空间安装启动通过；启动中断恢复通过；迁移提交点安全测试 5/5。
- OpenList：仅将用户指定的本地漫画挂载作为真实漫画验收范围；其它非漫画、过期或不可连接内容不计入覆盖承诺。

### 当前未验证（保持显式）

- 真实手机/平板硬件；
- 旧正式包升级过程中断；
- 真实 provider 双向同步的完整矩阵；
- 完整漫画目录 100% 覆盖；
- 真实硬件性能、功耗和厂商后台限制。

### 下一阶段入口

- Agent 快速索引：[AGENT_GUIDE.md](AGENT_GUIDE.md)
- 详细规划：[NEXT_PLAN_v0.7.8.md](NEXT_PLAN_v0.7.8.md)
- 长期结构方案：[next-architecture-plan.md](next-architecture-plan.md)
- 路线原始证据：[`audit071/roadmap.md`](../../audit071/roadmap.md)

---
# RCH 当前项目状态

## 2026-12-29 v0.7.7 发布（远程扫描收敛、云端去重、搜索改版与桌面退出行为）

状态：**v0.7.7 已发布**（tag `v0.7.7` 触发 GitHub Release 工作流构建 Windows 安装包与 Android 分 ABI APK；`master` 已推送并在发布前通过 CI 门禁）。本节取代下方 2026-12-28 / 2026-12-27 小节的“未提交/未推送/未发布”工作树状态；旧小节保留为历史证据，不再代表当前状态。

- 版本与发布说明：`app/pubspec.yaml` 为 `0.7.7+100707`，Android versionCode `100707`；发布说明见 [release_notes_v0.7.7.md](../releases/release_notes_v0.7.7.md)，完整变更见 [CHANGELOG.md](CHANGELOG.md)。
- 远程大书源扫描：P1 安全修复 + P2 逐页暂存收敛（独立 `remote_scan_dir_progress` / `remote_scan_listing_pages` / `remote_scan_schema_migrations`，末页单事务合并整目录条目与指纹，断点续扫/暂停/取消 fencing，迁移与完成证明口径保持 ENUMERATED/PARTIAL）；第六轮独立只读复审 PASS 仅限隔离自动化范围，10k/100k 规模、真实 Provider/强杀恢复仍 NOT_RUN。
- 云端索引去重与搜索修复：opaque 云端源不再写入原始 provider ID 影子行，启动幂等清理旧影子行（MuMu 实测清理 115 252 行 + 夸克 293 行，总行 1594→1049，非规范行 0）；跨书源搜索仅返回可阅读漫画单元，修复 JOIN 排序歧义与空标题回退。
- 跨书源搜索改版：真实总数分页接口与本地搜索历史（最多 12 条）、手机首页直达/token 化标签/封面卡片/加载错误空态重试/自动分页、宽屏居中双列卡片与空输入聚焦历史浮层；Windows 实拍 OCR 验证展开、回填/删除/清空与点击外部收起。
- Windows 桌面退出行为：设置→外观与布局新增退出到托盘/直接退出，首次关闭弹窗选择并记住；托盘左键/双击恢复、右键显示主窗口/退出 RCH（复用真实关闭流程与活动任务保护）；托盘菜单人工点击/实拍 NOT_RUN。
- 发布前验证：`flutter analyze --no-pub` 无问题；Flutter 全量 **689 passed / 1 skipped**；Rust `RUSTFLAGS=-D warnings cargo check --locked --all-targets` 通过；Rust 全量串行 lib **658 passed / 6 ignored** 且全部集成测试通过；Windows/Android debug 构建与验证完成。正式签名发布包由 tag 触发的 Release 工作流产出。
- 文档：README、用户手册、CHANGELOG、CURRENT_STATE、HANDOVER、`docs/development/setup.md` 发布流程与 `docs/releases/release_notes_v0.7.7.md` 同步更新。

## 历史：2026-12-28 P2 逐页暂存收敛（已纳入 v0.7.7 发布；第六轮独立复审 PASS 限隔离自动化）

> 历史记录：以下为 2026-12-28 候选工作树状态，其中“未提交/未推送/未发布”已被上方 v0.7.7 发布取代。

状态：**已实施、前五轮独立只读复审 FAIL 的代码级发现全部修复并在 v6 快照重跑隔离自动化验证通过；第六轮 fresh-context 独立只读复审 PASS（Status/Spec Compliance/Chain Integrity/Test Evidence PASS，仅限隔离自动化范围，无 Critical/Important）。不阻断提交/合入；仍为未提交/未推送/未发布/未验收候选，不可发布；真实设备/Provider、10 万条规模、真实恢复链路、E2E saw_waiting/recover_due 强断言等 NOT_RUN。**
改动位于 `D:/Projects/RCH-v071` 工作树（HEAD `2a53464` 之上，未提交）；设计/实施/证据/复审记录见
[`.trellis/tasks/12-27-p1-remote-safety/`](../../.trellis/tasks/12-27-p1-remote-safety/)（[p2-design.md](../../.trellis/tasks/12-27-p1-remote-safety/p2-design.md)、
[implement.md](../../.trellis/tasks/12-27-p1-remote-safety/implement.md)、[verify.md](../../.trellis/tasks/12-27-p1-remote-safety/verify.md)、
[review.md](../../.trellis/tasks/12-27-p1-remote-safety/review.md)）。下面 2026-12-27 小节保留为上一版原型状态，其中 P2 部分已被本节取代。

- P2 收敛（本轮实施）：未完成页只写新表 `remote_scan_dir_progress/remote_scan_listing_pages`，旧 `remote_scan_listing_stage` 只写完整目录行（旧 build 不会发布半截目录）；一次性迁移 marker `p2-page-stage-v1` 丢弃原型半成品并清空不可靠游标，旧完整行仅在新增列时提升/保留；`commit_listing_page_fenced` 单事务提交页、累计目录分类/游标/resumed_pages/预览，末页全页合并计算整目录指纹并返回全部页 significant 条目（修复多 pass 丢子目录/封面、末页 plain 覆盖分类、unchanged 漏书）；`commit_listing_page_fenced`/stage_directory 均单事务并 commit 后通知 revision。
- 断点续扫/取消（本轮实施+两轮复审修复）：`rebuild_resume_frontier_on` 从完整 stage + progress cursor + 未访问子目录重建前沿（读取 progress incremental、同深度按路径排序、跳过永久失败目录），worker 每 pass 重建 engine 后激活 durable frontier 并重注册 asset/directory/root 路由；`commit_listing_page_fenced` 同事务持久化子目录 opaque provider 路径，成功重列清除 waiting_retry 行；关键修复：adapter 始终接收逻辑 parent path（provider id 由 adapter path_ids 映射），避免 opaque 嵌套目录子项挂到 /fid-xxx；永久失败时同事务清除该目录 pending/pages/progress/子预览，不再阻塞 finalize；取消在 fenced 事务内复用 `discard_staged_generation_on` 清理未提交 pages/progress/stage/pending/cover_stage/preview 与 cover_job，允许暂停/中断后取消（含重启无内存 job fallback），已首次扫描渐进发布的目录保留；暂停保留进度并支持同逻辑扫描续跑；Cancelled 与 Io/storage 等非目录级错误绝不再写 failed 或清已提交暂存（仅真正 directory-scoped 永久失败清理），worker 终态仅真正 directory-scoped 错误进入 PARTIAL，其余错误保持 interrupted/degraded 与正确 error_code；三处预览后代清理改为 BINARY 精确前缀 substr（区分大小写、不解释 %/_/反斜杠），清理 preview 后 bump view revision 并通知。
- 完成证明/视图：`completion_verified` 写入 stage 与 `remote_listing_state`（含 unchanged 快路径），本阶段终态保持硬性 `ENUMERATED/PARTIAL` 不升级 `VERIFIED`；`directory_view_on` 区分进行中 progress（listing_complete=false）与完整 stage preview（true），新 generation 原子复制完整 stage+preview 并清理旧代际未提交行；library 随机/搜索预览可读 predicate 接受 progress 证明，进行中页预览可读；`migrate` 不再无条件 promote legacy 行（新列 DEFAULT 1，legacy writer 拒绝 partial）。
- 验证（2026-12-28 v6 最终快照，隔离 APPDATA/LOCALAPPDATA/TEMP/CARGO_TARGET_DIR、离线、假源）：Rust 全量串行（lib + `cargo test --tests`）828 passed / 0 failed / 7 ignored / 12 filtered（lib 655 passed/6 ignored）；`remote_scan_contract` 19、`remote_scan_p1_contract` 22 passed/1 ignored；worker 真实终态函数 `finalize_worker_outcome` 回归（Provider/Unsupported/RangeUnavailable × 有/无 progress：degraded+error_code/无 failed/pages+progress+preview 保留/未 finalize/恢复原根与 cursor）与精确前缀大小写敏感清理/notify 测试通过；假夸克端到端 500 本/50 页两轮含 429 重试 40.14s 通过；Flutter `analyze --no-pub` 无问题、`flutter test --no-pub` 676 passed/1 skipped，三份真实 DLL FFI smoke（含 remote scan 两轮 429）通过（DLL sha256 `e7c23c2f78afe1ca2ef473c31a12da464af5c10142744cc374e34e46b3535f37`）。
- NOT_RUN/限制：10,000/100,000 条规模、Android/Windows 真机与安装包、真实 Provider、真实进程强杀重启、opaque provider 真实深层账号、429 后 worker 退出由 recover_due 自动恢复端到端均 NOT_RUN；P1/FFI 独立复审子代理因配额失败未形成结论。测试断言增强（失败记录/typed/去掉 if false 死代码；完整 stage preview=true），未放宽 fencing；降级兼容仅开发原型库旧列默认 0 的限制见 implement.md；详情/证据/复审见任务目录 implement.md/verify.md/review.md。

## 2026-12-27 远程大书源改造（P1 安全修复 + P2 逐页暂存原型，未发布；P2 原型部分已被 12-28 收敛取代）

状态：**未提交、未合入、未发布**；真实设备/Provider 与 10 万条规模 NOT_RUN。独立只读复审结论为不通过（静态发现三类问题），合并冻结。
改动位于 `D:/Projects/RCH-v071` 工作树（v0.7.6 之上，未提交）；设计与交接记录在
[`.trellis/tasks/12-27-p1-remote-safety/`](../../.trellis/tasks/12-27-p1-remote-safety/)。

- P1 第一阶段（已实施）：`dbReplaceSourceLibraryIndex` 仅允许 local 做缺席删除，远程与未知类型 fail closed、
  拒绝远程显式墓碑；终态（正常/部分）并入受 source/generation/epoch 校验的单一写事务，失败不再吞错、
  不产生假成功；永久失败目录不再回 pending 反复重试。
- P1 第二批（已实施）：复审三项——续扫时把同一逻辑扫描旧 epoch 的 pending/stage/cover_stage/cover_job
  在一个事务内改挂到新 epoch（旧 epoch 调用被拒）；缺失 ledger 时 generation 不再被局部变量遮蔽；
  非永久错误与终态存储失败改为 fenced 持久化（DB 不可写时仅内存 degraded，重启按 interrupted 恢复）。
- P2 原型（已实施，待设计复审）：引擎改为逐页持久化（每页一个 fenced 事务折进暂存并推进游标），
  目录总条数不再受 20,000 累计上限约束；预览逐页追加、末页整目录收口（listing_state / library_index /
  首次扫描索引）；仅子目录、压缩包、图片条目进入内存中的“有意义的条目”列表。
- 验证：Rust 全量串行 645 passed / 0 failed / 6 ignored（隔离 APPDATA/TEMP、离线）；契约
  `remote_scan_contract` 19、`remote_scan_p1_contract` 12（1 ignored）通过；假夸克源端到端
  10,000 条（100/页、100 页）一轮 383 s 通过、二轮含 429 重试通过；100,000 条一轮在 1500 s 内未完成（NOT_RUN）。
- 未做：P2 设计复审后的 schema/迁移（断点续扫回滚边界、旧 schema 兼容）、Dart→DLL 回归、隔离窗口、
  Android 真机；封面按需/预算、失效条目状态机留待后续阶段。

> 当前状态唯一入口。最后核验：2026-12-29（Asia/Shanghai）。版本发布信息以 GitHub Release 为准；功能/验收分层以本文件为准。历史证据见 [2026-10-25 核验报告](../../audit/rch-next-step-2026-10-25/EVIDENCE_REPORT.md) 与 2026-10-30 的 OpenList 协议验证记录；v0.7.7 收口记录见 [release notes](../releases/release_notes_v0.7.7.md)；v0.7.6 收口记录见 [release notes](../archive/releases/release_notes_v0.7.6.md)；v0.7.5 收口记录见 [release notes](../archive/releases/release_notes_v0.7.5.md)；v0.7.4 收口记录见 [release notes](../archive/releases/release_notes_v0.7.4.md)、[收藏任务](../../.trellis/tasks/12-24-book-favorites/implement.md) 与 [115 重登封面恢复任务](../../.trellis/tasks/12-24-cover-relogin-recovery/implement.md)；v0.7.3 收口记录见 [release notes](../archive/releases/release_notes_v0.7.3.md)、[扫描/海报墙快路径任务](../../.trellis/tasks/12-22-scan-poster-fast-path/implement.md) 与 [EH/115 长任务与增量清理任务](../../.trellis/tasks/12-23-eh115-subscription-resilience/implement.md)。

## v0.7.7 版本基线（当前，2026-12-29）

- 当前发布版本：**v0.7.7**（`app/pubspec.yaml` 为 `0.7.7+100707`；Release 工作流 Android versionCode = `100000 + major*10000 + minor*100 + patch`，`0.7.7 → 100707`），tag `v0.7.7`，发布说明 [release_notes_v0.7.7.md](../releases/release_notes_v0.7.7.md)。
- 当前发布基线：`master` 上的 v0.7.7 发布提交；包含远程大书源扫描 P1 安全修复 + P2 逐页暂存收敛、opaque 云端源影子索引清理与跨书源搜索修复、跨书源搜索 UI 改版（含宽屏搜索历史浮层）、Windows 桌面退出行为/系统托盘；继承 v0.7.6 的添加书源即自动扫描、浅层优先 BFS、首次扫描渐进索引、预览与续扫。
- v0.7.7 已验证：`flutter analyze --no-pub` 无问题；Flutter 全量 **689 passed / 1 skipped**；Rust `RUSTFLAGS=-D warnings cargo check --locked --all-targets` 通过；Rust 全量串行测试 lib **658 passed / 6 ignored** 且全部集成测试通过；Windows debug 构建运行，Android debug APK 构建并在 MuMu 验证夸克在线全链路、115/夸克影子行清理（1594→1049 行，非规范 0）、跨书源搜索去重与重启持久化；Windows 宽屏历史浮层实拍展开与点击外部收起。正式签名 Windows 安装包与分 ABI Android APK 由 tag 触发 Release 工作流产出。
- v0.7.7 NOT_RUN：收敛后 P2 的 10,000/100,000 条规模压测、真实 Provider 与真实进程强杀恢复端到端、Windows 托盘菜单人工点击/实拍、正式签名安装包/Release APK 的安装验收。任务证据见 [12-27 远程扫描任务](../../.trellis/tasks/12-27-p1-remote-safety/) 与 [12-28 桌面/MuMu/搜索任务](../../.trellis/tasks/12-28-desktop-tray-mumu-qa/)。

## 版本与代码基线（v0.7.6 及以前，历史）

- 当前发布版本：**v0.7.6**（仓库 `app/pubspec.yaml` 为 `0.7.6+100706`；Release 工作流按 tag 计算 Android versionCode = `100000 + major*10000 + minor*100 + patch`，`0.7.6 → 100706`）。
- 当前发布基线：`master` 上的 v0.7.6 发布提交；v0.7.6 包含添加书源后立即自动扫描（复用验证会话不二次重连）、浅层优先 BFS、首次扫描渐进写入正式索引、扫描预览并入随机/计数/搜索/书源列表、启动自动续扫 interrupted 扫描，并继承 v0.7.5 的全格式流式优先级、条漫/阅读历史修复、首页路径与任务面板，及 v0.7.4 的漫画收藏、115 重登恢复、孤儿封面回收。
- 上一发布：v0.7.5（2026-12-24，全格式流式优先级、条漫/历史、首页路径、任务面板与 EH 运行时间）；v0.7.4（2026-12-24，漫画收藏、115 重登封面恢复、孤儿封面 blob 回收）；v0.7.3（2026-12-23，云端扫描/封面快路径、EH 订阅增量与 115 自动清理）。v0.7.3 已验证：Flutter 668 通过 / 1 跳过；Rust lib 隔离 624 通过 / 6 忽略；Windows/Android debug 构建成功；MuMu 115 真实账号 50 页批处理与 76 个归档种子自动清理。
- v0.7.6 已验证：Flutter 全量 675 通过 / 1 跳过；Rust lib 隔离 636 通过 / 6 忽略；`flutter analyze` 无问题；Android debug APK 构建并安装成功；自动化验证添加书源在自动扫描关闭时仍启动初始扫描、Running 预览可进随机/中断不进入、首次扫描渐进写入正式索引的 listing proof；用实际数据库快照验证 Running 预览 273 个归档候选及搜索合并查询。**未真机复测**：真实“清空数据→添加夸克→立即扫描→随机”全流程（当前 MuMu 115/夸克会话过期，未清数据/重登），标 NOT_RUN；Windows 安装包由 tag 触发 Release 工作流产出。
- v0.7.5 已验证：Flutter 全量 674 通过 / 1 跳过；Rust lib 隔离 634 通过 / 6 忽略；`flutter analyze` 无问题；Android debug APK 构建并在 MuMu 实测（115 6541 页长 ZIP 流式跳页、条漫恢复 4997/4998 无转圈、阅读历史写入、长按进详情、末页退出详情、任务条目运行/配置引导、EH 时间选择器）；Windows 安装包由 tag 触发 Release 工作流构建。
- v0.7.4 已验证：Rust lib 隔离 627 通过 / 6 忽略；Flutter 全量 671 通过 / 1 跳过；`flutter analyze` 无问题；远程封面契约 7 个目标 71 项全部通过；Windows debug 与 Android x86_64 debug APK 构建成功（Android 在 MuMu 实测）；MuMu 115 真实账号重新扫码后 7 个旧 generation blocked 全部恢复 ready（354 本可用 319/354、失败 35、blocked 0）；收藏详情/海报墙/标签管理置顶/批量加入与取消跨重启保持。Windows 安装包由 tag 触发的 Release 工作流构建。
- 仍缺：Windows DWM/DPI/多屏与浅色标题栏实拍、实体平板/折叠姿态、500/5000 大库性能采样；移动云盘仅验证个人云只读、未做大量目录/多书压力测试；PDF 页表线性读取仍待单独优化（v0.7.5 只修全格式优先级）；139/夸克真机流式优先级对比未跑（当前 MuMu 仅 115 书源）；v0.7.6 真实新添加夸克书源的自动扫描/首次索引真机流程未复测（NOT_RUN）；EH 自动工作流到点后台唤醒与未配置的自动刮削/EH 工作流真实运行未跑（NOT_RUN）；115 已受理新任务的云端下载完成与 RCH 书源识别未确认；115 Cookie Web/SSP 写入路线仍属实验性。

## 核心功能状态

| 能力 | 实现状态 | 自动化测试 | 真实设备 / Provider 验收 | 发布状态 | 证据来源 |
|---|---|---|---|---|---|
| 本地与远程漫画阅读 | 已实现：统一 Document 与 ByteSource，远程按需读取；v0.7.5 起前台优先预取、115 CDN 后台在途 1/严格前台、FTP/SMB 优先级锁与跨格式取消；条漫统一高度表与稳定页历史提交 | Rust 文档/来源/优先级取消测试及 Flutter Reader 测试通过 | 2026-10-30 本地 OpenList 五协议打开多本漫画；2026-12-24 MuMu 115 2.08GB/6541 页 ZIP 流式跳页 51→3101 与条漫 4997/4998 实测；139/夸克真机优先级 NOT_RUN | v0.7.5 | `app/rust/src/document/`、`app/rust/src/source/gate.rs`、`app/rust/src/reader.rs`、`app/lib/ui/reader_page.dart` |
| SMB / SFTP / FTP / S3 书源 | 已实现：SMB2/3 只读、SFTP 主机密钥与私钥、FTP REST/RETR、S3 SigV4 + Range | 对应 provider 测试、S3 单元测试与远端扫描契约通过 | 本地 OpenList 4.2.4：五协议均能列目录并打开多本漫画；S3 封面 240/240 | v0.7.0 候选 | `app/rust/src/source/smb.rs`、`sftp.rs`、`ftp.rs`、`s3.rs`、`app/lib/store/*_session.dart` |
| 移动云盘（139）书源 | 已实现只读个人云 `personal_new`：二维码扫码登录、登录态自动续期、选择文件夹、目录/扫描/封面/Range 流式阅读与 raw 回退 | Rust 627 通过/6 忽略；Flutter 671 通过/1 跳过；live 扫码公钥/等待态冒烟通过 | 2026-12-22 MuMu 真实账号：扫码登录→保存二维码→选「漫画」文件夹→添加源→扫描 1 本 128.6MB zip→封面→阅读首页 | v0.7.2 | `app/rust/src/source/mobile139.rs`、`app/lib/ui/mobile139_qr_scan.dart` |
| 远程阅读「自动」策略 | 已实现：缓存 → 流式 → 失败回退下载；显式「优先下载整本」保留进度 | 历史 Reader/策略测试通过 | 本轮 `cache\raw` 不增长，确认五协议流式 | v0.6.0 起；v0.7.0 覆盖 FTP/S3 | `app/lib/store/reader_source_policy.dart`、`reader_page.dart` |
| 凭据保险箱与主机指纹 | 已实现：Android Keystore AES-GCM、其他平台 secure storage；SFTP 指纹确认/固定/变更拒绝 | 保险箱与 host-key 测试通过 | Windows 实测指纹确认；Android Keystore 未真机验收 | v0.7.0 候选 | `app/lib/store/credential_vault.dart`、`app/lib/ui/sftp_host_key_dialog.dart` |
| 远程扫描、封面和远程文件夹 | 已实现主体及快路径：自动浅扫/手动深扫/12h 深扫、目录与 ready 封面快路径、封面按海报墙顺序与每源 2 并发、当前档位过滤；115 重登后旧 blocked 按 source 级恢复、过期直链重取一次、删源回收孤儿封面 blob 文件；v0.7.6 添加书源即自动扫描（复用会话）、BFS 浅层优先、首次扫描逐页写正式索引、扫描预览并入随机/计数/搜索/书源列表、启动自动续扫 | Engine、Coordinator、Provider contract、封面补偿/进度/重扫/流式/远程扫描（71 项）与 UI 回归测试通过；v0.7.6 新增 preview 随机/渐进发布/添加自动扫描测试 | 本地 OpenList 五协议各 239 本漫画；MuMu 115 353 本清缓存扫描约 5 分 21 秒 0 失败；10 本 EPUB 重置待抓约 8 秒全部 ready；2026-12-24 115 重登清除 7 个旧 blocked，354 本封面可用 319/354、blocked 0；v0.7.6 实际 DB 快照预览候选/搜索验证通过，真实清数据添加夸克流程 NOT_RUN | v0.7.6 | `app/rust/src/remote_scan/`、`app/rust/src/api/remote_scan.rs`、`app/rust/src/api/library.rs`、`app/lib/store/remote_scan_coordinator.dart`、`app/lib/ui/home_page.dart`、`app/lib/ui/source_tree.dart` |
| 漫画收藏与标签管理 | 已实现：保留标签「收藏」复用 `tags`/`book_tags`，详情页切换、封面绿色书签角标、批量加入/取消收藏、标签管理置顶且不可改名删除 | `favorite_feature_test.dart`、Flutter 全量通过 | 2026-12-24 MuMu：详情切换、海报墙角标、置顶标签行与收藏详情、115 单本目录批量加/取消收藏、重启保持；首页最近/历史与全局搜索角标未逐屏实机 | v0.7.4 | `app/lib/repository/tag_repository.dart`、`app/lib/store/library_store.dart`、`app/lib/ui/comic_cover.dart`、`app/lib/ui/source_browser.dart`、`app/lib/ui/book_detail_page.dart`、`app/lib/ui/home_page.dart`、`app/lib/ui/global_search.dart` |
| Android 宽页拆分与虚拟页进度映射 | 已实现：智能/强制/不拆分及原始页进度映射 | `reader_display_test.dart` 等模型/界面测试通过 | 本轮无 Android 设备 | v0.6.4 起发布 | `app/lib/store/reader_display.dart`、`app/lib/ui/reader_page.dart` |
| Windows / 平板双页 | 已实现：相邻原始页并排显示 | Reader 模型/Widget 测试通过 | 本轮无 Windows 平板操作验收 | v0.6.5 起发布 | Reader 代码、v0.6.5 CHANGELOG |
| 本地/云端刮削与元数据导入 | 已实现：本地 Catalog-only 识别与独立 E 站导入 | Rust parser/match/import 测试通过 | 无真实 E 站账户验收；M8 真样本闭环未完成 | E 站导入 v0.6.2 起发布 | `app/rust/src/scraper.rs`、`eh_import.rs` |
| WebDAV 状态同步 | 已实现：快照、三方合并、落库和同步历史 | Merge/history 自动化通过 | 本轮未连真实同步 Provider；建连失败仍不生成 `sync_history` | v0.7.0 候选 | `app/lib/store/sync_engine.dart`、`app/rust/src/sync/`、ADR-027 |
| EH 订阅与每日扫描 | 已实现：增量扫描（连续 2 页已知提前结束、7 天全量、全量页数默认 50 可改）、gdata 全已知画廊跳过探测、长任务重试/软跳过、自动清理已归档种子默认开启、手动工作流运行按钮位于任务浮层、每日运行时间可设置、Windows/Android Daily 默认关闭 | EH 定向、增量/全量状态、自动清理、时间门槛/调度与 Flutter/Rust 全套通过 | MuMu 经代理真实 E 站：50 页全量约 7 分钟、增量 2/50 页约 25 秒、重启复测与改页数触发全量通过；v0.7.5 真机验证设置页时间选择器与未配置指引；到点后台唤醒 NOT_RUN | v0.7.5（每日工作流仍默认关闭） | `app/rust/src/eh_subscription.rs`、`app/lib/store/eh_subscription_store.dart`、`app/lib/store/eh_daily_coordinator.dart`、`app/lib/ui/long_task_surface.dart` |
| 115 Cookie Web BT | 已实现：Torrent 上传/解析、BT 提交、任务列表快照查重、批次账本、归档终态（含异目录）、归档监视清理与自动清理本地种子 | Mock/SSP/Batch/FFI/快照/清理测试覆盖 | 2026-12-23 MuMu 真实账号：任务列表 2467 项、50 页批次 28 项（1 新任务受理/14 同目录已有/13 异目录归档）约 75 秒，0 待核对/0 失败，76 个归档种子自动清理；已受理任务下载完成/书源识别未确认 | v0.7.3，实验性 | `app/rust/src/source/cloud115_offline.rs`、`app/lib/store/cloud115_bt_batch.dart`、`app/lib/store/cloud115_bt_monitor.dart` |
| Windows AI 超分 | 已实现 Windows 执行器与模型资产 | 有限单测；本轮未运行推理 | 本轮无真实图片推理验收 | Windows 组件随当前版本提供 | `app/lib/store/ai_upscale_manager.dart`、`app/rust/src/ai/` |
| Windows / Android 更新器 | 已实现下载、SHA-256 校验、重试和安装交接 | 更新器、下载交接测试通过 | Android MuMu 0.6.1→0.6.2 有历史安装验证；Windows UAC/安装 GUI 尚未完成 | v0.6.7 | `app/lib/store/update_manager.dart`、`app/test/update_manager_test.dart` |

**标记规则：**用户亲自报告只记作 `USER_REPORTED`，不替代独立测试、GUI 录像或 Provider 证据。历史 CI 结果不是本轮重跑结果。

## v0.7.6 验证记录（2026-12-25）

- Flutter：`flutter test --no-pub` 675 通过 / 1 跳过 / 0 失败；`flutter analyze --no-pub` 无问题。
- Rust：`cargo test --lib --target x86_64-pc-windows-msvc -- --test-threads=1`（隔离 APPDATA）636 通过 / 6 忽略 / 0 失败。
- 构建：Android debug APK 构建成功并安装到 MuMu；Windows 安装包由 tag 触发的 Release 工作流产出。
- 新增测试覆盖：Running 预览可进入随机候选、interrupted 预览不进入；首次扫描渐进发布写入 library_index 与 listing proof；自动扫描关闭时手动添加书源仍启动初始扫描。用实际 DB 快照验证 Running 扫描预览 273 个归档候选进入随机查询，全局搜索/书源列表预览 CTE 返回有效条目。
- 文档：README、用户手册、CHANGELOG、CURRENT_STATE、release_notes_v0.7.6 更新；用户手册/README 增加添加书源即扫描、首次索引与完整扫描说明，以及 115 登录设备/风控提醒（不频繁重登/换设备、多设备同步不含 Cookie）。
- 未验证（NOT_RUN）：真实“清空数据→添加夸克→立即扫描→随机一本”MuMu 真机全流程（当前 115/夸克会话过期，未清数据或重登）；139/夸克真机流式优先级；EH 自动工作流/自动刮削到点后台唤醒；Windows 本地 debug 构建。

## v0.7.5 验证记录（2026-12-24）

- Flutter：`flutter test --no-pub` 674 通过 / 1 跳过 / 0 失败；`flutter analyze --no-pub` 无问题。
- Rust：`cargo test --lib --target x86_64-pc-windows-msvc -- --test-threads=1`（隔离 APPDATA）634 通过 / 6 忽略 / 0 失败。
- 构建：Android x86_64 debug APK 构建成功并安装到 MuMu；Windows 安装包由 tag 触发的 Release 工作流产出。
- 115 流式优先级：MuMu 115《美麗新世界 1-262話》2.08GB ZIP（6541 页，直接流式）首开 connect 163ms / book_open 745ms / first_page 2181ms；跳 51→201→401→601→1001→2001→3001→3051→3101 每次 1.5 秒窗口内显示目标页，期间全量扫描运行；再开从 3051 打开后跳 3101 成功。
- 阅读历史/条漫：分页跳 31 首页显示 31；条漫恢复精确 31/60；条漫滚动 31→32 首页与 DB 一致；115 大书条漫从 4997 页继续准确显示 4997/6541，下滑到 4998 无转圈，DB last_page=4997、read_count=6。
- 首页与阅读器：长按「上次阅读」弹出“是否进入漫画详细页？”并可进入详情；从首页继续阅读跳到 6541 页末页提示，点「退出到漫画详情页」落到当前漫画详情页（从详情进入时返回原详情页）；手机最近页随机图标常显，历史标题行显示文字「随机一本」。
- 后台任务：空闲展开任务进度浮层显示 4 个常驻条目及运行按钮；点「智能刮削（重新刮削）」真机完成 1/1（可确认 1、自动写入 1、需复核 0）；同步/E站自动刮削/EH 工作流未配置时分别弹出指引并可跳到「同步与备份」「书源与采集」「EH 订阅与自动化」；EH 设置显示并可打开「每日运行时间」时间选择器；自动刮削只手动运行，自动同步只同步。
- 未验证（NOT_RUN）：139/夸克真机流式优先级（MuMu 只有 115 源）；EH 自动工作流/E站自动刮削的到点后台唤醒与真实运行；Windows 本地 debug 构建；Windows DWM/DPI/多屏/浅色标题栏、实体平板、500/5000 大库、PDF 页表优化。

## v0.7.4 验证记录（2026-12-24）

- Flutter：`flutter test --no-pub` 671 通过 / 1 跳过 / 0 失败；`flutter analyze --no-pub` 无问题。
- Rust：`cargo test --lib --target x86_64-pc-windows-msvc -- --test-threads=1`（隔离 APPDATA）627 通过 / 6 忽略 / 0 失败。
- 远程封面契约：`remote_cover_compensation_contract` 17、`remote_cover_nested_wake_contract` 5、`remote_cover_progress_contract` 8、`remote_cover_reconcile_wake_contract` 1、`remote_cover_revision_contract` 12、`remote_cover_stream_contract` 10、`remote_scan_contract` 18，共 71 项全部通过。
- 构建：Windows debug 与 Android x86_64 debug APK 构建成功（Android 安装到 MuMu 实测）；Windows 安装包由 tag 触发的 Release 工作流产出。
- 115 重登录恢复：预置 7 个旧 generation blocked（3 个 115 legacy `forbidden` + 4 个 `authExpired`，同步 variant blocked；可用 316→311）→ 真实扫码重登 → `cover_reconcile ... cleared=7 ... claimable=true` → 当前 generation 全量扫描 354 本 → 7 个全部 ready，可用 319/354、失败 35、blocked 0；扫码等待态不再报解析失败。
- 漫画收藏：MuMu 上长按封面→详情→收藏按钮变绿「已收藏」；返回封面左上角出现绿色书签角标；标签管理置顶显示「收藏 (1 本 · 0 次阅读)」，点入只显示收藏漫画；在 115 单本目录批量选择「加入收藏」后角标出现，再批量「取消收藏」后角标消失、计数回到 0；重启后状态保持；批量菜单包含「加入收藏 / 取消收藏」与「批量打标签」。
- 删源回收：新增回归测试 `deleting_a_source_reclaims_its_orphan_cover_blobs_and_files` 通过。
- 未验证：首页最近/历史与全局搜索的收藏角标逐屏实机；Windows DWM/DPI/多屏/浅色标题栏实拍、实体平板/折叠、500/5000 大库、PDF 翻页性能、移动云盘大量目录/多书、115 已受理任务云端下载完成与 RCH 书源识别。

## v0.7.3 验证记录（2026-12-23）

- Flutter：`flutter test --no-pub` 668 通过 / 1 跳过 / 0 失败；`flutter analyze --no-pub` 无问题。
- Rust：`cargo test --lib --target x86_64-pc-windows-msvc -- --test-threads=1`（隔离 APPDATA）624 通过 / 6 忽略 / 0 失败。
- 构建：Windows debug 构建成功；Android x86_64 debug APK 构建成功并在 MuMu 安装。
- 扫描与封面：MuMu 重置 10 本 EPUB 待抓封面，2 worker 按自然序约 8 秒全部 ready，attempt 全 1；115 书源 358 目录 / 353 本清缓存全量扫描约 5 分 21 秒，0 失败，封面按当前档位恢复（158/353 后继续补齐）；启动预热不自动触发扫描（无 `scan_terminal`）。
- EH 订阅：MuMu 经代理 50 页全量约 7 分钟（1250 项元数据），增量 2/50 页约 25 秒；重启后再次增量约 26 秒；将全量页数改为 3 自动触发 3/3 页全量；状态文件 1250 gids 与上次全量时间持久化；30 页末尾约 65 天前、50 页末尾约 106 天前。
- 115 云下载：真实账号 102779144 目标目录 `/艺术/漫画/源：E站`，50 页批处理 28 项约 75 秒（14 `duplicate_found`、13 `duplicate_elsewhere`、1 `submitted` 新任务受理，0 待核对/0 失败）；任务监视只跟踪 1 个新任务；自动清理 76 个已归档种子后目录仅剩 `manifest.json`。
- 默认值：自动每日完整工作流默认关闭；自动清理已归档种子默认开启（显式关闭持久化为 false）。
- 未验证：Windows DWM/DPI/多屏/浅色标题栏实拍、实体平板/折叠、500/5000 大库、PDF 翻页性能、移动云盘大量目录/多书、已受理 115 任务的云端下载完成与 RCH 书源识别。

## v0.7.2 验证记录（2026-12-22）

- Flutter：`flutter test --no-pub` 661 通过 / 1 跳过 / 0 失败；`flutter analyze --no-pub` 无问题。
- Rust：`cargo test --lib --target x86_64-pc-windows-msvc -- --test-threads=1`（隔离 APPDATA）610 通过 / 6 忽略 / 0 失败；`mobile139::tests::live_qr_start_returns_qrcode` 与 `live_qr_poll_waits_before_scan` 手动 `--ignored` 跑通。
- 构建：Windows debug 构建成功；Android x86_64 debug APK 构建成功。
- 移动云盘真实账号：MuMu Android 扫码登录、保存二维码 PNG 到 `/sdcard/Pictures/RCH`、选择「漫画」文件夹（根 ID 回填）、添加书源、全量扫描发现 1 本 128.6MB zip、封面加载、打开阅读首页成功。
- 夸克实测：EPUB 1/2/3 清缓存后跳中间页首屏 0.53–0.92 秒，300–350ms 节奏翻 10 页后 0.07–0.45 秒全部出图；自动扫描 8 目录 10–13 秒，仅根目录复查 0–1 秒完成。

## 本周 0.7.0 验证记录

- 环境：OpenList 4.2.4（HTTP 5244、FTP 5221、SFTP 5222、S3 5246），bucket `1` 映射 `/日漫`；RCH 数据 `%APPDATA%\RCH\RCH`，缓存 `D:\Documents\RCH`。
- 只读结果：SMB `smb_1793332281399`、SFTP `sftp_1793332390650`、WebDAV、FTP、S3 `s3_1793338754522` 均能列目录 240 本、打开多本漫画翻页；S3 封面可用 240/240、失败 0。
- 流式：五协议 `cache\raw` 目录数保持 6 不增长；仅显式「优先下载整本」创建整书缓存。
- 统计：远端书源侧栏各显示 239 本漫画（240 行中 `.cbz` 与 `.zip` 同书按扩展名归一化去重，属预期）。
- 测试：`flutter analyze` 通过；`flutter test` 411 passed / 1 skipped；`cargo test --lib --locked -- --test-threads=1` 577 passed / 4 ignored；`cargo test --locked --test remote_scan_contract` 18 passed。全量 Rust 集成测试因本机页面文件不足未跑完，交给 CI。

## 已确认的用户决策

- 115 继续走现有 Cookie Web 认证路线；不默认切换到 Open API。
- 10-11 的 EH→115 P0 研究记录保留为历史研究状态；v0.6.7 已移除运行时代码门禁，不要把旧研究 Gate 恢复成代码开关。
- 上传成功、BT 提交、远端任务确认是不同状态。`UNKNOWN` 不得盲目重传、报告成功或删除本地 Torrent。
- Daily 自动工作流 Windows 默认关闭；Android 每日后台为可选、默认关闭，受系统约束调度。
- 自动清理已归档种子默认开启，只清理已被 115 处理过（submitted/duplicate_found/duplicate_elsewhere）的本地种子；未确认/失败/拒绝项与 manifest 历史保留；显式关闭后保持关闭。
- 漫画收藏复用现有 `tags`/`book_tags` 的保留标签「收藏」，不新增表/字段/同步实体，不写入 `BookMeta.tags`；标签管理置顶且不可改名/删除；角标固定绿色圆角块 + 白书签；同名旧标签自动合并。
- 115 登录就绪后的封面阻塞解除按 source 级、不看旧 generation；仅清理 `authExpired` 与 115 历史 `forbidden`，非 115 的真实权限 `forbidden` 保持阻塞。
- EH 订阅增量扫描：连续 2 页无新画廊提前结束，每 7 天全量一次，全量页数默认 50 可修改；修改搜索/过滤/目录/页数自动重新全量；旧默认 10 页升级为 50，其它自定义页数保留。
- 已进入当前代码及 Release 的能力，不因旧 Trellis 状态或历史设计文档再次开发。先核实当前代码、版本和验收缺口。

## 当前问题与验收缺口

### 当前可复现的代码缺口

- EH 保存目录选择先更新可见/内存规则，再调用 `saveRules()`；写入异常会向上抛出，当前选择回调没有回滚或用户可读错误提示。代码位置：`app/lib/ui/eh_subscription_panel.dart` 的 `_pickDir()` 与 `app/lib/store/eh_subscription_store.dart` 的 `saveRules()`。
- 远端 Book 计数的父路径推导已修复；仍需在全新数据库上补一条回归测试，避免未来扫描模型变化再次出现「0 本漫画」。

### 已实现但缺真实验收

- Android EH 目录选择、WorkManager 后台、重启后权限/路径可用性、无 115 只保存 Torrent：代码与自动化覆盖存在，但没有 Android 设备 GUI 验收。
- Android 宽页拆分/进度映射、Windows/平板双页、条漫快速滚动/远跳和阅读恢复：实现与自动化覆盖存在；当前版本 GUI/设备矩阵未完成。
- SFTP 主机密钥变更提示、私钥认证与 SMB Guest/域账号：本地 OpenList 与代码测试通过，但未覆盖真实企业 NAS 的加密共享/域环境。
- 远程扫描仍需真实 Provider 和异常恢复验收；不重写已有 Engine。
- 115 Web BT 代码区分上传与提交，未知状态有账本与自动化测试；v0.7.3 已在真实账号完成 50 页批处理与 1 个新任务受理，v0.7.4 完成重登录后旧封面恢复，但已受理任务的云端下载完成与 RCH 书源识别仍未确认。
- 收藏角标已接入首页最近/历史、继续阅读和全局搜索，但尚未逐屏真机验收；当前只在书源海报墙、标签详情与标签管理中实机确认。
- Windows UAC 更新器尚缺 GUI 验收。

### 长期架构债务

- WebDAV 建连失败仍只更新 `lastError`，没有对应 `sync_history` 尝试行。
- Repository/Use-case 覆盖不完整、SQLite 单连接锁等待未量化、旧 Downloader 职责边界不清。先按用户影响测量和局部处理，不安排大型重构。

### 历史状态或已废弃计划

- EH→115 `P0_WEB_WRITE_AUTH_BLOCKED` / `P0_REAL_PASS=NO` 是 10-11 研究记录，不是当前运行时门禁；P1 长期上传队列也没有在 v0.6.7 启动。
- `docs/architecture.md` 仍保留 v0.6.2 的实现快照内容；它是架构背景，不是当前 Release/验收入口。
- Trellis `planning` / `in_progress` 用于任务和验收追踪，不单独证明功能未实现；不为减少任务数批量归档。