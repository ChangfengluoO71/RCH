# 设计

- AppSettings 增加 `desktopExitBehavior`：`''`（未选择，首次退出询问）/ `tray` / `exit`，toJson/fromJson 校验并兼容旧数据。
- Windows 原生 runner 新增 `rch/desktop_tray` MethodChannel + Shell_NotifyIconW 托盘：`hideToTray` 先创建托盘图标再 SW_HIDE 主窗口（创建失败返回 false，Dart 保持窗口可见并提示）；左键/双击显示窗口；右键菜单“显示主窗口 / 退出 RCH”；托盘退出先显示窗口，再通过 Dart 回调走 `requestClose`/WM_CLOSE/真实 `didRequestAppExit` 流程，绕过托盘隐藏但保留活动任务退出确认。
- Dart `DesktopExitBehavior.route` 路由：`bypassTray` → directExit；`tray` → hideToTray；`exit` → directExit；未设置 → ask。`main.dart` 在 `_handleAppExitRequest` 最前处理桌面行为：未设置弹 `DesktopExitBehaviorDialog` 并持久化；选择托盘时不进入退出屏障直接隐藏并 cancel 本次退出，后台任务继续；直接退出继续既有活动任务提示/暂停流程。
- 设置 UI：Windows「外观与布局」下新增“退出行为”分组与两个 ChoiceChip、当前行为说明与首次选择提示。
- Android：不改变退出/返回行为；构建新 APK 后安装到 MuMu，在应用内清缓存并验证夸克书源扫描/封面/预览/搜索/随机/阅读/后台任务/退出重启恢复等链路。
