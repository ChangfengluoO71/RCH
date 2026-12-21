# 实施与验证记录

## 2026-12-21

- 从 `E:\RCH-UI-Screenshots-QA-20261218-v1` 回写首页 UI v3：`home_page.dart`、`source_tree.dart`（`beforeBrowse` 与 `forTesting` 夹具），新增 `adaptive_library_shell.dart`、`adaptive_search_scope.dart`、`desktop_home_task_lane.dart`、`tablet_home_viewport.dart`、`tablet_sidebar_presentation.dart`、`wide_continue_reading.dart`、`windows_workspace_rail.dart`。
- 保留 v0.7.1 修复：删除导入本地漫画按钮、书源刷新失败提示与目录树失败态、标签 `PageStorageBucket`/`compact-tags-v2` 修复、`LibraryCatalogStore.loadError`；移除快照中的 fresh-local-source 引导（依赖未合入的旧库准入 API）。
- 更新 `compact_home_search_test.dart`、`home_page_refresh_catalog_failure_test.dart` 以匹配宽屏触控侧栏工具提示。
- 新增 `adaptive_desktop_tablet_ui_test.dart`（14 项）：壳层阈值、平板双栏判定、侧栏触控规则、宽屏续读筛选、最新可读记录选择、任务带 40dp、平板安全区、Windows 三档壳层与 Android 平板触控侧栏、搜索摘要与适配范围。
- 验证：`flutter test --no-pub` 目标用例 52 + 11 项通过；`flutter analyze --no-pub` 无问题。
