# 跨书源搜索 UI 改版实施与 MuMu 回归（2026-12-28）

## 结论
已按确认方案完成阶段 A（真实总数/搜索历史/直达与退出）+ 阶段 B（封面结果卡、历史页、空态、分页/错误态）并在 MuMu 实测通过。全量 Flutter 测试 688 passed / 1 skipped，flutter analyze 无问题。未提交/未推送/未发布。

## 代码改动
- **Rust** `app/rust/src/api/library.rs`
  - 新增 `BookSearchPageDto { items, total }` 与 `db_search_books_page`；抽取 `build_book_query_parts` 使 count 与分页 items 共用完全相同的 FROM/JOIN/WHERE（含 opaque 可读漫画过滤、query/tags/remote）。
  - `total` 为独立 `SELECT COUNT(*)`，不受 limit/offset 影响；`db_search_books` 保持兼容（返回 page.items）。
  - 修复空标题回退：展示标题/排序使用 `COALESCE(NULLIF(m.title,''), li.name)`，避免 55 条 title='' 的元数据导致卡片空白标题。
  - 新增 `catalog_search_page_total_is_real_count_not_page_length` 测试（fixture total=5、pageSize=2 翻页/越界页 total 恒 5；过滤/书源限定 total 一致）。
- **FRB 绑定**：`flutter_rust_bridge_codegen generate` 更新 `lib/src/rust/api/library.dart`、`frb_generated*.dart`、`rust/src/frb_generated.rs`。
- **Dart 数据/存储**
  - `app/lib/store/library_catalog.dart`：新增 `searchBooksPage`。
  - 新增 `app/lib/store/search_history_store.dart`：本机 app_settings key `crossSourceSearchHistory`，JSON 列表；trim/大小写不敏感去重、最新置顶、最多 12 条；load/record/remove/clear；可注入 reader/writer 供测试。
  - `app/lib/ui/comic_cover.dart`：`ComicCover` 新增可选 `placeholder`；加载中/未命中统一显示搜索卡自定义渐变占位，仍复用原封面缓存/队列；本地源不传 remoteAssetId，避免触发远程 release。
- **Dart UI**
  - `app/lib/ui/global_search.dart`：重写结果组件——顶部真实计数「共 N 本」与「已显示 X / 共 N 本」「已显示全部」；滚动接近底部自动加载下一页 + 页脚；错误态显示重试（不再静默当 0）；空结果态显示说明 + 移除标签/清空；封面卡片（64×88 封面占位/真实封面、收藏角标、RichText 标题弱化扩展名、来源徽标 quark金/115淡紫、末级目录面包屑、#标签 chips、可读/需联网/仅索引文字+颜色 pill、chevron）；支持旧 `search` 注入与新的 `searchPage` 注入。
  - `app/lib/ui/home_page.dart`：删除 `_globalMode/_compactRecentGlobalSearch/_compactRecentQuery` 与搜索范围菜单/本地最近阅读筛选/AdaptiveSearchSummary/旧 `_buildFilterBar`；新增 `compact-search-open` 金色放大镜按钮直达；搜索态 AppBar 标题「跨书源搜索」，右侧变为「退出」胶囊（退出搜索/返回）；自动聚焦；底部 Tab 切换也退出并清空临时输入；搜索框支持 token 标签（淡紫、可单独 × 移除）、输入框清除、IME search 提交；空输入只显示搜索历史（清空/单条删除/空历史插画引导），不发起全量查询；点击历史回填并搜索；提交或点击结果记录历史；宽屏/平板搜索框统一为新跨书源提示且无本地筛选开关，有关键词/标签即显示 GlobalSearchResults。
- **测试**
  - 更新 `app/test/compact_home_search_test.dart`（直达/退出/标签 token/历史/删除清空/滚动/宽屏统一）、`mobile_recent_stats_test.dart`、`adaptive_desktop_tablet_ui_test.dart`、`global_search_request_race_test.dart`（保持通过）。
  - 新增 `app/test/cross_source_search_test.dart`：SearchHistoryStore 去重/上限12/持久化/损坏存储回退；分页 total 不随页大小变化与加载更多收口；空结果 0 本与移除标签/清空；失败错误态与重试。

