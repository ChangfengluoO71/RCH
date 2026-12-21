import 'dart:io';

import 'package:app/store/cloud115_bt_batch.dart';
import 'package:app/store/eh_daily_coordinator.dart';
import 'package:app/store/cloud115_bt_daily_workflow.dart';
import 'package:app/store/cloud115_bt_pending_delete.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/models.dart';
import 'package:app/src/rust/source/cloud115/offline.dart' as cloud115;
import 'package:flutter_test/flutter_test.dart';

/// 每日流程只有在**真的跑过一次批次**之后才清待删除目录。
/// 这条不测批次本身（那有别的测试），只测"清空这一步接在哪"。
void main() {
  late Directory root;
  late String outDir;
  final pendingDelete = const Cloud115BtPendingDelete();

  setUp(() async {
    root = await Directory.systemTemp.createTemp('rch_daily_purge_');
    outDir = root.path;
  });

  tearDown(() async {
    if (await root.exists()) await root.delete(recursive: true);
  });

  Future<void> seedPending(int count) async {
    final dir = Directory(Cloud115BtPendingDelete.directoryFor(outDir));
    await dir.create(recursive: true);
    for (var i = 0; i < count; i++) {
      await File(
        '${dir.path}${Platform.pathSeparator}p$i.torrent',
      ).writeAsBytes(List<int>.filled(64, 0));
    }
  }

  EhCheckedManifestEntry entry(String file) => EhCheckedManifestEntry(
    item: EhSavedItem(
      infohash: 'hash',
      titleJpn: 't',
      rating: 0,
      downloads: 0,
      requiredDl: 0,
      postedUtc: '',
      ageYears: null,
      category: '',
      filecount: null,
      filesize: null,
      tags: const [],
      file: file,
      bytes: 64,
    ),
    fileStatus: EhSavedFileStatus.present,
    validationStatus: EhTorrentValidationStatus.valid,
    fullPath: '$outDir/$file',
  );

  test('没有条目时不会去碰待删除目录', () async {
    // 空轮次连批次都不跑，更不该清东西。
    await seedPending(2);
    final run = Cloud115BtDailyWorkflow(
      sources: () => <BookSource>[],
      cookieSessionIsCached: (_) => true,
    );
    final result = await run.run(entries: const [], outputDir: outDir);

    expect(result.status, EhDailyCloudStageStatus.completed);
    final inventory = await pendingDelete.inventory(outDir);
    expect(inventory.count, 2, reason: '空轮次不得清空待删除目录');
  });

  test('跑完一轮批次之后，待删除目录被清空', () async {
    await seedPending(3);

    final ledgerFile = File(
      '${root.path}${Platform.pathSeparator}ledger.jsonl',
    );
    final ledger = Cloud115BtBatchLedger(ledgerFile);
    await ledger.setSelectionPreferences(
      sourceId: 'src115',
      target: const cloud115.Cloud115BtFolderSelection(
        id: '12345',
        parentId: '0',
        name: '待整理',
        path: '/待整理',
      ),
    );

    final run = Cloud115BtDailyWorkflow(
      ledger: ledger,
      sources: () => [
        BookSource(
          id: 'src115',
          name: '115',
          type: '115',
          url: '',
          cookie: 'UID=1; CID=2; SEID=3',
          remoteOnly: false,
        ),
      ],
      cookieSessionIsCached: (_) => true,
      pendingDelete: pendingDelete,
      batchRunner: (source, entries, target, cleanup) async =>
          const Cloud115BtBatchReport(results: [], stopped: false),
    );

    final result = await run.run(
      entries: [entry('a.torrent')],
      outputDir: outDir,
    );

    expect(result.status, isNot(EhDailyCloudStageStatus.failed));
    final inventory = await pendingDelete.inventory(outDir);
    expect(inventory.count, 0, reason: '每天一次的清空应该发生在批次之后');
  });

  test('批次失败时不吞掉错误，也不假装清空成功', () async {
    await seedPending(2);
    final ledgerFile = File(
      '${root.path}${Platform.pathSeparator}ledger2.jsonl',
    );
    final ledger = Cloud115BtBatchLedger(ledgerFile);
    await ledger.setSelectionPreferences(
      sourceId: 'src115',
      target: const cloud115.Cloud115BtFolderSelection(
        id: '12345',
        parentId: '0',
        name: '待整理',
        path: '/待整理',
      ),
    );

    final run = Cloud115BtDailyWorkflow(
      ledger: ledger,
      sources: () => [
        BookSource(
          id: 'src115',
          name: '115',
          type: '115',
          url: '',
          cookie: 'UID=1; CID=2; SEID=3',
          remoteOnly: false,
        ),
      ],
      cookieSessionIsCached: (_) => true,
      pendingDelete: pendingDelete,
      batchRunner: (source, entries, target, cleanup) async =>
          throw StateError('批次炸了'),
    );

    final result = await run.run(
      entries: [entry('a.torrent')],
      outputDir: outDir,
    );

    expect(result.status, EhDailyCloudStageStatus.failed);
    expect(
      (await pendingDelete.inventory(outDir)).count,
      2,
      reason: '没跑成的轮次不该顺手清空东西',
    );
  });
}
