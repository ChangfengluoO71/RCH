import 'package:app/repository/tag_repository.dart';
import 'package:app/src/rust/api/library.dart' as frb;
import 'package:app/store/library_catalog.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/store/remote_scan_coordinator.dart';
import 'package:app/store/remote_scan_models.dart';
import 'package:app/ui/home_page.dart';
import 'package:app/ui/source_tree.dart';
import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

const _fixtureSourceId = 'p1-tags-mobile-fixture';
const _fixtureSourcePath = r'C:\p1-tags-mobile-fixture';
const _fixtureTags = ['P1 Zebra', 'P1 Beta', 'P1 Alpha'];
const _fixtureScanSourceId = 'p1-scan-mobile-fixture';

BookSource _bookSource() => BookSource(
  id: _fixtureSourceId,
  type: 'local',
  name: 'P1 tags fixture',
  path: _fixtureSourcePath,
);

ReadRecord _record(String path, String title, int lastReadAt) {
  final key = bookKeyOf('local', _fixtureSourceId, path);
  return ReadRecord(
    key: key,
    sourceId: _fixtureSourceId,
    sourceType: 'local',
    path: path,
    title: title,
    readCount: 1,
    lastReadAt: lastReadAt,
  );
}

frb.SourceAvailabilityDto _sourceDto({
  required String sourceId,
  required String name,
  required String type,
  required String status,
  bool hasLocalSource = true,
  bool hasLocalResource = false,
  bool hasCredentials = false,
  bool isRemote = false,
  bool requiresNetwork = false,
  bool canBrowseOffline = false,
  int comicCount = 2,
  int offlineIndexCount = 0,
}) => frb.SourceAvailabilityDto(
  sourceId: sourceId,
  fingerprint: 'fixture-$sourceId',
  name: name,
  type: type,
  path: _fixtureSourcePath,
  hasLocalSource: hasLocalSource,
  hasLocalResource: hasLocalResource,
  hasCredentials: hasCredentials,
  deviceId: 'p1-mobile-device',
  deviceName: '本机',
  isRemote: isRemote,
  comicCount: PlatformInt64Util.from(comicCount),
  offlineIndexCount: PlatformInt64Util.from(offlineIndexCount),
  canBrowseOffline: canBrowseOffline,
  requiresNetwork: requiresNetwork,
  status: status,
);

class _Snapshot {
  _Snapshot()
    : sources = List<BookSource>.of(LibraryStore.instance.sources),
      records = Map<String, ReadRecord>.of(LibraryStore.instance.records),
      metas = Map<String, BookMeta>.of(LibraryStore.instance.metas),
      devices = List<frb.SourceTreeNodeDto>.of(
        LibraryCatalogStore.instance.devices,
      ),
      catalogLoaded = LibraryCatalogStore.instance.loaded,
      catalogLoadError = LibraryCatalogStore.instance.loadError;

  final List<BookSource> sources;
  final Map<String, ReadRecord> records;
  final Map<String, BookMeta> metas;
  final List<frb.SourceTreeNodeDto> devices;
  final bool catalogLoaded;
  final Object? catalogLoadError;

  void restore() {
    final store = LibraryStore.instance;
    store.sources
      ..clear()
      ..addAll(sources);
    store.records
      ..clear()
      ..addAll(records);
    store.metas
      ..clear()
      ..addAll(metas);
    store.notifyListeners();

    final catalog = LibraryCatalogStore.instance;
    catalog.devices = devices;
    catalog.loaded = catalogLoaded;
    catalog.loadError = catalogLoadError;
    catalog.notifyListeners();
  }
}

