import 'package:app/repository/tag_repository.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/book_detail_page.dart';
import 'package:app/ui/comic_cover.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('favorite is a reserved, non-deletable tag with a cached key set', () {
    final repo = TagRepository.instance;
    const key = r'local|favorite-tag-test|book.cbz';
    addTearDown(() {
      repo.unlinkFavorite(key);
    });

    expect(repo.linkFavorite(key), isTrue);
    expect(repo.isFavoriteBook(key), isTrue);
    expect(repo.favoriteBookKeys, contains(normalizePersistedBookKey(key)));
    expect(repo.tagsForBook(key), contains(TagRepository.favoriteTagName));

    // Reserved name cannot be renamed or deleted through the tag API.
    repo.rename(TagRepository.favoriteTagName, '收藏夹');
    repo.delete(TagRepository.favoriteTagName);
    expect(repo.isFavoriteBook(key), isTrue);
    expect(repo.tagsForBook(key), contains(TagRepository.favoriteTagName));

    expect(repo.unlinkFavorite(key), isTrue);
    expect(repo.isFavoriteBook(key), isFalse);
    expect(repo.allNames(), contains(TagRepository.favoriteTagName));
  });

  testWidgets(
    'book detail toggle updates favorite and hides it from tag chips',
    (tester) async {
      final store = LibraryStore.instance;
      final repo = TagRepository.instance;
      final source = BookSource(
        id: 'favorite-ui-test',
        type: 'local',
        name: 'favorite ui',
        path: r'C:\comics',
      );
      const path = r'C:\comics\favorite.cbz';
      final meta = store.metaOf(source, path);
      addTearDown(() {
        repo.unlinkFavorite(meta.key);
        store.metas.remove(meta.key);
      });

      await tester.pumpWidget(
        MaterialApp(
          home: BookDetailPage(
            source: source,
            path: path,
            title: 'favorite.cbz',
          ),
        ),
      );
      await tester.pump();

      final toggle = find.byKey(const ValueKey('book-favorite-toggle'));
      expect(toggle, findsOneWidget);
      expect(find.text('收藏'), findsOneWidget);

      await tester.ensureVisible(toggle);
      await tester.pumpAndSettle();
      await tester.tap(toggle);
      await tester.pump();
      expect(repo.isFavoriteBook(meta.key), isTrue);
      expect(find.text('已收藏'), findsOneWidget);
      // The favorite tag must not also appear as an ordinary removable chip.
      expect(find.text('收藏'), findsNothing);

      await tester.ensureVisible(toggle);
      await tester.pumpAndSettle();
      await tester.tap(toggle);
      await tester.pump();
      expect(repo.isFavoriteBook(meta.key), isFalse);
      expect(find.text('收藏'), findsOneWidget);
      // Let the debounced save timer complete before the test ends.
      await tester.pump(const Duration(milliseconds: 500));
    },
  );

  testWidgets('ComicCard renders the bookmark badge only for favorites', (
    tester,
  ) async {
    final source = BookSource(
      id: 'favorite-card-test',
      type: 'local',
      name: 'favorite card',
      path: r'C:\comics',
    );
    Widget card({required bool favorite}) => MaterialApp(
      home: Scaffold(
        body: Center(
          child: SizedBox(
            width: 160,
            height: 240,
            child: ComicCard(
              source: source,
              path: r'C:\comics\book.cbz',
              title: 'book.cbz',
              isFavorite: favorite,
              onTap: () {},
            ),
          ),
        ),
      ),
    );

    await tester.pumpWidget(card(favorite: true));
    await tester.pump();
    expect(find.byType(FavoriteBookmarkBadge), findsOneWidget);

    await tester.pumpWidget(card(favorite: false));
    await tester.pump();
    expect(find.byType(FavoriteBookmarkBadge), findsNothing);
  });
}
