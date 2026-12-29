import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show PlatformInt64Util;
// Library Index 生成服务（ADR-020/021）。
//
// 职责：把书源的物理资产（本地目录树 / 云端目录树）扫描成 library_index
// 条目并落 SQLite。只写 path/size/mtime/cover_ref（物理发现层），
// 绝不触碰 book_metas / read_records（用户认知层）。

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:app/src/rust/api/db.dart' as frb;
import 'package:app/src/rust/api/library.dart' as frblib;
import 'package:app/store/folder_snapshot_store.dart';
import 'package:app/store/foreground_work_coordinator.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:app/store/models.dart';
import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart'
    show VoidCallback, debugPrint, kProfileMode;

typedef SourceIndexRefreshResult = ({
  int entries,
  String message,
  bool changed,
  String revision,
  List<String> bookKeys,
});

class LibraryIndexService {
  LibraryIndexService._();
  static final LibraryIndexService instance = LibraryIndexService._();

  /// 115/夸克/百度/移动云盘以 opaque provider ID（数字目录 ID、短文件 ID）
  /// 作为网络访问路径；其规范 library_index 只由 remote_scan 发布，浏览快照中
  /// 的 provider ID 绝不能当索引路径写入。
  static bool usesOpaqueProviderPaths(BookSource source) =>
      source.isBaidu || source.is115 || source.isQuark || source.isMobile139;

  final Map<String, _SourceRefreshFlight> _sourceRefreshFlights = {};

  static void _logProfileTiming(
    String phase,
    Stopwatch stopwatch, {
    int? entries,
  }) {
    if (!kProfileMode) return;
    debugPrint(
      '[performance] phase=$phase elapsed_ms=${stopwatch.elapsedMilliseconds}'
      '${entries == null ? '' : ' entries=$entries'}',
    );
  }

  /// 与 SourceBrowser 一致的漫画扩展名清单。
  static const List<String> comicExts = [
    '.cbz',
    '.zip',
    '.epub',
    '.cb7',
    '.7z',
    '.cbt',
    '.tar',
    '.pdf',
    '.cbr',
    '.rar',
    '.mobi',
    '.azw',
    '.azw3',
  ];

  static const List<String> _folderImageExts = [
    '.jpg',
    '.jpeg',
    '.png',
    '.webp',
    '.gif',
    '.bmp',
    '.avif',
  ];

  static bool isComicPath(String path) {
    final lower = path.toLowerCase();
    return comicExts.any(lower.endsWith);
  }

  /// 索引路径规范化（ADR-028 §12.4）：`\`→`/`、Windows 盘符小写、去尾斜杠（根 `/` 保留）。
  /// 必须与 Rust `db::normalize_index_path` 完全一致，否则两端 book_id/parent_id 不一致。
  static String normalizeIndexPath(String path) {
    var s = path.trim().replaceAll('\\', '/');
    while (s.endsWith('/') && s.length > 1) {
      s = s.substring(0, s.length - 1);
    }
    if (s.length >= 2 && s.codeUnitAt(1) == 0x3A /* ':' */ ) {
      final first = s.substring(0, 1).toLowerCase();
      s = '$first${s.substring(1)}';
    }
    return s;
  }

  static String _parentIndexPath(String path) {
    final separator = path.lastIndexOf('/');
    if (separator < 0) return '';
    if (separator == 0) return '/';
    return path.substring(0, separator);
  }

  /// 稳定条目 id：`sha256(fingerprint + "|" + normalizeIndexPath(path))`，
  /// 与 Rust `db::library_index_id` 一致。
  static String libraryIndexId(String fingerprint, String path) => sha256
      .convert(utf8.encode('$fingerprint|${normalizeIndexPath(path)}'))
      .toString();

