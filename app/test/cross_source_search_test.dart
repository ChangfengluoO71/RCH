import 'dart:convert';

import 'package:app/src/rust/api/library.dart' as frb;
import 'package:app/store/search_history_store.dart';
import 'package:app/ui/global_search.dart';
import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

frb.BookSearchDto _book(String title, {String? path, String tags = ''}) =>
    frb.BookSearchDto(
      bookId: 'fixture-$title',
      sourceId: 'fixture-source',
      sourceName: 'Fixture source',
      sourceType: 'local',
      path: path ?? 'folder/$title.cbz',
      title: title,
      deviceId: 'fixture-device',
      deviceName: '本机',
      isRemote: false,
      status: 'read',
      lastReadAt: PlatformInt64Util.from(0),
      tags: tags,
    );

void main() {
  group('SearchHistoryStore', () {
    test('records newest-first, dedupes case-insensitively, caps 12 and persists', () async {
      String? backing;
      SearchHistoryStore make() => SearchHistoryStore(
        reader: () async => backing,
        writer: (v) async {
          backing = v;
        },
      );
      final store = make();
      await store.ensureLoaded();
      expect(store.entries, isEmpty);
      await store.record('  Manga  ');
      await store.record('妖刀');
      await store.record('manga');
      expect(store.entries, ['manga', '妖刀']);
      for (var i = 0; i < 15; i++) {
        await store.record('q$i');
      }
      expect(store.entries.length, 12);
      expect(store.entries.first, 'q14');
      expect(store.entries.contains('manga'), isFalse);

      final reloaded = make();
      await reloaded.ensureLoaded();
      expect(reloaded.entries, store.entries);
      await reloaded.remove('q14');
      expect(reloaded.entries.length, 11);
      await reloaded.clear();
      expect(reloaded.entries, isEmpty);
      expect(jsonDecode(backing!), isEmpty);
    });

    test('corrupted storage falls back to empty history', () async {
      final store = SearchHistoryStore(
        reader: () async => '{broken',
        writer: (_) async {},
      );
      await store.ensureLoaded();
      expect(store.entries, isEmpty);
      expect(store.loaded, isTrue);
    });
  });

  testWidgets('真实总数不随分页长度变化，加载更多后按 total 收口', (tester) async {
    final all = List.generate(5, (i) => _book('Book $i'));
    final calls = <int>[];
    Future<GlobalSearchPageData> page({
      required String query,
      required List<String> tags,
      required bool includeRemote,
      required int limit,
      required int offset,
    }) async {
      calls.add(offset);
      final end = (offset + limit).clamp(0, all.length);
      return GlobalSearchPageData(
        items: all.sublist(offset.clamp(0, all.length), end),
        total: all.length,
      );
    }

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: GlobalSearchResults(
            query: 'x',
            tags: const {},
            includeRemote: false,
            searchPage: page,
            pageSize: 2,
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump();
    String countText() => tester
        .widget<Text>(find.byKey(const ValueKey<String>('search-count-text')))
        .textSpan!
        .toPlainText();
    String progress() => tester
        .widget<Text>(
          find.byKey(const ValueKey<String>('search-progress-text')),
        )
        .data!;
    expect(countText(), '共 5 本');
    expect(progress(), '已显示 2 / 共 5 本');
    expect(calls, [0]);

    await tester.tap(find.text('加载更多'));
    await tester.pump();
    await tester.pump();
    expect(countText(), '共 5 本');
    expect(progress(), '已显示 4 / 共 5 本');
    expect(calls, [0, 2]);

    await tester.tap(find.text('加载更多'));
    await tester.pump();
    await tester.pump();
    expect(countText(), '共 5 本');
    expect(progress(), '已显示全部');
    expect(calls, [0, 2, 4]);
    expect(find.text('加载更多'), findsNothing);
  });

  testWidgets('空结果保留真实 0 计数并提供移除标签/清空操作', (tester) async {
    var removed = '';
    var cleared = 0;
    Future<GlobalSearchPageData> page({
      required String query,
      required List<String> tags,
      required bool includeRemote,
      required int limit,
      required int offset,
    }) async => const GlobalSearchPageData(items: [], total: 0);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: GlobalSearchResults(
            query: '即',
            tags: const {'已读'},
            includeRemote: false,
            searchPage: page,
            onRemoveTag: (tag) => removed = tag,
            onClearSearch: () => cleared++,
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump();
    expect(
      tester
          .widget<Text>(find.byKey(const ValueKey<String>('search-count-text')))
          .textSpan!
          .toPlainText(),
      '共 0 本',
    );
    expect(find.text('没有找到匹配的漫画'), findsOneWidget);
    expect(find.textContaining('标签 #已读 与当前关键词'), findsOneWidget);
    await tester.tap(find.text('移除 #已读'));
    await tester.pump();
    expect(removed, '已读');
    await tester.tap(find.text('清空搜索'));
    await tester.pump();
    expect(cleared, 1);
  });

  testWidgets('搜索失败显示错误态与重试，不静默当成 0 结果', (tester) async {
    var attempts = 0;
    Future<GlobalSearchPageData> page({
      required String query,
      required List<String> tags,
      required bool includeRemote,
      required int limit,
      required int offset,
    }) async {
      attempts++;
      if (attempts == 1) throw StateError('boom');
      return GlobalSearchPageData(items: [_book('Recovered')], total: 1);
    }

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: GlobalSearchResults(
            query: 'x',
            tags: const {},
            includeRemote: false,
            searchPage: page,
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump();
    expect(find.text('搜索失败，请稍后重试'), findsOneWidget);
    await tester.tap(find.text('重试'));
    await tester.pump();
    await tester.pump();
    expect(attempts, 2);
    expect(find.text('Recovered'), findsOneWidget);
    expect(find.text('搜索失败，请稍后重试'), findsNothing);
  });

  testWidgets('宽屏结果使用双列且每列受最大宽度约束', (tester) async {
    addTearDown(tester.view.reset);
    tester.view.physicalSize = const Size(1400, 900);
    tester.view.devicePixelRatio = 1;
    final all = List.generate(4, (i) => _book('Wide $i'));
    Future<GlobalSearchPageData> page({
      required String query,
      required List<String> tags,
      required bool includeRemote,
      required int limit,
      required int offset,
    }) async => GlobalSearchPageData(items: all, total: all.length);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: GlobalSearchResults(
            query: 'wide',
            tags: const {},
            includeRemote: false,
            searchPage: page,
            pageSize: 100,
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump();
    final first = tester.getRect(
      find.byKey(const ValueKey<String>('search-result-fixture-Wide 0')),
    );
    final second = tester.getRect(
      find.byKey(const ValueKey<String>('search-result-fixture-Wide 1')),
    );
    expect(second.top, closeTo(first.top, 0.5));
    expect(second.left, greaterThan(first.right));
    expect(first.width, lessThanOrEqualTo(560));
    expect(second.width, lessThanOrEqualTo(560));
    expect(first.left, greaterThan(100));
    expect(second.right, lessThan(1300));
  });
}
