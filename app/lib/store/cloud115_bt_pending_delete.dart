import 'dart:io';

/// 「待删除目录」：已确认云端有对应任务的本地种子先搬到这里，再定时清空。
///
/// 为什么不直接删：删除是不可逆的，而"云端确实有这个任务"这个判断本来
/// 由 Rust 侧的 `bt_delete_local_torrent_if_remote_task_found` 负责，那套
/// 三重一致（本地 infohash / 账号 / 远端任务与目标目录）是安全边界。
/// 在这里用快照在 Dart 侧重新推一遍，等于在两个地方维护同一条判据 ——
/// 迟早会有一条被改弱。
///
/// 所以实际流程是：**先复制**到待删除目录，**再调用那个已有的删除接口**。
///   - 证明通过 → 原件被删掉，待删除目录里留一份，随时可还原；
///   - 证明不通过 → 删掉刚复制的副本，原件原样还在。
/// 判定一秒都没有被复制，只是把"删掉"换成了"先留一份再删掉"。
class Cloud115BtPendingDelete {
  static const directoryName = '_pending_delete';

  const Cloud115BtPendingDelete();

  /// 待删除目录的路径。
  static String directoryFor(String outputDir) {
    final separator = outputDir.endsWith('/') || outputDir.endsWith('\\')
        ? ''
        : Platform.pathSeparator;
    return '$outputDir$separator$directoryName';
  }

  /// 把 [relativeFile] 搬进待删除目录，然后调用 [proveAndDelete]。
  ///
  /// [proveAndDelete] 必须抛异常表示"证明不通过、没有删除"。
  /// 一旦它正常返回，原件即视为已删，副本保留；它抛异常则副本撤回。
  Future<PendingDeleteResult> moveOne({
    required String outputDir,
    required String relativeFile,
    required Future<void> Function() proveAndDelete,
  }) async {
    final source = File(_join(outputDir, relativeFile));
    if (!await source.exists()) {
      return const PendingDeleteResult.missing();
    }

    final pendingDir = Directory(directoryFor(outputDir));
    await pendingDir.create(recursive: true);
    final staged = File(_join(pendingDir.path, _basename(relativeFile)));

    // 上一次中断留下同名副本时先清掉，避免把旧内容当成这一次的。
    if (await staged.exists()) await staged.delete();

    final bytes = await source.length();
    await source.copy(staged.path);

    try {
      await proveAndDelete();
    } catch (error) {
      // 证明没过：撤回副本，原件没动过。
      if (await staged.exists()) await staged.delete();
      return PendingDeleteResult.rejected(error.toString());
    }

    // 证明过了但原件还在（比如删除接口只返回了成功却没删掉）：
    // 这时不能假装成功，把副本留着、把情况报出去。
    if (await source.exists()) {
      return PendingDeleteResult.keptBoth(bytes);
    }
    return PendingDeleteResult.moved(bytes);
  }

  /// 一次搬一批。逐个走证明，一个失败不影响后面的。
  Future<PendingDeleteBatch> moveMany({
    required String outputDir,
    required Iterable<String> relativeFiles,
    required Future<void> Function(String relativeFile) proveAndDelete,
  }) async {
    var moved = 0;
    var rejected = 0;
    var missing = 0;
    var keptBoth = 0;
    var bytes = 0;
    final errors = <String>[];

    for (final file in relativeFiles) {
      final result = await moveOne(
        outputDir: outputDir,
        relativeFile: file,
        proveAndDelete: () => proveAndDelete(file),
      );
      switch (result.status) {
        case PendingDeleteStatus.moved:
          moved++;
          bytes += result.bytes;
        case PendingDeleteStatus.rejected:
          rejected++;
          if (result.error != null) errors.add('$file：${result.error}');
        case PendingDeleteStatus.missing:
          missing++;
        case PendingDeleteStatus.keptBoth:
          keptBoth++;
          bytes += result.bytes;
          errors.add('$file：远端已确认，但本地文件没有被删除');
      }
    }

    return PendingDeleteBatch(
      moved: moved,
      rejected: rejected,
      missing: missing,
      keptBoth: keptBoth,
      bytes: bytes,
      errors: errors,
    );
  }

