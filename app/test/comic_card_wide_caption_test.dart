import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:app/src/rust/api/book.dart';
import 'package:app/src/rust/frb_generated.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/comic_cover.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';

const _title = '短标题';
const _longTitle = '越过图书馆以后继续向前走的超长漫画标题，给两个主要章节保留位置';
const _rtlTitle = 'حين قرأنا هذه القصة الطويلة بين الجبال والغيوم';
const _longSubtitle = '本地书源 · 已读 12 页 · 合成测试超长辅助说明';

void main() {
  late _SyntheticCoverApi covers;

  setUpAll(() {
    covers = _SyntheticCoverApi();
    RustLib.initMock(api: covers);
  });
  tearDownAll(RustLib.dispose);

  testWidgets(
    'wide Windows covers align regardless of caption contents',
    (tester) async {
      _configure(tester);
      await _shelf(tester, 'desktop', width: 1024);

      _expectAligned(tester);
      expect(tester.widget<Text>(find.text(_longSubtitle)).maxLines, 1);
      expect(tester.takeException(), isNull);
    },
    variant: const TargetPlatformVariant({TargetPlatform.windows}),
  );

  testWidgets(
    'narrow Windows keeps existing card flow',
    (tester) async {
      _configure(tester);
      await _shelf(tester, 'windows-narrow', width: 590);
      expect(_coverBottoms(tester).toSet().length, greaterThan(1));
      expect(tester.takeException(), isNull);
    },
    variant: const TargetPlatformVariant({TargetPlatform.windows}),
  );

  testWidgets(
    'wider Android phone stays on the existing card flow',
    (tester) async {
      _configure(tester);
      final display = tester.view.display;
      display.devicePixelRatio = 1;
      display.size = const Size(820, 440);
      await _shelf(tester, 'phone-landscape', width: 780, height: 430);
      // Even an Android phone can have a viewport wider than 600 dp.
      expect(_coverBottoms(tester).toSet().length, greaterThan(1));
      expect(tester.takeException(), isNull);
    },
    variant: const TargetPlatformVariant({TargetPlatform.android}),
  );

  testWidgets(
    'tablet resize keeps cover state and touch semantics',
    (tester) async {
      _configure(tester);

      final display = tester.view.display;
      display.size = const Size(1024, 800);
      final actions = <String>[];
      await _shelf(tester, 'tablet', width: 822, actions: actions);
      _expectAligned(tester);
      final target = find.byType(ComicCover).first;
      final initialState = tester.state(target);
      final initialCallCount = covers.forFixture('tablet');

      display.size = const Size(800, 1024);
      await _shelf(tester, 'tablet', width: 610, actions: actions);
      _expectAligned(tester);
      expect(tester.state(target), same(initialState));
      expect(covers.forFixture('tablet'), initialCallCount);
      expect(tester.getSemantics(find.text(_title)).label, contains(_title));
      await tester.tap(find.text(_title));
      await tester.longPress(find.text(_title));
      expect(actions, ['tap', 'long']);

      await _shelf(tester, 'tablet', width: 540, actions: actions);
      expect(_coverBottoms(tester).toSet().length, greaterThan(1));
      expect(tester.state(target), same(initialState));
      expect(covers.forFixture('tablet'), initialCallCount);
      expect(tester.takeException(), isNull);
    },
    variant: const TargetPlatformVariant({TargetPlatform.android}),
  );

  testWidgets(
    'wide RTL and large text still reserve equal caption geometry',
    (tester) async {
      _configure(tester);
      await _shelf(
        tester,
        'rtl',
        width: 900,
        textScale: 2,
        direction: TextDirection.rtl,
        brightness: Brightness.dark,
      );

      _expectAligned(tester);
      expect(find.text(_rtlTitle), findsOneWidget);
      expect(
        tester.getSize(find.byType(ComicCover).first).height,
        greaterThan(60),
      );
      expect(tester.takeException(), isNull);
    },
    variant: const TargetPlatformVariant({TargetPlatform.windows}),
  );

  testWidgets(
    'wide Windows caption paints the card hover, focus and press feedback',
    (tester) async {
      _configure(tester);
      tester.view.physicalSize = const Size(922, 480);
      const frame = ValueKey('caption-pixels');
      final actions = <String>[];
      await tester.pumpWidget(
        MaterialApp(
          theme: ThemeData(
            hoverColor: const Color(0xFFFF3000),
            focusColor: const Color(0xFF008738),
            highlightColor: const Color(0xFF1900FF),
            splashFactory: NoSplash.splashFactory,
          ),
          home: Scaffold(
            body: Align(
              alignment: Alignment.topLeft,
              child: Padding(
                padding: const EdgeInsets.all(20),
                child: RepaintBoundary(
                  key: frame,
                  child: SizedBox(
                    width: 150,
                    height: 220,
                    child: ComicCard(
                      source: BookSource(
                        id: 'caption-states',
                        type: 'local',
                        name: 'Synthetic',
                      ),
                      path: 'caption-states.cbz',
                      title: _title,
                      onTap: () => actions.add('tap'),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      final repaintFrame = find.byKey(frame);
      final pointer = await tester.createGesture(
        kind: ui.PointerDeviceKind.mouse,
      );
      await pointer.addPointer(location: Offset.zero);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      final initial = await _captionPixel(tester, repaintFrame);

      await pointer.moveTo(tester.getCenter(repaintFrame));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      final hovered = await _captionPixel(tester, repaintFrame);
      await pointer.removePointer();
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      expect(await _captionPixel(tester, repaintFrame), initial);

      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      final focused = await _captionPixel(tester, repaintFrame);

      // Resizing can retain keyboard focus while swapping the caption layout.
      tester.view.physicalSize = const Size(590, 480);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      tester.view.physicalSize = const Size(922, 480);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      final focusedAfterResize = await _captionPixel(tester, repaintFrame);

      final touch = await tester.startGesture(tester.getCenter(repaintFrame));
      await tester.pump(const Duration(milliseconds: 150));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      final pressed = await _captionPixel(tester, repaintFrame);
      await touch.up();
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));

      debugPrint(
        'caption RGBAs: idle=$initial hover=$hovered focus=$focused '
        'focusAfterResize=$focusedAfterResize press=$pressed',
      );
      expect(hovered, isNot(initial), reason: 'Mouse hover must be visible');
      expect(focused, isNot(initial), reason: 'Tab focus must be visible');
      expect(
        focusedAfterResize,
        focused,
        reason: 'Resizing must not hide the existing focus indication',
      );
      expect(pressed, isNot(initial), reason: 'Pointer press must be visible');
      expect(pressed, isNot(focused));
      expect(actions, ['tap']);
      expect(tester.takeException(), isNull);
    },
    variant: const TargetPlatformVariant({TargetPlatform.windows}),
  );
}

Future<int> _captionPixel(WidgetTester tester, Finder frame) async {
  final boundary = tester.renderObject<RenderRepaintBoundary>(frame);
  return (await tester.runAsync(() async {
    final image = await boundary.toImage(pixelRatio: 1);
    try {
      final bytes = (await image.toByteData(
        format: ui.ImageByteFormat.rawRgba,
      ))!;
      // Inspect solid caption padding, away from glyphs and rounded edges.
      return bytes.getUint32((209 * image.width + 95) * 4);
    } finally {
      image.dispose();
    }
  }))!;
}

void _configure(WidgetTester tester) {
  tester.view.devicePixelRatio = 1;
  tester.view.display.devicePixelRatio = 1;
  final previous = LibraryStore.instance.settings;
  LibraryStore.instance.settings = AppSettings();
  addTearDown(() {
    tester.view.resetPhysicalSize();
    tester.view.resetDevicePixelRatio();
    tester.view.display.reset();
    LibraryStore.instance.settings = previous;
  });
}

Future<void> _shelf(
  WidgetTester tester,
  String fixture, {
  required double width,
  double height = 480,
  double textScale = 1,
  TextDirection direction = TextDirection.ltr,
  Brightness brightness = Brightness.light,
  List<String>? actions,
}) async {
  tester.view.physicalSize = Size(width, height);
  final source = BookSource(id: fixture, type: 'local', name: '合成书源');
  const titles = [_title, _longTitle, _rtlTitle];
  await tester.pumpWidget(
    MaterialApp(
      theme: ThemeData(brightness: brightness),
      home: Builder(
        builder: (context) => MediaQuery(
          data: MediaQuery.of(
            context,
          ).copyWith(textScaler: TextScaler.linear(textScale)),
          child: Directionality(
            textDirection: direction,
            child: Scaffold(
              body: Center(
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    for (var index = 0; index < titles.length; index++)
                      SizedBox(
                        width: 130,
                        height: 205,
                        child: ComicCard(
                          source: source,
                          path: '$fixture-$index.cbz',
                          title: titles[index],
                          subtitle: switch (index) {
                            0 => '读到第 12 页',
                            1 => _longSubtitle,
                            _ => null,
                          },
                          onTap: () => actions?.add('tap'),
                          onLongPress: () => actions?.add('long'),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
}

List<double> _coverBottoms(WidgetTester tester) => [
  for (final cover in find.byType(ComicCover).evaluate())
    tester.getRect(find.byWidget(cover.widget)).bottom,
];

void _expectAligned(WidgetTester tester) {
  final bottoms = _coverBottoms(tester);
  expect(bottoms, hasLength(3));
  expect(
    bottoms.toSet(),
    hasLength(1),
    reason: 'Short, long, and missing captions must not move the cover edge',
  );
}

class _SyntheticCoverApi implements RustLibApi {
  final _requests = <String>[];

  int forFixture(String fixture) =>
      _requests.where((path) => path.contains(fixture)).length;

  @override
  Future<PageImage> crateApiBookBookCover({
    required String path,
    required int page,
    required int width,
    required int height,
    CropRect? crop,
  }) async {
    _requests.add(path);
    const colors = [
      72,
      113,
      146,
      255,
      104,
      130,
      143,
      255,
      86,
      144,
      124,
      255,
      59,
      95,
      112,
      255,
    ];
    return PageImage(rgba: Uint8List.fromList(colors), width: 2, height: 2);
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}
