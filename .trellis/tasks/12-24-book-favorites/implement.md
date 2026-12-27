# 漫画收藏功能实现

## 数据模型
- 复用现有 `tags` / `book_tags`，把「收藏」作为保留标签（`TagRepository.favoriteTagName`、`favoriteTagId`、`isFavoriteTagName`），不新增表、同步实体或 `is_favorite` 字段。
- `TagRepository` 增加缓存的 `favoriteBookKeys` / `isFavoriteBook` / `linkFavorite` / `unlinkFavorite` / `unlinkMany`；`load()` / `loadFromSqlite()` 后自动 `_ensureFavoriteTag()`，同步端误删也能补回。
- `rename` / `delete` / 标签补全过滤掉保留标签；`LibraryStore.renameTag` / `deleteTag` 同样保护，误删不会影响收藏数据。
- 和「已读」一致：收藏只写关联，不写 `BookMeta.tags`；旧 `BookMeta.tags` 里的 `收藏` 在批量操作时会持久清除；详情普通标签和批量标签建议隐藏保留标签。

## 交互
- 详情页 `book_detail_page.dart`：新增 `book-favorite-toggle` 按钮，未收藏「收藏」、已收藏绿色「已收藏」，点击即时持久化。
- 角标 `comic_cover.dart`：`kFavoriteAccentColor = Color(0xFF3E8E5A)`、`FavoriteBookmarkBadge`（绿色圆角块 + 白色书签、`IgnorePointer`），`ComicCard.isFavorite` 控制显示；列表行展示小书签图标。
- 书源页 `source_browser.dart`：页面监听 `[LibraryStore, TagRepository]`，一次计算收藏集合下传；批量选择工具条/菜单新增「加入收藏」「取消收藏」，复用 `collectBatchTagTargets`、`ForegroundWorkCoordinator` 和 `LibraryStore.batchFavorite`，支持文件夹递归与进度/结果反馈。
- 首页 `home_page.dart`：最近/历史、本地结果、继续阅读、标签详情卡片传入收藏状态；标签管理置顶 `tag-favorite-pinned` 行（绿色书签 + `收藏 (N 本 · M 次阅读)`），普通标签列表不再重复显示；收藏详情使用专属标题。
- 全局搜索 `global_search.dart`：监听 `TagRepository`，收藏结果标题前显示书签图标。
- `LibraryStore.batchFavorite` / `setFavorite`：`setFavorite` 立即更新内存并走正常防抖落盘；批量收藏走 `_batchTag` 的 `link` 分支，取消收藏走 `dbUnlinkTag`，保留标签永远不写 `meta.tags`。

## 测试与实机验证
- 新增 `app/test/favorite_feature_test.dart`：保留标签不可改名/删除、缓存收藏键集合、详情页切换按钮、`ComicCard` 角标渲染。
- `flutter analyze --no-pub` 无问题；Flutter 全量 671 通过 / 1 跳过；Rust lib（隔离 APPDATA）627 通过 / 6 忽略。
- MuMu（Android x86_64 debug APK，115 真实书源）实测：
  - 长按封面 → 「是否进入漫画详情？」→ 进入详情 → 点「收藏」变绿「已收藏」；返回封面出现左上角绿色书签角标；
  - 标签管理顶部显示绿色「收藏 (1 本 · 0 次阅读)」行，点进去只显示收藏的漫画并带角标；取消收藏后变为「收藏 (0 本 · 0 次阅读)」，详情显示没有匹配的漫画；
  - 批量选择菜单存在「批量打标签 / 加入收藏 / 取消收藏」；对 115 单本目录批量加入后封面出现角标，再批量取消后角标消失；
  - 重启应用后收藏与取消状态保持。
- 未逐屏实机验证：首页最近/历史、继续阅读和全局搜索的收藏角标（代码已接入，页面级收藏集合共用同一数据源）。
