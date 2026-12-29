import 'package:app/repository/tag_repository.dart';
import 'package:app/src/rust/api/library.dart' as frb;
import 'package:app/store/library_catalog.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/home_page.dart';
import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

const _fixtureSourceId = 'p1-mobile-source-fixture';
const _fixtureSourcePath = r'C:\p1-mobile-source-fixture';
const _fixtureTagName = 'P1 Mobile Fixture Tag';

BookSource _bookSourceFixture() => BookSource(
  id: _fixtureSourceId,
  type: 'local',
  name: 'P1 mobile fixture',
  path: _fixtureSourcePath,
);

ReadRecord _recordFixture({
  required String path,
  required String title,
  required int lastReadAt,
  required int lastPage,
  required int readCount,
}) {
  final key = bookKeyOf('local', _fixtureSourceId, path);
  return ReadRecord(
    key: key,
    sourceId: _fixtureSourceId,
    sourceType: 'local',
    path: path,
    title: title,
    lastReadAt: lastReadAt,
    lastPage: lastPage,
    readCount: readCount,
  );
}

BookMeta _metaFixture(ReadRecord record) => BookMeta(
  key: record.key,
  author: 'P1 Fixture Author',
  genre: 'P1 Fixture Genre',
  series: 'P1 Fixture Series',
);

frb.SourceAvailabilityDto _availabilityFixture({
  String sourceId = _fixtureSourceId,
  String status = 'read',
  int comicCount = 2,
  int offlineIndexCount = 2,
  bool hasLocalSource = true,
  bool hasLocalResource = true,
  bool hasCredentials = false,
  bool isRemote = false,
  bool requiresNetwork = false,
  bool canBrowseOffline = true,
}) => frb.SourceAvailabilityDto(
  sourceId: sourceId,
  fingerprint: 'p1-mobile-fingerprint',
  name: 'P1 mobile fixture',
  type: 'local',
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

class _HomeSnapshot {
  _HomeSnapshot()
    : sources = List<BookSource>.of(LibraryStore.instance.sources),
      records = Map<String, ReadRecord>.of(LibraryStore.instance.records),
      metas = Map<String, BookMeta>.of(LibraryStore.instance.metas),
      catalogDevices = List<frb.SourceTreeNodeDto>.of(
        LibraryCatalogStore.instance.devices,
      ),
      catalogLoaded = LibraryCatalogStore.instance.loaded,
      catalogLoadError = LibraryCatalogStore.instance.loadError;

  final List<BookSource> sources;
  final Map<String, ReadRecord> records;
  final Map<String, BookMeta> metas;
  final List<frb.SourceTreeNodeDto> catalogDevices;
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
    catalog.devices = catalogDevices;
    catalog.loaded = catalogLoaded;
    catalog.loadError = catalogLoadError;
    catalog.notifyListeners();
  }
}