## 自动化验证
- `cargo test --offline --lib api::library::tests`：6 passed。
- `flutter analyze --no-pub`：No issues found。
- 全量 Flutter 测试（`run_ffi_smoke.py --all`，隔离环境 + 新 Windows debug DLL + fake quark runner）：**688 passed / 1 skipped，All tests passed**（日志 /tmp/rch-ui-full-tests-final.log）。

## 构建产物（最终）
- Android APK：`app/build/app/outputs/flutter-apk/app-debug.apk`，253,777,423 bytes，sha256 `e9c9660924a714f16c28465e4ffb303410945ef8042720380257b3db8eaa7a3d`，同签名 `adb install -r` 到 MuMu 成功（0.7.6+100706）。
- Windows debug：`flutter build windows --debug` 成功；`rust_lib_app.dll` 56,508,928 bytes，sha256 `f6389eb61dace5eb2f5fdbba3b5d55c1e235155c34277cf030517d992d70f416`。

## MuMu 实测（22:51–23:00）
- 安装重启后主页正常；最近页右上角出现金色放大镜（语义「跨书源搜索」）。点击**直接**进入搜索页，无「搜索范围/筛选最近阅读」菜单。
- 搜索态 AppBar 标题「跨书源搜索」；右侧为「退出」按钮（语义「退出搜索」/「退出」）；输入框自动聚焦（XML focused=true），hint「搜索标题、文件名或 #标签」；空状态显示「搜索你的漫画库」引导与功能提示，**没有自动查询、没有 100 本**，底部导航保留。
- 输入 `001` 按键盘搜索：显示「共 1 本」「已显示全部」；卡片语义包含标题《001 妖刀浩劫.pdf》、来源「夸克 · 漫画」、目录「C-藏锋行 248话+番外」、状态「需联网」，页脚「已显示全部 1 本」；无错误日志。输入历史被记录。
- 点击清空：输入框清空并回到历史页，显示「搜索历史」及提交过的 `001`，有单条删除与「清空」、底部提示本机最多 12 条。
- 输入 `C106` 提交：显示「共 2 本」「已显示全部」，两张卡片（两个不同 zip）来源 115、目录「日漫」、状态「需联网」，无 ContainerDir/影子重复；点退出后再次进入，历史仍显示 `C106`、`001`。
- **重启/覆盖安装后**打开搜索：历史仍为 `C106`、`001`；点击历史行 `C106` 自动回填并立即重新搜索，结果仍 2 本。
- 输入公共字符 `0`：显示「共 638 本」「已显示 100 / 共 638 本」（真实总数，不再误报 100）；纵向连续滑动结果列表后，进度变为「已显示 300 / 共 638 本」，总数保持 638，自动分页生效。
- 卡片标题修复验证：搜索 0 时列出 115 的 C102/C106/C94/FF45 等，标题正常显示（不再因空元数据 title 变空白）；封面占位初始字已从语义树排除；截图中封面区域使用渐变书名首字占位（无缓存时）。
- 点击右上角「退出」：回到最近阅读主页，输入框/结果消失；底栏可正常切换；DB `app_settings.crossSourceSearchHistory = ["C106","001"]`；`library_index` 仍为 1049 行、非规范行 0（未破坏上一轮修复）。
- 全程 logcat 无 FATAL/E/flutter/Unhandled/ambiguous/MissingPlugin 错误。

## 未覆盖/说明
- 空结果「移除 #已读」与历史删除/清空按钮在 MuMu 上用单元/Widget 测试覆盖；真机上验证了历史展示、自动回填、退出；未在真机逐个点击删除/清空。
- 未在真机滚动到 638 本末尾确认最后页脚「已显示全部 638 本」；自动加载到 300/638 已确认，单元测试覆盖全量收口。
- 真实封面网络加载/本地缓存命中的视觉呈现未在真机确认（当前卡片显示渐变占位，未额外强制联网）。
- 桌面端未实际重开检查宽屏新搜索样式（Windows debug 构建与全量测试通过）。