Future<_Snapshot> _pumpHomeAndIsolate(
  WidgetTester tester, {
  List<ReadRecord> records = const [],
  Map<String, List<String>> tagsByPath = const {},
  List<BookMeta> metas = const [],
}) async {
  tester.view.physicalSize = const Size(400, 800);
  tester.view.devicePixelRatio = 1;
  await tester.pumpWidget(const MaterialApp(home: HomePage()));
  await tester.pump();
  await tester.pump(const Duration(seconds: 1));

  final snapshot = _Snapshot();
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    for (final tag in _fixtureTags) {
      TagRepository.instance.delete(tag);
    }
    snapshot.restore();
    tester.view.reset();
  });

  final store = LibraryStore.instance;
  store.sources
    ..clear()
    ..add(_bookSource());
  store.records
    ..clear()
    ..addEntries(records.map((record) => MapEntry(record.key, record)));
  store.metas.clear();
  for (final meta in metas) {
    store.metas[meta.key] = meta;
  }
  for (final record in records) {
    for (final tag in tagsByPath[record.path] ?? const <String>[]) {
      TagRepository.instance.link(record.key, tag);
    }
  }
  store.notifyListeners();

  final catalog = LibraryCatalogStore.instance;
  catalog.devices = [];
  catalog.loaded = true;
  await tester.pump();
  return snapshot;
}

Future<void> _tapTab(WidgetTester tester, String label) async {
  await tester.tap(
    find.descendant(of: find.byType(NavigationBar), matching: find.text(label)),
  );
  await tester.pump();
}

