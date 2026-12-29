# Workspace Index - cfl

> Journal tracking for AI development sessions.

---

## Current Status

<!-- @@@auto:current-status -->
- **Active File**: `journal-1.md`
- **Total Sessions**: 26
- **Last Active**: 2026-10-29
<!-- @@@/auto:current-status -->

---

## Active Documents

<!-- @@@auto:active-documents -->
| File | Lines | Status |
|------|-------|--------|
| `journal-1.md` | ~829 | Active |
<!-- @@@/auto:active-documents -->

---

## Session History

<!-- @@@auto:session-history -->
| # | Date | Title | Commits | Branch |
|---|------|-------|---------|--------|
| 26 | 2026-10-29 | EH 115、Android 每日工作流与平板模式完成验收 | `d6596f0` | `local-ai/cover-quark-debug` |
| 25 | 2026-10-17 | v0.6.7 发布准备与书源卡片收尾 | `b0baf8f` | `local-ai/cover-quark-debug` |
| 24 | 2026-10-16 | v0.6.6 CI gate remediation | `5ed0652` | `local-ai/cover-quark-debug` |
| 23 | 2026-10-16 | v0.6.6 release prep | `5d45f16` | `local-ai/cover-quark-debug` |
| 22 | 2026-10-12 | 阅读器与后台工作流更新 | `a4952d3` | `local-ai/cover-quark-debug` |
| 21 | 2026-10-11 | 修复 Windows 云母浅色背景并归档外观任务 | `5f91441` | `local-ai/cover-quark-debug` |
| 20 | 2026-10-09 | Prepare and publish RCH v0.6.4 | `470b1bf`, `7718074` | `local-ai/cover-quark-debug` |
| 19 | 2026-10-09 | Add app theme palettes and Chinese fonts | `4f3e052f93169e929a7591fa6d197278ead8e4e2` | `codex/app-theme-font` |
| 18 | 2026-10-09 | Mobile comic browsing settings | `08d0e04` | `local-ai/cover-quark-debug` |
| 17 | 2026-10-05 | v0.6.3 发布与状态文档收敛 | `106816f`, `0123afb`, `ff80c9e` | `local-ai/cover-quark-debug` |
| 16 | 2026-10-01 | v0.6.2 文档与 Trellis 状态收敛 | - | `local-ai/cover-quark-debug` |
| 15 | 2026-09-23 | 卷/话显示与跨设备传播 + 墓碑语义 + 条漫滚动锚点（第131–133轮） | `937e9cf`, `2e7b81d`, `5f7edd3` | `local-ai/cover-quark-debug` |
| 14 | 2026-09-21 | 第82–96轮：阅读速度与封面管线整改 + v0.6.0 发布 | `bf3ae59`, `fc9ac8c`, `539fd05`, `feaf23a`, `ce716b7`, `d35f858`, `5108b9d`, `60a601c`, `6c7bf92`, `ac081d8`, `4f3e6d9`, `6c4c288`, `30e80c8`, `d6daffb`, `931424c`, `372d317`, `9196768`, `b291ce0`, `69e3ebe` | `p1-cover-completion` |
| 13 | 2026-08-25 | 文件夹批量标签修复与 v0.5.5 发布准备 | `63af629` | `master` |
| 12 | 2026-08-24 | v0.5.4 发布：离线刮削与书源清理 | `5c4eaab`, `1912d50` | `master` |
| 11 | 2026-08-24 | M8 离线刮削自动化与标签投影修复 | `1265a28` | `master` |
| 10 | 2026-08-23 | Freeze catalog-rules-v3 offline proposal baseline | `6ccc696` | `master` |
| 9 | 2026-08-19 | Repository documentation reorganization | `7391607`, `76f0a7b` | `master` |
| 8 | 2026-08-17 | 使用反馈修复：条漫页码 / 书源顶栏重叠 / PC 图标（v0.5.1） | `971af41` | `master` |
| 7 | 2026-08-08 | 115 Cookie 自动续期 + GitHub 下载镜像 | `9e1a77e` | `master` |
| 6 | 2026-08-08 | 115 扫码 Cookie 书源 + v0.4.2 发布 | `e9a4ebb` | `master` |
| 5 | 2026-08-06 | 缓存管理收尾：codegen 脚本 + 缓存文案修正 + 详情页提示去具体化 | `875a8c3`, `0162ee7`, `7b4c7c7` | `master` |
| 4 | 2026-08-06 | 缓存管理清理：移除缩略图/旧下载缓存层 | `c660661`, `860c457` | `master` |
| 3 | 2026-08-06 | 百度网盘 31045 修复：dlink 拼接 access_token + 403 强制刷新 + 书源删除 SQLite 持久化 | `a637ffc`, `0128e1f` | `master` |
| 2 | 2026-08-03 | M6 网盘直连书源 + v0.3.2 发布 | `de8de58` | `master` |
| 1 | 2026-08-02 | 修复缩放拖动 Bug + 实现阅读器页面旋转（含批量规划） | `c2cfc69`, `e7a4dac`, `8f28e26`, `59d2f48` | `master` |
<!-- @@@/auto:session-history -->

