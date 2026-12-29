# 跨书源搜索修复记录（2026-12-28 18:45–18:57）

## 根因
- Rust `app/rust/src/api/library.rs` 的 `build_book_query` 外层 SELECT 展示标题为 `COALESCE(m.title, li.name)`，但 ORDER BY 使用了裸列名 `ORDER BY title COLLATE NOCASE`。
- 查询同时 LEFT JOIN `book_metas m` 与 `read_records r`（两者都有 `title` 列），SQLite 报错 `ambiguous column name: title`。
- `db_search_books`（跨书源搜索）与 `db_source_books`（书源内分页）共用该 builder；Flutter `GlobalSearchResults` 的 catch 静默吞掉异常，UI 退化为「0 本 / 没有匹配的漫画」。

## 修复
- 仅改 ORDER BY：`ORDER BY COALESCE(m.title, li.name) COLLATE NOCASE LIMIT ?{} OFFSET ?{}`。排序键与 SELECT 的展示标题一致；接口、DTO、分页参数与预览 CTE 均未改动。
- 文件：`app/rust/src/api/library.rs`。

## 回归测试
- 新增 `catalog_search_orders_by_display_title_without_ambiguous_title`（`api::library::tests`），内存 SQLite 构造 `book_sources/library_index/book_metas/read_records/tags/sync_devices/remote_scan_*`，覆盖生产同形 preview CTE、display title 排序（meta.title 优先、read_records.title 不劫持排序）、关键词过滤、meta 标题过滤、source_id 限定与缺失书源。
- 修复前运行：FAILED，`ambiguous column name: title`。修复后：`cargo test --offline --lib api::library::tests` → **5 passed; 0 failed**。
- 说明：`cargo test --offline --lib` 并行全量另有 28 项既有失败（全局 DB OnceLock 被其他测试抢先绑定等测试隔离问题，与本次 SQL 无关）；本模块测试全通过。

## 构建产物
- Android：`app/build/app/outputs/flutter-apk/app-debug.apk`，253,755,519 bytes，sha256 `2f84c8a942a386a6c2616d4043b64575d1837b0099b6b3e04eb78b2ab8e09a55`，versionName 0.7.6 / versionCode 100706，Android Debug 证书 SHA-256 `0fb1d65ab4a94b34f16a907c584064f8ca73c1d2655d925ad9bad2c6fba2c0ad`（与此前新装包一致）。
- Windows debug：`app/build/windows/x64/runner/Debug/RCH.exe`（未变，sha256 `c658ef5bf3a3eebd41b26b4e92daf1de748400ded393a39308cdd2ee9653b8b6`）与重新链接的 `rust_lib_app.dll`（56,484,864 bytes，sha256 `1c0681b5e9d7078917536c152fcb671e5d3cdff4f2e42a54c0401567ce3e2601`）；`flutter build windows --debug --no-pub` 成功（34.2s）。

## MuMu 实测（Android 15 / x86_64，127.0.0.1:16384）
- `adb install -r` 新版成功（LastUpdateTime 2026-12-28 18:52:46），版本仍 0.7.6/100706；安装前后应用私有 `files/rch_credentials_v1.enc`（1147 bytes，mtime 15:22）、`library.json` 原样保留，未清数据。
- 冷启动后强制停止再启动：主页阅读记录保留（上次阅读 4.pdf 读到第 5 页等），无 FATAL/E/flutter。
- 搜索范围 → 跨书源搜索：空查询显示「100 本」（分页首页 100 条），结果列表正常出现；输入 `001` 显示「5 本」，列表包含《001 妖刀浩劫.pdf》（本机 / 漫画 / …/001 妖刀浩劫.pdf）以及路径/资产 ID 含 001 的结果；无 ambiguous/SQL/panic/FATAL 日志。
- 未修改/新增 115 书源；未触碰 Windows 真实用户数据；改动未提交、未推送、未发布。
