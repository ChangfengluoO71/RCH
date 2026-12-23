import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:app/src/rust/source/cloud115/offline.dart' as cloud115;
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:path_provider/path_provider.dart';

const _persistedBatchStates = {
  'upload_started',
  'upload_outcome_unknown',
  'upload_parse_pending',
  'torrent_parsed',
  'submit_started',
  'submitted',
  'unknown_remote_state',
  'duplicate_lookup_unknown',
  'duplicate_found',
  'duplicate_elsewhere',
  'duplicate_found_delete_failed',
  'local_torrent_removed',
  'waf_blocked',
  'rate_limited',
  'auth_expired',
  'access_denied',
  'challenge_required',
  'rejected',
};

enum Cloud115BtDeliveryMode { cloud115, localTorrentOnly }

/// Ledger states that are final for the foreground/daily batch: the item is
/// either submitted, already present in the selected/another folder, removed
/// with proof, or explicitly rejected. Local Torrent files stay on disk; the
/// separate pending-delete UI can still clean them with remote proof.
const cloud115BtArchivedLedgerStates = {
  'submitted',
  'duplicate_found',
  'duplicate_elsewhere',
  'local_torrent_removed',
  'rejected',
};

bool cloud115BtLedgerStateIsArchived(String state) =>
    cloud115BtArchivedLedgerStates.contains(state);

/// Builds a task query backed by one complete task-list snapshot. The batch
/// processor calls the returned function once per candidate, but the snapshot
/// request happens at most once per batch (or only when the first duplicate /
/// recovery check needs it).
Cloud115BtBatchTaskQuery cloud115SnapshotBackedTaskQuery({
  required Future<cloud115.Cloud115BtTaskSnapshot> Function() readSnapshot,
  required cloud115.Cloud115BtFolderSelection target,
}) {
  cloud115.Cloud115BtTaskSnapshot? snapshot;
  Object? snapshotError;
  var attempted = false;
  return (infoHash) async {
    final hash = infoHash.toLowerCase();
    if (!attempted) {
      attempted = true;
      try {
        snapshot = await readSnapshot();
      } catch (error) {
        snapshotError = error;
      }
    }
    final current = snapshot;
    if (current == null) {
      return cloud115.Cloud115BtTaskStatus(
        state: 'unknown',
        infoHash: hash,
        statusText: snapshotError == null
            ? '115 任务列表快照读取失败，无法确认远端状态。'
            : '115 任务列表快照读取失败，无法确认远端状态：${_snapshotErrorSummary(snapshotError!)}',
        targetFolderId: '',
      );
    }
    final blocked = switch (current.state) {
      'WAF_BLOCKED' => 'WAF_BLOCKED',
      'RATE_LIMITED' => 'RATE_LIMITED',
      'AUTH_EXPIRED' => 'AUTH_EXPIRED',
      'ACCESS_DENIED' => 'ACCESS_DENIED',
      'CHALLENGE_REQUIRED' => 'CHALLENGE_REQUIRED',
      _ => null,
    };
    if (blocked != null) {
      return cloud115.Cloud115BtTaskStatus(
        state: blocked,
        infoHash: hash,
        statusText: current.message.trim().isEmpty
            ? '115 任务列表返回账号级访问限制。'
            : current.message.trim(),
        targetFolderId: '',
      );
    }
    if (current.state != 'ok' || !current.complete) {
      return cloud115.Cloud115BtTaskStatus(
        state: 'unknown',
        infoHash: hash,
        statusText: current.message.trim().isEmpty
            ? '115 任务列表快照未完整读取，无法确认远端任务。'
            : '115 任务列表快照未完整读取：${current.message.trim()}',
        targetFolderId: '',
      );
    }
    final matches = current.tasks
        .where((task) => task.infoHash.toLowerCase() == hash)
        .toList(growable: false);
    for (final match in matches) {
      if (match.targetFolderId == target.id) {
        return cloud115.Cloud115BtTaskStatus(
          state: 'found',
          infoHash: hash,
          statusCode: match.statusCode,
          statusText: '所选目录已有同哈希任务',
          percentDone: match.percentDone,
          targetFolderId: target.id,
        );
      }
    }
    if (matches.isNotEmpty) {
      final folder = matches.first.targetFolderId?.trim() ?? '';
      return cloud115.Cloud115BtTaskStatus(
        state: 'elsewhere',
        infoHash: hash,
        statusText: folder.isEmpty
            ? '发现同 Infohash 任务，但任务缺少目标目录信息，无法确认是否位于所选目录（ID ${target.id}）。'
            : '发现同 Infohash 任务，位于其他目录（ID $folder），与所选目录（ID ${target.id}）不一致。',
        targetFolderId: '',
      );
    }
    return cloud115.Cloud115BtTaskStatus(
      state: 'not_found',
      infoHash: hash,
      statusText: '',
      targetFolderId: '',
    );
  };
}

class Cloud115BtArchivedCleanupResult {
  const Cloud115BtArchivedCleanupResult({
    this.removed = 0,
    this.failed = 0,
    this.bytes = 0,
  });

  final int removed;
  final int failed;
  final int bytes;
}

/// Deletes local .torrent files whose ledger record proves 115 already handled
/// the Torrent (accepted submission, same hash in the selected folder, or same
/// hash in another folder). Manifest rows are kept as history so future scans
/// do not download the same Torrent again.
Future<Cloud115BtArchivedCleanupResult> cleanupArchivedProcessedTorrents({
  required Cloud115BtBatchLedger ledger,
  required String outputDir,
  required String? sourceId,
  required String targetFolderId,
}) async {
  if (outputDir.trim().isEmpty) {
    return const Cloud115BtArchivedCleanupResult();
  }
  final snapshot = await ledger.snapshotForMonitoring();
  final selectedSourceId = sourceId ?? snapshot.selectionPreferences.sourceId;
  final root = Directory(outputDir);
  var removed = 0;
  var failed = 0;
  var bytes = 0;
  for (final record in snapshot.records) {
    if (record.targetFolderId != targetFolderId) continue;
    final recordSourceId =
        record.sourceId ?? snapshot.selectionPreferences.sourceId;
    if (selectedSourceId != null && recordSourceId != selectedSourceId) {
      continue;
    }
    if (record.state != 'submitted' &&
        record.state != 'duplicate_found' &&
        record.state != 'duplicate_elsewhere') {
      continue;
    }
    if (!_isSafeRelativeTorrent(record.relativeFile)) continue;
    final file = File(
      '${root.path}${Platform.pathSeparator}'
      '${record.relativeFile.replaceAll('/', Platform.pathSeparator)}',
    );
    try {
      if (!await file.exists()) continue;
      final size = await file.length();
      await file.delete();
      removed++;
      bytes += size;
    } catch (_) {
      failed++;
    }
  }
  return Cloud115BtArchivedCleanupResult(
    removed: removed,
    failed: failed,
    bytes: bytes,
  );
}

