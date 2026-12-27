import 'package:app/store/cloud115_bt_pending_delete.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/ui/eh_pending_delete_section.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

EhSavedItem _item(String file, {int bytes = 0}) => EhSavedItem(
  infohash: 'hash_$file',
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

EhCheckedManifestEntry _entry(String file, {int bytes = 0}) =>
    EhCheckedManifestEntry(
      item: _item(file, bytes: bytes),
      fileStatus: EhSavedFileStatus.present,
      validationStatus: EhTorrentValidationStatus.valid,
      fullPath: '/tmp/$file',
    );

Widget _host({
  required List<EhCheckedManifestEntry> entries,
  PendingDeleteInventory inventory = const PendingDeleteInventory(
    count: 0,
    bytes: 0,
  ),
  Future<void> Function(List<EhCheckedManifestEntry>)? onMove,
  Future<void> Function()? onPurge,
  bool busy = false,
}) => MaterialApp(
  home: Scaffold(
    body: SingleChildScrollView(
      child: EhPendingDeleteSection(
        entries: entries,
        inventory: inventory,
        busy: busy,
        onMoveSelected: onMove ?? (_) async {},
        onPurge: onPurge ?? () async {},
      ),
    ),
  ),
);

void main() {
  testWidgets('没有候选时说明白，不显示选择控件', (tester) async {
    await tester.pumpWidget(_host(entries: []));
    await tester.pump();

    expect(find.text('没有可直接清理的种子'), findsOneWidget);
    expect(find.byKey(const ValueKey('eh_pending_select_all')), findsNothing);
    expect(find.byKey(const ValueKey('eh_pending_move')), findsNothing);
  });

  testWidgets('全选：一次选中全部，已选计数与体积跟着变', (tester) async {
    await tester.pumpWidget(
      _host(
        entries: [
          _entry('a.torrent', bytes: 1024 * 1024),
          _entry('b.torrent', bytes: 1024 * 1024),
        ],
      ),
    );
    await tester.pump();

    expect(find.text('未选择'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('eh_pending_select_all')));
    await tester.pump();

    expect(find.textContaining('已选 2 个'), findsOneWidget);
    expect(find.textContaining('2.0 MB'), findsOneWidget);
  });

  testWidgets('再点一次全选就取消全部', (tester) async {
    await tester.pumpWidget(
      _host(entries: [_entry('a.torrent'), _entry('b.torrent')]),
    );
    await tester.pump();

    final all = find.byKey(const ValueKey('eh_pending_select_all'));
    await tester.tap(all);
    await tester.pump();
    await tester.tap(all);
    await tester.pump();

    expect(find.text('未选择'), findsOneWidget);
  });

  testWidgets('没选东西时「移入待删除」不可点', (tester) async {
    await tester.pumpWidget(_host(entries: [_entry('a.torrent')]));
    await tester.pump();

    final button = tester.widget<FilledButton>(
      find.byKey(const ValueKey('eh_pending_move')),
    );
    expect(button.onPressed, isNull);
  });

  testWidgets('确认框列出具体文件名和总体积，取消则什么都不发生', (tester) async {
    var moved = <EhCheckedManifestEntry>[];
    await tester.pumpWidget(
      _host(
        entries: [_entry('a.torrent', bytes: 2048)],
        onMove: (selected) async => moved = selected,
      ),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_pending_select_all')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_pending_move')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('eh_pending_confirm')), findsOneWidget);
    expect(find.textContaining('移入待删除（1 个）'), findsOneWidget);
    expect(find.text('a.torrent'), findsWidgets);

    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(moved, isEmpty, reason: '取消必须什么都不做');
  });

  testWidgets('确认后把选中的交给调用方，并清空选择', (tester) async {
    var moved = <EhCheckedManifestEntry>[];
    await tester.pumpWidget(
      _host(
        entries: [_entry('a.torrent'), _entry('b.torrent')],
        onMove: (selected) async => moved = selected,
      ),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_pending_select_all')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_pending_move')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('eh_pending_confirm_yes')));
    await tester.pumpAndSettle();

    expect(moved.map((e) => e.item.file).toList(), ['a.torrent', 'b.torrent']);
    expect(find.text('未选择'), findsOneWidget, reason: '搬完选择要清空');
  });

  testWidgets('分开勾选多个，交给调用方的是勾上的那些', (tester) async {
    var moved = <EhCheckedManifestEntry>[];
    await tester.pumpWidget(
      _host(
        entries: [
          _entry('a.torrent'),
          _entry('b.torrent'),
          _entry('c.torrent'),
        ],
        onMove: (selected) async => moved = selected,
      ),
    );
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('eh_pending_item_b.torrent')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_pending_move')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('eh_pending_confirm_yes')));
    await tester.pumpAndSettle();

    expect(moved.map((e) => e.item.file).toList(), ['b.torrent']);
  });

  testWidgets('待删除目录非空时才出现「清空」，并显示数量与体积', (tester) async {
    await tester.pumpWidget(
      _host(
        entries: [_entry('a.torrent')],
        inventory: const PendingDeleteInventory(count: 3, bytes: 3 * 1024 * 1024),
      ),
    );
    await tester.pump();

    final purge = find.byKey(const ValueKey('eh_pending_purge'));
    expect(purge, findsOneWidget);
    expect(find.textContaining('清空待删除 3 个'), findsOneWidget);
    expect(find.textContaining('3.0 MB'), findsOneWidget);
  });

  testWidgets('待删除目录为空时没有「清空」按钮', (tester) async {
    await tester.pumpWidget(_host(entries: [_entry('a.torrent')]));
    await tester.pump();
    expect(find.byKey(const ValueKey('eh_pending_purge')), findsNothing);
  });

  testWidgets('点「清空」会调用清空回调', (tester) async {
    var purged = 0;
    await tester.pumpWidget(
      _host(
        entries: [_entry('a.torrent')],
        inventory: const PendingDeleteInventory(count: 1, bytes: 10),
        onPurge: () async => purged++,
      ),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_pending_purge')));
    await tester.pump();
    expect(purged, 1);
  });

  testWidgets('忙碌时选择与搬移都被禁用', (tester) async {
    await tester.pumpWidget(
      _host(entries: [_entry('a.torrent')], busy: true),
    );
    await tester.pump();

    final checkbox = tester.widget<Checkbox>(
      find.byKey(const ValueKey('eh_pending_select_all')),
    );
    expect(checkbox.onChanged, isNull);
  });
}
