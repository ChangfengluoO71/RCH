import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/store/sync_manager.dart';
import 'package:app/ui/global_search.dart';
import 'package:app/ui/home_page.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

const _scrollFixtureSourceId = 'p0-scroll-fixture';

void _installScrollFixture() {
  final store = LibraryStore.instance;
  store.sources.removeWhere((source) => source.id == _scrollFixtureSourceId);
  store.records.removeWhere(
    (_, record) => record.sourceId == _scrollFixtureSourceId,
  );
  store.sources.add(
    BookSource(
      id: _scrollFixtureSourceId,
      type: 'local',
      name: 'P0 scroll fixture',
      path: r'C:\p0-scroll-fixture',
    ),
  );
  final now = DateTime.now().millisecondsSinceEpoch;
  for (var i = 0; i < 60; i++) {
    final path = 'fixture-$i.cbz';
    final key = bookKeyOf('local', _scrollFixtureSourceId, path);
    store.records[key] = ReadRecord(
      key: key,
      sourceId: _scrollFixtureSourceId,
      sourceType: 'local',
      path: path,
      title: 'Fixture $i',
      readCount: 1,
      lastReadAt: now + i,
    );
  }
  store.notifyListeners();
}

void _removeScrollFixture() {
  final store = LibraryStore.instance;
  store.records.removeWhere(
    (_, record) => record.sourceId == _scrollFixtureSourceId,
  );
  store.sources.removeWhere((source) => source.id == _scrollFixtureSourceId);
  store.notifyListeners();
}

Future<void> _pumpPhoneHome(WidgetTester tester) async {
  tester.view.physicalSize = const Size(400, 800);
  tester.view.devicePixelRatio = 1;
  await tester.pumpWidget(const MaterialApp(home: HomePage()));
  await tester.pump();
  await tester.pump(const Duration(seconds: 1));
}

Future<void> _tapNavigation(WidgetTester tester, String label) async {
  final destination = find.descendant(
    of: find.byType(NavigationBar),
    matching: find.text(label),
  );
  await tester.tap(destination.first);
  await tester.pump();
}