Future<void> _pumpPhoneHome(
  WidgetTester tester, {
  Size size = const Size(400, 800),
  double textScale = 1,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  await tester.pumpWidget(
    MaterialApp(
      home: Builder(
        builder: (context) => MediaQuery(
          data: MediaQuery.of(
            context,
          ).copyWith(textScaler: TextScaler.linear(textScale)),
          child: const HomePage(),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(seconds: 1));
}

Future<void> _prepareHomeFixture(
  WidgetTester tester, {
  List<ReadRecord> records = const [],
  List<BookMeta> metas = const [],
  List<frb.SourceAvailabilityDto> catalogSources = const [],
  bool catalogLoaded = true,
  bool linkFixtureTag = false,
  Size size = const Size(400, 800),
  double textScale = 1,
}) async {
  await _pumpPhoneHome(tester, size: size, textScale: textScale);
  final snapshot = _HomeSnapshot();
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    TagRepository.instance.delete(_fixtureTagName);
    snapshot.restore();
    tester.view.reset();
  });

  final store = LibraryStore.instance;
  store.sources
    ..clear()
    ..add(_bookSourceFixture());
  store.records
    ..clear()
    ..addEntries(records.map((record) => MapEntry(record.key, record)));
  store.metas
    ..clear()
    ..addEntries(metas.map((meta) => MapEntry(meta.key, meta)));
  if (linkFixtureTag) {
    for (final record in records) {
      TagRepository.instance.link(record.key, _fixtureTagName);
    }
  }
  store.notifyListeners();

  final catalog = LibraryCatalogStore.instance;
  catalog.devices = catalogSources.isEmpty
      ? []
      : [
          frb.SourceTreeNodeDto(
            deviceId: 'p1-mobile-device',
            deviceName: '本机',
            sources: catalogSources,
          ),
        ];
  catalog.loaded = catalogLoaded;
  await tester.pump();
}

Future<void> _tapBottomTab(WidgetTester tester, String label) async {
  await tester.tap(
    find.descendant(of: find.byType(NavigationBar), matching: find.text(label)),
  );
  await tester.pump();
}

void main() {
  testWidgets('最近阅读突出最近一本并保留历史，提供可用继续入口', (tester) async {
    final latest = _recordFixture(
      path: 'latest.cbz',
      title: 'P1 Latest Fixture',
      lastReadAt: 200,
      lastPage: 5,
      readCount: 7,
    );
    final older = _recordFixture(
      path: 'older.cbz',
      title: 'P1 Older Fixture',
      lastReadAt: 100,
      lastPage: 2,
      readCount: 4,
    );
    await _prepareHomeFixture(
      tester,
      records: [older, latest],
      catalogSources: [_availabilityFixture()],
    );

    expect(find.byTooltip('随机一本'), findsOneWidget);
    expect(
      tester.getSize(find.byTooltip('随机一本')).width,
      greaterThanOrEqualTo(48),
    );
    expect(
      tester.getSize(find.byTooltip('随机一本')).height,
      greaterThanOrEqualTo(48),
    );
    expect(find.text('继续阅读'), findsOneWidget);
    expect(find.text('阅读历史'), findsOneWidget);
    expect(find.text('P1 Latest Fixture'), findsOneWidget);
    expect(find.text('P1 Older Fixture'), findsOneWidget);
    expect(find.text('读到第 6 页 · 看过 7 次'), findsOneWidget);

    final button = tester.widget<FilledButton>(
      find.ancestor(of: find.text('继续阅读'), matching: find.byType(FilledButton)),
    );
    expect(button.onPressed, isNotNull);
  });

  testWidgets('续读卡片适配小屏、安全区与放大字体', (tester) async {
    tester.view.padding = const FakeViewPadding(top: 24, bottom: 24);
    tester.view.viewInsets = const FakeViewPadding(bottom: 220);
    final record = _recordFixture(
      path: 'latest.cbz',
      title: 'A long fixture title that wraps on a narrow screen',
      lastReadAt: 200,
      lastPage: 5,
      readCount: 7,
    );
    await _prepareHomeFixture(
      tester,
      size: const Size(360, 720),
      textScale: 1.3,
      records: [record],
      catalogSources: [_availabilityFixture()],
    );

    expect(find.text('继续阅读'), findsOneWidget);
    expect(
      tester.getSize(find.byType(FilledButton)).height,
      greaterThanOrEqualTo(48),
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('没有历史但目录含可读漫画时提供随机阅读入口', (tester) async {
    await _prepareHomeFixture(tester, catalogSources: [_availabilityFixture()]);

    expect(find.text('还没有阅读记录'), findsOneWidget);
    expect(find.text('随机一本'), findsOneWidget);
    expect(find.text('添加书源'), findsNothing);
  });

  testWidgets('目录没有可读漫画时引导添加书源', (tester) async {
    await _prepareHomeFixture(
      tester,
      catalogSources: [
        _availabilityFixture(
          status: 'index_only',
          hasLocalSource: false,
          hasLocalResource: false,
          isRemote: true,
        ),
      ],
    );

    expect(find.text('还没有可读漫画'), findsOneWidget);
    expect(find.text('添加书源'), findsOneWidget);
    expect(find.text('随机一本'), findsNothing);

    await tester.tap(find.text('添加书源'));
    await tester.pump();
    expect(find.byType(NavigationBar), findsOneWidget);
    expect(find.byTooltip('添加书源'), findsOneWidget);
  });

  testWidgets('目录状态尚未加载时不误报为空书库', (tester) async {
    await _prepareHomeFixture(tester, catalogLoaded: false);

    expect(find.text('暂无法确认书库状态'), findsOneWidget);
    expect(find.text('查看书源'), findsOneWidget);
    expect(find.text('还没有可读漫画'), findsNothing);
  });

  testWidgets('最近页无本地筛选入口：放大镜直达跨书源搜索并可退出回最近', (tester) async {
    final record = _recordFixture(
      path: 'latest.cbz',
      title: 'P1 Search Fixture',
      lastReadAt: 200,
      lastPage: 0,
      readCount: 1,
    );
    await _prepareHomeFixture(
      tester,
      records: [record],
      catalogSources: [_availabilityFixture()],
    );

    expect(find.byTooltip('搜索范围'), findsNothing);
    expect(find.byTooltip('跨书源搜索'), findsOneWidget);
    expect(find.text('P1 Search Fixture'), findsOneWidget);

    await tester.tap(find.byTooltip('跨书源搜索'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    final field = find.byKey(const ValueKey<String>('cross-search-field'));
    expect(field, findsOneWidget);
    expect(find.text('筛选最近阅读'), findsNothing);
    expect(find.text('搜索你的漫画库'), findsOneWidget);
    await tester.enterText(field, 'not-present');
    await tester.pump();
    expect(find.text('没有匹配的最近阅读'), findsNothing);
    expect(find.text('筛选最近阅读'), findsNothing);

    await tester.tap(find.byKey(const ValueKey<String>('cross-search-exit')));
    await tester.pump();
    expect(find.text('P1 Search Fixture'), findsOneWidget);
    expect(find.byKey(const ValueKey<String>('cross-search-field')), findsNothing);
  });

  testWidgets('统计空态提供书源入口而不编造统计指标', (tester) async {
    await _prepareHomeFixture(tester);
    await _tapBottomTab(tester, '统计');

    expect(find.text('暂无统计'), findsOneWidget);
    expect(find.text('去书源'), findsOneWidget);
    expect(find.textContaining('分钟'), findsNothing);
    expect(find.textContaining('趋势'), findsNothing);

    await tester.tap(find.text('去书源'));
    await tester.pump();
    expect(find.byTooltip('添加书源'), findsOneWidget);
  });

  testWidgets('统计页横滑切换五个维度并显示真实阅读次数', (tester) async {
    final recent = _recordFixture(
      path: 'stats-recent.cbz',
      title: 'P1 Stats Recent Fixture',
      lastReadAt: 200,
      lastPage: 0,
      readCount: 7,
    );
    final older = _recordFixture(
      path: 'stats-older.cbz',
      title: 'P1 Stats Older Fixture',
      lastReadAt: 100,
      lastPage: 0,
      readCount: 4,
    );
    await _prepareHomeFixture(
      tester,
      records: [recent, older],
      metas: [_metaFixture(recent), _metaFixture(older)],
      catalogSources: [_availabilityFixture()],
      linkFixtureTag: true,
    );
    await _tapBottomTab(tester, '统计');

    expect(find.byType(ChoiceChip), findsNWidgets(5));
    for (final dimension in const ['漫画', '系列', '标签', '作者', '类别']) {
      expect(
        tester.getSize(find.widgetWithText(ChoiceChip, dimension)).height,
        greaterThanOrEqualTo(48),
        reason: '统计维度“$dimension”必须有至少 48dp 的触控高度',
      );
    }
    expect(find.text('P1 Stats Recent Fixture'), findsOneWidget);
    expect(find.text('共阅读 7 次'), findsOneWidget);

    for (final (dimension, expectedName) in [
      ('系列', 'P1 Fixture Series'),
      ('标签', _fixtureTagName),
      ('作者', 'P1 Fixture Author'),
      ('类别', 'P1 Fixture Genre'),
    ]) {
      final label = find.widgetWithText(ChoiceChip, dimension);
      await tester.ensureVisible(label);
      await tester.tap(label);
      await tester.pump();
      expect(find.text(expectedName), findsOneWidget);
      expect(find.text('共阅读 11 次'), findsOneWidget);
    }

    expect(find.textContaining('分钟'), findsNothing);
    expect(find.textContaining('页数'), findsNothing);
    expect(find.textContaining('趋势'), findsNothing);
  });

  testWidgets('桌面统计仍使用原 SegmentedButton', (tester) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1;
    await tester.pumpWidget(const MaterialApp(home: HomePage()));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));

    await tester.tap(find.text('阅读统计').first);
    await tester.pump();
    expect(
      find.byWidgetPredicate((widget) => widget is SegmentedButton<String>),
      findsOneWidget,
    );
    expect(find.byType(ChoiceChip), findsNothing);
    tester.view.reset();
  });
}
