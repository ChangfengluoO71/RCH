# 115/夸克重复索引行修复与 MuMu 回归记录（2026-12-28）

## 结论
已按批准的 P0（止血）+ P1（清存量）+ P2（搜索去重）实施并在 MuMu 实测通过；未实施 P3 长期结构重构。
MuMu 数据在更新前已备份到 `/tmp/rch-115-db-before-fix.sqlite`（含凭据，仅本机保留，不要外传）。

## 改动
### P0 阻断 opaque provider ID 进入 library_index
- `app/lib/store/library_index_service.dart`
  - 新增 `usesOpaqueProviderPaths(source)`：115 / quark / baidu / 139。
  - `indexDirSnapshot`、`buildIndexFromSnapshots` 对 opaque 源直接返回，不再把浏览快照里的数字目录 ID/短文件 ID 写入 library_index。
  - `_refreshSourceIndex` 对 opaque 云端源返回 `canonical-index-managed-by-scan`，禁止旧版 `crawlRemoteSource` 整源爬取。
- `app/lib/ui/source_browser.dart`
  - `_usesOpaqueProviderPaths` 复用 `LibraryIndexService.usesOpaqueProviderPaths`。
  - `_list` 仍写 FolderSnapshotStore（保留 provider 路径供封面检测/首文件判定/在线跳转），但 opaque 源不再调用 `indexDirSnapshot`。
  - opaque 源隐藏「生成离线索引」「全量重建索引（联网）」旧入口；`_refreshIndex` 仅切到已发布规范索引的离线浏览；`_rebuildIndexFull` 仅提示由自动扫描维护，不执行旧爬取。
  - 该文件按仓库索引 LF 规范化，实际语义 diff 37 insertions / 9 deletions（不含换行噪声）。
- `app/rust/src/db/mod.rs`
  - `ensure_index_entry_on` 读取 source.type；对 opaque 源仅允许规范逻辑路径（`/源根` 或其子路径），原始 provider ID 直接忽略；显式 parent_path 不在规范命名空间时忽略并按规范 path 推导。
  - 新增 `is_opaque_provider_source_type` / `is_canonical_opaque_logical_path` / `cleanup_opaque_provider_shadow_index_on`。
  - `init_tables` 尾部调用幂等自愈清理：仅删除 opaque 源中 `asset_kind IS NULL AND scan_generation IS NULL AND path NOT LIKE '/%'` 且该源已有规范扫描行（asset_kind/scan_generation 非空、存活）的旧行；保留未扫描旧版本源的合法离线索引与本地源。

### P1 清理已有影子行
- 上述启动自愈在 MuMu 实际执行：删除 115 的 252 条 + quark 的 293 条 = **545 条**；保留阅读记录、书源配置、快照文件（供 UI 使用）、规范行。
- 115 保留 755 行（1 条规范根行 + 343 ContainerDir + 6 PlainDir + 354 ArchiveFile + 51 Other）；quark 保留 294 行（284 ArchiveFile + 4 ContainerDir + 4 PlainDir + 2 Other）。

### P2 搜索过滤去重
- `app/rust/src/api/library.rs` 的 `build_book_query` 在 ORDER BY 前增加：
  `AND (s.type NOT IN ('115','quark','baidu','139') OR li.asset_kind IN ('ArchiveFile','ImageFolder'))`
  - opaque 源只返回可阅读漫画单元：排除 ContainerDir/PlainDir/Other 以及无 asset_kind 的旧影子行；非 opaque 源保持原行为（本地 legacy/WebDAV 等不隐藏）。
  - 同时覆盖 `db_search_books` 与 `db_source_books`。

## 自动化验证
- Rust 单元测试（`CARGO_TARGET_DIR=D:\\rch-p2-target`，offline）：
  - `api::library::tests`：5 passed（含更新后的 `catalog_search_orders_by_display_title_and_dedupes_opaque_container_rows`：ContainerDir+ArchiveFile 只留一条、影子行被排除、本地 legacy 保留、source-scoped 一致）。
  - `ensure_index_entry` 过滤：2 passed（本地既有测试 + 新增 opaque 规范路径保留显式父链/原中文名/asset_kind、自动补规范父链、raw file-fid/dir-fid 被拒绝不落库）。
  - `cleanup_removes_only_opaque_shadow_rows_when_canonical_scan_exists`：1 passed（只删已扫描 opaque 源影子行；保留规范行、未扫描旧 opaque 源行、本地 legacy 行与阅读记录）。
  - `parent_chain_never_resets_existing_hierarchy_for_canonical_paths`：通过。
- `flutter analyze --no-pub`：EXIT=0（无问题）。
- 全量 Flutter 测试（`run_ffi_smoke.py --all` + 新 Windows debug DLL）：**683 passed / 1 skipped，All tests passed**。

## 构建产物
- Android：`app/build/app/outputs/flutter-apk/app-debug.apk`，253,758,751 bytes，sha256 `c2e040864fe8aff08a4a8e9d45ae33bf66b6c0fad2b31da819744f32f4335736`，Android Debug 证书 SHA-256 `0fb1d65a...c0ad`（与已安装版本一致，adb install -r 成功，版本仍 0.7.6+100706）。
- Windows debug：`flutter build windows --debug --no-pub` 成功（36.8s），`rust_lib_app.dll` 56,492,544 bytes，sha256 `125cdeec8cbd439479dfdd2d19931e3092ddf7852fcaffe64a536a6ce51c1f0e`。
- 注意：用户先前打开的桌面 RCH.exe（PID 36028）是旧进程，仍加载旧代码；需重启桌面端才生效，本轮未擅自关闭。

## MuMu 回归（Android 15 / x86_64，22:58–22:09）
1. 更新前 DB：115 1007 行（非规范 252），quark 587 行（非规范 293），总 1594；阅读记录 8。
2. `adb install -r` 后启动：自动迁移清理完成，总行数 **1049**；115 755 / quark 294；`path NOT LIKE '/%'` 0 行；无 SQL/ambiguous/panic/credential/FATAL 日志；书源仍 2 个、阅读记录 8。
3. 跨书源搜索 UI：
   - 修复前 C106 → 7 本；修复后输入 C106 → **2 本**（两个不同 zip 的 ArchiveFile，ContainerDir 与影子行不再出现）。
   - 修复前 001 → 5 本；修复后输入 001 → **1 本**《001 妖刀浩劫.pdf》（原影子重复消除）。
4. 浏览回归：重启后自动/进入书源触发 115 全量扫描 generation 2（Succeeded / Snapshot / run ENUMERATED），扫描后并浏览进入 C106 的 Starship zip 内部（provider path 3502050240473597592）；期间 UI 顶部显示进度、列表正常。浏览后 DB：总行数仍 1049、非规范行仍 0；115 755 行全部为 generation 2，封面任务 ready 354/354。其他操作菜单仅剩 刷新/切换简略列表/按字母/按加入时间，旧索引入口已隐藏。
5. 再次 force-stop + 启动：主页数据/阅读记录保持；自动扫描 generation 3 完成（Succeeded/ENUMERATED），115 行仍 755 且全部 gen3；总行数 1049，非规范行 0，115 封面 ready 354，顶部「空闲, 暂无任务」，logcat 无错误。

## 后续/范围
- 本次未实施 P3（FolderSnapshotStore 双路径字段长期重构）；当前通过 P0 边界隔离已达到不再串表，后续可做结构收敛。
- 未提交、未推送、未发布；未改 115 书源配置/凭据；未触碰真实 Windows 数据库。