  /// 目录变化指纹：按 path 排序聚合条目字段的 sha256（判断是否需要重新写入）。
  static String rootHashOf(List<frb.LibraryIndexDto> entries) {
    final lines =
        entries
            // 含条目 id：book_id 规范化规则变更（ADR-028 §12.4）后旧 id 不再匹配，
            // rootHash 变化会触发一次重写，自动把旧 raw-path id 迁移为新 id。
            .map(
              (e) =>
                  '${e.id}|${e.path}|${e.entryType}|${e.name}|${e.size}|${e.modifiedAt}'
                  '${e.assetKind == null ? '' : '|${e.assetKind}'}',
            )
            .toList()
          ..sort();
    return sha256.convert(utf8.encode(lines.join('\n'))).toString();
  }

  /// 触及即补：缓存/已读/标签过的书自动入离线索引（本地 upsert，零网络）。
  /// ADR-029：即使未生成全量索引，被标记/读/缓存过的书也能出现在离线列表并随同步传播。
  static Future<void> ensureIndexed(
    BookSource source,
    String path, {
    String? name,
    String entryType = 'file',
  }) async {
    try {
      await frb.dbEnsureIndexEntry(
        sourceId: source.id,
        path: path,
        entryType: entryType,
        name: name ?? path.split(RegExp(r'[\\/]')).last,
        // ADR-029：扁平路径源（夸克/115）从浏览快照反查父目录，避免层级挂错；
        // 层级路径源无快照时回退为 None（Rust 从 path 推导）。
        parentPath: FolderSnapshotStore.instance.parentDirOf(source, path),
      );
    } catch (_) {
      // 补条目失败不影响主流程
    }
  }

  /// 浏览即索引：把在线浏览到的目录直接子项写入索引（含父链；本地，零网络）。
  /// 仅适用于本地/非 opaque 路径源；opaque 源的规范索引由 remote_scan 发布，
  /// 浏览快照仍保留 provider 路径供封面检测，但不再写入 library_index。
  static Future<void> indexDirSnapshot(
    BookSource source,
    String path,
    List<FolderSnapshotEntry> entries,
  ) async {
    if (usesOpaqueProviderPaths(source)) return;
    try {
      await frb.dbEnsureIndexEntries(
        sourceId: source.id,
        entries: entries
            .map(
              (e) => frb.IndexEntryInput(
                path: e.path,
                entryType: e.isDir ? 'dir' : 'file',
                name: e.name,
                // 2026-09-22：此前写死 null ✗ ⇒ 封面管线拿不到大小（cover_size_missing）。
                // 远端列表（WebDAV getcontentlength 等）本来就给了 size，这里必须落库。
                size: e.size == null ? null : PlatformInt64Util.from(e.size!),
                modifiedAt: null,
                // ADR-029：显式父目录 = 浏览时的当前目录（扁平路径源关键）
                parentPath: path,
              ),
            )
            .toList(),
      );
    } catch (_) {}
  }

  /// 本地化生成：从 FolderSnapshotStore 已有浏览快照构建索引（零网络请求）。
  /// ADR-029：替代"全量爬云端树"的默认行为；未浏览过的目录保持在线浏览。
  static Future<int> buildIndexFromSnapshots(
    BookSource source, {
    bool trackLongTask = true,
  }) async {
    if (usesOpaqueProviderPaths(source)) return 0;
    Future<int> build() async {
      final folders = FolderSnapshotStore.instance.foldersFor(source);
      var n = 0;
      for (final e in folders.entries) {
        await indexDirSnapshot(source, e.key, e.value);
        n += e.value.length;
      }
      if (folders.isNotEmpty) {
        final indexed = await frb.dbLoadLibraryIndexForSource(
          sourceId: source.id,
        );
        final rootHash = rootHashOf(indexed);
        final previous = await frb.dbGetSourceSnapshot(sourceId: source.id);
        if (previous?.rootHash != rootHash ||
            previous?.entryCount != indexed.length) {
          await frb.dbSetSourceSnapshot(
            sourceId: source.id,
            lastScanTime: DateTime.now().millisecondsSinceEpoch,
            entryCount: indexed.length,
            rootHash: rootHash,
          );
        }
      }
      return n;
    }

    if (!trackLongTask) return build();
    return await LongTaskRegistry.instance.tryRun<int>(
          kind: 'source_snapshot_index',
          label: '${source.type} 书源快照索引',
          phase: '整理已浏览目录快照',
          action: (_) => build(),
        ) ??
        0;
  }

