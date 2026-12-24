// Repository 层：阅读记录持久化（ADR-016/018）。
//
// RecordRepository 是 ReadRecord 的唯一数据持有者。
// 只负责纯数据 CRUD + SQLite 持久化，不负责通知 UI 和跨模块协调。

import 'dart:async';
import 'dart:io';

import '../src/rust/api/db.dart';
import '../store/models.dart';

class RecordRepository {
  RecordRepository._();
  static final RecordRepository instance = RecordRepository._();

  final Map<String, ReadRecord> records = {};

  /// Per-book write chain：同一条阅读记录的 touch / 翻页 / 全量保存严格按
  /// 调用顺序落库，且每次写入在入队时就固定 DTO 快照，避免旧值覆盖新页码。
  final Map<String, Future<void>> _writeChains = {};

  // ---- Key ----

  static String keyOf(String sourceType, String sourceId, String path) =>
      bookKeyOf(sourceType, sourceId, path);

  // ---- CRUD ----

  ReadRecord? of(BookSource source, String path) {
    final localPath = normalizeLocalFilesystemPath(
      path,
      isLocalFs: source.isLocalFs,
      isWindows: Platform.isWindows,
    );
    return records[keyOf(source.type, source.id, localPath)];
  }

  /// 获取或创建一条阅读记录。
  /// page == null → 只加 readCount（"打开"）；page != null → 更新 lastPage。
  ReadRecord upsert({
    required BookSource source,
    required String path,
    required String title,
    int? page,
  }) {
    final localPath = normalizeLocalFilesystemPath(
      path,
      isLocalFs: source.isLocalFs,
      isWindows: Platform.isWindows,
    );
    final key = keyOf(source.type, source.id, localPath);
    final r =
        records[key] ??
        ReadRecord(
          key: key,
          sourceId: source.id,
          sourceType: source.type,
          path: localPath,
          title: title,
        );
    r.lastReadAt = DateTime.now().millisecondsSinceEpoch;
    if (page == null) {
      r.readCount++;
    } else {
      r.lastPage = page;
    }
    records[key] = r;
    return r;
  }

  void removeByPrefix(String prefix) {
    records.removeWhere((k, _) => k.startsWith(prefix));
  }

  /// 清空全部阅读记录（内存态）。
  void clearAll() => records.clear();

  /// 清理失效记录，返回被移除的记录列表（调用方需据此同步删除
  /// SQLite 行与磁盘缓存；saveToSqlite 只 upsert 不删行）。
  ///
  /// 失效判定（按优先级）：
  /// 1. 书源已删除（sources 中不存在该 sourceId）；
  /// 2. 远程书源：离线索引中该路径已被标记为已删除（[remoteTombstones] 的 deleted=1 墓碑，
  ///    即整源重建时远程文件已消失的软删条目）；
  /// 3. 本地文件系统书源：本地文件不存在。
  List<ReadRecord> purgeStale(
    List<BookSource> sources, {
    Map<String, Set<String>> remoteTombstones = const {},
  }) {
    final stale = <ReadRecord>[];
    for (final r in records.values) {
      final src = sources.cast<BookSource?>().firstWhere(
        (s) => s?.id == r.sourceId,
        orElse: () => null,
      );
      if (src == null) {
        stale.add(r);
      } else if (!src.isLocalFs &&
          _matchesTombstone(r.path, remoteTombstones[src.id])) {
        stale.add(r);
      } else if (src.isLocalFs && !_localAssetExists(r.path)) {
        stale.add(r);
      }
    }
    for (final r in stale) {
      records.remove(r.key);
    }
    return stale;
  }

  bool _matchesTombstone(String path, Set<String>? tombstones) {
    if (tombstones == null || tombstones.isEmpty) return false;
    final normalized = normalizeComicPath(path);
    return tombstones.any(
      (candidate) => normalizeComicPath(candidate) == normalized,
    );
  }

