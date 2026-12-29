# 跨书源搜索 · 宽屏视觉走查记录（2026-12-28 23:02–23:20）

## 走查环境
- Windows 桌面端调试构建（最终 Windows debug build），RCH 窗口最大化；物理屏幕 2560×1440、系统缩放 125%，Flutter 逻辑分辨率约 2048×1152。
- 使用 DPI-aware 截屏（ctypes SetProcessDpiAwareness + PIL ImageGrab）与 RapidOCR + 像素边界测量。先前 PowerShell CopyFromScreen 只截到 2048×1152 是截图进程 DPI 不感知裁切，不是应用溢出。
- 走查真实桌面数据（用户本地资料库）；未修改真实数据库/凭据。

## 发现并修复的问题
1. **宽屏侧栏搜索占位被截断**
   - 现象：OCR 读到占位仅「搜索标题、文件名…」（侧栏宽 230dp，完整 hint 放不下）。
   - 修复：`_buildSearchHeader` 在非紧凑宽屏使用短提示「搜索漫画或 #标签」；手机紧凑搜索头部继续用「搜索标题、文件名或 #标签」。
   - 验证：最终宽屏首页 OCR 完整读到「搜索漫画或 #标签」（x65–234 未截断）。
2. **宽屏结果卡片横向拉满、右侧大片留白**
   - 现象：首版重写后结果区全宽单列，卡片背景横跨整个主内容区（最大化时约 1700dp 宽），内容集中在最左，阅读动线差。
   - 修复：`GlobalSearchResults` 用 LayoutBuilder 自适应：
     - 宽屏非紧凑且可用宽度 ≥ 880dp：结果区最大宽度 1120dp 居中，双列卡片（每列约 538dp）；
     - 中等宽屏：单列最大 720dp 居中；
     - 手机紧凑：保持原全宽单列。
     - 汇总行/页脚与列表同宽；双列用 IntrinsicHeight 保证同行卡片等高。
   - 验证：2560px 截图中两张卡片分别位于 x≈744–1416 与 x≈1431–2103，单卡宽≈673px（≈538dp），左右留白均衡；顶部「共 965 本」与右侧「已显示 100 / 共 965 本」均完整显示，无裁切；每行两列、标题/徽标/目录/状态对齐。新增 Widget 测试「宽屏结果使用双列且每列受最大宽度约束」（1400×900 下断言同行、列宽 ≤560、左右居中边距）。
3. **目录面包屑重复显示文件名**
   - 现象：宽屏结果卡第二行出现「C-藏锋行… / 001妖刀浩劫.pdf」，文件标题已经在第一行，目录行冗余；原因是元数据标题可能不带扩展名，而 path 末段带 .pdf/.zip，旧逻辑只整段相等才剔除。
   - 修复：`_breadcrumb` 用 `_sameBreadcrumbStem` 比较原串及去扩展名 stem，匹配即剔除末段；后续末段相同（如容器 zip）继续剔除。
   - 验证：最终宽屏结果目录行只显示「C-藏锋行 248话+番外」；手机端同样受益。

## 最终宽屏视觉状态
- 首页：左侧 230dp 导航与书源列表正常，搜索框短提示完整；主区域最近阅读继续卡片/海报网格未被影响。
- 宽屏搜索：侧栏常驻搜索框输入即展示跨书源结果（无本地筛选开关）；顶部汇总行与双列封面卡片居中、宽度受控；卡片包含渐变占位封面、标题、来源徽标、末级目录、标签、文字化状态 pill、chevron；字体与背景对比正常（OCR 正常识别）。
- 说明：宽屏保持常驻搜索框，空输入时保留当前页面，不显示手机端独立的「搜索历史」落地页；历史仍会记录并落库，手机搜索态可见。如需要宽屏历史浮层/主区域切换可作为后续增强。
- 观察：真实库里未配置/凭据不可用的 SMB/SFTP/WebDAV/FTP/S3 源会在启动时输出 session warm-up failed（既有日志，不影响视觉与本地可读数据）。

## 最终改动与验证
- `app/lib/ui/global_search.dart`：LayoutBuilder 约束+双列、breadcrumb stem 比较；移除临时 debugPrint。
- `app/lib/ui/home_page.dart`：宽屏短提示。
- 测试更新：`compact_home_search_test.dart`、`adaptive_desktop_tablet_ui_test.dart` 宽屏 hint 期望；`cross_source_search_test.dart` 新增宽屏双列测试。
- `flutter analyze --no-pub`：No issues found。
- 相关 Widget 测试：28 passed。
- 全量 Flutter 测试（`run_ffi_smoke.py --all`）：**689 passed / 1 skipped，All tests passed**。
- 最终 Android APK 已重建并 `adb install -r` 到 MuMu、启动成功（最近阅读/跨书源搜索/随机一本正常，无 FATAL/E/flutter）：253,777,423 bytes，sha256 `c98332d3a9f0a4b2b86ab114e7f5c913826784c3de5d29fea9b0633114c75ff6`。
- Windows debug 已重新构建（Rust DLL 未变：56,508,928 bytes，sha256 `f6389eb61dace5eb2f5fdbba3b5d55c1e235155c34277cf030517d992d70f416`）。

## 截图
- [wide-home.png](wide-home.png)（DPI-aware 2560×1440 最终宽屏首页）
- [wide-results.png](wide-results.png)（DPI-aware 2560×1440 宽屏搜索 0 结果双列界面）