  /// Refresh local filesystem indexes and persisted remote snapshots. This is
  /// the snapshot phase used by automatic scraping; it never lists a remote
  /// source or creates a remote source session.
  Future<({int sources, int changed, String revision, List<String> bookKeys})>
  refreshCatalogSnapshots({
    required List<BookSource> sources,
    required String trigger,
    bool background = false,
  }) async {
    final stopwatch = Stopwatch()..start();
    final changedKeys = <String>{};
    final revisions = <String>[];
    var changedSources = 0;
    final sourceList = List<BookSource>.from(sources);
    for (final source in sourceList) {
      if (background) {
        await ForegroundWorkCoordinator.instance.waitForMaintenanceTurn();
      }
      try {
        final result = source.isLocalFs
            ? await refreshSourceIndex(
                source: source,
                force: false,
                trackLongTask: false,
              )
            : await _refreshPersistedRemoteSnapshot(source);
        if (result.changed) changedSources++;
        revisions.add('${source.id}:${result.revision}');
        changedKeys.addAll(result.bookKeys);
        await frb.dbRecordCatalogRevision(
          scope: 'source:${source.id}',
          revision: result.revision,
          changedBookKeysJson: jsonEncode(result.bookKeys),
        );
      } catch (_) {
        revisions.add('${source.id}:error');
      }
    }
    revisions.sort();
    final revision = sha256
        .convert(utf8.encode(revisions.join('\n')))
        .toString();
    final allKeys = changedKeys.toList()..sort();
    await frb.dbRecordCatalogRevision(
      scope: 'global',
      revision: revision,
      changedBookKeysJson: jsonEncode(allKeys),
    );
    _logProfileTiming(
      'catalog_snapshot_refresh',
      stopwatch,
      entries: sourceList.length,
    );
    return (
      sources: sourceList.length,
      changed: changedSources,
      revision: revision,
      bookKeys: allKeys,
    );
  }

  Future<
    ({
      int entries,
      String message,
      bool changed,
      String revision,
      List<String> bookKeys,
    })
  >
  _refreshPersistedRemoteSnapshot(BookSource source) async {
    final previous = await frb.dbGetSourceSnapshot(sourceId: source.id);
    await buildIndexFromSnapshots(source, trackLongTask: false);
    final indexed = await frb.dbLoadLibraryIndexForSource(sourceId: source.id);
    final revision = rootHashOf(indexed);
    final changed =
        previous?.rootHash != revision ||
        previous?.entryCount != indexed.length;
    final keys = indexed
        .where((e) => e.entryType == 'file' && !e.deleted)
        .map((e) => bookKeyOf(source.type, source.id, e.path))
        .toList();
    return (
      entries: indexed.length,
      message: changed ? '已从本地快照生成索引' : '目录无变化',
      changed: changed,
      revision: revision,
      bookKeys: changed ? keys : const <String>[],
    );
  }

  /// 条目元数据哈希（Phase 5.0）：sha256(path|name|type|size|mtime），
  /// 用于增量检测与"同 path 不同 metadata → LWW"判定；**不是漫画内容哈希**。
  static String entryHashOf({
    required String path,
    required String name,
    required String entryType,
    int? size,
    int? modifiedAt,
    String? assetKind,
  }) => sha256
      .convert(
        utf8.encode(
          '${normalizeIndexPath(path)}|$name|$entryType|$size|$modifiedAt'
          '${assetKind == null ? '' : '|$assetKind'}',
        ),
      )
      .toString();

