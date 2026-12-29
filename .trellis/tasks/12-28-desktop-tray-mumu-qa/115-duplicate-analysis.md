# 115 浏览产生重复索引行：根因分析与修复建议

日期：2026-12-28；环境：MuMu 模拟器（Android 15/x86_64），RCH 0.7.6+100706（搜索修复版）。
DB 快照：测试期间从 MuMu 拉取的 cache/RCH/database.db（约 7.8MB）。本次为只读定位，未改动源码、未清理用户数据。

## 1. 现象复核（DB 实证）

- 115 书源：id=115_1798464044546，root=3481445593719506553；扫描状态 Succeeded/Snapshot/gen=1、run=ENUMERATED。
- library_index 中 115 共 1007 行，分两类：
  - 规范扫描行 755 行：path 以 `/3481445593719506553/...` 开头，带 asset_kind/content_fingerprint/scan_generation=1/listing_complete=1。
  - 非规范浏览行 252 行：asset_kind=NULL、content_fingerprint=NULL、scan_generation=NULL、listing_complete=0、hash/sort_key 来自浏览快照；其中 dir 251、file 1。
- 252 行与 FolderSnapshotStore 的 3 个 115 快照**一一对应**：
  - 根目录快照 6 项（3D、AI、日漫、源：E站、画集、韩漫）→ 6 条 path 为数字目录 ID 的 dir 行；parent_id 指向规范 root id，但 root 行本身不存在（与扫描“根目录不入库”一致）。
  - 「日漫」快照 245 项 → 245 条 path 为数字 zip 目录 ID 的 dir 行，全部挂在
    path=3491082995119425384（「日漫」的伪造行，而非规范 id ab2290f7…）下。
  - 进入 C106 的 zip 后新增 1 个快照（1 个内部文件）→ 1 条 path=e50m0byhn8o5jzhro 的 file 行，挂在伪造的 C106 zip 目录行 3502050270244767738 下。
  - 6 + 245 + 1 = 252，完全吻合；时间集中在 21:30:44–21:35:21（浏览根目录/日漫/进入 C106 时）。
- C106 搜索返回 7 条，拆分为：
  - 规范行 4 条：2 个 C106 zip 各有一条 ContainerDir（path=/…/C106….zip）和一条 ArchiveFile（path=/…/C106….zip/C106….zip）。
  - 伪造行 3 条：Maruantei 的目录行+文件行（3502050270244767738 / e50m0byhn8o5jzhro），以及 Starship 的目录行（3502050240473597592）。
- 规范计数/封面只认 asset_kind（ArchiveFile/ImageFolder），所以 UI 书源计数仍是 354；跨书源搜索 SQL 没有过滤 asset_kind，直接读出所有 library_index 行，因此暴露伪造行并重复。

## 2. 写入链路（根因）

两套路径命名空间混用同一张 library_index：

1. 在线浏览写入：`app/lib/ui/source_browser.dart` 的 `_list` 在每次远程列表成功后构造 `FolderSnapshotEntry(name, path: e.path, isDir, size)` 并调用
   `FolderSnapshotStore.instance.put(source, path, snap)` 与 `LibraryIndexService.indexDirSnapshot(widget.source, path, snap)`（约 902–922 行）。
   对 115/quark/baidu/139 等 opaque provider（代码里的 `_usesOpaqueProviderPaths`），`e.path` 是 provider 素材 ID/数字目录 ID；`path` 当前目录参数也是 provider path。真正用于 UI/记录/扫描的规范逻辑路径由 `_logicalPathOf`（`sourceBrowserEntryPath`，约 228–242、371 行）生成，形如 `/rootId/日漫/xxx.zip`。
2. 转发：`LibraryIndexService.indexDirSnapshot`（`app/lib/store/library_index_service.dart` 149–174 行）把每个原始 `e.path` 作为 `path`、把原始当前目录 `path` 作为 `parentPath`，调用 Rust `dbEnsureIndexEntries`。
3. Rust 落库：`db::ensure_index_entry_on`（`app/rust/src/db/mod.rs` 3263–3335 行）把输入直接当规范路径：
   - `library_index_id(fp, normalize_index_path(path))` 生成 id（`fp|raw-provider-id`），与规范行 `fp|/rootId/日漫/...` 的 id 不同，不会冲突合并，只新增。
   - `parentPath` 同样按原始 provider id 处理，`ensure_parent_chain_on` 再补出/复用伪造父行，于是形成第二棵影子树。
   - `upsert_library_index_on`（3145 行起）插入 asset_kind=NULL、hash/sort_key 按浏览快照生成的行；扫描 upsert 不会按路径合并，只按 id 冲突。
4. 快照被二次消费也会重建影子行：
   - `LibraryIndexService.buildIndexFromSnapshots`（约 178–207 行）遍历 FolderSnapshotStore 的原始 provider 路径再次调用 `indexDirSnapshot`；
   - 触发入口包括书源页「其他操作 → 生成离线索引」（`source_browser.dart _refreshIndex` 约 1288–1290 行）和 `SyncEngine.refreshCatalogIndexes` 对非本地源调用 `buildIndexFromSnapshots`（`sync_engine.dart` 约 448–467 行）。
   - 因此只删 DB 行不修写入，下一次浏览/生成离线索引/同步刷新会重新长出来。
