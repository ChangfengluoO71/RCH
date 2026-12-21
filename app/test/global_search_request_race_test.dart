import 'dart:async';

import 'package:app/src/rust/api/library.dart' as frb;
import 'package:app/ui/global_search.dart';
import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

frb.BookSearchDto _book(String title) => frb.BookSearchDto(
  bookId: 'fixture-$title',
  sourceId: 'fixture-source',
  sourceName: 'Fixture source',
  sourceType: 'local',
  path: 'folder/$title.cbz',
  title: title,
  deviceId: 'fixture-device',
  deviceName: '本机',
  isRemote: false,
  status: 'read',
  lastReadAt: PlatformInt64Util.from(0),
  tags: '',
);

void main() {
  testWidgets('查询条件变化时忽略旧请求并加载最新 query/tag/remote 范围', (tester) async {
    final oldResponse = Completer<List<frb.BookSearchDto>>();
    final latestResponse = Completer<List<frb.BookSearchDto>>();
    final calls = <({String query, List<String> tags, bool includeRemote})>[];

    Future<List<frb.BookSearchDto>> search({
      required String query,
      required List<String> tags,
      required bool includeRemote,
      required int limit,
      required int offset,
    }) {
      calls.add((
        query: query,
        tags: List<String>.of(tags),
        includeRemote: includeRemote,
      ));
      return query == 'old query' ? oldResponse.future : latestResponse.future;
    }

    Widget page({
      required String query,
      required Set<String> tags,
      required bool includeRemote,
    }) => MaterialApp(
      home: Scaffold(
        body: GlobalSearchResults(
          key: const ValueKey('global-results'),
          query: query,
          tags: tags,
          includeRemote: includeRemote,
          search: search,
        ),
      ),
    );

    await tester.pumpWidget(
      page(query: 'old query', tags: const {'old-tag'}, includeRemote: false),
    );
    expect(calls, hasLength(1));

    await tester.pumpWidget(
      page(
        query: 'latest query',
        tags: const {'latest-tag'},
        includeRemote: true,
      ),
    );
    expect(calls, hasLength(2));
    expect(calls.last.query, 'latest query');
    expect(calls.last.tags, ['latest-tag']);
    expect(calls.last.includeRemote, isTrue);

    oldResponse.complete([_book('stale old result')]);
    await tester.pump();
    expect(find.text('stale old result'), findsNothing);

    latestResponse.complete([_book('current result')]);
    await tester.pump();
    expect(find.text('current result'), findsOneWidget);
    expect(find.text('stale old result'), findsNothing);
  });
}