  /// 扫描本地/SMB 目录树 → 索引条目（根目录本身不入库）。
  ///
  /// - `previous`：上一次索引（可选）。非 force 时，目录 mtime 未变的子树跳过遍历，
  ///   旧条目原样保留（增量；新增/删除/改名会改变目录 mtime，内容编辑需 force 全量）。
  static Future<List<frb.LibraryIndexDto>> scanLocalSource({
    required String sourceId,
    required String fingerprint,
    required String rootPath,
    List<frb.LibraryIndexDto>? previous,
    bool force = false,
  }) async {
    final stopwatch = Stopwatch()..start();
    final now = DateTime.now().millisecondsSinceEpoch;
    final entries = <frb.LibraryIndexDto>[];
    final root = Directory(rootPath);
    if (!await root.exists()) {
      _logProfileTiming('local_index_scan', stopwatch, entries: 0);
      return entries;
    }
    final rootId = libraryIndexId(fingerprint, rootPath);
    final unclassifiedSubtrees = <String>{};
    final previousEntriesByPath = <String, frb.LibraryIndexDto>{};
    final previousChildrenByParent = <String, List<frb.LibraryIndexDto>>{};
    for (final entry in previous ?? const <frb.LibraryIndexDto>[]) {
      final indexedPath = normalizeIndexPath(entry.path);
      previousEntriesByPath[indexedPath] = entry;
      final parentPath = _parentIndexPath(indexedPath);
      if (parentPath.isNotEmpty) {
        previousChildrenByParent
            .putIfAbsent(parentPath, () => <frb.LibraryIndexDto>[])
            .add(entry);
      }
      if (entry.assetKind != null) continue;
      var path = indexedPath;
      while (path.isNotEmpty) {
        unclassifiedSubtrees.add(path);
        final parent = _parentIndexPath(path);
        if (parent.isEmpty || parent == path) break;
        // Keep the Windows drive root intact while marking all indexed parents.
        if (parent.endsWith(':')) {
          unclassifiedSubtrees.add(parent);
          break;
        }
        path = parent;
      }
    }
    final prevDirs = <String, int>{
      for (final e in previous ?? const <frb.LibraryIndexDto>[])
        if (e.entryType == 'dir' && e.assetKind != null && e.modifiedAt != null)
          normalizeIndexPath(e.path): e.modifiedAt!,
    };

    void appendPreviousSubtree(String subtreePath) {
      final pending = <String>[subtreePath];
      while (pending.isNotEmpty) {
        final currentPath = pending.removeLast();
        final current = previousEntriesByPath[currentPath];
        if (current != null) entries.add(current);
        for (final child
            in previousChildrenByParent[currentPath] ??
                const <frb.LibraryIndexDto>[]) {
          pending.add(normalizeIndexPath(child.path));
        }
      }
    }

    Future<void> walk(Directory dir, String parentId) async {
      final dirPath = dir.path;
      final indexedDirPath = normalizeIndexPath(dirPath);
      final isRoot = dirPath == root.path;
      String myId = rootId;
      if (!isRoot) {
        myId = libraryIndexId(fingerprint, dirPath);
        if (!force &&
            prevDirs.containsKey(indexedDirPath) &&
            !unclassifiedSubtrees.contains(indexedDirPath)) {
          final st = await dir.stat();
          if (st.modified.millisecondsSinceEpoch == prevDirs[indexedDirPath]) {
            // 子树未变：原样保留旧条目（含 dir 自身与子级），不再遍历
            appendPreviousSubtree(indexedDirPath);
            return;
          }
        }
      }
      final children = await dir.list(followLinks: false).toList();
      var hasArchive = false;
      var hasImage = false;
      for (final e in children) {
        final path = e.path;
        final name = path.split(Platform.pathSeparator).last;
        if (e is Directory) {
          await walk(e, myId);
        } else if (e is File) {
          if (isComicPath(path)) hasArchive = true;
          final lowerName = name.toLowerCase();
          final isFolderBookImage =
              !name.startsWith('.') &&
              !name.startsWith('__MACOSX') &&
              !lowerName.contains('__macosx') &&
              !lowerName.endsWith('.ds_store') &&
              _folderImageExts.any(lowerName.endsWith);
          if (isFolderBookImage) hasImage = true;
          if (!isComicPath(path)) continue;
          final st = await e.stat();
          entries.add(
            frb.LibraryIndexDto(
              id: libraryIndexId(fingerprint, path),
              sourceId: sourceId,
              parentId: myId,
              name: name,
              path: path,
              entryType: 'file',
              assetKind: 'ArchiveFile',
              size: st.size,
              modifiedAt: st.modified.millisecondsSinceEpoch,
              coverPath: null,
              hash: entryHashOf(
                path: path,
                name: name,
                entryType: 'file',
                size: st.size,
                modifiedAt: st.modified.millisecondsSinceEpoch,
                assetKind: 'ArchiveFile',
              ),
              updatedAt: now,
              deleted: false,
            ),
          );
        }
      }
      if (!isRoot) {
        final dirStat = await dir.stat();
        final dirMtime = dirStat.modified.millisecondsSinceEpoch;
        final name = dirPath.split(Platform.pathSeparator).last;
        final assetKind = hasArchive
            ? 'ContainerDir'
            : hasImage
            ? 'ImageFolder'
            : 'PlainDir';
        entries.add(
          frb.LibraryIndexDto(
            id: myId,
            sourceId: sourceId,
            parentId: parentId,
            name: name,
            path: dirPath,
            entryType: 'dir',
            assetKind: assetKind,
            size: null,
            modifiedAt: dirMtime,
            coverPath: null,
            hash: entryHashOf(
              path: dirPath,
              name: name,
              entryType: 'dir',
              modifiedAt: dirMtime,
              assetKind: assetKind,
            ),
            updatedAt: now,
            deleted: false,
          ),
        );
      }
    }

    await walk(root, rootId);
    _logProfileTiming('local_index_scan', stopwatch, entries: entries.length);
    return entries;
  }