String _snapshotErrorSummary(Object error) {
  final text = error.toString().replaceAll(RegExp(r'\s+'), ' ').trim();
  final redacted = text
      .replaceAll(
        RegExp(r'cookie\s*[:=]\s*[^ ]+', caseSensitive: false),
        'Cookie=[redacted]',
      )
      .replaceAll(
        RegExp(r'authorization\s*[:=]\s*[^ ]+', caseSensitive: false),
        'Authorization=[redacted]',
      )
      .replaceAll(
        RegExp(r'token\s*[:=]\s*[^ ]+', caseSensitive: false),
        'token=[redacted]',
      );
  return redacted.length <= 180 ? redacted : '${redacted.substring(0, 180)}…';
}

bool _isSafeRelativeTorrent(String value) {
  if (value.isEmpty ||
      value.startsWith('/') ||
      value.startsWith('\\') ||
      RegExp(r'^[a-zA-Z]:').hasMatch(value)) {
    return false;
  }
  final components = value.replaceAll('\\', '/').split('/');
  if (components.any(
    (component) => component.isEmpty || component == '.' || component == '..',
  )) {
    return false;
  }
  return components.last.toLowerCase().endsWith('.torrent');
}

typedef Cloud115BtBatchPreflight =
    Future<cloud115.Cloud115BtPreflight> Function(EhCheckedManifestEntry entry);
typedef Cloud115BtBatchUpload =
    Future<cloud115.Cloud115BtUploadParseResult> Function(
      EhCheckedManifestEntry entry,
    );
typedef Cloud115BtBatchUploadRecovery =
    Future<cloud115.Cloud115BtUploadParseResult> Function(
      EhCheckedManifestEntry entry,
      String? pickCode,
    );
typedef Cloud115BtBatchSubmit =
    Future<cloud115.Cloud115BtSubmitResult> Function(
      EhCheckedManifestEntry entry,
      List<int> wantedIndices,
    );
typedef Cloud115BtBatchTaskQuery =
    Future<cloud115.Cloud115BtTaskStatus> Function(String infoHash);
typedef Cloud115BtBatchTorrentDelete =
    Future<void> Function(
      EhCheckedManifestEntry entry,
      String accountId,
      cloud115.Cloud115BtFolderSelection target,
    );
typedef Cloud115BtBatchProgress =
    void Function(int current, int total, String relativeFile, String stage);

/// Credential-free, append-only operation ledger for foreground 115 batches.
/// It lives in application support, outside the EH output directory/manifest.
class Cloud115BtBatchLedger {
  Cloud115BtBatchLedger(this.file);

  final File file;

  static final Map<String, Future<void>> _localQueues = {};

  static Future<Cloud115BtBatchLedger> inApplicationSupportDirectory() async {
    final support = await getApplicationSupportDirectory();
    final directory = Directory('${support.path}${Platform.pathSeparator}RCH');
    await directory.create(recursive: true);
    return Cloud115BtBatchLedger(
      File('${directory.path}${Platform.pathSeparator}cloud115_bt_batch.jsonl'),
    );
  }

  Future<bool> cleanupAfterSubmit() =>
      withExclusiveLock((transaction) async => transaction.cleanupAfterSubmit);

  Future<bool> autoCleanupArchived() =>
      withExclusiveLock((transaction) async => transaction.autoCleanupArchived);

  Future<Cloud115BtBatchSelectionPreferences> selectionPreferences() =>
      withExclusiveLock(
        (transaction) async => transaction.selectionPreferences,
      );

  Future<Cloud115BtBatchLedgerSnapshot> snapshotForMonitoring() =>
      withExclusiveLock(
        (transaction) async => Cloud115BtBatchLedgerSnapshot(
          records: transaction.records,
          selectionPreferences: transaction.selectionPreferences,
        ),
      );

  Future<void> setSelectionPreferences({
    required String? sourceId,
    required cloud115.Cloud115BtFolderSelection? target,
    Cloud115BtDeliveryMode mode = Cloud115BtDeliveryMode.cloud115,
  }) => withExclusiveLock((transaction) async {
    await transaction.setSelectionPreferences(
      sourceId: sourceId,
      target: target,
      mode: mode,
    );
  });

  /// Updates only the delivery mode while keeping the saved source and target.
  Future<Cloud115BtBatchSelectionPreferences> setDeliveryModeOnly(
    Cloud115BtDeliveryMode mode,
  ) => withExclusiveLock((transaction) async {
    final current = transaction.selectionPreferences;
    if (current.mode != mode) {
      await transaction.setSelectionPreferences(
        sourceId: current.sourceId,
        target: current.target,
        mode: mode,
      );
    }
    return transaction.selectionPreferences;
  });

  Future<void> setCleanupAfterSubmit(bool enabled) =>
      withExclusiveLock((transaction) async {
        await transaction.setCleanupAfterSubmit(enabled);
      });

  Future<void> setAutoCleanupArchived(bool enabled) =>
      withExclusiveLock((transaction) async {
        await transaction.setAutoCleanupArchived(enabled);
      });

  /// Serializes batches across isolates and RCH processes. The OS file lock is
  /// held for the entire batch so a second process cannot race a write intent.
  Future<T> withExclusiveLock<T>(
    Future<T> Function(Cloud115BtBatchLedgerTransaction transaction) action,
  ) async {
    final absolutePath = file.absolute.path;
    final queueKey = Platform.isWindows
        ? absolutePath.toLowerCase()
        : absolutePath;
    final previous = _localQueues[queueKey] ?? Future<void>.value();
    final released = Completer<void>();
    final queued = released.future;
    _localQueues[queueKey] = queued;
    await previous;

    try {
      await file.parent.create(recursive: true);
      final lockFile = File('${file.path}.lock');
      final lockHandle = await lockFile.open(mode: FileMode.append);
      try {
        await lockHandle.lock(FileLock.exclusive);
        final transaction = await Cloud115BtBatchLedgerTransaction.open(file);
        return await action(transaction);
      } finally {
        await lockHandle.unlock();
        await lockHandle.close();
      }
    } finally {
      released.complete();
      if (identical(_localQueues[queueKey], queued)) {
        _localQueues.remove(queueKey);
      }
    }
  }
}

