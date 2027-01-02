import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

// Keep in sync with remote_scan.rs. Never pass through arbitrary reason text.
final _scan = RegExp(
  r'^(?:[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}'
  r'(?:\.[0-9]{3,6})?Z? )?'
  r'(rch_scan_v2 requested=(?:incremental|full) effective=(?:incremental|full) '
  r'reason=(?:no_baseline|interrupted_incremental|resume_full|previous_not_successful|deep_due|requested) '
  r'generation=[0-9]{1,19} baseline=[01] deep=[01] ready=[0-9]{1,19} pending=[0-9]{1,19})$',
);

List<String> _recentScans(String root) {
  final path = '$root/scan_diag.log';
  if (FileSystemEntity.typeSync(path, followLinks: false) !=
      FileSystemEntityType.file) {
    return [];
  }
  final file = File(path).openSync();
  try {
    const limit = 64 * 1024;
    final size = file.lengthSync();
    if (size > limit) file.setPositionSync(size - limit);
    final tail = latin1.decode(file.readSync(limit));
    final lines = tail.split('\n');
    final result = <String>[];
    // Ignore the first fragment of a clipped line. Split only on LF.
    for (final line in lines.skip(size > limit ? 1 : 0)) {
      final body = line.endsWith('\r') ? line.substring(0, line.length - 1) : line;
      final safe = _scan.firstMatch(body)?.group(1);
      if (safe != null) result.add(safe);
    }
    return result.reversed.take(5).toList();
  } finally {
    file.closeSync();
  }
}

bool _validCover(File cover) {
  final file = cover.openSync();
  try {
    final bytes = file.lengthSync() - 8;
    if (bytes <= 0 || bytes > 16 * 1024 * 1024) return false;
    final header = file.readSync(8);
    if (header.length != 8) return false;
    final data = ByteData.sublistView(header);
    final w = data.getUint32(0, Endian.little);
    final h = data.getUint32(4, Endian.little);
    // Bound both dimensions before multiplying untrusted uint32 values.
    return w > 0 && h > 0 && w <= bytes && h <= bytes && w * h * 4 == bytes;
  } finally {
    file.closeSync();
  }
}

Future<String> cacheDiagnostics(String root) => Isolate.run(() async {
  if (root.isEmpty) return '缓存目录不可用';
  var valid = 0;
  var invalid = 0;
  var unreadable = 0;
  var status = '';
  try {
    final dir = Directory('$root/cache/cover');
    for (final path in [dir.parent.path, dir.path]) {
      final type = FileSystemEntity.typeSync(path, followLinks: false);
      if (type == FileSystemEntityType.directory) continue;
      status = type == FileSystemEntityType.notFound ? '（目录不存在）' : '（目录不可用）';
      break;
    }
    if (status.isEmpty) {
      await for (final entry in dir.list(followLinks: false)) {
        if (entry is! File || !entry.path.endsWith('.cover-v2')) continue;
        try {
          if (_validCover(entry)) {
            valid++;
          } else {
            invalid++;
          }
        } on FileSystemException {
          unreadable++;
        }
      }
    }
  } on FileSystemException {
    status = '（统计未完成）';
  }
  final lines = [
    '磁盘 .cover-v2 文件 ${valid + invalid + unreadable}$status',
    '头部与长度有效 $valid，异常 $invalid，读取失败 $unreadable',
    '最近扫描（最新在前，ready / pending 为封面任务数）',
  ];
  try {
    final scans = _recentScans(root);
    lines.addAll(scans.isEmpty ? ['暂无匹配记录'] : scans);
  } on FileSystemException {
    lines.add('日志读取失败');
  }
  return lines.join('\n');
});