  /// 枚举云端书源目录树（BFS）。
  /// - 复用 FolderSnapshotStore：非 force 时已缓存目录不发请求（增量）；
  /// - 每目录 250ms 节流，规避 WAF/限流（115 教训）。
  static Future<List<frb.LibraryIndexDto>> crawlRemoteSource({
    required BookSource source,
    required String fingerprint,
    required Future<List<FolderSnapshotEntry>> Function(String path) listRemote,
    bool force = false,
  }) async {
    final now = DateTime.now().millisecondsSinceEpoch;
    final entries = <frb.LibraryIndexDto>[];
    final visited = <String>{};
    final root = source.effectiveRootPath;
    final queue = <String>[root.isEmpty ? '/' : root];

    while (queue.isNotEmpty) {
      final dirPath = queue.removeAt(0);
      if (visited.contains(dirPath)) continue;
      visited.add(dirPath);

      final cached = FolderSnapshotStore.instance.entriesFor(source, dirPath);
      List<FolderSnapshotEntry> list;
      if (!force && cached != null) {
        list = cached;
      } else {
        list = await listRemote(dirPath);
        FolderSnapshotStore.instance.put(source, dirPath, list);
        await Future<void>.delayed(const Duration(milliseconds: 250));
      }

      final parentId = libraryIndexId(fingerprint, dirPath);
      for (final e in list) {
        final id = libraryIndexId(fingerprint, e.path);
        // 漫画判定同时看 path 与 name：115/quark 等 id-path 源的浏览路径是内部素材
        // id（无扩展名），只有 name 带扩展名；webdav/sftp/local 的 path 自带扩展名。
        final comicName = isComicPath(e.name);
        if (e.isDir) {
          entries.add(
            frb.LibraryIndexDto(
              id: id,
              sourceId: source.id,
              parentId: parentId,
              name: e.name,
              path: e.path,
              entryType: 'dir',
              assetKind: null,
              size: null,
              modifiedAt: null,
              coverPath: null,
              hash: entryHashOf(path: e.path, name: e.name, entryType: 'dir'),
              updatedAt: now,
              deleted: false,
            ),
          );
          // 漫画包型目录（115 把 zip 漫画当文件夹）：收为条目即可（供离线识别与
          // 墓碑匹配），不递归进入内部（内部是图片，索引无意义且浪费网盘请求）。
          if (!comicName && !visited.contains(e.path)) queue.add(e.path);
        } else if (isComicPath(e.path) || comicName) {
          entries.add(
            frb.LibraryIndexDto(
              id: id,
              sourceId: source.id,
              parentId: parentId,
              name: e.name,
              path: e.path,
              entryType: 'file',
              assetKind: null,
              size: null,
              modifiedAt: null,
              coverPath: null,
              hash: entryHashOf(path: e.path, name: e.name, entryType: 'file'),
              updatedAt: now,
              deleted: false,
            ),
          );
        }
      }
    }
    return entries;
  }