class Cloud115BtBatchLedgerTransaction {
  Cloud115BtBatchLedgerTransaction._(
    this._file,
    this._records,
    this._cleanup,
    this._autoCleanupArchived,
    this._selectionPreferences,
  ) : _sourceId = null,
      _batchId = null;

  final File _file;
  final Map<String, Cloud115BtBatchLedgerRecord> _records;
  bool _cleanup;
  bool _autoCleanupArchived;
  Cloud115BtBatchSelectionPreferences _selectionPreferences;
  String? _sourceId;
  String? _batchId;

  bool get cleanupAfterSubmit => _cleanup;
  bool get autoCleanupArchived => _autoCleanupArchived;
  Cloud115BtBatchSelectionPreferences get selectionPreferences =>
      _selectionPreferences;
  List<Cloud115BtBatchLedgerRecord> get records =>
      List.unmodifiable(_records.values);

  Future<void> beginBatchContext({
    String? sourceId,
    required String batchId,
  }) async {
    final normalizedSourceId = sourceId?.trim();
    if (normalizedSourceId != null && normalizedSourceId.isEmpty) {
      throw ArgumentError.value(sourceId, 'sourceId', '必须是非空 ID 或 null');
    }
    if (batchId.trim().isEmpty) throw ArgumentError.value(batchId, 'batchId');
    await _append({
      'type': 'batch_context',
      'sourceId': normalizedSourceId,
      'batchId': batchId,
    });
    _sourceId = normalizedSourceId;
    _batchId = batchId;
  }

  Cloud115BtBatchLedgerRecord? recordFor({
    required String accountId,
    required String infoHash,
    required String targetFolderId,
  }) => _records[_key(accountId, infoHash, targetFolderId)];

  Future<void> setCleanupAfterSubmit(bool enabled) async {
    await _append({'type': 'setting', 'cleanupAfterSubmit': enabled});
    _cleanup = enabled;
  }

  Future<void> setAutoCleanupArchived(bool enabled) async {
    await _append({'type': 'setting', 'autoCleanupArchived': enabled});
    _autoCleanupArchived = enabled;
  }

  Future<void> setSelectionPreferences({
    required String? sourceId,
    required cloud115.Cloud115BtFolderSelection? target,
    Cloud115BtDeliveryMode mode = Cloud115BtDeliveryMode.cloud115,
  }) async {
    final normalizedSourceId = sourceId?.trim();
    if (normalizedSourceId != null && normalizedSourceId.isEmpty) {
      throw ArgumentError.value(sourceId, 'sourceId', '必须是非空 ID 或 null');
    }
    if (target != null && normalizedSourceId == null) {
      throw ArgumentError('保存目标目录时必须同时保存 Cookie 书源 ID');
    }
    if (target != null) _validateSavedTarget(target);
    final preferences = Cloud115BtBatchSelectionPreferences(
      sourceId: normalizedSourceId,
      target: target,
      mode: mode,
    );
    await _append({
      'type': 'selection',
      'sourceId': normalizedSourceId,
      'mode': _deliveryModeToJson(mode),
      'target': target == null
          ? null
          : {
              'id': target.id,
              'parentId': target.parentId,
              'name': target.name,
              'path': target.path,
            },
    });
    _selectionPreferences = preferences;
  }

  Future<void> recordItem({
    required String accountId,
    required String infoHash,
    required String targetFolderId,
    required String relativeFile,
    required String state,
  }) async {
    final normalizedHash = infoHash.toLowerCase();
    final updatedAtUtc = DateTime.now().toUtc().toIso8601String();
    final record = Cloud115BtBatchLedgerRecord(
      accountId: accountId,
      infoHash: normalizedHash,
      targetFolderId: targetFolderId,
      relativeFile: relativeFile,
      state: state,
      updatedAtUtc: updatedAtUtc,
      sourceId: _sourceId,
      batchId: _batchId,
    );
    await _append({
      'type': 'item',
      'accountId': accountId,
      'infoHash': normalizedHash,
      'targetFolderId': targetFolderId,
      'relativeFile': relativeFile,
      'state': state,
      'updatedAtUtc': updatedAtUtc,
      'sourceId': _sourceId,
      'batchId': _batchId,
    });
    _records[_key(accountId, normalizedHash, targetFolderId)] = record;
  }

  Future<void> _append(Map<String, Object?> event) async {
    final handle = await _file.open(mode: FileMode.append);
    try {
      await handle.writeString(jsonEncode(event));
      await handle.writeString('\n');
      await handle.flush();
    } finally {
      await handle.close();
    }
  }