5. 其他潜在入口：`LibraryIndexService.ensureIndexed`（recordRead/tag 触及即补用，`library_store.dart` 885 行）与批量标签写索引（约 1785–1825 行）也把调用方 path 直接交给同一个 Rust 函数；只要调用方传的是 provider ID，同样会生成影子行。P2 规范记录/Rust 扫描路径是 `/` 开头，因此当前主来源是浏览快照。
6. 搜索放大：`app/rust/src/api/library.rs build_book_query`（约 803–906 行）没有 asset_kind/可读漫画过滤；规范化模型中一个 zip 合法地有 ContainerDir+ArchiveFile 两行同名记录，所以即使清掉影子行，C106 仍是 4 条（2 zip ×2），需额外决定搜索是否排除 ContainerDir/去重。

## 3. 修复/优化方案（建议）

### P0 止血（根因修复，优先）
- 浏览阶段不再向规范 library_index 写入 opaque provider 路径：
  - 在 `source_browser._list` 对 opaque provider（115/quark/baidu/139）跳过 `LibraryIndexService.indexDirSnapshot`；FolderSnapshotStore 仍保留原始 provider 路径供封面/首文件检测/在线跳转使用，二者解耦。
  - `buildIndexFromSnapshots` 对 opaque provider 不再按原始快照重建索引；书源页「生成离线索引」改为只展示/复用已发布的规范索引，或触发 RemoteScanCoordinator 的规范扫描。SyncEngine 的远程分支同理。
  - 明确规范：远程规范 library_index 只由 `remote_scan/persistence.rs` 的扫描发布写入；legacy `dbEnsureIndexEntries` 只服务本地源/自描述路径源。
- Rust 边界保底：`ensure_index_entry_on` 在写入前校验：
  - 对已知 opaque 类型（115/quark/baidu/139）只接受以规范化源根开头的逻辑路径；对原始 provider ID（纯数字、短 pickcode 等）直接忽略并返回（或记录诊断），绝不生成新 id 行。
  - 如需保留“浏览即索引”，可先从 `remote_scan_directory_route(provider_path→logical_path)` 与 `remote_asset_route(provider_id/provider_file_id→logical_path)` 反查规范路径；查不到则跳过，不能用原始 ID 落库。
- 回归测试：
  - Rust：opaque 源传 raw provider path 不新增行；合法逻辑路径/本地源行为不变；resolve 命中时落到规范 id。
  - Dart：浏览 115 后 library_index 只保留扫描发布行；生成离线索引/同步刷新不复活影子行。
- 注意：不要简单把浏览行 upsert 到规范 id。现有 `upsert_library_index_on` 会把 size/modified_at/cover_path/hash 覆盖成浏览快照值（115 内部文件快照 size 为 null），可能重新触发 cover_size_missing；且会让进行中扫描未发布的目录提前进入 library_index，破坏 P2 的发布边界。若必须支持“扫描关闭时浏览即索引”，应另设 canonical-aware 的只补缺/不覆盖字段写入（COALESCE 保留规范化字段），并配套测试，不建议本轮直接复用旧 upsert。

### P1 清存量（一次性修复/迁移）
- 仅删除可判定的影子行：opaque 源且 scan_generation IS NULL、asset_kind IS NULL、path 不以规范根 `/` 开头（且引用计数/封面没有合法归属）的行；按 id 集合在同一迁移事务里删除，并清理 orphan remote_cover_*/listing 等若存在。
- MuMu 本次实测数据：对 115_1798464044546 删除上述 252 行即可；规范 755 行、quark 587 行、阅读记录/书签/封面任务不动。删除前备份 DB。
- 校验：总行数 1007→755；115 非规范行 0；搜索 C106 7→4（仅剩规范 ContainerDir+ArchiveFile）；重启与再次浏览根目录/日漫不重新生成。
- 迁移应对旧版本升级友好：先确保该源已有规范扫描（或触发重新扫描）再清理，避免早期未扫描用户丢离线目录。

### P2 搜索/展示优化（独立于 P0）
- 跨书源搜索只返回可阅读漫画单元：排除 ContainerDir（115 zip 容器本身）或按容器路径去重，仅保留内部 ArchiveFile；ImageFolder/本地可读类型保留。预期 C106 从 4→2，且去重后不受资产排序影响。
- 若希望保留“目录即结果”，可在 UI 层按容器归并并标注来源，而非返回同名两条。
- 添加 SQL/FFI 回归用例：一个 zip（ContainerDir+ArchiveFile）搜索只出一条；无 asset_kind 的旧行不被误当漫画。

### P3 长期结构优化
- FolderSnapshotStore 明确区分 providerPath 与 logicalPath（例如条目同时保存 both，目录 key 保留 provider，索引映射用 logical）；parentDirOf/ensureIndexed 按逻辑路径命名空间匹配，避免再次串表。
- 统一浏览、扫描、同步、搜索的路径契约测试；在 docs/ADR 记录“opaque provider 的 provider ID 绝不进入 library_index.path”。
- 可观测性：Rust 边界拒绝非法 path 时写结构化诊断（debugPrint/counter），便于发现未来新调用点。

## 4. 本轮未做

- 未修改任何源码；未删除/修改 MuMu 上的 252 行或快照；未改 115 书源配置/凭据；未重装应用。
