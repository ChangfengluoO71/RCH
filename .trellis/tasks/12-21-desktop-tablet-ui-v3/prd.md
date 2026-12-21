# 桌面/平板 UI v3：自适应首页壳层（第一段）

依据 `E:\RCH-UI-Perf-500-5000-QA-20261218-v1\RCH-UI-v3-evening-acceptance-F-ready-r1.md` 与 QA 候选 `E:\RCH-UI-Screenshots-QA-20261218-v1` 的回写状态，v3 此前只把宽屏海报标题对齐写回主线，其余桌面/平板首页自适应壳层仍在隔离候选，属于“只完成一部分”。本任务先把首页壳层部分完善并合回主线。

## 范围

- Windows 自适应外壳：宽度 <720 用顶部页头 + 导航抽屉；720–1023 用 72dp 导航栏 + 230dp 侧栏浮层；>=1024 用常驻侧栏；宽屏保留桌面搜索摘要与 Ctrl+F 聚焦搜索。
- 宽屏任务带：Windows 宽屏首页为默认收起的长任务条预留 40dp 顶带。
- 宽屏续读：桌面与 Android 平板在最近页且无筛选时显示“继续阅读”卡片。
- Android 平板：首页包在安全区视口内，横屏且无遮挡显示特性时用 260dp 触控侧栏，否则 230dp。
- 搜索范围摘要：Windows 与 Android 平板显示“当前视图筛选 / 跨书源搜索”摘要。

## 第二段（2026-12-21 追加，已实现）

- 平板折轴 Reader 视口与私有模态定位：`tablet_reader_viewport.dart`、`rch_overlay.dart` 视口接口、`reader_page.dart` 私有模态/库存弹窗守卫、`source_tree.dart` 自适应 SourceBrowser 视口、`source_browser.dart` 平板折叠工具栏菜单、`source_browser.dart`/`opener.dart` 路由接线。
- Windows Reader 全屏 V2：`window_material_controller.dart` 状态流与 `Windows/runner` 方法通道、`reader_fullscreen.h`、窗口消息处理（保留插件注册）；Reader 工具栏提供全屏/退出/恢复按钮。
- 新增/移植验证：`reader_chrome_visibility_test.dart` 增加折轴销毁重开、Windows 全屏与 F11 4 项；`home_source_browser_resize_test.dart`、`home_source_browser_fold_menu_ownership_test.dart`、`tablet_layout_test.dart` 移植并通过。

## 仍待后续

- ~~空库“添加本地书源”引导~~：已补上保守版生产引导（Windows/Android 平板在加载完成、无书源、无阅读记录、目录树空且无错误时显示“还没有书源 / 添加本地书源”，打开本地书源对话框）；不依赖已搁置的旧库准入 guarded tree API，不做旧库不可信判定。
- Windows 细边框/DWM 四态、500/5000 大库性能采样与实体平板/折叠姿态验收（以验收文档为准）。
- Windows 原生构建本机被既有 PDFium 下载/解压失败阻断，未完成本轮 C++ 编译验证；Dart/Flutter 目标测试与 analyze 已通过。
- 手机五页、书源导入按钮删除、标签 PageStorage 修复、书源刷新失败态等 v0.7.1 行为保持不变。

## 文档核对结果（对照 RCH-UI-v3-evening-acceptance-F-ready-r1.md）

| 文档范围 | 本分支实现状态 | 仍缺 |
|---|---|---|
| Windows 首页、书源、阅读入口 | 已回写桌面首页壳层/宽屏续读/书源平板菜单；已有 Dart 测试覆盖 | 本轮未跑 Windows 实机完整流程 |
| 窗口与细边框（DWM/100%/150%/双屏/移动拔插） | 未发现待回写的产品修复；属于验收缺口 | 未验证，缺 DWM/DPI/多屏证据 |
| 平板和手机（Home 双栏、安全区、Reader 折轴、SourceBrowser 菜单） | 已回写 Home/Reader/SourceBrowser 相关代码与测试 | 无实体平板/折叠姿态、软键盘/手势区、48dp/大字号实机 |
| 空库与真实读取（fresh local source 引导） | 已补保守版生产引导（加载完成且确认空库时显示“添加本地书源”；未接入 guarded tree 准入证据） | 旧库不可信时隐藏入口的 guarded 判定仍需旧库准入 API |
| 500/5000 大库性能 | 无产品代码变更 | 采样/基线对比未做 |

## 用户反馈记录（2026-12-21 20:18）

- MuMu 平板竖屏（临时 1000×1600@240dpi 实测）布局观感不理想：用户反馈“竖屏效果不是很好”，已记录为待优化项（具体交互/视觉问题待后续细化）。
- 同一轮已补发 MuMu 横屏（1600×1000@240dpi）实机双栏/宽屏续读截图。

## 平板竖屏/横屏优化方案（2026-12-21 用户选择窄栏，已实施第一项）

现状：横屏 1600×1000@240dpi（1067×667dp）走 tabletTwoPane，260dp 侧栏 + 主区效果正常；竖屏 1000×1600@240dpi（667×1067dp）判定为 tabletSinglePane，但 Home 仍用固定 230dp 侧栏并排主区，侧栏占约 34% 宽，源路径换行拥挤，内容区偏窄、右侧留白突兀。

建议：
1. 按宽度分级：600–839dp 的 tabletSinglePane（含竖屏）改用 72–80dp 左侧窄导航栏 + 弹出式完整导航/书源面板（复用 `WindowsWorkspaceRail` 思路），不再常驻 230dp 侧栏；横屏 two-pane 保留 260dp 触控侧栏。若需要保持底部导航一致性，可评估竖屏改用手机式五栏，但推荐窄栏以保留平板导航模式。
2. 竖屏主区：继续阅读卡 + 2–3 列海报网格；单本/空状态改为顶部对齐的卡片或空状态，避免大面积空白；安全区与触控目标保持 48dp。
3. 侧栏源条目：路径/长标题最多 2 行省略，完整路径放详情或 tooltip，避免三行换行挤压书源列表。
4. 旋转/分屏切换保持当前页面、搜索条件、滚动位置和导航状态；补充 600/667/712/840/1067dp 与横竖屏测试，并记录横竖屏视觉验收截图。