  static Future<Cloud115BtBatchLedgerTransaction> open(File file) async {
    final records = <String, Cloud115BtBatchLedgerRecord>{};
    var cleanup = false;
    var autoCleanupArchived = true;
    var selectionPreferences = const Cloud115BtBatchSelectionPreferences();
    String? sourceId;
    String? batchId;
    if (!await file.exists()) {
      return Cloud115BtBatchLedgerTransaction._(
        file,
        records,
        cleanup,
        autoCleanupArchived,
        selectionPreferences,
      );
    }

    final bytes = await file.readAsBytes();
    var completeLength = bytes.length;
    if (bytes.isNotEmpty && bytes.last != 10) {
      completeLength = bytes.lastIndexOf(10) + 1;
      final handle = await file.open(mode: FileMode.append);
      try {
        await handle.truncate(completeLength);
        await handle.flush();
      } finally {
        await handle.close();
      }
    }
    if (completeLength == 0) {
      return Cloud115BtBatchLedgerTransaction._(
        file,
        records,
        cleanup,
        autoCleanupArchived,
        selectionPreferences,
      );
    }

    final content = utf8.decode(bytes.sublist(0, completeLength));
    for (final rawLine in content.split('\n')) {
      final line = rawLine.trim();
      if (line.isEmpty) continue;
      final decoded = jsonDecode(line);
      if (decoded is! Map<String, dynamic>) {
        throw const FormatException('115 BT 操作账本记录格式无效');
      }
      switch (decoded['type']) {
        case 'batch_context':
          final nextSourceId = decoded['sourceId'];
          final nextBatchId = decoded['batchId'];
          if ((nextSourceId != null &&
                  (nextSourceId is! String || nextSourceId.trim().isEmpty)) ||
              nextBatchId is! String ||
              nextBatchId.trim().isEmpty) {
            throw const FormatException('115 BT 批次上下文记录无效');
          }
          sourceId = nextSourceId as String?;
          batchId = nextBatchId;
        case 'setting':
          final cleanupValue = decoded['cleanupAfterSubmit'];
          final autoCleanupValue = decoded['autoCleanupArchived'];
          if (cleanupValue == null && autoCleanupValue == null) {
            throw const FormatException('115 BT 清理设置记录无效');
          }
          if (cleanupValue != null) {
            if (cleanupValue is! bool) {
              throw const FormatException('115 BT 清理设置记录无效');
            }
            cleanup = cleanupValue;
          }
          if (autoCleanupValue != null) {
            if (autoCleanupValue is! bool) {
              throw const FormatException('115 BT 自动清理设置记录无效');
            }
            autoCleanupArchived = autoCleanupValue;
          }
        case 'selection':
          final sourceId = decoded['sourceId'];
          if (sourceId != null &&
              (sourceId is! String || sourceId.trim().isEmpty)) {
            throw const FormatException('115 BT 来源选择记录无效');
          }
          final rawTarget = decoded['target'];
          if (rawTarget != null && sourceId == null) {
            throw const FormatException('115 BT 目标目录缺少来源绑定');
          }
          final mode = _deliveryModeFromJson(decoded['mode']);
          final target = _decodeSavedTarget(rawTarget);
          selectionPreferences = Cloud115BtBatchSelectionPreferences(
            sourceId: sourceId as String?,
            target: target,
            mode: mode,
          );
        case 'item':
          final accountId = decoded['accountId'];
          final infoHash = decoded['infoHash'];
          final targetFolderId = decoded['targetFolderId'];
          final relativeFile = decoded['relativeFile'];
          final state = decoded['state'];
          final updatedAtUtc = decoded['updatedAtUtc'];
          final rowSourceId = decoded['sourceId'] ?? sourceId;
          final rowBatchId = decoded['batchId'] ?? batchId;
          if (accountId is! String ||
              accountId.isEmpty ||
              infoHash is! String ||
              !RegExp(r'^[0-9a-fA-F]{40}$').hasMatch(infoHash) ||
              targetFolderId is! String ||
              targetFolderId.isEmpty ||
              relativeFile is! String ||
              !_isSafeRelativeTorrent(relativeFile) ||
              state is! String ||
              !_persistedBatchStates.contains(state) ||
              updatedAtUtc is! String ||
              DateTime.tryParse(updatedAtUtc) == null ||
              (rowSourceId != null &&
                  (rowSourceId is! String || rowSourceId.trim().isEmpty)) ||
              (rowBatchId != null &&
                  (rowBatchId is! String || rowBatchId.trim().isEmpty))) {
            throw const FormatException('115 BT 操作账本条目无效');
          }
          final record = Cloud115BtBatchLedgerRecord(
            accountId: accountId,
            infoHash: infoHash.toLowerCase(),
            targetFolderId: targetFolderId,
            relativeFile: relativeFile,
            state: state,
            updatedAtUtc: updatedAtUtc,
            sourceId: rowSourceId as String?,
            batchId: rowBatchId as String?,
          );
          records[_key(accountId, infoHash, targetFolderId)] = record;
        default:
          throw const FormatException('115 BT 操作账本事件类型未知');
      }
    }
    return Cloud115BtBatchLedgerTransaction._(
      file,
      records,
      cleanup,
      autoCleanupArchived,
      selectionPreferences,
    );
  }

  static cloud115.Cloud115BtFolderSelection? _decodeSavedTarget(Object? value) {
    if (value == null) return null;
    if (value is! Map<String, dynamic>) {
      throw const FormatException('115 BT 目标目录记录无效');
    }
    final id = value['id'];
    final parentId = value['parentId'];
    final name = value['name'];
    final path = value['path'];
    if (id is! String ||
        parentId is! String ||
        name is! String ||
        path is! String) {
      throw const FormatException('115 BT 目标目录记录字段无效');
    }
    final target = cloud115.Cloud115BtFolderSelection(
      id: id,
      parentId: parentId,
      name: name,
      path: path,
    );
    _validateSavedTarget(target);
    return target;
  }

  static void _validateSavedTarget(cloud115.Cloud115BtFolderSelection target) {
    final isRoot =
        target.id == '0' &&
        target.parentId.isEmpty &&
        target.name.isEmpty &&
        target.path == '/';
    final validId = RegExp(r'^\d+$').hasMatch(target.id);
    final validParent =
        target.parentId.isEmpty || RegExp(r'^\d+$').hasMatch(target.parentId);
    final validPath =
        target.path.startsWith('/') &&
        target.path.length >= 2 &&
        !target.path.endsWith('/') &&
        target.path.split('/').last == target.name &&
        !target.path
            .split('/')
            .skip(1)
            .any((part) => part.isEmpty || part == '.' || part == '..');
    if (!isRoot &&
        (!validId ||
            target.id == '0' ||
            !validParent ||
            target.parentId.isEmpty ||
            target.name.trim().isEmpty ||
            !validPath)) {
      throw const FormatException('115 BT 目标目录信息无效');
    }
  }

  static String _key(
    String accountId,
    String infoHash,
    String targetFolderId,
  ) => jsonEncode([accountId, infoHash.toLowerCase(), targetFolderId]);
}

class Cloud115BtBatchSelectionPreferences {
  const Cloud115BtBatchSelectionPreferences({
    this.sourceId,
    this.target,
    this.mode = Cloud115BtDeliveryMode.cloud115,
  });

  final String? sourceId;
  final cloud115.Cloud115BtFolderSelection? target;
  final Cloud115BtDeliveryMode mode;
}

String _deliveryModeToJson(Cloud115BtDeliveryMode mode) => switch (mode) {
  Cloud115BtDeliveryMode.cloud115 => 'cloud115',
  Cloud115BtDeliveryMode.localTorrentOnly => 'local_torrent_only',
};

Cloud115BtDeliveryMode _deliveryModeFromJson(Object? value) => switch (value) {
  null || 'cloud115' => Cloud115BtDeliveryMode.cloud115,
  'local_torrent_only' => Cloud115BtDeliveryMode.localTorrentOnly,
  _ => throw const FormatException('115 BT 下载方式设置无效'),
};

class Cloud115BtBatchLedgerSnapshot {
  const Cloud115BtBatchLedgerSnapshot({
    required this.records,
    required this.selectionPreferences,
  });

  final List<Cloud115BtBatchLedgerRecord> records;
  final Cloud115BtBatchSelectionPreferences selectionPreferences;
}

class Cloud115BtBatchLedgerRecord {
  const Cloud115BtBatchLedgerRecord({
    required this.accountId,
    required this.infoHash,
    required this.targetFolderId,
    required this.relativeFile,
    required this.state,
    required this.updatedAtUtc,
    this.sourceId,
    this.batchId,
  });

