import 'dart:convert';

import 'package:app/store/eh_subscription_store.dart';
import 'package:app/ui/eh_torrent_summary_card.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

EhSavedItem _item(String file, {int bytes = 0}) => EhSavedItem(
  infohash: '',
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
  bytes: bytes,
);

EhCheckedManifestEntry _disk(String file, {int bytes = 0}) =>
    EhCheckedManifestEntry(
      item: _item(file, bytes: bytes),
      fileStatus: EhSavedFileStatus.present,
      validationStatus: EhTorrentValidationStatus.valid,
      fullPath: '/tmp/$file',
    );

Widget _host(EhSubscriptionStore store, {VoidCallback? onRefresh}) =>
    MaterialApp(
      home: Scaffold(
        body: EhTorrentSummaryCard(store: store, onRefresh: onRefresh),
      ),
    );

EhSubscriptionStore _store({
  required EhManifestReport disk,
  required List<EhSavedItem> manifest,
}) => EhSubscriptionStore.forTest(
  manifest: manifest,
  torrentDirectoryReport: disk,
);

void main() {
  testWidgets('显示磁盘数、占用、已校验、无对应记录', (tester) async {
    final store = _store(
      disk: EhManifestReport(
        status: EhManifestReadStatus.ready,
        entries: [
          _disk('a.torrent', bytes: 1024 * 1024),
          _disk('b.torrent', bytes: 1024 * 1024),
          _disk('orphan.torrent', bytes: 1024 * 1024),
        ],
      ),
      manifest: [_item('a.torrent'), _item('b.torrent')],
    );

    await tester.pumpWidget(_host(store));
    await tester.pump();

    expect(find.byKey(const ValueKey('eh_torrent_summary_card')), findsOneWidget);
    expect(find.text('磁盘 3 个种子 · 3.0 MB'), findsOneWidget);
    expect(
      find.byKey(const ValueKey('eh_torrent_summary_磁盘种子')),
      findsOneWidget,
    );
    expect(
      tester
          .widget<Text>(find.byKey(const ValueKey('eh_torrent_summary_磁盘种子')))
          .data,
      '磁盘种子 3 个',
    );
    expect(
      tester
          .widget<Text>(find.byKey(const ValueKey('eh_torrent_summary_已校验')))
          .data,
      '已校验 3 个',
    );
    expect(
      tester
          .widget<Text>(find.byKey(const ValueKey('eh_torrent_summary_无对应记录')))
          .data,
      '无对应记录 1 个',
    );
  });

  testWidgets('目录未配置时整张卡不出现，不给假数字', (tester) async {
    final store = _store(
      disk: const EhManifestReport(status: EhManifestReadStatus.unconfigured),
      manifest: const [],
    );

    await tester.pumpWidget(_host(store));
    await tester.pump();

    expect(find.byKey(const ValueKey('eh_torrent_summary_card')), findsNothing);
  });

  testWidgets('刷新按钮会去打目录统计', (tester) async {
    var refreshed = 0;
    final store = _store(
      disk: EhManifestReport(
        status: EhManifestReadStatus.ready,
        entries: [_disk('a.torrent')],
      ),
      manifest: [_item('a.torrent')],
    );

    await tester.pumpWidget(_host(store, onRefresh: () => refreshed++));
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('eh_torrent_summary_refresh')));
    await tester.pump();
    expect(refreshed, 1);
  });

  testWidgets('超过阈值时给一句可操作的提示', (tester) async {
    final store = _store(
      disk: EhManifestReport(
        status: EhManifestReadStatus.ready,
        entries: [
          for (var i = 0; i < 25; i++) _disk('orphan$i.torrent'),
        ],
      ),
      manifest: const [],
    );

    await tester.pumpWidget(_host(store));
    await tester.pump();

    expect(
      find.byKey(const ValueKey('eh_torrent_summary_hint')),
      findsOneWidget,
    );
    expect(find.textContaining('找不到对应项'), findsOneWidget);
  });

  testWidgets('没超阈值时不多嘴', (tester) async {
    final store = _store(
      disk: EhManifestReport(
        status: EhManifestReadStatus.ready,
        entries: [_disk('a.torrent')],
      ),
      manifest: [_item('a.torrent')],
    );

    await tester.pumpWidget(_host(store));
    await tester.pump();

    expect(find.byKey(const ValueKey('eh_torrent_summary_hint')), findsNothing);
  });

  testWidgets('刷新回来的新快照会让卡片自己跟着变', (tester) async {
    var payload = jsonEncode({
      'status': 'ready',
      'entries': [
        {
          'item': {'file': 'a.torrent', 'bytes': 0},
          'file_status': 'present',
          'validation_status': 'valid',
          'full_path': '/tmp/a.torrent',
        },
      ],
    });
    final store = EhSubscriptionStore.forTest(
      rules: {'out_dir': '/tmp/eh'},
      manifest: [_item('a.torrent')],
      torrentDirectoryLoader: (_) async => payload,
    );

    await tester.pumpWidget(_host(store));
    await store.refreshTorrentDirectory();
    await tester.pump();
    expect(find.text('磁盘 1 个种子 · 0 B'), findsOneWidget);

    // 第二次刷新回来两个文件：卡片应当自己更新，不需要外部重建。
    payload = jsonEncode({
      'status': 'ready',
      'entries': [
        {
          'item': {'file': 'a.torrent', 'bytes': 0},
          'file_status': 'present',
          'validation_status': 'valid',
          'full_path': '/tmp/a.torrent',
        },
        {
          'item': {'file': 'b.torrent', 'bytes': 0},
          'file_status': 'present',
          'validation_status': 'valid',
          'full_path': '/tmp/b.torrent',
        },
      ],
    });
    await store.refreshTorrentDirectory();
    await tester.pump();

    expect(find.text('磁盘 2 个种子 · 0 B'), findsOneWidget);
  });
}
