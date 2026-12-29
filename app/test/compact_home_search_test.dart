import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/store/search_history_store.dart';
import 'package:app/store/sync_manager.dart';
import 'package:app/ui/global_search.dart';
import 'package:app/ui/home_page.dart';
import 'package:flutter/gestures.dart';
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

Future<void> _pumpPhoneHome(
  WidgetTester tester, {
  SearchHistoryStore? historyStore,
}) async {
  tester.view.physicalSize = const Size(400, 800);
  tester.view.devicePixelRatio = 1;
  await tester.pumpWidget(
    MaterialApp(home: HomePage(searchHistoryStore: historyStore)),
  );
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
  testWidgets('紧凑端只显示一层标题且放大镜直达跨书源搜索', (tester) async {
    addTearDown(tester.view.reset);
    await _pumpPhoneHome(tester);
    expect(
      tester.getSize(find.byTooltip('跨书源搜索')).width,
      greaterThanOrEqualTo(48),
    );
    expect(
      tester.getSize(find.byTooltip('跨书源搜索')).height,
      greaterThanOrEqualTo(48),
    );
    expect(find.text('最近阅读'), findsOneWidget);
    expect(find.byTooltip('搜索范围'), findsNothing);
    expect(find.byType(TextField), findsNothing);
    expect(find.byType(GlobalSearchResults), findsNothing);
  });

  testWidgets('放大镜进入搜索态：退出键、历史、标签 token 与历史回填', (tester) async {
    addTearDown(tester.view.reset);
    var backing = '["#已读 即","妖刀"]';
    final historyStore = SearchHistoryStore(
      reader: () async => backing,
      writer: (v) async {
        backing = v;
      },
    );
    await _pumpPhoneHome(tester, historyStore: historyStore);

    await tester.tap(find.byTooltip('跨书源搜索'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(
      find.descendant(of: find.byType(AppBar), matching: find.text('跨书源搜索')),
      findsOneWidget,
    );
    expect(
      find.byKey(const ValueKey<String>('cross-search-exit')),
      findsOneWidget,
    );
    expect(
      find.byKey(const ValueKey<String>('compact-search-open')),
      findsNothing,
    );
    expect(find.text('搜索范围'), findsNothing);
    expect(find.text('筛选最近阅读'), findsNothing);
    expect(find.byType(GlobalSearchResults), findsNothing);
    expect(find.text('搜索历史'), findsOneWidget);
    expect(find.textContaining('妖刀'), findsOneWidget);
    expect(find.text('100 本'), findsNothing);
    final searchField = find.byKey(
      const ValueKey<String>('cross-search-field'),
    );
    expect(tester.widget<TextField>(searchField).focusNode?.hasFocus, isTrue);

    // 标签 + 关键词同时存在时解析为 tag + 剩余关键词。
    await tester.enterText(searchField, '#已读 即');
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsOneWidget);
    var results = tester.widget<GlobalSearchResults>(
      find.byType(GlobalSearchResults),
    );
    expect(results.query, '即');
    expect(results.tags, {'已读'});
    expect(results.includeRemote, SyncManager.instance.crossDeviceSearch);
    expect(
      find.byKey(const ValueKey<String>('search-tag-token-已读')),
      findsOneWidget,
    );

    await tester.tap(find.byTooltip('移除标签 #已读'));
    await tester.pump();
    results = tester.widget<GlobalSearchResults>(
      find.byType(GlobalSearchResults),
    );
    expect(results.query, '即');
    expect(results.tags, isEmpty);
    expect(
      find.byKey(const ValueKey<String>('search-tag-token-已读')),
      findsNothing,
    );

    // 提交关键词写入历史（最新置顶）。
    await tester.enterText(searchField, '妖刀');
    await tester.testTextInput.receiveAction(TextInputAction.search);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));
    expect(historyStore.entries.first, '妖刀');

    await tester.enterText(searchField, 'C106');
    await tester.testTextInput.receiveAction(TextInputAction.search);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));
    expect(historyStore.entries.take(2).toList(), ['C106', '妖刀']);

    // 退出按钮回到普通最近阅读。
    await tester.tap(find.byKey(const ValueKey<String>('cross-search-exit')));
    await tester.pump();
    expect(find.text('搜索历史'), findsNothing);
    expect(find.byKey(const ValueKey<String>('cross-search-field')), findsNothing);
    expect(find.text('最近阅读'), findsOneWidget);
    expect(
      find.byKey(const ValueKey<String>('compact-search-open')),
      findsOneWidget,
    );

    // 切换底部 Tab 也退出搜索；返回最近不残留搜索态。
    await tester.tap(find.byKey(const ValueKey<String>('compact-search-open')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await _tapNavigation(tester, '统计');
    await tester.pump();
    expect(find.byKey(const ValueKey<String>('cross-search-field')), findsNothing);
    await _tapNavigation(tester, '最近');
    await tester.pump();
    expect(find.byType(TextField), findsNothing);
    expect(find.text('最近阅读'), findsOneWidget);

    // 再进入：历史仍在；可删除单条、清空；空态显示引导而不发查询。
    await tester.tap(find.byTooltip('跨书源搜索'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    expect(find.text('搜索历史'), findsOneWidget);
    expect(find.textContaining('C106'), findsOneWidget);
    expect(find.byType(GlobalSearchResults), findsNothing);

    await tester.tap(find.byKey(const ValueKey<String>('search-history-delete-1')));
    await tester.pump();
    expect(historyStore.entries, ['C106', '#已读 即']);
    expect(find.textContaining('妖刀'), findsNothing);

    await tester.tap(find.byKey(const ValueKey<String>('search-history-item-0')));
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsOneWidget);
    expect(
      tester
          .widget<TextField>(find.byKey(const ValueKey<String>('cross-search-field')))
          .controller
          ?.text,
      'C106',
    );

    await tester.tap(find.byKey(const ValueKey<String>('cross-search-clear')));
    await tester.pump();
    expect(find.text('搜索历史'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey<String>('search-history-clear-all')));
    await tester.pump();
    expect(historyStore.entries, isEmpty);
    expect(find.text('搜索你的漫画库'), findsOneWidget);
    expect(find.textContaining('支持标题、文件名与 #标签'), findsWidgets);
    expect(find.byType(GlobalSearchResults), findsNothing);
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
    expect(find.text('搜索标题、文件名或 #标签'), findsNothing);
    expect(
      tester.widget<TextField>(find.byType(TextField)).decoration?.hintText,
      '搜索标签',
    );

    await _tapNavigation(tester, '书源');
    expect(find.text('书源'), findsNWidgets(2));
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
    expect(find.text('设置'), findsNWidgets(2));
    expect(find.byType(TextField), findsNothing);
    expect(find.byTooltip('搜索范围'), findsNothing);
    expect(find.byTooltip('搜索标签'), findsNothing);
  });

  testWidgets('宽屏直接使用跨书源搜索且聚焦空输入显示历史浮层', (tester) async {
    addTearDown(tester.view.reset);
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1;
    var backingHistory = '["#已读 即","001"]';
    final historyStore = SearchHistoryStore(
      reader: () async => backingHistory,
      writer: (v) async {
        backingHistory = v;
      },
    );
    await tester.pumpWidget(
      MaterialApp(
        home: HomePage(searchHistoryStore: historyStore),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));

    expect(find.byType(NavigationBar), findsNothing);
    final sourceHeader = find
        .ancestor(
          of: find.byTooltip('刷新书源'),
          matching: find.byType(Row),
        )
        .first;
    expect(find.byTooltip('刷新书源'), findsOneWidget);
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
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AddSourceDialog), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AddSourceDialog), findsNothing);

    expect(find.text('搜索漫画或 #标签'), findsOneWidget);
    expect(find.byTooltip('切换为跨书源搜索'), findsNothing);
    expect(find.byTooltip('搜索范围'), findsNothing);
    final field = find.byType(TextField).first;
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-overlay')),
      findsNothing,
    );
    await tester.tap(field);
    await tester.pump();
    await tester.pump();
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-overlay')),
      findsOneWidget,
    );
    expect(find.text('搜索历史'), findsOneWidget);
    expect(find.textContaining('#已读 即'), findsWidgets);
    expect(find.textContaining('001'), findsWidgets);
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-item-1')),
      findsOneWidget,
    );

    await tester.tap(
      find.byKey(const ValueKey<String>('wide-search-history-delete-1')),
    );
    await tester.pump();
    expect(historyStore.entries, ['#已读 即']);
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-item-1')),
      findsNothing,
    );
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-overlay')),
      findsOneWidget,
    );

    await tester.tap(
      find.byKey(const ValueKey<String>('wide-search-history-item-0')),
    );
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsOneWidget);
    var results = tester.widget<GlobalSearchResults>(
      find.byType(GlobalSearchResults),
    );
    expect(results.query, '即');
    expect(results.tags, {'已读'});
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-overlay')),
      findsNothing,
    );

    await tester.tap(find.byTooltip('清空搜索').first);
    await tester.pump();
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsNothing);
    expect(
      tester.widget<TextField>(field).controller?.text,
      isEmpty,
    );
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-overlay')),
      findsOneWidget,
    );
    await tester.tap(
      find.byKey(const ValueKey<String>('wide-search-history-clear-all')),
    );
    await tester.pump();
    expect(historyStore.entries, isEmpty);
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-empty')),
      findsOneWidget,
    );
    expect(find.text('暂无搜索历史'), findsOneWidget);

    // 鼠标点击浮层外部（主内容区）收起浮层。
    final outside = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await outside.down(const Offset(760, 420));
    await tester.pump();
    await outside.up();
    await tester.pump();
    expect(
      find.byKey(const ValueKey<String>('wide-search-history-overlay')),
      findsNothing,
    );

    await tester.tap(field);
    await tester.pump();
    await tester.enterText(field, 'manga');
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsOneWidget);
    results = tester.widget<GlobalSearchResults>(
      find.byType(GlobalSearchResults),
    );
    expect(results.query, 'manga');
    await tester.tap(find.byTooltip('清空搜索').first);
    await tester.pump();
    expect(find.byType(GlobalSearchResults), findsNothing);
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
            child: HomePage(
              searchHistoryStore: SearchHistoryStore(
                reader: () async => null,
                writer: (_) async {},
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));

    await tester.tap(find.byKey(const ValueKey<String>('compact-search-open')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    final field = find.byKey(const ValueKey<String>('cross-search-field'));
    expect(field, findsOneWidget);
    await tester.enterText(field, 'manga');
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