  /// 刷新某书源目录索引。
  ///
  /// - 本地/SMB：直接扫描文件树；
  /// - 云端：`listRemote` 提供目录列表（调用方按书源类型建会话）；
  /// - `force=false` 且 root_hash 未变 → 不写库直接返回"无变化"。
  Future<SourceIndexRefreshResult> refreshSourceIndex({
    required BookSource source,
    bool force = false,
    Future<List<FolderSnapshotEntry>> Function(String path)? listRemote,
    bool trackLongTask = true,
  }) {
    final flight = _sourceRefreshFlights.putIfAbsent(
      source.id,
      _SourceRefreshFlight.new,
    );
    return flight.request(
      force: force,
      taskRegistry: trackLongTask ? LongTaskRegistry.instance : null,
      taskLabel: '${source.type} 书源目录索引',
      refresh: () => _refreshSourceIndex(
        source: source,
        force: force,
        listRemote: listRemote,
      ),
      onIdle: () {
        if (identical(_sourceRefreshFlights[source.id], flight)) {
          _sourceRefreshFlights.remove(source.id);
        }
      },
    );
  }

  Future<SourceIndexRefreshResult> _refreshSourceIndex({
    required BookSource source,
    required bool force,
    Future<List<FolderSnapshotEntry>> Function(String path)? listRemote,
  }) async {
    if (!source.isLocalFs && usesOpaqueProviderPaths(source)) {
      return (
        entries: 0,
        message: '该云端书源由自动扫描维护规范索引，不再从浏览快照或整源爬取重建',
        changed: false,
        revision: 'canonical-index-managed-by-scan',
        bookKeys: <String>[],
      );
    }
    final fp = await frb.dbGetSourceFingerprint(sourceId: source.id);
    if (fp == null || fp.isEmpty) {
      return (
        entries: 0,
        message: '书源缺少 fingerprint，无法建立索引',
        changed: false,
        revision: 'missing-fingerprint',
        bookKeys: <String>[],
      );
    }

    final List<frb.LibraryIndexDto> entries;
    if (source.isLocalFs) {
      final previous = await frb.dbLoadLibraryIndexForSource(
        sourceId: source.id,
      );
      // ADR-028 §12.4 迁移：旧 raw-path id 与新规范化 id 不一致 → 强制全量重扫，
      // 否则增量扫描会原样保留旧 id 子树，两端 book_id/parent_id 仍对不上。
      final schemeChanged =
          previous.isNotEmpty &&
          previous.any((e) => e.id != libraryIndexId(fp, e.path));
      entries = await scanLocalSource(
        sourceId: source.id,
        fingerprint: fp,
        rootPath: source.path,
        previous: previous,
        force: force || schemeChanged,
      );
    } else {
      if (listRemote == null) {
        return (
          entries: 0,
          message: '云端书源需要目录列表回调',
          changed: false,
          revision: 'remote-refresh-not-allowed',
          bookKeys: <String>[],
        );
      }
      entries = await crawlRemoteSource(
        source: source,
        fingerprint: fp,
        listRemote: listRemote,
        force: force,
      );
    }

    final rootHash = rootHashOf(entries);
    if (!force) {
      final snap = await frb.dbGetSourceSnapshot(sourceId: source.id);
      final live = await frblib.dbSourceIndexCount(sourceId: source.id);
      // ADR-028 §12.5：rootHash 相同但 live 行数对不上（例如同步墓碑软删后）
      // 必须重写索引，否则本地索引永远停留在"已删除"状态。
      if (snap?.rootHash == rootHash && live == entries.length) {
        return (
          entries: 0,
          message: '目录无变化',
          changed: false,
          revision: rootHash,
          bookKeys: const <String>[],
        );
      }
    }

    final persistStopwatch = Stopwatch()..start();
    await frb.dbReplaceSourceLibraryIndex(
      sourceId: source.id,
      entries: entries,
    );
    await frb.dbSetSourceSnapshot(
      sourceId: source.id,
      lastScanTime: DateTime.now().millisecondsSinceEpoch,
      entryCount: entries.length,
      rootHash: rootHash,
    );
    _logProfileTiming(
      'local_index_persist',
      persistStopwatch,
      entries: entries.length,
    );
    final keys = entries
        .where((e) => e.entryType == 'file' && !e.deleted)
        .map((e) => bookKeyOf(source.type, source.id, e.path))
        .toList();
    return (
      entries: entries.length,
      message: '已索引 ${entries.length} 个条目',
      changed: true,
      revision: rootHash,
      bookKeys: keys,
    );
  }
}