  final String accountId;
  final String infoHash;
  final String targetFolderId;
  final String relativeFile;
  final String state;
  final String updatedAtUtc;
  final String? sourceId;
  final String? batchId;
}

class Cloud115BtBatchItemResult {
  const Cloud115BtBatchItemResult({
    required this.relativeFile,
    required this.infoHash,
    required this.state,
    this.message = '',
  });

  final String relativeFile;
  final String infoHash;
  final String state;
  final String message;
}

class Cloud115BtBatchReport {
  const Cloud115BtBatchReport({
    required this.results,
    required this.stopped,
    this.error,
  });

  final List<Cloud115BtBatchItemResult> results;
  final bool stopped;
  final String? error;

  bool get hasPendingRecovery => results.any(
    (result) => const {
      'upload_outcome_unknown',
      'upload_parse_pending',
      'unknown_remote_state',
      'duplicate_lookup_unknown',
      'duplicate_found_delete_failed',
      'submitted_cleanup_pending',
    }.contains(result.state),
  );
}

/// Runs a user-started, sequential batch. Every write intent is flushed to the
/// private ledger before the corresponding network write is allowed.
class Cloud115BtBatchProcessor {
  Cloud115BtBatchProcessor({
    required this.ledger,
    LongTaskRegistry? taskRegistry,
  }) : _taskRegistry = taskRegistry ?? LongTaskRegistry.instance;

  final Cloud115BtBatchLedger ledger;
  final LongTaskRegistry _taskRegistry;

  Future<Cloud115BtBatchReport> run({
    required List<EhCheckedManifestEntry> entries,
    required cloud115.Cloud115BtFolderSelection target,
    String? sourceId,
    required Cloud115BtBatchPreflight preflight,
    required Cloud115BtBatchUpload upload,
    required Cloud115BtBatchUploadRecovery recoverUpload,
    required Cloud115BtBatchSubmit submit,
    required Cloud115BtBatchTaskQuery queryTask,
    required Cloud115BtBatchTorrentDelete deleteTorrent,
    bool? cleanupAfterSubmit,
    Cloud115BtBatchProgress? onProgress,
  }) => _taskRegistry.run(
    kind: 'cloud115_bt_batch',
    label: '115 批量 BT 任务',
    phase: '准备批次账本',
    // The ledger makes retry/reconciliation safe, but the batch is not
    // automatically restarted on launch; don't present it as auto-resumable.
    resumable: false,
    action: (lease) => _run(
      entries: entries,
      target: target,
      sourceId: sourceId,
      preflight: preflight,
      upload: upload,
      recoverUpload: recoverUpload,
      submit: submit,
      queryTask: queryTask,
      deleteTorrent: deleteTorrent,
      cleanupAfterSubmit: cleanupAfterSubmit,
      onProgress: (index, total, file, stage) {
        lease.update(phase: _safeExitPhase(stage));
        onProgress?.call(index, total, file, stage);
      },
    ),
  );

