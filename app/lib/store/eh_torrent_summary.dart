import 'package:app/store/eh_subscription_store.dart';

/// 种子目录的一份汇总读数。
///
/// 单独成一个纯模型，是因为它要出现在三个互不相干的地方
/// （设置入口的角标、EH 面板顶部的卡片、超阈值时的提示），
/// 而每一处都自己数一遍必然会对不上。数只在这里数一次。
class EhTorrentSummary {
  const EhTorrentSummary({
    required this.available,
    this.diskCount = 0,
    this.totalBytes = 0,
    this.verifiedCount = 0,
    this.orphanCount = 0,
    this.orphansKnown = false,
  });

  /// 目录本身读不出来（没配置 / 不存在 / 不可读）时，一切数字都不成立。
  final bool available;

  /// 磁盘上的种子文件数。
  final int diskCount;

  /// 磁盘种子文件总字节数。
  final int totalBytes;

  /// 通过校验（文件在场且 torrent 有效）的数量。
  final int verifiedCount;

  /// 磁盘上存在、但 manifest 里没有对应记录的数量。
  final int orphanCount;

  /// manifest 是否可用 —— 不可用时 [orphanCount] 是 0，
  /// 但那是"没数"，不是"没有无对应记录"。两者必须能区分，
  /// 否则 manifest 没加载的那一瞬间会谎报"全部正常"。
  final bool orphansKnown;

  /// 超过这个数量的无对应记录就值得提一句。
  static const orphanWarningThreshold = 20;

  /// 超过这个占用就值得提一句。
  static const int bytesWarningThreshold = 500 * 1024 * 1024;

  bool get needsAttention =>
      (orphansKnown && orphanCount > orphanWarningThreshold) ||
      totalBytes > bytesWarningThreshold;

  factory EhTorrentSummary.from({
    required EhManifestReport disk,
    required EhManifestReport manifest,
  }) {
    final available =
        disk.status == EhManifestReadStatus.ready ||
        disk.status == EhManifestReadStatus.empty;
    final manifestUsable =
        manifest.status == EhManifestReadStatus.ready ||
        manifest.status == EhManifestReadStatus.empty;
    // manifest 里已有的文件名。用 `item.file` 对齐：磁盘条目那边
    // `file` 就是文件名本身（Rust 侧 directory_torrent_item 写入的）。
    final known = manifestUsable
        ? {for (final entry in manifest.entries) entry.item.file}
        : const <String>{};

    var bytes = 0;
    var verified = 0;
    var orphans = 0;
    for (final entry in disk.entries) {
      bytes += entry.item.bytes;
      if (entry.fileStatus == EhSavedFileStatus.present &&
          entry.validationStatus == EhTorrentValidationStatus.valid) {
        verified++;
      }
      if (manifestUsable && !known.contains(entry.item.file)) orphans++;
    }

    return EhTorrentSummary(
      available: available,
      diskCount: available ? disk.entries.length : 0,
      totalBytes: available ? bytes : 0,
      verifiedCount: available ? verified : 0,
      orphanCount: orphans,
      orphansKnown: available && manifestUsable,
    );
  }

  /// 人类可读的体积。
  static String formatBytes(int bytes) {
    if (bytes <= 0) return '0 B';
    const units = ['B', 'KB', 'MB', 'GB', 'TB'];
    var value = bytes.toDouble();
    var unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
      value /= 1024;
      unit++;
    }
    // 字节不显示小数（"1.0 B" 没有意义）。
    if (unit == 0) return '${value.round()} B';
    return '${value.toStringAsFixed(value >= 100 ? 0 : 1)} ${units[unit]}';
  }

  String get sizeLabel => formatBytes(totalBytes);

  /// 设置入口那一行能放下的短句。
  String get headline => available ? '磁盘 $diskCount 个种子 · $sizeLabel' : '种子目录未配置';

  /// EH 面板顶部卡片用的分项。
  List<({String label, String value})> get parts => available
      ? [
          (label: '磁盘种子', value: '$diskCount 个'),
          (label: '占用', value: sizeLabel),
          (label: '已校验', value: '$verifiedCount 个'),
          (label: '无对应记录', value: orphansKnown ? '$orphanCount 个' : '未核对'),
        ]
      : const [];
}