void main() {
  testWidgets('紧凑端只显示一层标题且默认不常驻全局筛选', (tester) async {
    addTearDown(tester.view.reset);
    await _pumpPhoneHome(tester);
    expect(
      tester.getSize(find.byTooltip('搜索范围')).width,
      greaterThanOrEqualTo(48),
    );
    expect(
      tester.getSize(find.byTooltip('搜索范围')).height,
      greaterThanOrEqualTo(48),
    );

    expect(find.text('最近阅读'), findsOneWidget);
    expect(find.text('文字 / #标签 筛选'), findsNothing);
    expect(find.byTooltip('搜索范围'), findsOneWidget);
  });

  testWidgets('最近页保留本地筛选和跨书源搜索入口', (tester) async {
    addTearDown(tester.view.reset);
    await _pumpPhoneHome(tester);

    await tester.tap(find.byTooltip('搜索范围'));
    await tester.pumpAndSettle();
    expect(find.text('筛选最近阅读'), findsOneWidget);
    expect(find.text('跨书源搜索'), findsOneWidget);

    await tester.tap(find.text('筛选最近阅读'));
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsNothing);
    expect(
      tester.widget<TextField>(find.byType(TextField)).decoration?.hintText,
      '文字 / #标签 筛选',
    );

    await tester.tap(find.byTooltip('搜索范围'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('跨书源搜索'));
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsOneWidget);
    expect(
      find.descendant(of: find.byType(AppBar), matching: find.text('跨书源搜索')),
      findsOneWidget,
    );
    expect(
      tester.widget<TextField>(find.byType(TextField)).decoration?.hintText,
      '文字 / #标签 跨源搜索',
    );
    await tester.enterText(find.byType(TextField), '#favorite manga');
    await tester.pump();
    var globalResults = tester.widget<GlobalSearchResults>(
      find.byType(GlobalSearchResults),
    );
    expect(globalResults.query, 'manga');
    expect(globalResults.tags, {'favorite'});
    expect(globalResults.includeRemote, SyncManager.instance.crossDeviceSearch);

    await _tapNavigation(tester, '统计');
    expect(find.byType(TextField), findsNothing);
    await _tapNavigation(tester, '最近');
    expect(find.text('文字 / #标签 跨源搜索'), findsOneWidget);
    expect(
      tester.widget<TextField>(find.byType(TextField)).controller?.text,
      '#favorite manga',
    );
    globalResults = tester.widget<GlobalSearchResults>(
      find.byType(GlobalSearchResults),
    );
    expect(globalResults.query, 'manga');
    expect(globalResults.tags, {'favorite'});

    await tester.tap(find.byTooltip('搜索范围'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('清除并收起'));
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsNothing);
    expect(find.byType(TextField), findsNothing);
  });

  testWidgets('标签页使用专属搜索，五页标题不重复', (tester) async {
    addTearDown(tester.view.reset);
    await _pumpPhoneHome(tester);

    await _tapNavigation(tester, '统计');
    expect(find.text('阅读统计'), findsOneWidget);

    await _tapNavigation(tester, '标签');
    expect(find.text('标签管理'), findsOneWidget);
    expect(find.byTooltip('搜索标签'), findsOneWidget);
    expect(
      tester.getSize(find.byTooltip('搜索标签')).width,
      greaterThanOrEqualTo(48),
    );
    expect(
      tester.getSize(find.byTooltip('搜索标签')).height,
      greaterThanOrEqualTo(48),
    );
    expect(find.byTooltip('搜索范围'), findsNothing);

    await tester.tap(find.byTooltip('搜索标签'));
    await tester.pump();
    expect(find.text('文字 / #标签 筛选'), findsNothing);
    expect(
      tester.widget<TextField>(find.byType(TextField)).decoration?.hintText,
      '搜索标签',
    );

    await _tapNavigation(tester, '书源');
    expect(find.text('书源'), findsNWidgets(2)); // AppBar + bottom navigation
    expect(find.byTooltip('导入本地漫画'), findsNothing);
    expect(find.byIcon(Icons.add_photo_alternate_outlined), findsNothing);
    for (final action in ['刷新书源', '添加书源']) {
      expect(find.byTooltip(action), findsOneWidget);
      expect(
        tester.getSize(find.byTooltip(action)).width,
        greaterThanOrEqualTo(48),
      );
      expect(
        tester.getSize(find.byTooltip(action)).height,
        greaterThanOrEqualTo(48),
      );
    }

    await _tapNavigation(tester, '设置');
    expect(find.text('设置'), findsNWidgets(2)); // AppBar + bottom navigation
    expect(find.byType(TextField), findsNothing);
    expect(find.byTooltip('搜索范围'), findsNothing);
    expect(find.byTooltip('搜索标签'), findsNothing);
  });

  testWidgets('宽屏仍保留侧栏搜索与跨书源切换', (tester) async {
    addTearDown(tester.view.reset);
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1;
    await tester.pumpWidget(const MaterialApp(home: HomePage()));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));

    expect(find.byType(NavigationBar), findsNothing);
    final sourceHeader = find
        .ancestor(
          of: find.byTooltip('重载书源列表与本机索引视图'),
          matching: find.byType(Row),
        )
        .first;
    expect(find.byTooltip('重载书源列表与本机索引视图'), findsOneWidget);
    expect(
      find.descendant(
        of: sourceHeader,
        matching: find.byIcon(Icons.add_photo_alternate_outlined),
      ),
      findsNothing,
    );
    expect(
      find.descendant(of: sourceHeader, matching: find.byIcon(Icons.refresh)),
      findsOneWidget,
    );
    final addSource = find.descendant(
      of: sourceHeader,
      matching: find.byIcon(Icons.add),
    );
    expect(addSource, findsOneWidget);
    await tester.tap(addSource);
    // Advance the dialog transition without requiring global animation idle.
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AddSourceDialog), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AddSourceDialog), findsNothing);

    expect(find.text('文字 / #标签 筛选'), findsOneWidget);
    expect(find.byTooltip('切换为跨书源搜索'), findsOneWidget);
    await tester.tap(find.byTooltip('切换为跨书源搜索'));
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsOneWidget);
    expect(find.text('文字 / #标签 跨源搜索'), findsOneWidget);
  });

  testWidgets('紧凑搜索适配安全区、键盘 inset 与放大字体', (tester) async {
    addTearDown(tester.view.reset);
    tester.view.physicalSize = const Size(400, 800);
    tester.view.devicePixelRatio = 1;
    tester.view.padding = const FakeViewPadding(top: 24, bottom: 24);
    tester.view.viewInsets = const FakeViewPadding(bottom: 280);
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => MediaQuery(
            data: MediaQuery.of(
              context,
            ).copyWith(textScaler: const TextScaler.linear(1.3)),
            child: const HomePage(),
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));

    await tester.tap(find.byTooltip('搜索范围'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('筛选最近阅读'));
    await tester.pump();
    await tester.enterText(find.byType(TextField), 'manga');
    await tester.pump();
    expect(tester.takeException(), isNull);
  });

  testWidgets('切换底部 Tab 后恢复最近列表滚动位置', (tester) async {
    addTearDown(tester.view.reset);
    addTearDown(_removeScrollFixture);
    await _pumpPhoneHome(tester);
    _installScrollFixture();
    await tester.pump();

    final deepRecord = find.text('Fixture 0');
    for (var i = 0; i < 20 && deepRecord.evaluate().isEmpty; i++) {
      await tester.drag(
        find.byType(CustomScrollView).first,
        const Offset(0, -500),
      );
      await tester.pumpAndSettle();
    }
    expect(deepRecord, findsOneWidget);
    final before = tester.getTopLeft(deepRecord).dy;

    await _tapNavigation(tester, '统计');
    await _tapNavigation(tester, '最近');
    expect(deepRecord, findsOneWidget);
    expect(tester.getTopLeft(deepRecord).dy, closeTo(before, 1));
  });
}
