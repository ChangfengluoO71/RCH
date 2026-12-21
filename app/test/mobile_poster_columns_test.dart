import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/poster_grid.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('default and saved poster columns', () {
    expect(AppSettings().mobilePosterColumns, 3);
    expect(AppSettings.fromJson({}).mobilePosterColumns, 3);
    for (final n in [2, 3, 4]) {
      final saved = AppSettings.fromJson({'mobilePosterColumns': n});
      expect(saved.mobilePosterColumns, n);
      expect(AppSettings.fromJson(saved.toJson()).mobilePosterColumns, n);
    }
    expect(
      AppSettings.fromJson({'mobilePosterColumns': 1}).mobilePosterColumns,
      2,
    );
    expect(
      AppSettings.fromJson({'mobilePosterColumns': 5}).mobilePosterColumns,
      4,
    );
  });
  testWidgets('compact uses choice; wide keeps adaptive grid', (tester) async {
    final store = LibraryStore.instance;
    final original = store.settings;
    addTearDown(() => store.settings = original);
    SliverGridDelegate? delegate;
    Future<void> build(double width, AppSettings settings) async {
      store.settings = settings;
      await tester.pumpWidget(
        MaterialApp(
          home: MediaQuery(
            data: MediaQueryData(size: Size(width, 800)),
            child: Builder(
              builder: (context) {
                delegate = comicPosterGridDelegate(
                  context,
                  maxCrossAxisExtent: 180,
                  childAspectRatio: 0.7,
                  mobileCoverAspectRatio: 0.75,
                  crossAxisSpacing: 8,
                  mainAxisSpacing: 8,
                  mobileHorizontalPadding: 16,
                );
                return const SizedBox();
              },
            ),
          ),
        ),
      );
    }

    await build(400, AppSettings.fromJson({}));
    expect(
      (delegate as SliverGridDelegateWithFixedCrossAxisCount).crossAxisCount,
      3,
    );
    await build(400, AppSettings.fromJson({'mobilePosterColumns': 2}));
    expect(
      (delegate as SliverGridDelegateWithFixedCrossAxisCount).crossAxisCount,
      2,
    );
    await build(400, AppSettings.fromJson({'mobilePosterColumns': 4}));
    expect(
      (delegate as SliverGridDelegateWithFixedCrossAxisCount).crossAxisCount,
      4,
    );
    await build(600, AppSettings.fromJson({'mobilePosterColumns': 2}));
    expect(delegate, isA<SliverGridDelegateWithMaxCrossAxisExtent>());
    expect(
      (delegate as SliverGridDelegateWithMaxCrossAxisExtent).maxCrossAxisExtent,
      180,
    );
  });
}
