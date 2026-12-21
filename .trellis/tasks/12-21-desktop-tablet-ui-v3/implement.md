# 实施与验证记录

## 2026-12-21

- 从 `E:\RCH-UI-Screenshots-QA-20261218-v1` 回写首页 UI v3：`home_page.dart`、`source_tree.dart`（`beforeBrowse` 与 `forTesting` 夹具），新增 `adaptive_library_shell.dart`、`adaptive_search_scope.dart`、`desktop_home_task_lane.dart`、`tablet_home_viewport.dart`、`tablet_sidebar_presentation.dart`、`wide_continue_reading.dart`、`windows_workspace_rail.dart`。
- 保留 v0.7.1 修复：删除导入本地漫画按钮、书源刷新失败提示与目录树失败态、标签 `PageStorageBucket`/`compact-tags-v2` 修复、`LibraryCatalogStore.loadError`；移除快照中的 fresh-local-source 引导（依赖未合入的旧库准入 API）。
- 更新 `compact_home_search_test.dart`、`home_page_refresh_catalog_failure_test.dart` 以匹配宽屏触控侧栏工具提示。
- 新增 `adaptive_desktop_tablet_ui_test.dart`（14 项）：壳层阈值、平板双栏判定、侧栏触控规则、宽屏续读筛选、最新可读记录选择、任务带 40dp、平板安全区、Windows 三档壳层与 Android 平板触控侧栏、搜索摘要与适配范围。
- 验证：`flutter test --no-pub` 目标用例 52 + 11 项通过；`flutter analyze --no-pub` 无问题。

## 2026-12-21 第二段：折轴 Reader / 平板书源 / Windows 全屏

- 回写 `tablet_reader_viewport.dart`、`rch_overlay.dart`、`reader_page.dart`、`reader_page_services.dart`、`window_material_controller.dart`、`opener.dart`、`source_browser.dart`、`source_tree.dart` 及 Windows runner 的 `reader_fullscreen.h` / `flutter_window.*`（保留 `RegisterPlugins`）；剥离 QA listing scope、QA reader services scope 与 D+ retry。
- 移植 UI QA 的 4 个测试文件；`reader_chrome_visibility_test.dart` 49 项（含折轴/全屏/F11）、`home_source_browser_*` 与 `tablet_layout_test.dart` 全部通过。
- `flutter analyze --no-pub` 无问题；目标 Flutter 测试合计新增覆盖 49 + 52 + 11 + 14 项通过。
- 未完成：Windows 原生构建因既有 `prepare_pdfium.ps1` 下载/解压失败未编译（154s 中止）；空库 onboarding、性能采样、实体平板/折叠与细边框验收仍待。

## 2026-12-21 第三段：空库引导与 Windows 构建修复

- 补上空库“添加本地书源”引导：`LibraryStore.loaded` 暴露，Windows/Android 平板在 loaded、无 sources/records、目录树已加载且无错误/设备时显示 CTA，打开 `AddSourceDialog(initialType: 'local')`；新增对应回归（`adaptive_desktop_tablet_ui_test.dart` 15 项）。
- 修复 `prepare_pdfium.ps1` 在 Git Bash 环境下 `tar.exe` 解析到 MSYS tar 导致解压失败的问题：优先使用 `%SystemRoot%\System32	ar.exe`；PDFium 已准备成功，`flutter build windows --debug --no-pub` 构建成功（RCH.exe）。

## 2026-12-21 第四段：平板单栏窄栏

- 按用户选择“先窄栏试试”：`tabletSinglePane`（600–839dp，含竖屏）改用 `WindowsWorkspaceRail` 72dp 窄栏 + 弹出完整导航/书源面板（touchTargets 保持 48dp），`tabletTwoPane` 横屏保留 260dp 常驻触控侧栏。
- 新增回归：Android tablet 竖屏 667×1067dp 下显示窄栏、无 `NavigationBar`/无常驻 `SourceTreePanel`，点开窄栏可见“阅读统计/设置”。
- 验证：`adaptive_desktop_tablet_ui_test` 16 项及相关 39 项 Flutter 测试通过；`flutter analyze --no-pub` 无问题。
- 侧栏书源标题限制 2 行并省略，避免长路径在 230dp 侧栏/飞层中占 5 行。

## 2026-12-21 最终段：用户反馈迭代与发布前收口

- 平板模板按用户反馈调整：取消平板专用窄栏/双栏壳层；`resolveLayoutProfile` 对平板竖屏令 `compact=true`（直接使用手机五页模板），横屏 `compact=false`（使用电脑模板：常驻侧栏 + 宽内容区）；Reader 的折轴/双页仍以 `tablet` 标记工作。
- 桌面窗口标题栏取当前主题 `surface/onSurface/derived border` 颜色，经 Windows runner `DwmSetWindowAttribute` 设置 caption/text/border，主题或系统亮度变化时刷新。
- 设置详情统一为卡片分组（图标标题 + 副标题 + 对齐控件）；手机远程打开策略改为竖排单选，缓存条目压缩清理按钮；精简设置文案（阅读/书源/外观/缓存/同步/备份/更新/EH 网络与订阅/自动刮削/存储权限）。
- 额外修复：自动同步默认关闭（`sync_auto` 缺失视为关闭，只有手动开启后生效）；EH 每日任务无网络时预检/运行期均记为取消且不恢复；Cloud115 批次监控无匹配来源时设置 1 分钟退避并加 1 秒调度下限，避免零延迟死循环。
- 测试更新：`adaptive_desktop_tablet_ui_test.dart`、`tablet_layout_test.dart`、`mobile_poster_columns_test.dart`、`home_source_browser_resize_test.dart` 对应新模板语义；新增 `sync_auto_default_test.dart`、Cloud115 监控退避回归与 EH 每日无网络两项回归。
- 验证：Flutter 全量 654 通过 / 1 跳过；Rust lib 隔离 600 通过 / 4 忽略；`flutter analyze --no-pub` 无问题；Windows debug 构建、Android x86_64 debug APK 构建通过。
- 当前仍待人工/环境验收：Windows DWM/细边框/100%-150%/多屏、实体平板与折叠姿态、软键盘/手势区、500/5000 大库性能采样；本分支尚未提交/合并到 `master`。
