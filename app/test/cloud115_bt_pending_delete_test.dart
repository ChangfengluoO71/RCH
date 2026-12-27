import 'dart:io';

import 'package:app/store/cloud115_bt_pending_delete.dart';
import 'package:flutter_test/flutter_test.dart';

/// 用真实临时目录：这里要验的正是"文件到底还在不在"，
/// 用假的文件系统测出来的结论不算数。
void main() {
  late Directory root;
  late String outDir;
  final cleanup = const Cloud115BtPendingDelete();

  setUp(() async {
    root = await Directory.systemTemp.createTemp('rch_pending_delete_');
    outDir = root.path;
  });

  tearDown(() async {
    if (await root.exists()) await root.delete(recursive: true);
  });

  Future<File> seed(String name, {int bytes = 16}) async {
    final file = File('$outDir${Platform.pathSeparator}$name');
    await file.writeAsBytes(List<int>.filled(bytes, 7));
    return file;
  }

  test('证明通过：原件消失、副本留在待删除目录', () async {
    final source = await seed('a.torrent', bytes: 32);

    final result = await cleanup.moveOne(
      outputDir: outDir,
      relativeFile: 'a.torrent',
      proveAndDelete: () async => source.delete(),
    );

    expect(result.status, PendingDeleteStatus.moved);
    expect(result.bytes, 32);
    expect(await source.exists(), isFalse, reason: '原件必须已经被证明链删掉');
    final staged = File(
      '${Cloud115BtPendingDelete.directoryFor(outDir)}${Platform.pathSeparator}a.torrent',
    );
    expect(await staged.exists(), isTrue);
    expect(await staged.length(), 32, reason: '副本内容要和原件一致');
  });

  test('证明不通过：原件一点都不动，副本也不留', () async {
    final source = await seed('b.torrent');

    final result = await cleanup.moveOne(
      outputDir: outDir,
      relativeFile: 'b.torrent',
      proveAndDelete: () async => throw StateError('远端没有对应任务'),
    );

    expect(result.status, PendingDeleteStatus.rejected);
    expect(result.ok, isFalse);
    expect(result.error, contains('远端没有对应任务'));
    expect(await source.exists(), isTrue, reason: '证明没过就必须原样保留');
    expect(await cleanup.inventory(outDir).then((i) => i.count), 0);
  });

  test('证明"成功"但原件还在：不能假装搬走了', () async {
    // 删除接口返回成功却没真删 —— 静默当作成功会让人以为文件进了待删除目录。
    await seed('c.torrent');

    final result = await cleanup.moveOne(
      outputDir: outDir,
      relativeFile: 'c.torrent',
      proveAndDelete: () async {},
    );

    expect(result.status, PendingDeleteStatus.keptBoth);
    expect(result.ok, isFalse);
  });

  test('原文件不存在时直接返回，不凭空建目录', () async {
    final result = await cleanup.moveOne(
      outputDir: outDir,
      relativeFile: 'nope.torrent',
      proveAndDelete: () async => fail('不该走到证明这一步'),
    );

    expect(result.status, PendingDeleteStatus.missing);
    expect(
      await Directory(Cloud115BtPendingDelete.directoryFor(outDir)).exists(),
      isFalse,
    );
  });

  test('上一次中断留下的同名副本会被覆盖，不会混进旧内容', () async {
    final pendingDir = Directory(Cloud115BtPendingDelete.directoryFor(outDir));
    await pendingDir.create(recursive: true);
    final stale = File('${pendingDir.path}${Platform.pathSeparator}d.torrent');
    await stale.writeAsBytes(List<int>.filled(4, 1));

    final source = await seed('d.torrent', bytes: 64);
    await cleanup.moveOne(
      outputDir: outDir,
      relativeFile: 'd.torrent',
      proveAndDelete: () async => source.delete(),
    );

    expect(await stale.length(), 64);
  });

  test('统计只数种子文件，别的文件不算', () async {
    final pendingDir = Directory(Cloud115BtPendingDelete.directoryFor(outDir));
    await pendingDir.create(recursive: true);
    await File('${pendingDir.path}${Platform.pathSeparator}x.torrent')
        .writeAsBytes(List<int>.filled(10, 0));
    await File('${pendingDir.path}${Platform.pathSeparator}notes.txt')
        .writeAsString('not a torrent');

    final inventory = await cleanup.inventory(outDir);
    expect(inventory.count, 1);
    expect(inventory.bytes, 10);
  });

  test('目录不存在时统计为 0，不报错', () async {
    final inventory = await cleanup.inventory(outDir);
    expect(inventory.count, 0);
    expect(inventory.bytes, 0);
  });

  test('清空：删掉全部种子并报告释放的体积', () async {
    final pendingDir = Directory(Cloud115BtPendingDelete.directoryFor(outDir));
    await pendingDir.create(recursive: true);
    for (var i = 0; i < 3; i++) {
      await File('${pendingDir.path}${Platform.pathSeparator}f$i.torrent')
          .writeAsBytes(List<int>.filled(100, 0));
    }

    final purge = await cleanup.purge(outDir);
    expect(purge.removed, 3);
    expect(purge.bytes, 300);
    expect(purge.failed, 0);
    expect((await cleanup.inventory(outDir)).count, 0);
  });

  test('清空是幂等的：连着调两次都正常', () async {
    await cleanup.purge(outDir);
    final second = await cleanup.purge(outDir);
    expect(second.removed, 0);
    expect(second.failed, 0);
  });

  test('子目录不会被当成种子删掉', () async {
    final pendingDir = Directory(Cloud115BtPendingDelete.directoryFor(outDir));
    final nested = Directory('${pendingDir.path}${Platform.pathSeparator}sub');
    await nested.create(recursive: true);

    final purge = await cleanup.purge(outDir);
    expect(purge.removed, 0);
    expect(await nested.exists(), isTrue);
  });

  test('待删除目录不会被当成 EH 目录里的种子扫进去', () async {
    // 目录名没有 .torrent 后缀，也不会递归 —— 但这条值得钉住：
    // 一旦它出现在种子清单里，用户会看到"刚清掉的又回来了"。
    await seed('real.torrent');
    final pendingDir = Directory(Cloud115BtPendingDelete.directoryFor(outDir));
    await pendingDir.create(recursive: true);
    await File('${pendingDir.path}${Platform.pathSeparator}p.torrent')
        .writeAsBytes(List<int>.filled(8, 0));

    final topLevel = await Directory(outDir)
        .list(followLinks: false)
        .where((e) => e is File && e.path.endsWith('.torrent'))
        .length;
    expect(topLevel, 1);
  });
}