Future<void> _pumpSourceTree(
  WidgetTester tester,
  List<frb.SourceAvailabilityDto> sources,
) async {
  tester.view.physicalSize = const Size(400, 800);
  tester.view.devicePixelRatio = 1;
  final snapshot = _Snapshot();
  final scanState =
      RemoteScanCoordinator.instance.viewStateFor(_fixtureScanSourceId)
          as ValueNotifier<RemoteScanViewState?>;
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    scanState.value = null;
    snapshot.restore();
    tester.view.reset();
  });

  final catalog = LibraryCatalogStore.instance;
  catalog.devices = [
    frb.SourceTreeNodeDto(
      deviceId: 'p1-mobile-device',
      deviceName: '本机',
      sources: sources,
    ),
  ];
  catalog.loaded = true;
  await tester.pumpWidget(
    const MaterialApp(home: Scaffold(body: SourceTreePanel())),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('标签可按关联数或名称排序，同数量按名称稳定排序', (tester) async {
    final first = _record('first.cbz', 'P1 first', 300);
    final second = _record('second.cbz', 'P1 second', 200);
    final third = _record('third.cbz', 'P1 third', 100);
    await _pumpHomeAndIsolate(
      tester,
      records: [first, second, third],
      tagsByPath: {
        first.path: [_fixtureTags[0], _fixtureTags[2]],
        second.path: [_fixtureTags[0], _fixtureTags[1]],
        third.path: [_fixtureTags[1]],
      },
    );
    await _tapTab(tester, '标签');

    expect(find.byTooltip('标签排序'), findsOneWidget);
    expect(
      tester.getSize(find.byTooltip('标签排序')).height,
      greaterThanOrEqualTo(48),
    );
    double top(String tag) =>
        tester.getTopLeft(find.textContaining(tag).first).dy;
    // Two tags have count 2, so the stable tie-break is alphabetical;
    // the single-count tag follows both.
    expect(top(_fixtureTags[1]), lessThan(top(_fixtureTags[0])));
    expect(top(_fixtureTags[0]), lessThan(top(_fixtureTags[2])));

    await tester.tap(find.byTooltip('标签排序'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('按名称升序'));
    await tester.pump();
    expect(top(_fixtureTags[2]), lessThan(top(_fixtureTags[1])));
    expect(top(_fixtureTags[1]), lessThan(top(_fixtureTags[0])));

    await tester.tap(find.byTooltip('标签排序'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('按漫画数降序'));
    await tester.pump();
    expect(top(_fixtureTags[1]), lessThan(top(_fixtureTags[0])));
    expect(top(_fixtureTags[0]), lessThan(top(_fixtureTags[2])));
  });

  testWidgets('有标签时搜索无匹配显示专属空态并可清除', (tester) async {
    final record = _record('tagged.cbz', 'P1 tagged', 100);
    await _pumpHomeAndIsolate(tester);
    // Install one real tag after the store snapshot has been isolated.
    LibraryStore.instance.sources
      ..clear()
      ..add(_bookSource());
    LibraryStore.instance.records
      ..clear()
      ..addEntries([MapEntry(record.key, record)]);
    TagRepository.instance.link(record.key, _fixtureTags[2]);
    LibraryStore.instance.notifyListeners();
    await tester.pump();
    await _tapTab(tester, '标签');
    expect(find.textContaining(_fixtureTags[2]), findsOneWidget);

    await tester.tap(find.byTooltip('搜索标签'));
    await tester.pump();
    await tester.enterText(find.byType(TextField), 'no-such-label');
    await tester.pump();
    expect(find.text('没有匹配的标签'), findsOneWidget);
    expect(find.text('清除搜索'), findsOneWidget);
    await tester.tap(find.text('清除搜索'));
    await tester.pump();
    expect(find.textContaining(_fixtureTags[2]), findsOneWidget);
  });

  testWidgets('无标签时显示普通空态', (tester) async {
    await _pumpHomeAndIsolate(tester);
    await _tapTab(tester, '标签');
    expect(find.text('暂无标签'), findsOneWidget);
  });

  testWidgets('标签详情和重命名/删除菜单仍可到达', (tester) async {
    final record = _record('detail.cbz', 'P1 detail fixture', 100);
    await _pumpHomeAndIsolate(
      tester,
      records: [record],
      tagsByPath: {
        record.path: [_fixtureTags[0]],
      },
    );
    await _tapTab(tester, '标签');

    final tagRow = find
        .ancestor(
          of: find.textContaining(_fixtureTags[0]).first,
          matching: find.byType(ListTile),
        )
        .first;
    await tester.tap(find.textContaining(_fixtureTags[0]).first);
    await tester.pump();
    expect(find.text('标签: ${_fixtureTags[0]}'), findsOneWidget);
    expect(find.text('返回标签列表'), findsOneWidget);
    await tester.tap(find.text('返回标签列表'));
    await tester.pump();

    final menu = find.descendant(
      of: tagRow,
      matching: find.byType(PopupMenuButton<String>),
    );
    expect(menu, findsOneWidget);
    await tester.tap(menu);
    await tester.pumpAndSettle();
    expect(find.text('重命名'), findsOneWidget);
    expect(find.text('删除标签'), findsOneWidget);
    await tester.tap(find.text('重命名'));
    await tester.pumpAndSettle();
    expect(find.text('重命名标签'), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();

    await tester.tap(menu);
    await tester.pumpAndSettle();
    await tester.tap(find.text('删除标签'));
    await tester.pumpAndSettle();
    expect(find.text('删除标签"${_fixtureTags[0]}"?'), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
  });

  testWidgets('书源小卡片只显示漫画数，详细状态收进书源详情', (tester) async {
    await _pumpSourceTree(tester, [
      _sourceDto(
        sourceId: 'p1-readable',
        name: 'P1 readable source',
        type: 'local',
        status: 'read',
        hasLocalResource: true,
        canBrowseOffline: true,
        offlineIndexCount: 2,
      ),
      _sourceDto(
        sourceId: 'p1-network',
        name: 'P1 network source',
        type: 'webdav',
        status: 'needs_network',
        hasCredentials: true,
        requiresNetwork: true,
      ),
      _sourceDto(
        sourceId: 'p1-index',
        name: 'P1 offline source',
        type: 'local',
        status: 'index_only',
        hasLocalSource: false,
        isRemote: true,
        canBrowseOffline: true,
        offlineIndexCount: 4,
      ),
      _sourceDto(
        sourceId: 'p1-unknown',
        name: 'P1 unknown source',
        type: 'local',
        status: 'future_status',
      ),
    ]);

    expect(find.text('2 本漫画'), findsNWidgets(4));
    expect(find.textContaining('本机可读'), findsNothing);
    expect(find.textContaining('需网络'), findsNothing);
    expect(find.textContaining('仅离线索引'), findsNothing);
    expect(find.text('状态未知'), findsNothing);
  });

  testWidgets('无书源列表时显示空态并保留添加与次级操作入口', (tester) async {
    await _pumpHomeAndIsolate(tester);
    await _tapTab(tester, '书源');

    expect(find.text('暂无书源'), findsOneWidget);
    expect(find.byTooltip('导入本地漫画'), findsNothing);
    expect(find.byIcon(Icons.add_photo_alternate_outlined), findsNothing);
    for (final action in ['刷新书源', '添加书源']) {
      final button = find.byTooltip(action);
      expect(button, findsOneWidget);
      expect(tester.getSize(button).width, greaterThanOrEqualTo(48));
      expect(tester.getSize(button).height, greaterThanOrEqualTo(48));
    }
    await tester.tap(find.byTooltip('添加书源'));
    await tester.pumpAndSettle();
    expect(find.text('添加书源'), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
  });

  testWidgets('书源小卡片不显示扫描进度，只保留漫画数', (tester) async {
    final scanState =
        RemoteScanCoordinator.instance.viewStateFor(_fixtureScanSourceId)
            as ValueNotifier<RemoteScanViewState?>;
    scanState.value = const RemoteScanViewState(
      sourceId: _fixtureScanSourceId,
      status: 'running',
      mode: 'full',
      processed: 2,
      total: 5,
    );
    await _pumpSourceTree(tester, [
      _sourceDto(
        sourceId: _fixtureScanSourceId,
        name: 'P1 scanning source',
        type: 'webdav',
        status: 'needs_network',
        hasCredentials: false,
        requiresNetwork: true,
      ),
    ]);

    expect(find.text('2 本漫画'), findsOneWidget);
    expect(find.textContaining('扫描中'), findsNothing);
    expect(find.textContaining('已完成'), findsNothing);
    expect(find.textContaining('需网络'), findsNothing);

    scanState.value = null;
    await tester.pump();
    expect(find.textContaining('等待授权'), findsNothing);

    scanState.value = const RemoteScanViewState(
      sourceId: _fixtureScanSourceId,
      status: 'failed',
      mode: 'full',
      errorCode: 'transient',
    );
    await tester.pump();
    expect(find.textContaining('失败（全量扫描）'), findsNothing);
    expect(find.textContaining('网络暂时不可用'), findsNothing);

    scanState.value = const RemoteScanViewState(
      sourceId: _fixtureScanSourceId,
      status: 'unknown_native_state',
      mode: 'unknown_mode',
      errorCode: 'native_unknown',
    );
    await tester.pump();
    expect(find.textContaining('未知状态'), findsNothing);
    expect(find.textContaining('远程扫描失败'), findsNothing);
  });
  testWidgets('标签分组展开与滚动跨页返回不触发 PageStorage 类型异常', (tester) async {
    final first = _record('group-a.cbz', 'P1 group A', 300);
    final second = _record('group-b.cbz', 'P1 group B', 200);
    final manyTags = [
      for (var i = 0; i < 18; i++)
        'P1 GroupTag ${i.toString().padLeft(2, '0')}',
    ];
    addTearDown(() {
      for (final tag in manyTags) {
        TagRepository.instance.delete(tag);
      }
    });
    await _pumpHomeAndIsolate(
      tester,
      records: [first, second],
      tagsByPath: {
        first.path: [manyTags[0], manyTags[1]],
        second.path: [manyTags[2]],
      },
      metas: [
        BookMeta(key: first.key, author: '作者甲', title: 'P1 group A'),
        BookMeta(key: second.key, author: '作者乙', title: 'P1 group B'),
      ],
    );
    await _tapTab(tester, '标签');
    await tester.pump();

    final groupTile = find.widgetWithText(ExpansionTile, '作者 (2)');
    expect(groupTile, findsOneWidget);
    await tester.tap(groupTile);
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.textContaining('作者甲'), findsOneWidget);

    final list = find.byWidgetPredicate(
      (widget) => widget is ListView && widget.key is PageStorageKey,
    );
    expect(list, findsOneWidget);
    await tester.fling(list, const Offset(0, -400), 1200);
    await tester.pump(const Duration(milliseconds: 400));

    await _tapTab(tester, '最近');
    await tester.pump();
    await _tapTab(tester, '标签');
    await tester.pump(const Duration(milliseconds: 400));
    expect(tester.takeException(), isNull);
    expect(find.textContaining('作者甲'), findsOneWidget);
  });
}