class _SourceRefreshFlight {
  Future<SourceIndexRefreshResult>? _active;
  bool _activeIsForced = false;
  Completer<SourceIndexRefreshResult>? _queuedForce;

  Future<SourceIndexRefreshResult> request({
    required bool force,
    required LongTaskRegistry? taskRegistry,
    required String taskLabel,
    required Future<SourceIndexRefreshResult> Function() refresh,
    required VoidCallback onIdle,
  }) {
    final active = _active;
    if (active == null) {
      return _start(
        force: force,
        taskRegistry: taskRegistry,
        taskLabel: taskLabel,
        refresh: refresh,
        onIdle: onIdle,
      );
    }

    final queuedForce = _queuedForce;
    if (queuedForce != null) return queuedForce.future;
    if (!force || _activeIsForced) return active;

    final completer = Completer<SourceIndexRefreshResult>();
    _queuedForce = completer;
    unawaited(
      _runQueuedForce(
        active: active,
        taskRegistry: taskRegistry,
        taskLabel: taskLabel,
        refresh: refresh,
        completer: completer,
        onIdle: onIdle,
      ),
    );
    return completer.future;
  }

  Future<SourceIndexRefreshResult> _start({
    required bool force,
    required LongTaskRegistry? taskRegistry,
    required String taskLabel,
    required Future<SourceIndexRefreshResult> Function() refresh,
    required VoidCallback onIdle,
  }) {
    _activeIsForced = force;
    final operation = taskRegistry == null
        ? Future<SourceIndexRefreshResult>.sync(refresh)
        : taskRegistry.run<SourceIndexRefreshResult>(
            kind: 'source_index_refresh',
            label: taskLabel,
            phase: '遍历书源目录',
            action: (_) => Future<SourceIndexRefreshResult>.sync(refresh),
          );
    _active = operation;
    operation.then<void>(
      (_) => _finish(operation, onIdle),
      onError: (Object _, StackTrace _) => _finish(operation, onIdle),
    );
    return operation;
  }

  Future<void> _runQueuedForce({
    required Future<SourceIndexRefreshResult> active,
    required LongTaskRegistry? taskRegistry,
    required String taskLabel,
    required Future<SourceIndexRefreshResult> Function() refresh,
    required Completer<SourceIndexRefreshResult> completer,
    required VoidCallback onIdle,
  }) async {
    try {
      await active;
    } catch (_) {
      // A forced refresh remains required even if the incremental pass failed.
    }
    if (!identical(_queuedForce, completer)) return;
    _queuedForce = null;
    try {
      completer.complete(
        await _start(
          force: true,
          taskRegistry: taskRegistry,
          taskLabel: taskLabel,
          refresh: refresh,
          onIdle: onIdle,
        ),
      );
    } catch (error, stackTrace) {
      completer.completeError(error, stackTrace);
    }
  }

  void _finish(
    Future<SourceIndexRefreshResult> operation,
    VoidCallback onIdle,
  ) {
    if (!identical(_active, operation) || _queuedForce != null) return;
    _active = null;
    _activeIsForced = false;
    onIdle();
  }
}