  /// 待删除目录里当前的占用。
  Future<PendingDeleteInventory> inventory(String outputDir) async {
    final dir = Directory(directoryFor(outputDir));
    if (!await dir.exists()) {
      return const PendingDeleteInventory(count: 0, bytes: 0);
    }
    var count = 0;
    var bytes = 0;
    await for (final entity in dir.list(followLinks: false)) {
      if (entity is! File) continue;
      // 只认种子：别的文件是别人放的，不动。
      if (!entity.path.toLowerCase().endsWith('.torrent')) continue;
      count++;
      try {
        bytes += await entity.length();
      } catch (_) {
        // 读不到大小不影响计数；不让一个坏文件挡住整次统计。
      }
    }
    return PendingDeleteInventory(count: count, bytes: bytes);
  }

  /// 清空待删除目录。每天跑一次。
  ///
  /// 幂等：目录不存在、删到一半失败，都可以直接再调一次。
  Future<PendingDeletePurge> purge(String outputDir) async {
    final dir = Directory(directoryFor(outputDir));
    if (!await dir.exists()) {
      return const PendingDeletePurge(removed: 0, bytes: 0, failed: 0);
    }
    var removed = 0;
    var bytes = 0;
    var failed = 0;
    await for (final entity in dir.list(followLinks: false)) {
      if (entity is! File) continue;
      try {
        final size = await entity.length();
        await entity.delete();
        removed++;
        bytes += size;
      } catch (_) {
        failed++;
      }
    }
    return PendingDeletePurge(removed: removed, bytes: bytes, failed: failed);
  }

  /// 体积文案。和 EhTorrentSummary.formatBytes 保持同一读法，
  /// 但不去依赖那个类：种子目录和 115 批次是两条独立的功能线。
  static String describeBytes(int bytes) {
    if (bytes <= 0) return '0 B';
    const units = ['B', 'KB', 'MB', 'GB'];
    var value = bytes.toDouble();
    var unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
      value /= 1024;
      unit++;
    }
    if (unit == 0) return '${value.round()} B';
    return '${value.toStringAsFixed(value >= 100 ? 0 : 1)} ${units[unit]}';
  }

  static String _join(String dir, String relative) {
    final separator = Platform.pathSeparator;
    final cleaned = relative.replaceAll('/', separator);
    final trimmed = dir.endsWith(separator)
        ? dir.substring(0, dir.length - 1)
        : dir;
    return '$trimmed$separator$cleaned';
  }

  static String _basename(String relative) {
    final index = relative.lastIndexOf(RegExp(r'[/\\]'));
    return index < 0 ? relative : relative.substring(index + 1);
  }
}

enum PendingDeleteStatus {
  /// 已进待删除目录，原件已删。
  moved,

  /// 证明未通过，已撤回副本，原件未动。
  rejected,

  /// 原件本来就不在。
  missing,

  /// 证明过了但原件还在 —— 副本留着，但要报出来。
  keptBoth,
}

class PendingDeleteResult {
  const PendingDeleteResult._(this.status, this.bytes, this.error);

  const PendingDeleteResult.moved(int bytes)
    : this._(PendingDeleteStatus.moved, bytes, null);
  const PendingDeleteResult.rejected(String error)
    : this._(PendingDeleteStatus.rejected, 0, error);
  const PendingDeleteResult.missing() : this._(PendingDeleteStatus.missing, 0, null);
  const PendingDeleteResult.keptBoth(int bytes)
    : this._(PendingDeleteStatus.keptBoth, bytes, null);

  final PendingDeleteStatus status;
  final int bytes;
  final String? error;

  bool get ok =>
      status == PendingDeleteStatus.moved ||
      status == PendingDeleteStatus.missing;
}

class PendingDeleteInventory {
  const PendingDeleteInventory({required this.count, required this.bytes});

  final int count;
  final int bytes;
}

class PendingDeletePurge {
  const PendingDeletePurge({
    required this.removed,
    required this.bytes,
    required this.failed,
  });

  final int removed;
  final int bytes;
  final int failed;
}

class PendingDeleteBatch {
  const PendingDeleteBatch({
    required this.moved,
    required this.rejected,
    required this.missing,
    required this.keptBoth,
    required this.bytes,
    required this.errors,
  });

  final int moved;
  final int rejected;
  final int missing;
  final int keptBoth;
  final int bytes;

  /// 每个被拒绝/异常的条目的原因，供界面显示前几条。
  final List<String> errors;

  bool get allMoved => rejected == 0 && keptBoth == 0;
}