---

## Notes

- Sessions are appended to journal files
- New journal file created when current exceeds 2000 lines
- Use `add_session.py` to record sessions

## Mobile Test Environment

- Use the already installed and user-opened MuMu emulator for Android smoke tests.
- MuMu root: `D:\Mumu\MuMuPlayer`; main process: `D:\Mumu\MuMuPlayer\nx_main\MuMuNxMain.exe`.
- Current instance/device: `MuMuPlayer-15.0-0`, ADB serial `emulator-5554` (NCO_AL00, Android 15 / API 35).
- Preferred ADB: `C:\Users\cfl\AppData\Local\Android\Sdk\platform-tools\adb.exe`.
- From `app/`, `flutter devices` detects this device. Reuse it for future phone-side verification; leave the emulator running.
- 2026-12-28 MuMu QA（RCH 0.7.6+100706, quark 源「漫画」）：实际 ADB serial 为 127.0.0.1:16384（7555 同设备）；该实例无 root。卸载重装会丢 Android Keystore 旧密钥，旧 rch_credentials_v1.enc 无法解密且会阻塞新 Cookie 持久化；备份后把失效密文改名为 *.orphaned-20261228（或新装且无需旧凭据时清掉），用户在应用内扫码重登，再触发一次保存即可生成新 vault，重启不再 401。本轮在线扫描/封面按需恢复/随机/流式阅读/翻页/重启保持 PASS；跨书源搜索 FAIL（Rust build_book_query 的 ORDER BY title 与 read_records/meta 的 title 歧义；本地筛选正常，未改源码）。详见 .trellis/tasks/12-28-desktop-tray-mumu-qa/implement.md。
- 2026-12-28 18:57 跨书源搜索已修复：app/rust/src/api/library.rs 的 ORDER BY title 改为 ORDER BY COALESCE(m.title, li.name)；新增 Rust 回归测试（修复前 ambiguous column name: title，修复后 api::library::tests 5 passed）。新 Android APK sha256 2f84c8a942a386a6c2616d4043b64575d1837b0099b6b3e04eb78b2ab8e09a55（253,755,519 bytes，同签名），adb install -r 保留 MuMu 数据；实测空查询 100 本、查询 001 返回 5 本含《001 妖刀浩劫.pdf》；Windows debug rust_lib_app.dll 已重编（sha256 1c0681b5e9d7078917536c152fcb671e5d3cdff4f2e42a54c0401567ce3e2601）。详见 .trellis/tasks/12-28-desktop-tray-mumu-qa/search-fix.md。
- 2026-12-28 21:21–21:38 MuMu 115 书源 QA（用户自行添加，id 115_1798464044546）：未改源码/未编辑删除书源。在线全量扫描 Succeeded、run ENUMERATED gen1（350 目录检查、354 本漫画、350 条 listing_complete=1）；115 目录浏览、日漫首个 zip 阅读（31 页，实际渲染并翻到第2页）、跨书源搜索 C106 命中 115、随机第 2 次命中 115、《重启后书源与阅读记录保留》均 PASS。扫描后封面队列收尾快照 ready 281 / pending 69 / running 4 / failed 0。异常记录：浏览期间 library_index 新增 252 条非规范数字/短ID path 且 asset_kind 为空的 115 行（重启后保留），跨书源搜索 C106 因此返回 7 条（实际 2 个 zip）重复结果；未修复仅记录。详见 .trellis/tasks/12-28-desktop-tray-mumu-qa/115-verify.md。
- 2026-12-28 21:50–22:10 修复 115/夸克重复索引行（用户批准 P0+P1+P2）：opaque 源（115/quark/baidu/139）浏览/快照/legacy重建不再写 library_index，Rust ensure_index_entry_on 拒绝 provider ID、仅收规范 /源根 路径；init_tables 幂等清理已扫描 opaque 源的旧影子行；跨书源搜索对 opaque 源仅返回 ArchiveFile/ImageFolder（ContainerDir/PlainDir/Other/影子行排除，非 opaque 保持原行为）。Rust 新增/更新测试全过（library 5、ensure 2、cleanup1、parent-chain）；flutter analyze 0；全量 Flutter 683 passed/1 skipped。新 Android APK 253,758,751 bytes sha256 c2e040864fe8aff08a4a8e9d45ae33bf66b6c0fad2b31da819744f32f4335736，adb install -r 后 MuMu 自愈删除 545 行（115 252 + quark 293）：总行数 1594→1049（115 755/quark 294），非规范行 0，阅读记录 8 保持；UI 搜索 C106 7→2、001 5→1；浏览 115 并触发扫描 gen2/gen3 Succeeded/ENUMERATED 后仍 1049 行、非规范 0，115 755 行 gen3，封面 ready354/354；旧索引菜单项隐藏；重启保持。详见 .trellis/tasks/12-28-desktop-tray-mumu-qa/115-duplicate-fix.md。未实施 P3、未提交推送。
- 2026-12-28 22:34–23:00 跨书源搜索 UI 改版（用户确认阶段A/B）：Rust 新增 BookSearchPageDto/db_search_books_page 真实 total（同 WHERE count）+ 空标题 NULLIF 回退（FRB 重新生成）；Dart 新增 SearchHistoryStore（本机 app_settings、最多12、去重）、searchBooksPage、ComicCover 可选 placeholder；重写 GlobalSearchResults 为封面卡片/真实计数/自动分页/错误态/空态移除标签；HomePage 移除搜索范围菜单与本地筛选，放大镜直达自动聚焦、原位退出按钮、标签 token、历史页（空输入不查询）、提交/打开结果记录历史；宽屏平板统一提示。flutter analyze 0；Rust library tests 6 passed；全量 Flutter 688 passed/1 skipped。最终 APK 253,777,423 bytes sha256 e9c9660924a714f16c28465e4ffb303410945ef8042720380257b3db8eaa7a3d；Windows debug DLL sha256 f6389eb61dace5eb2f5fdbba3b5d55c1e235155c34277cf030517d992d70f416。MuMu 实测：直达/退出/历史空态无100本/001 共1本卡片/清空回历史/C106 共2本卡片/历史重启保持且点击回填重搜/0 共638本已显示100→滑至300自动分页仍总638/退出回主页无错误；library_index 仍1049、非规范0。详见 .trellis/tasks/12-28-desktop-tray-mumu-qa/search-ui-redesign/implement.md。未提交推送发布。
- 2026-12-28 23:02–23:20 跨书源搜索宽屏视觉走查（Windows 2560×1440@125% DPI-aware 截图+OCR+像素测量）：发现并修复①侧栏230dp长提示被截断→宽屏短提示「搜索漫画或 #标签」；②结果卡单列拉满主区域→非紧凑宽≥880dp时结果区max1120dp居中双列(每列~538dp)，中宽单列max720dp；③元数据标题无扩展名时目录面包屑重复文件名→stem比较剔除。新增宽屏双列Widget测试；analyze无问题；相关28 passed；全量Flutter 689 passed/1 skipped。最终APK重建+MuMu启动通过 sha256 c98332d3a9f0a4b2b86ab114e7f5c913826784c3de5d29fea9b0633114c75ff6；Windows debug重建；截图 wide-home.png/wide-results.png；记录 search-ui-redesign/wide-review.md。宽屏常驻搜索空输入无独立历史落地页已记录。未提交推送。
- 2026-12-28 23:26–23:45 宽屏搜索历史浮层：home_page 新增 OverlayPortal+CompositedTransformFollower 浮层，宽屏搜索框聚焦且空输入时显示（360dp圆角面板、历史行/单条删除/清空/空态/本机最多12条提示），点击历史回填搜索、点击外部失焦收起；手机紧凑不变。更新宽屏Widget测试（删除/清空/回填/outside click/空态）；analyze无问题；全量Flutter 689 passed/1 skipped。Windows debug重建并实拍验证：宽屏输入001回车→清空后OCR见「搜索历史/清空/001/仅保存在本机·最多保留12条」；点主内容区后OCR浮层文字消失。最终APK重建并装MuMu sha256 0a47639afa3d20eb02e0579f7d1662c0cadfebaac0f36926f172e9a6bbe0a7c9。截图 wide-history-overlay.png / wide-history-dismissed.png；记录 search-ui-redesign/wide-history-overlay.md。未提交推送。