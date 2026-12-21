# v0.7.1 小改动与补验收

记录 v0.7.1 收口中不在原 12-13/12-14/12-15 任务文档内的改动与验证。

## 范围

- 书源页移除“导入本地漫画/添加漫画”按钮及 `_importLocalComics`，保留刷新、添加书源与其他文件选择功能。
- 手机海报墙默认 3 栏（仍可选 2/3/4 栏）。
- 书源刷新失败提示“书源树加载失败”；目录树加载失败时显示“书源加载失败，请点击刷新重试”而非无限转圈。
- 标签管理元数据分组独立 `PageStorageBucket` + `compact-tags-v2` 键，修复 ScrollPosition bool→double 异常。
- E 站实时标签刮削不依赖 EH 订阅保存目录；扫描页数输入与常驻保存目录/下载方式选项。
- 桌面/平板宽屏海报标题固定行高对齐。

## 验收

- [x] 删除导入按钮后两处旧测试更新并通过，保留刷新与添加书源 48dp 热区。
- [x] `mobile_poster_columns_test.dart` 通过（默认 3、范围 2–4、宽屏不受影响）。
- [x] `home_page_refresh_catalog_failure_test.dart` 通过（失败提示且无转圈）。
- [x] 标签分组展开/滚动/跨页返回回归：旧实现失败、修后通过。
- [x] `eh_subscription_panel_regression_test.dart`、`eh_import_button_test.dart` 通过。
- [x] `comic_card_wide_caption_test.dart` 通过。
