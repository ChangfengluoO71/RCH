# 宽屏搜索历史浮层实施与走查（2026-12-28 23:26–23:45）

## 需求
宽屏常驻搜索框在空输入聚焦时也展示搜索历史浮层；保留手机端独立搜索态历史页。

## 实现
- `app/lib/ui/home_page.dart`
  - 新增 `OverlayPortalController _wideHistoryOverlayController`、`LayerLink _wideHistoryLink`、`FocusNode _wideSidebarSearchFocus`，统一跟踪 Windows 固定搜索框 / 滚动侧栏 / 平板侧栏三个焦点节点。
  - 宽屏 `_buildSearchHeader` 的 TextField 用 `CompositedTransformTarget` 锚定，外层包 `OverlayPortal`；仅当非紧凑宽屏 && 搜索框聚焦 && 输入文本为空 && 无已完成标签时显示浮层。
  - 浮层 `_buildWideSearchHistoryOverlay`：`CompositedTransformFollower` 锚定在搜索框下方 8dp、`Align(topLeft)` 约束命中区域、`TextFieldTapRegion` 防止点击浮层被当成 outside；宽 360dp、圆角16、surfaceContainerHigh、描边+柔和阴影；顶部「搜索历史 + 清空」，列表行（时钟图标 + 高亮 #标签的查询文字 + × 删除），底部「仅保存在本机 · 最多保留 12 条」。
  - 空历史显示小号空态「暂无搜索历史 / 提交搜索或打开结果后会记录在这里」。
  - 记录/删除/清空复用 `SearchHistoryStore`（ListenableBuilder 实时刷新）；点击历史行调用 `_applySearchHistory` 回填并立即搜索，输入非空后浮层自动收起；清空输入并聚焦时重新出现；删除/清空不抢焦点、浮层保持。
  - TextField `onTapOutside` 失焦收起浮层；点击浮层内部因 `TextFieldTapRegion` 不触发收起。`_onSearch/_clear/_apply/_openCrossSourceSearch` 同步浮层显隐，避免与手机独立搜索态冲突。
  - 仅宽屏改动；手机紧凑布局保持全宽单列与原有历史落地页。
- 测试 `app/test/compact_home_search_test.dart`：宽屏用例改为带初始历史 `["#已读 即","001"]`，断言聚焦出现浮层、删除单条、点击历史回填搜索并使浮层收起、清空后浮层再出现、清空全部显示空态、桌面鼠标点击主内容区收起浮层、继续输入/清空回归。

## 验证
- `flutter analyze --no-pub`：No issues found。
- `flutter test test/compact_home_search_test.dart`：全通过。
- 全量 Flutter 测试（`run_ffi_smoke.py --all`）：**689 passed / 1 skipped，All tests passed**。
- 真机桌面（Windows debug，最大化 2560×1440 物理 @125%）：
  - 在侧栏搜索框输入 `001` 并回车提交（写入历史），清空后 OCR 实际截到浮层：「搜索历史」「清空」「001」「仅保存在本机 · 最多保留 12 条」，浮层悬浮于侧栏右侧内容之上，宽度/圆角/对比正常。
  - 点击主内容区（搜索框外）后重新截屏 OCR，浮层相关文字全部消失，确认点击外部收起。
  - 截图：[wide-history-overlay.png](wide-history-overlay.png)（展开且有记录）；[wide-history-dismissed.png](wide-history-dismissed.png)（点击外部后）。
- 最终产物：
  - Windows debug 已重新构建并运行（Rust DLL 未变，56,508,928 bytes，sha256 `f6389eb61dace5eb2f5fdbba3b5d55c1e235155c34277cf030517d992d70f416`）。
  - Android APK 已同步重建并安装 MuMu：253,777,423 bytes，sha256 `0a47639afa3d20eb02e0579f7d1662c0cadfebaac0f36926f172e9a6bbe0a7c9`。
- 应用当前停留在宽屏桌面端（浮层已点击外部收起），可直接点击侧栏搜索框查看宽屏历史浮层。未提交/未推送/未发布。