  bool _localAssetExists(String path) {
    final localPath = normalizeLocalFilesystemPath(
      path,
      isLocalFs: true,
      isWindows: Platform.isWindows,
    );
    if (File(localPath).existsSync() || Directory(localPath).existsSync()) {
      return true;
    }
    // Archive aliases share a logical key, but the physical extension may be
    // absent from an old read record. Check local candidates only; this path
    // is never used for remote sources.
    for (final ext in const [
      '.cbz',
      '.zip',
      '.cbr',
      '.rar',
      '.cb7',
      '.7z',
      '.cbt',
      '.tar',
      '.pdf',
      '.epub',
      '.mobi',
    ]) {
      if (File('$localPath$ext').existsSync()) return true;
    }
    return false;
  }

  // ---- Queries ----

  List<ReadRecord> recent() {
    final list = records.values.toList();
    list.sort((a, b) => b.lastReadAt.compareTo(a.lastReadAt));
    return list;
  }

  List<ReadRecord> mostRead() {
    final list = records.values.toList();
    list.sort((a, b) => b.readCount.compareTo(a.readCount));
    return list;
  }

  bool hasAnyRead() => records.values.any((r) => r.readCount > 0);

  // ---- SQLite ----

  Future<void> loadFromSqlite() async {
    records.clear();
    final recDtos = await dbLoadAllRecords();
    for (final dto in recDtos) {
      records[dto.key] = ReadRecord(
        key: dto.key,
        sourceId: dto.sourceId,
        sourceType: dto.sourceType,
        path: dto.path,
        title: dto.title,
        lastPage: dto.lastPage,
        readCount: dto.readCount,
        lastReadAt: dto.lastReadAt.toInt(),
      );
    }
  }

  ReadRecordDto _dtoOf(ReadRecord r) => ReadRecordDto(
    key: r.key,
    sourceId: r.sourceId,
    sourceType: r.sourceType,
    path: r.path,
    title: r.title,
    lastPage: r.lastPage,
    readCount: r.readCount,
    lastReadAt: r.lastReadAt,
  );

  /// 同 key 串行写入；队内不 await 别的 key，避免一本书的写入拖慢其它书。
  Future<void> _enqueueDto(ReadRecordDto dto) {
    final key = dto.key;
    final previous = _writeChains[key] ?? Future<void>.value();
    final completer = Completer<void>();
    final next = previous.then((_) async {
      try {
        await dbUpsertRecord(record: dto);
        if (!completer.isCompleted) completer.complete();
      } catch (e, st) {
        if (!completer.isCompleted) completer.completeError(e, st);
      }
    });
    _writeChains[key] = next;
    return completer.future.whenComplete(() {
      if (identical(_writeChains[key], next)) {
        _writeChains.remove(key);
      }
    });
  }

  Future<void> saveToSqlite() async {
    // 先固定本时刻的 DTO 快照并同步登记到每个 key 的队列，再等待全部写入；
    // 这样循环期间新来的翻页写入一定排在旧全量快照之后，不会被旧值盖掉。
    final dtos = records.values.map(_dtoOf).toList(growable: false);
    final futures = dtos.map(_enqueueDto).toList(growable: false);
    await Future.wait(futures);
  }

  /// 单条记录写入 SQLite（高频更新路径）。
  Future<void> saveOneToSqlite(ReadRecord r) =>
      _enqueueDto(_dtoOf(r));

  /// 等待所有已入队的阅读记录写入完成（测试与退出前使用）。
  Future<void> flushPendingWrites() async {
    final pending = _writeChains.values.toList(growable: false);
    if (pending.isEmpty) return;
    await Future.wait(pending.map((future) => future.catchError((_) {})));
  }

  // ---- JSON ----

  Map<String, dynamic> toJson() => {
    'records': records.map((k, v) => MapEntry(k, v.toJson())),
  };

  void loadFromJson(Map<String, dynamic> j) {
    records.clear();
    records.addEntries(
      (j['records'] as Map? ?? {}).entries.map(
        (e) => MapEntry(
          e.key,
          ReadRecord.fromJson(Map<String, dynamic>.from(e.value)),
        ),
      ),
    );
  }
}
