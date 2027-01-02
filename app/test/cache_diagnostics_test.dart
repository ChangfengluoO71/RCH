import 'dart:io';

import 'package:app/store/cache_diagnostics.dart';
import 'package:flutter_test/flutter_test.dart';

const scan = 'rch_scan_v2 requested=incremental effective=incremental '
    'reason=interrupted_incremental generation=23 baseline=1 deep=1 '
    'ready=198 pending=162';

void main() {
  late Directory root;
  late File log;

  setUp(() {
    root = Directory.systemTemp.createTempSync('private_cache_');
    log = File('${root.path}/scan_diag.log');
  });

  tearDown(() => root.deleteSync(recursive: true));

  test('missing data remains absent', () async {
    final report = await cacheDiagnostics(root.path);
    expect(report, contains('文件 0'));
    expect(report, contains('暂无匹配记录'));
    expect(root.listSync(), isEmpty);
  });

  test('checks little endian RGBA headers and leaves broken files alone', () async {
    final dir = Directory('${root.path}/cache/cover')..createSync(recursive: true);
    const pixel = [1, 0, 0, 0, 1, 0, 0, 0, 4, 5, 6, 7];
    File('${dir.path}/secret.cover-v2').writeAsBytesSync(pixel);
    File('${dir.path}/bad.cover-v2').writeAsBytesSync(pixel.sublist(0, 11));
    File('${dir.path}/short.cover-v2').writeAsBytesSync([1]);
    File('${dir.path}/empty.cover-v2').writeAsBytesSync(List.filled(8, 0));
    File('${dir.path}/other.tmp').writeAsBytesSync(pixel);
    final report = await cacheDiagnostics(root.path);
    expect(report, contains('文件 4'));
    expect(report, contains('有效 1，异常 3，读取失败 0'));
    expect(report, isNot(contains('secret')));
    expect(report, isNot(contains(root.path)));
    expect(dir.listSync(), hasLength(5));
  });

  test('rejects extra fields, arbitrary reasons, source IDs and paths', () async {
    const stamp = '2026-12-31T12:00:00Z';
    final full = scan.replaceFirst('effective=incremental', 'effective=full')
        .replaceFirst('interrupted_incremental', 'no_baseline');
    log.writeAsStringSync([
      '$stamp $scan',
      'https://private.example/ $scan',
      '$scan source=secret',
      scan.replaceFirst('interrupted_incremental', 'secret'),
      scan.replaceFirst('deep=1', 'deep=2'),
      scan.replaceFirst('requested=incremental', 'requested=secret'),
      'secret\r$scan',
      full,
    ].join('\r\n'));
    final report = await cacheDiagnostics(root.path);
    expect(report.split('\n').skip(3), orderedEquals([full, scan]));
  });

  test('discards clipped prefixes and limits history to five', () async {
    final padding = 'x' * (65536 - scan.length - 1);
    log.writeAsStringSync('private$scan\n$padding');
    expect(await cacheDiagnostics(root.path), isNot(contains(scan)));
    log.writeAsStringSync('$scan\n' * 8);
    final report = await cacheDiagnostics(root.path);
    expect(scan.allMatches(report), hasLength(5));
  });
}