  Future<Cloud115BtBatchReport> _run({
    required List<EhCheckedManifestEntry> entries,
    required cloud115.Cloud115BtFolderSelection target,
    String? sourceId,
    required Cloud115BtBatchPreflight preflight,
    required Cloud115BtBatchUpload upload,
    required Cloud115BtBatchUploadRecovery recoverUpload,
    required Cloud115BtBatchSubmit submit,
    required Cloud115BtBatchTaskQuery queryTask,
    required Cloud115BtBatchTorrentDelete deleteTorrent,
    bool? cleanupAfterSubmit,
    Cloud115BtBatchProgress? onProgress,
  }) async {
    final batchId = 'bt-${DateTime.now().toUtc().microsecondsSinceEpoch}';
    try {
      return await ledger.withExclusiveLock((transaction) async {
        await transaction.beginBatchContext(
          sourceId: sourceId ?? transaction.selectionPreferences.sourceId,
          batchId: batchId,
        );
        if (cleanupAfterSubmit != null &&
            cleanupAfterSubmit != transaction.cleanupAfterSubmit) {
          await transaction.setCleanupAfterSubmit(cleanupAfterSubmit);
        }
        final results = <Cloud115BtBatchItemResult>[];
        String? batchAccount;

        Cloud115BtBatchReport stop(
          String file,
          String hash,
          String state,
          String message,
        ) => Cloud115BtBatchReport(
          results: [
            ...results,
            Cloud115BtBatchItemResult(
              relativeFile: file,
              infoHash: hash,
              state: state,
              message: message,
            ),
          ],
          stopped: true,
          error: message,
        );

        for (var entryIndex = 0; entryIndex < entries.length; entryIndex++) {
          final entry = entries[entryIndex];
          final item = entry.item;
          onProgress?.call(
            entryIndex + 1,
            entries.length,
            item.file,
            'preflight',
          );
          if (entry.fileStatus != EhSavedFileStatus.present ||
              entry.validationStatus != EhTorrentValidationStatus.valid ||
              !_isSafeRelativeTorrent(item.file) ||
              !RegExp(r'^[0-9a-fA-F]{40}$').hasMatch(item.infohash)) {
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: 'local_validation_failed',
                message: '本地 Torrent 未通过 H0 校验，已跳过。',
              ),
            );
            continue;
          }

          late cloud115.Cloud115BtPreflight checked;
          try {
            checked = await preflight(entry);
            _verifyPreflight(checked, item.infohash, target);
          } catch (error) {
            return stop(
              item.file,
              item.infohash,
              'preflight_failed',
              _safeMessage(error),
            );
          }
          if (checked.accountId.trim().isEmpty) {
            return stop(
              item.file,
              item.infohash,
              'preflight_failed',
              '115 账号标识为空，已停止批次。',
            );
          }
          if (batchAccount != null && batchAccount != checked.accountId) {
            return stop(
              item.file,
              item.infohash,
              'account_changed',
              '批次期间 115 账号标识发生变化，已停止。',
            );
          }
          batchAccount ??= checked.accountId;

          final existing = transaction.recordFor(
            accountId: checked.accountId,
            infoHash: item.infohash,
            targetFolderId: target.id,
          );

          if (existing?.state == 'submitted') {
            var localRemoved = false;
            if (transaction.cleanupAfterSubmit) {
              localRemoved = await _deleteAfterRemoteProof(
                transaction: transaction,
                entry: entry,
                target: target,
                accountId: checked.accountId,
                deleteTorrent: deleteTorrent,
              );
            }
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: localRemoved
                    ? 'local_torrent_removed'
                    : transaction.cleanupAfterSubmit
                    ? 'submitted_cleanup_pending'
                    : 'submitted',
                message: localRemoved
                    ? '账本已记录提交；只读核实远端同哈希任务后删除了本地 Torrent。'
                    : transaction.cleanupAfterSubmit
                    ? '账本已记录提交；远端任务尚未得到正向确认或本地删除失败，保留种子并继续核对。'
                    : '账本已记录该账号、Infohash 和目标目录的提交请求；不会重复提交。',
              ),
            );
            continue;
          }

          if (existing?.state == 'local_torrent_removed') {
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: 'local_torrent_removed',
                message: '账本已记录该 Torrent 已处理并删除；不会重新提交。',
              ),
            );
            continue;
          }

          if (existing?.state == 'waf_blocked' ||
              existing?.state == 'rate_limited' ||
              existing?.state == 'auth_expired' ||
              existing?.state == 'access_denied' ||
              existing?.state == 'challenge_required') {
            return stop(
              item.file,
              item.infohash,
              existing!.state,
              '账本记录该账号或服务存在限流、风控、鉴权或访问拒绝；本批次停止写入。',
            );
          }

          if (existing?.state == 'rejected') {
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: 'rejected',
                message: '115 曾明确拒绝本项；不重复提交，本轮继续处理其他种子。',
              ),
            );
            continue;
          }

          if (existing?.state == 'duplicate_elsewhere') {
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: 'duplicate_elsewhere',
                message: '账本已记录同哈希任务在其它目录或目录信息未确认；已归档为已存在，保留本地种子，不再提交或核对。',
              ),
            );
            continue;
          }

          if (existing?.state == 'duplicate_found' &&
              !transaction.cleanupAfterSubmit) {
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: 'duplicate_found',
                message: '账本已记录所选目录已有同哈希任务；保留本地种子，不再提交或核对。',
              ),
            );
            continue;
          }

          if (existing?.state == 'submit_started' ||
              existing?.state == 'unknown_remote_state' ||
              existing?.state == 'duplicate_lookup_unknown' ||
              existing?.state == 'duplicate_found' ||
              existing?.state == 'duplicate_found_delete_failed') {
            cloud115.Cloud115BtTaskStatus task;
            onProgress?.call(
              entryIndex + 1,
              entries.length,
              item.file,
              'reconciling',
            );
            try {
              task = await queryTask(item.infohash);
              _verifyTask(task, item.infohash, target);
            } catch (error) {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'unknown_remote_state',
              );
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'unknown_remote_state',
                  message: '本项提交仍待只读核对；不会重发。本轮继续处理其他种子。${_safeMessage(error)}',
                ),
              );
              continue;
            }
            final blockedState = _taskStopState(task.state);
            if (blockedState != null) {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: blockedState,
              );
              return stop(
                item.file,
                item.infohash,
                blockedState,
                task.statusText.trim().isEmpty
                    ? '115 查询返回账号级访问限制；本批次停止写入。'
                    : '${task.statusText.trim()} 本批次停止写入。',
              );
            }
            if (task.state == 'found') {
              if (!transaction.cleanupAfterSubmit) {
                await transaction.recordItem(
                  accountId: checked.accountId,
                  infoHash: item.infohash,
                  targetFolderId: target.id,
                  relativeFile: item.file,
                  state: 'duplicate_found',
                );
                results.add(
                  Cloud115BtBatchItemResult(
                    relativeFile: item.file,
                    infoHash: item.infohash,
                    state: 'duplicate_found',
                    message: '只读查询确认远端同哈希任务存在；按设置保留本地 Torrent，不再上传或提交。',
                  ),
                );
                continue;
              }
              final deleted = await _deleteAfterRemoteProof(
                transaction: transaction,
                entry: entry,
                target: target,
                accountId: checked.accountId,
                deleteTorrent: deleteTorrent,
              );
              if (!deleted) {
                await transaction.recordItem(
                  accountId: checked.accountId,
                  infoHash: item.infohash,
                  targetFolderId: target.id,
                  relativeFile: item.file,
                  state: 'duplicate_found_delete_failed',
                );
                results.add(
                  Cloud115BtBatchItemResult(
                    relativeFile: item.file,
                    infoHash: item.infohash,
                    state: 'duplicate_found_delete_failed',
                    message: '只读查询已确认远端任务，但本地种子删除失败。',
                  ),
                );
                continue;
              }
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'local_torrent_removed',
                  message: '恢复查询确认远端任务已存在；没有再次上传或提交。',
                ),
              );
              continue;
            }
            if (task.state == 'elsewhere') {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'duplicate_elsewhere',
              );
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'duplicate_elsewhere',
                  message:
                      '${task.statusText.trim().isEmpty ? '同哈希任务位于其它目录或目录信息未确认' : task.statusText.trim()} 已归档为已存在，保留本地种子，不再提交或核对。',
                ),
              );
              continue;
            }
            await transaction.recordItem(
              accountId: checked.accountId,
              infoHash: item.infohash,
              targetFolderId: target.id,
              relativeFile: item.file,
              state: 'unknown_remote_state',
            );
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: 'unknown_remote_state',
                message:
                    task.state == 'unknown' && task.statusText.trim().isNotEmpty
                    ? '本项提交结果不确定；${task.statusText.trim()}。禁止重发，本轮继续处理其他种子。'
                    : '本项远端任务暂未确认；禁止重发，本轮继续处理其他种子。',
              ),
            );
            continue;
          }

          var files = checked.files;
          if (existing?.state == 'upload_started' ||
              existing?.state == 'upload_outcome_unknown' ||
              existing?.state == 'upload_parse_pending' ||
              existing?.state == 'torrent_parsed') {
            late cloud115.Cloud115BtUploadParseResult parsed;
            onProgress?.call(
              entryIndex + 1,
              entries.length,
              item.file,
              'recovering_upload',
            );
            try {
              parsed = await recoverUpload(entry, null);
            } catch (error) {
              final parseWasPending = existing?.state == 'upload_parse_pending';
              final state = parseWasPending
                  ? 'upload_parse_pending'
                  : 'upload_outcome_unknown';
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: state,
              );
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: state,
                  message: parseWasPending
                      ? '本项已确认上传；只读解析恢复失败，不会重传。本轮继续处理其他种子。${_safeMessage(error)}'
                      : '本项上传结果未确认；只读恢复失败，禁止重传。本轮继续处理其他种子。${_safeMessage(error)}',
                ),
              );
              continue;
            }

            if (parsed.state == 'UPLOADED_PARSE_PENDING') {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'upload_parse_pending',
              );
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'upload_parse_pending',
                  message: parsed.message.trim().isEmpty
                      ? 'Torrent 已上传，115 解析待恢复；为支持恢复保留本地种子，不会重传。本轮继续处理其他种子。'
                      : '${_safeMessage(parsed.message)} 本轮继续处理其他种子；本地种子保留用于恢复。',
                ),
              );
              continue;
            }
            if (parsed.state != 'PARSED') {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'upload_outcome_unknown',
              );
              if (parsed.state == 'WAF_BLOCKED' ||
                  parsed.state == 'RATE_LIMITED' ||
                  parsed.state == 'AUTH_EXPIRED' ||
                  parsed.state == 'ACCESS_DENIED' ||
                  parsed.state == 'CHALLENGE_REQUIRED') {
                final state = switch (parsed.state) {
                  'WAF_BLOCKED' => 'waf_blocked',
                  'RATE_LIMITED' => 'rate_limited',
                  'AUTH_EXPIRED' => 'auth_expired',
                  'ACCESS_DENIED' => 'access_denied',
                  _ => 'challenge_required',
                };
                await transaction.recordItem(
                  accountId: checked.accountId,
                  infoHash: item.infohash,
                  targetFolderId: target.id,
                  relativeFile: item.file,
                  state: state,
                );
                return stop(item.file, item.infohash, state, parsed.message);
              }
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'upload_outcome_unknown',
                  message: parsed.message.trim().isEmpty
                      ? '115 未确认本项 Torrent 上传与解析结果；禁止重传。本轮继续处理其他种子。'
                      : '${_safeMessage(parsed.message)} 本轮继续处理其他种子。',
                ),
              );
              continue;
            }

            final mismatches = <String>[];
            if (parsed.infoHash.toLowerCase() != item.infohash.toLowerCase()) {
              mismatches.add('Infohash');
            }
            if (parsed.targetFolderId != target.id) {
              mismatches.add('目标目录 ID');
            }
            if (parsed.targetFolderPath != target.path) {
              mismatches.add('目标目录路径');
            }
            if (parsed.accountId != checked.accountId) {
              mismatches.add('账号标识');
            }
            if (mismatches.isNotEmpty) {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'upload_outcome_unknown',
              );
              return stop(
                item.file,
                item.infohash,
                'upload_outcome_unknown',
                '上传响应的${mismatches.join('、')}与当前任务不一致；保留本地种子，只读恢复前不会重传。',
              );
            }
            await transaction.recordItem(
              accountId: checked.accountId,
              infoHash: item.infohash,
              targetFolderId: target.id,
              relativeFile: item.file,
              state: 'torrent_parsed',
            );

            files = parsed.files;
          }

          final wanted = files.map((file) => file.index).toSet().toList()
            ..sort();
          if (wanted.isEmpty || wanted.any((index) => index < 0)) {
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: 'torrent_invalid',
                message: '本地 Torrent 没有可提交的文件索引；已跳过本项并继续。',
              ),
            );
            continue;
          }
          await transaction.recordItem(
            accountId: checked.accountId,
            infoHash: item.infohash,
            targetFolderId: target.id,
            relativeFile: item.file,
            state: 'submit_started',
          );
          onProgress?.call(
            entryIndex + 1,
            entries.length,
            item.file,
            'submitting',
          );

          late cloud115.Cloud115BtSubmitResult submitted;
          try {
            submitted = await submit(entry, wanted);
          } catch (error) {
            await transaction.recordItem(
              accountId: checked.accountId,
              infoHash: item.infohash,
              targetFolderId: target.id,
              relativeFile: item.file,
              state: 'unknown_remote_state',
            );
            results.add(
              Cloud115BtBatchItemResult(
                relativeFile: item.file,
                infoHash: item.infohash,
                state: 'unknown_remote_state',
                message: '本项 BT 提交结果未确认；禁止重发。本轮继续处理其他种子。${_safeMessage(error)}',
              ),
            );
            continue;
          }
          if (submitted.infoHash.toLowerCase() != item.infohash.toLowerCase() ||
              submitted.targetFolderId != target.id) {
            await transaction.recordItem(
              accountId: checked.accountId,
              infoHash: item.infohash,
              targetFolderId: target.id,
              relativeFile: item.file,
              state: 'unknown_remote_state',
            );
            return stop(
              item.file,
              item.infohash,
              'unknown_remote_state',
              'BT 提交响应与当前 Infohash 或目标目录不一致；禁止重发。',
            );
          }

          if (submitted.state == 'ACCEPTED' ||
              submitted.state == 'REMOTE_TASK_FOUND') {
            await transaction.recordItem(
              accountId: checked.accountId,
              infoHash: item.infohash,
              targetFolderId: target.id,
              relativeFile: item.file,
              state: 'submitted',
            );
            if (transaction.cleanupAfterSubmit) {
              final deleted = await _deleteAfterRemoteProof(
                transaction: transaction,
                entry: entry,
                target: target,
                accountId: checked.accountId,
                deleteTorrent: deleteTorrent,
              );
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: deleted
                      ? 'local_torrent_removed'
                      : 'submitted_cleanup_pending',
                  message: deleted
                      ? '远端同哈希任务已核实；按设置删除了本地 Torrent。'
                      : '尚未能只读确认远端任务或本地删除失败；已保留 Torrent。',
                ),
              );
            } else {
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'submitted',
                  message: submitted.state == 'REMOTE_TASK_FOUND'
                      ? '已只读核实到远端同 Infohash 任务；本地 Torrent 已保留。'
                      : '115 已接受 BT 提交请求；云端下载状态尚未确认，本地 Torrent 已保留。',
                ),
              );
            }
            continue;
          }
          if (submitted.state == 'REJECTED' ||
              submitted.state == 'ALREADY_PRESENT') {
            final disposition = _submissionDisposition(submitted);
            cloud115.Cloud115BtTaskStatus task;
            try {
              task = await queryTask(item.infohash);
              _verifyTask(task, item.infohash, target);
            } catch (error) {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'duplicate_lookup_unknown',
              );
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'duplicate_lookup_unknown',
                  message:
                      '$disposition；只读查重暂时无法确认，保留本地种子、不重试并继续下一项。${_safeMessage(error)}',
                ),
              );
              continue;
            }
            final blockedState = _taskStopState(task.state);
            if (blockedState != null) {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: blockedState,
              );
              return stop(
                item.file,
                item.infohash,
                blockedState,
                task.statusText.trim().isEmpty
                    ? '115 查询返回账号级访问限制；本批次停止写入。'
                    : '${task.statusText.trim()} 本批次停止写入。',
              );
            }
            if (task.state == 'found') {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'duplicate_found',
              );
              final deleted = transaction.cleanupAfterSubmit
                  ? await _deleteAfterRemoteProof(
                      transaction: transaction,
                      entry: entry,
                      target: target,
                      accountId: checked.accountId,
                      deleteTorrent: deleteTorrent,
                    )
                  : false;
              final state = deleted
                  ? 'local_torrent_removed'
                  : transaction.cleanupAfterSubmit
                  ? 'duplicate_found_delete_failed'
                  : 'duplicate_found';
              if (state == 'duplicate_found_delete_failed') {
                await transaction.recordItem(
                  accountId: checked.accountId,
                  infoHash: item.infohash,
                  targetFolderId: target.id,
                  relativeFile: item.file,
                  state: state,
                );
              }
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: state,
                  message: deleted
                      ? '$disposition，但只读查询确认远端同哈希任务存在；已删除本地 Torrent。'
                      : transaction.cleanupAfterSubmit
                      ? '$disposition，远端同哈希任务已确认；本地删除未完成，保留种子并继续下一项。'
                      : '$disposition，远端同哈希任务已确认；按设置保留本地种子。',
                ),
              );
              continue;
            }
            if (task.state == 'elsewhere') {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'duplicate_elsewhere',
              );
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'duplicate_elsewhere',
                  message:
                      '$disposition；${task.statusText.trim().isEmpty ? '同哈希任务位于其它目录或目录信息未确认' : task.statusText.trim()} 已归档为已存在，保留本地种子，不再提交或核对。',
                ),
              );
              continue;
            }
            if (task.state != 'not_found' ||
                submitted.state == 'ALREADY_PRESENT') {
              await transaction.recordItem(
                accountId: checked.accountId,
                infoHash: item.infohash,
                targetFolderId: target.id,
                relativeFile: item.file,
                state: 'duplicate_lookup_unknown',
              );
              results.add(
                Cloud115BtBatchItemResult(
                  relativeFile: item.file,
                  infoHash: item.infohash,
                  state: 'duplicate_lookup_unknown',
                  message:
                      '$disposition；${task.statusText.trim().isEmpty ? '远端同哈希状态或目标目录未确认' : task.statusText.trim()}，保留本地种子、不重试并继续下一项。',
                ),
              );
              continue;
            }
          }

          final state = switch (submitted.state) {
            'WAF_BLOCKED' => 'waf_blocked',
            'RATE_LIMITED' => 'rate_limited',
            'AUTH_EXPIRED' => 'auth_expired',
            'ACCESS_DENIED' => 'access_denied',
            'CHALLENGE_REQUIRED' => 'challenge_required',
            'REJECTED' => 'rejected',
            _ => 'unknown_remote_state',
          };
          await transaction.recordItem(
            accountId: checked.accountId,
            infoHash: item.infohash,
            targetFolderId: target.id,
            relativeFile: item.file,
            state: state,
          );
          if (const {
            'waf_blocked',
            'rate_limited',
            'auth_expired',
            'access_denied',
            'challenge_required',
          }.contains(state)) {
            return stop(item.file, item.infohash, state, submitted.message);
          }
          results.add(
            Cloud115BtBatchItemResult(
              relativeFile: item.file,
              infoHash: item.infohash,
              state: state,
              message: state == 'rejected'
                  ? '${_submissionDisposition(submitted)}。 已跳过本项并继续处理其他种子。'
                  : '${submitted.message} 本项不会重发；本轮继续处理其他种子。',
            ),
          );
          continue;
        }
        onProgress?.call(entries.length, entries.length, '', 'completed');
        return Cloud115BtBatchReport(results: results, stopped: false);
      });
    } catch (error) {
      return Cloud115BtBatchReport(
        results: const [],
        stopped: true,
        error: '批次账本不可用，已失败关闭；没有继续写入。${_safeMessage(error)}',
      );
    }
  }

  static String _safeExitPhase(String stage) => switch (stage) {
    'preflight' => '只读核对账号与远端任务',
    'recovering_upload' => '恢复已有上传结果',
    'uploading' => '上传 Torrent',
    'submitting' => '提交 BT 任务',
    'completed' => '批次完成',
    _ => '逐项处理 Torrent',
  };

  Future<bool> _deleteAfterRemoteProof({
    required Cloud115BtBatchLedgerTransaction transaction,
    required EhCheckedManifestEntry entry,
    required cloud115.Cloud115BtFolderSelection target,
    required String accountId,
    required Cloud115BtBatchTorrentDelete deleteTorrent,
  }) async {
    try {
      await deleteTorrent(entry, accountId, target);
    } catch (_) {
      return false;
    }
    await transaction.recordItem(
      accountId: accountId,
      infoHash: entry.item.infohash,
      targetFolderId: target.id,
      relativeFile: entry.item.file,
      state: 'local_torrent_removed',
    );
    return true;
  }

  static void _verifyPreflight(
    cloud115.Cloud115BtPreflight result,
    String expectedHash,
    cloud115.Cloud115BtFolderSelection target,
  ) {
    if (result.infoHash.toLowerCase() != expectedHash.toLowerCase() ||
        result.targetFolderId != target.id ||
        result.targetFolderPath != target.path) {
      throw StateError('115 预检结果与当前 Torrent 或目标目录不一致');
    }
  }

  static void _verifyTask(
    cloud115.Cloud115BtTaskStatus result,
    String expectedHash,
    cloud115.Cloud115BtFolderSelection target,
  ) {
    if (result.infoHash.toLowerCase() != expectedHash.toLowerCase() ||
        (result.state == 'found' && result.targetFolderId != target.id)) {
      throw StateError('115 任务查询结果与当前 Torrent 或目标目录不一致');
    }
  }

  static String? _taskStopState(String state) => switch (state) {
    'WAF_BLOCKED' => 'waf_blocked',
    'RATE_LIMITED' => 'rate_limited',
    'AUTH_EXPIRED' => 'auth_expired',
    'ACCESS_DENIED' => 'access_denied',
    'CHALLENGE_REQUIRED' => 'challenge_required',
    _ => null,
  };

  static String _submissionDisposition(cloud115.Cloud115BtSubmitResult result) {
    if (result.state == 'ALREADY_PRESENT') return '115 报告同哈希任务已存在';
    final code = RegExp(
      r'(?:错误码|error\s*code)\s*[:：]?\s*(-?\d{1,19})(?!\d)',
      caseSensitive: false,
    ).firstMatch(result.message)?.group(1);
    return code == null ? '115 拒绝了提交' : '115 拒绝了提交（错误码 $code）';
  }

  static String _safeMessage(Object _) => '运行细节已隐藏；请检查 115 账号、目标目录和网络状态。';
}
