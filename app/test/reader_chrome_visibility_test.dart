import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:app/src/rust/api/book.dart' as rust_book;
import 'package:app/store/book_open_coordinator.dart';
import 'package:app/store/random_read_selector.dart' show RandomReadCandidate;
import 'package:app/store/models.dart';
import 'package:app/ui/reader_page.dart';
import 'package:app/ui/reader_page_services.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart' show RenderRepaintBoundary;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:photo_view/photo_view.dart';

Future<Uint8List> _fakePng({int width = 8, int height = 12}) async {
  final recorder = ui.PictureRecorder();
  final canvas = Canvas(recorder);
  canvas.drawRect(
    Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
    Paint()..color = const Color(0xFF42A5F5),
  );
  final image = await recorder.endRecording().toImage(width, height);
  try {
    final data = await image.toByteData(format: ui.ImageByteFormat.png);
    return data!.buffer.asUint8List();
  } finally {
    image.dispose();
  }
}

Future<Color> _sampleRenderedPixel(
  GlobalKey repaintBoundaryKey,
  Offset logicalPoint,
  double devicePixelRatio,
) async {
  final renderObject = repaintBoundaryKey.currentContext!.findRenderObject();
  final boundary = renderObject as RenderRepaintBoundary;
  final image = await boundary.toImage(pixelRatio: devicePixelRatio);
  try {
    final data = (await image.toByteData(format: ui.ImageByteFormat.rawRgba))!;
    final x = (logicalPoint.dx * devicePixelRatio).floor().clamp(
      0,
      image.width - 1,
    );
    final y = (logicalPoint.dy * devicePixelRatio).floor().clamp(
      0,
      image.height - 1,
    );
    final offset = (y * image.width + x) * 4;
    return Color.fromARGB(
      data.getUint8(offset + 3),
      data.getUint8(offset),
      data.getUint8(offset + 1),
      data.getUint8(offset + 2),
    );
  } finally {
    image.dispose();
  }
}

class _FakeReaderPageLease implements ReaderPageLease {
  _FakeReaderPageLease(this.onRelease);

  final void Function(bool completionCandidate) onRelease;

  @override
  bool get enabled => true;

  @override
  Future<void> release({required bool completionCandidate}) async {
    onRelease(completionCandidate);
  }
}

class _FakeReaderPageClock implements ReaderPageClock {
  Duration _now = Duration.zero;
  final List<_FakeReaderPageTimer> _timers = <_FakeReaderPageTimer>[];
  final List<Duration> scheduledDeadlines = <Duration>[];
  final List<Duration> firedDeadlines = <Duration>[];
  final List<Duration> cancelledDeadlines = <Duration>[];

  @override
  Duration get now => _now;

  @override
  ReaderPageTimer createTimer(Duration delay, VoidCallback callback) {
    final timer = _FakeReaderPageTimer(this, _now + delay, callback);
    _timers.add(timer);
    scheduledDeadlines.add(timer.deadline);
    return timer;
  }

  void advance(Duration elapsed) {
    final target = _now + elapsed;
    while (true) {
      _FakeReaderPageTimer? next;
      for (final timer in _timers) {
        if (timer.isCancelled || timer.deadline > target) continue;
        if (next == null || timer.deadline < next.deadline) next = timer;
      }
      if (next == null) break;
      _timers.remove(next);
      _now = next.deadline;
      firedDeadlines.add(next.deadline);
      next.fire();
    }
    _now = target;
  }

  void remove(_FakeReaderPageTimer timer) => _timers.remove(timer);
}

class _FakeReaderPageTimer implements ReaderPageTimer {
  _FakeReaderPageTimer(this._clock, this.deadline, this._callback);

  final _FakeReaderPageClock _clock;
  final Duration deadline;
  final VoidCallback _callback;
  bool isCancelled = false;

  @override
  void cancel() {
    if (isCancelled) return;
    isCancelled = true;
    _clock.cancelledDeadlines.add(deadline);
    _clock.remove(this);
  }

  void fire() {
    if (isCancelled) return;
    isCancelled = true;
    _clock.remove(this);
    _callback();
  }
}

class _FakeReaderPageServices extends ReaderPageServices {
  _FakeReaderPageServices(
    this.pngBytes, {
    ReadMode readMode = ReadMode.manga,
    DualPageMode dualPageMode = DualPageMode.off,
    this.pageCount = 3,
    bool skipFrontCover = true,
  }) : appSettings = AppSettings(
         readMode: readMode,
         dualPageMode: dualPageMode,
         skipFrontCover: skipFrontCover,
         widePageMode: WidePageMode.keepWhole,
         deletePackageAfterReading: false,
       );

  final Uint8List pngBytes;
  final AppSettings appSettings;
  final int pageCount;
  final _FakeReaderPageClock clock = _FakeReaderPageClock();
  final Map<String, int> calls = <String, int>{};
  final List<int?> recordedPages = <int?>[];
  final List<bool> leaseReleaseCandidates = <bool>[];
  final List<String> timingStages = <String>[];
  final Set<int> holdPrefetchPages = <int>{};
  final Set<int> holdPageLoads = <int>{};
  final Map<int, Completer<Uint8List>> pendingPageLoads =
      <int, Completer<Uint8List>>{};
  bool reportImageFolder = false;
  final Map<int, Completer<Uint8List>> pendingPrefetches =
      <int, Completer<Uint8List>>{};
  Object? randomReadError;
  Completer<RandomReadCandidate?>? pendingRandomRead;
  RandomReadCandidate? randomCandidate;
  final List<RandomReadCandidate> openedRandomCandidates =
      <RandomReadCandidate>[];

  int count(String name) => calls[name] ?? 0;

  void _hit(String name) =>
      calls.update(name, (value) => value + 1, ifAbsent: () => 1);

  @override
  AppSettings get settings {
    _hit('settings');
    return appSettings;
  }

  @override
  ReaderPageClock createClock() => clock;

  @override
  BookMeta readBookMeta({required BookSource source, required String path}) {
    _hit('readBookMeta');
    return BookMeta(key: bookKeyOf(source.type, source.id, path));
  }

  @override
  ReaderPageLease acquireBookUseLease({
    required BookSource source,
    required String path,
    required bool enabled,
    required BookOpenStrategy strategy,
    bool isImageFolder = false,
  }) {
    _hit('acquireBookUseLease');
    return _FakeReaderPageLease((completionCandidate) {
      _hit('leaseRelease');
      leaseReleaseCandidates.add(completionCandidate);
    });
  }

  @override
  void enterReaderOrientation(Object owner) => _hit('orientationEnter');

  @override
  void leaveReaderOrientation(Object owner) => _hit('orientationLeave');

  @override
  void addAiListener(void Function() listener) => _hit('aiListenerAdd');

  @override
  void removeAiListener(void Function() listener) => _hit('aiListenerRemove');

  @override
  void setReadingBook(String? bookKey, {required Object owner}) =>
      _hit('setReadingBook');

  @override
  void clearReadingBook({required Object owner}) => _hit('clearReadingBook');

  @override
  Future<BookOpenResult> openSession({
    required BookSource? source,
    required String path,
    required String title,
    required BookOpenStrategy strategy,
    required BigInt? existingSession,
    required bool Function() isActive,
    required void Function(BookOpenStage stage) onStage,
    required void Function(double progress) onProgress,
    void Function(bool isImageFolder)? onRemoteImageFolder,
    void Function(String providerPath)? onProviderPathResolved,
  }) async {
    _hit('openSession');
    if (source == null) throw StateError('Expected the isolated fake source.');
    onStage(BookOpenStage.openingBook);
    onRemoteImageFolder?.call(reportImageFolder);
    onProviderPathResolved?.call(path);
    return BookOpenResult(
      book: rust_book.BookInfo(
        handle: BigInt.from(42),
        title: title,
        pageCount: pageCount,
      ),
      remoteImageFolder: reportImageFolder,
      providerPath: path,
    );
  }

  @override
  Future<void> recordRead({
    required BookSource source,
    required String path,
    required String title,
    int? page,
  }) async {
    _hit('recordRead');
    recordedPages.add(page);
  }

  @override
  Future<void> logReaderTiming({
    required String stage,
    required String sourceType,
    required String result,
    required int elapsedMs,
  }) async {
    _hit('logReaderTiming');
    timingStages.add(stage);
  }

  @override
  Future<bool?> readerPageSplitOverride(String bookKey, int pageIndex) async {
    _hit('readerPageSplitOverride');
    return null;
  }

  @override
  Future<Uint8List> bookPage({
    required BigInt handle,
    required int index,
    int? targetWidth,
  }) async {
    _hit('bookPage');
    if (holdPageLoads.contains(index)) {
      return pendingPageLoads
          .putIfAbsent(index, Completer<Uint8List>.new)
          .future;
    }
    return Uint8List.fromList(pngBytes);
  }

  @override
  Future<Uint8List> bookPagePrefetch({
    required BigInt handle,
    required int index,
    int? targetWidth,
  }) async {
    _hit('bookPagePrefetch');
    if (holdPrefetchPages.contains(index)) {
      return pendingPrefetches
          .putIfAbsent(index, Completer<Uint8List>.new)
          .future;
    }
    return Uint8List.fromList(pngBytes);
  }

  @override
  Future<RandomReadCandidate?> pickRandomBook({
    BookSource? excludeSource,
    String? excludePath,
  }) async {
    _hit('pickRandomBook');
    final error = randomReadError;
    if (error != null) throw error;
    final pending = pendingRandomRead;
    if (pending != null) return pending.future;
    return randomCandidate;
  }

  @override
  Future<void> openRandomCandidate({
    required RandomReadCandidate candidate,
    required Future<void> Function() open,
  }) async {
    _hit('openRandomCandidate');
    openedRandomCandidates.add(candidate);
    // Do not invoke the production route opener from this isolated fake.
  }

  @override
  Future<rust_book.BookPageDimensions?> bookPageDimensions({
    required BigInt handle,
    required int index,
  }) {
    _hit('unexpectedBookPageDimensions');
    return Future<rust_book.BookPageDimensions?>.error(
      StateError('Wide-page dimensions were not configured.'),
    );
  }

  @override
  Future<Uint8List?> lookupAiCache({
    required List<int> pageBytes,
    required int scale,
  }) {
    _hit('unexpectedAiCacheLookup');
    return Future<Uint8List?>.error(
      StateError('AI cache is disabled in this smoke test.'),
    );
  }

  @override
  Future<void> closeBook({required BigInt handle}) async => _hit('closeBook');

  @override
  Future<BigInt> deleteRawPackage({
    required String sourceType,
    required String path,
    String? url,
    int? port,
    required String rootPath,
    String? clientId,
    String? rootId,
    required bool cookieMode,
  }) {
    _hit('unexpectedRawPackageCleanup');
    return Future<BigInt>.error(
      StateError('Raw-package cleanup is not configured in this smoke test.'),
    );
  }
}

Future<void> _pumpClocked(
  WidgetTester tester,
  _FakeReaderPageServices services,
  Duration elapsed,
) async {
  services.clock.advance(elapsed);
  await tester.pump(elapsed);
}

Future<void> _pumpParentAndReader(
  WidgetTester tester,
  ReaderPage reader,
) async {
  late BuildContext navigatorContext;
  await tester.pumpWidget(
    MaterialApp(
      home: Builder(
        builder: (context) {
          navigatorContext = context;
          return const Scaffold(body: Center(child: Text('reader parent')));
        },
      ),
    ),
  );
  Navigator.of(
    navigatorContext,
  ).push<void>(MaterialPageRoute<void>(builder: (_) => reader));
  await tester.pump();
}

Future<_FakeReaderPageServices> _mountReaderFixture(
  WidgetTester tester, {
  required Uint8List pngBytes,
  required String fixture,
  int pageCount = 3,
  ReadMode readMode = ReadMode.manga,
  DualPageMode dualPageMode = DualPageMode.off,
  int initialPage = 0,
  bool skipFrontCover = true,
  bool withParentRoute = false,
}) async {
  final source = BookSource(
    id: 'reader-controls-$fixture-source',
    type: 'local',
    name: 'isolated $fixture fixture',
  );
  final services = _FakeReaderPageServices(
    pngBytes,
    pageCount: pageCount,
    readMode: readMode,
    dualPageMode: dualPageMode,
    skipFrontCover: skipFrontCover,
  );
  final reader = ReaderPage(
    path: 'reader_controls_$fixture.cbz',
    title: 'isolated $fixture fixture',
    source: source,
    initialPage: initialPage,
    skipAiCache: true,
    services: services,
  );
  if (withParentRoute) {
    await _pumpParentAndReader(tester, reader);
  } else {
    await tester.pumpWidget(MaterialApp(home: reader));
  }
  for (var frame = 0; frame < 10; frame++) {
    await tester.pump(const Duration(milliseconds: 20));
  }
  return services;
}

int _readerPageIndex(WidgetTester tester, int pageCount) {
  final title = tester.widget<Text>(
    find.byWidgetPredicate(
      (widget) =>
          widget is Text &&
          RegExp('\\(\\d+ / $pageCount\\)').hasMatch(widget.data ?? ''),
      description: 'ReaderPage title with current page',
    ),
  );
  final match = RegExp(r'\((\d+) / \d+\)').firstMatch(title.data!);
  expect(match, isNotNull);
  return int.parse(match!.group(1)!) - 1;
}

Future<Rect> _pumpLegacyReaderBodyRect(WidgetTester tester) async {
  final bodyKey = GlobalKey();
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        appBar: AppBar(
          title: const Text('isolated geometry fixture (1 / 3)'),
          actions: [
            IconButton(onPressed: () {}, icon: const Icon(Icons.image)),
            IconButton(
              onPressed: () {},
              icon: const Icon(Icons.casino_outlined),
            ),
            IconButton(onPressed: () {}, icon: const Icon(Icons.tune)),
          ],
        ),
        body: SizedBox.expand(key: bodyKey),
        bottomNavigationBar: SafeArea(
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 2),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.center,
              children: [
                IconButton(
                  onPressed: () {},
                  icon: const Icon(Icons.chevron_left),
                ),
                const Text(
                  '1 / 3',
                  style: TextStyle(
                    decoration: TextDecoration.underline,
                    decorationStyle: TextDecorationStyle.dotted,
                  ),
                ),
                IconButton(
                  onPressed: () {},
                  icon: const Icon(Icons.chevron_right),
                ),
              ],
            ),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  return tester.getRect(find.byKey(bodyKey));
}

void main() {
  testWidgets('reader controls auto-hide and a surface tap only toggles them', (
    tester,
  ) async {
    tester.view.padding = const FakeViewPadding(top: 24, bottom: 20);
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });

    final source = BookSource(
      id: 'reader-controls-toggle-source',
      type: 'local',
      name: 'isolated fixture',
    );
    final services = _FakeReaderPageServices(pngBytes);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_toggle_fixture.cbz',
          title: 'isolated fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    expect(find.byType(AppBar), findsOneWidget);
    expect(find.byIcon(Icons.chevron_left), findsOneWidget);
    expect(services.count('recordRead'), 1);
    final surface = find.byType(PageView);
    final visibleRect = tester.getRect(surface);
    final appBarRect = tester.getRect(find.byType(AppBar));
    expect(visibleRect.top, closeTo(appBarRect.bottom, 0.5));
    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.byType(AppBar), findsNothing);
    expect(find.byIcon(Icons.chevron_left), findsNothing);
    expect(services.count('recordRead'), 1);
    final hiddenRect = tester.getRect(surface);
    expect(hiddenRect.height, greaterThan(visibleRect.height));
    final topInset = tester.view.padding.top / tester.view.devicePixelRatio;
    final bottomInset =
        tester.view.padding.bottom / tester.view.devicePixelRatio;
    final logicalHeight =
        tester.view.physicalSize.height / tester.view.devicePixelRatio;
    expect(hiddenRect.top, closeTo(topInset, 0.5));
    expect(hiddenRect.bottom, closeTo(logicalHeight - bottomInset, 0.5));
    await tester.tapAt(tester.getCenter(surface));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);
    expect(services.count('recordRead'), 1);

    await tester.tapAt(tester.getCenter(surface));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsNothing);
    expect(services.count('recordRead'), 1);

    await tester.fling(surface, const Offset(-300, 0), 1200);
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AppBar), findsNothing);
    expect(services.count('recordRead'), 2);

    await tester.tapAt(tester.getCenter(surface));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);
    expect(services.count('recordRead'), 2);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('double tap zoom remains distinct from chrome toggling', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'double-tap-zoom',
      pageCount: 1,
    );
    final photo = find.byType(PhotoView).hitTestable().first;
    final scaleState = tester.widget<PhotoView>(photo).scaleStateController!;
    expect(scaleState.scaleState, PhotoViewScaleState.initial);

    final point = tester.getCenter(photo);
    await tester.tapAt(point);
    await tester.pump(const Duration(milliseconds: 50));
    await tester.tapAt(point);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));

    expect(scaleState.scaleState, isNot(PhotoViewScaleState.initial));
    expect(find.byType(AppBar), findsOneWidget);
    expect(services.count('recordRead'), 1);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets(
    'dual-page and webtoon double-tap zoom; webtoon pinch changes the content transform',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final dualServices = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'dual-zoom',
        pageCount: 4,
        readMode: ReadMode.comic,
        dualPageMode: DualPageMode.force,
        skipFrontCover: false,
      );
      final dualViewer = tester.widget<InteractiveViewer>(
        find.byType(InteractiveViewer).first,
      );
      final dualTransform = dualViewer.transformationController!;
      final dualPoint = tester.getCenter(find.byType(InteractiveViewer).first);
      await tester.tapAt(dualPoint);
      await tester.pump(const Duration(milliseconds: 50));
      await tester.tapAt(dualPoint);
      await tester.pump(const Duration(milliseconds: 300));
      expect(dualTransform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));
      expect(find.byType(AppBar), findsOneWidget);
      expect(dualServices.count('recordRead'), 1);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();

      final webtoonServices = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-pinch',
        pageCount: 12,
        readMode: ReadMode.webtoon,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();
      final webtoonViewerFinder = find.byType(InteractiveViewer);
      expect(webtoonViewerFinder, findsOneWidget);
      expect(webtoonViewerFinder.hitTestable(), findsOneWidget);
      final webtoonViewer = tester.widget<InteractiveViewer>(
        webtoonViewerFinder,
      );
      final webtoonTransform = webtoonViewer.transformationController!;
      final rect = tester.getRect(webtoonViewerFinder);
      await tester.tapAt(rect.center);
      await tester.pump(const Duration(milliseconds: 50));
      await tester.tapAt(rect.center);
      await tester.pump(const Duration(milliseconds: 300));
      expect(webtoonTransform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));

      // Pinch-in from the double-tap 2x zoom must clamp to exact identity.
      final pinchInFirst = await tester.startGesture(
        rect.center + const Offset(-40, 0),
        pointer: 193,
      );
      final pinchInSecond = await tester.startGesture(
        rect.center + const Offset(40, 0),
        pointer: 194,
      );
      await tester.pump();
      await pinchInFirst.moveTo(rect.center + const Offset(-10, 0));
      await pinchInSecond.moveTo(rect.center + const Offset(10, 0));
      await tester.pump();
      expect(webtoonTransform.value.getMaxScaleOnAxis(), closeTo(1, 0.001));
      expect(webtoonTransform.value.storage, Matrix4.identity().storage);
      await pinchInFirst.up();
      await pinchInSecond.up();
      await tester.pump(const Duration(milliseconds: 100));

      final first = await tester.createGesture(pointer: 191);
      final second = await tester.createGesture(pointer: 192);
      await first.down(Offset(rect.center.dx - 12, rect.center.dy));
      await second.down(Offset(rect.center.dx + 12, rect.center.dy));
      await tester.pump();
      await first.moveTo(Offset(rect.center.dx - 46, rect.center.dy));
      await second.moveTo(Offset(rect.center.dx + 46, rect.center.dy));
      await tester.pump();
      await first.up();
      await second.up();
      await tester.pump(const Duration(milliseconds: 200));
      // A two-pointer pinch must reach a real content transform, not merely
      // avoid toggling reader chrome or recording another page read.
      expect(webtoonTransform.value.getMaxScaleOnAxis(), greaterThan(1.05));
      expect(find.byType(AppBar), findsOneWidget);
      expect(webtoonServices.count('recordRead'), 1);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'webtoon single-finger scroll stays independent from vertical and diagonal pinch',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-scroll-pinch-arbitration',
        pageCount: 12,
        readMode: ReadMode.webtoon,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();

      final listFinder = find.byType(ListView).first;
      final list = tester.widget<ListView>(listFinder);
      final controller = list.controller!;
      final initialReadCount = services.count('recordRead');
      final listStart = controller.position.pixels;
      await tester.drag(listFinder, const Offset(0, -120));
      await tester.pump(const Duration(milliseconds: 100));
      // Let the post-frame image height measurement rebuild settle so the
      // baseline page below is the one actually shown before the pinch.
      await tester.pump();
      final scrolledPixels = controller.position.pixels;
      expect(
        scrolledPixels,
        greaterThan(listStart),
        reason: 'A single touch must remain ordinary Webtoon list navigation.',
      );
      expect(services.count('recordRead'), initialReadCount);

      final pageBeforePinch = _readerPageIndex(tester, 12);
      final viewerFinder = find.byType(InteractiveViewer);
      final viewer = tester.widget<InteractiveViewer>(viewerFinder);
      final transform = viewer.transformationController!;
      final rect = tester.getRect(viewerFinder);
      final center = rect.center;

      final diagonalFirst = await tester.startGesture(
        center + const Offset(-18, -18),
        pointer: 281,
      );
      final diagonalSecond = await tester.startGesture(
        center + const Offset(18, 18),
        pointer: 282,
      );
      await tester.pump();
      await diagonalFirst.moveTo(center + const Offset(-42, -42));
      await diagonalSecond.moveTo(center + const Offset(42, 42));
      await tester.pump();

      expect(transform.value.getMaxScaleOnAxis(), greaterThan(1.5));
      expect(controller.position.pixels, closeTo(scrolledPixels, 0.01));
      expect(_readerPageIndex(tester, 12), pageBeforePinch);
      expect(services.count('recordRead'), initialReadCount);
      await diagonalFirst.up();
      await diagonalSecond.up();
      await tester.pump();
      expect(controller.position.pixels, closeTo(scrolledPixels, 0.01));
      expect(_readerPageIndex(tester, 12), pageBeforePinch);
      expect(services.count('recordRead'), initialReadCount);

      final verticalFirst = await tester.startGesture(
        center + const Offset(0, -15),
        pointer: 283,
      );
      final verticalSecond = await tester.startGesture(
        center + const Offset(0, 15),
        pointer: 284,
      );
      await tester.pump();
      await verticalFirst.moveTo(center + const Offset(0, -45));
      await verticalSecond.moveTo(center + const Offset(0, 45));
      await tester.pump();

      expect(transform.value.getMaxScaleOnAxis(), closeTo(4, 0.01));
      expect(controller.position.pixels, closeTo(scrolledPixels, 0.01));
      expect(_readerPageIndex(tester, 12), pageBeforePinch);
      expect(services.count('recordRead'), initialReadCount);
      await verticalFirst.up();
      await verticalSecond.up();
      await tester.pump(const Duration(milliseconds: 100));
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'second Webtoon pointer immediately holds list offset through 2-to-1 and cancel',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-second-pointer-takeover',
        pageCount: 12,
        readMode: ReadMode.webtoon,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();

      final listFinder = find.byType(ListView).first;
      final controller = tester.widget<ListView>(listFinder).controller!;
      final rect = tester.getRect(find.byType(InteractiveViewer));
      final first = await tester.startGesture(
        tester.getCenter(listFinder),
        pointer: 291,
      );
      await tester.pump(const Duration(milliseconds: 20));
      await first.moveBy(
        const Offset(0, -24),
        timeStamp: const Duration(milliseconds: 20),
      );
      await tester.pump(const Duration(milliseconds: 20));
      await first.moveBy(
        const Offset(0, -40),
        timeStamp: const Duration(milliseconds: 40),
      );
      await tester.pump(const Duration(milliseconds: 20));
      await first.moveBy(
        const Offset(0, -36),
        timeStamp: const Duration(milliseconds: 60),
      );
      await tester.pump(const Duration(milliseconds: 20));
      expect(
        controller.position.pixels,
        greaterThan(0),
        reason:
            'The first touch must actually scroll before takeover. max='
            '${controller.position.maxScrollExtent}, '
            'viewport=${controller.position.viewportDimension}, '
            'rect=$rect, list=${tester.getRect(listFinder)}',
      );

      final second = await tester.startGesture(
        rect.center + const Offset(90, 0),
        pointer: 292,
      );
      await tester.pump();
      final frozenPixels = controller.position.pixels;
      expect(
        tester.widget<ListView>(listFinder).physics,
        isA<NeverScrollableScrollPhysics>(),
        reason:
            'The second touch must synchronously take ownership from ListView.',
      );

      await first.moveBy(const Offset(0, -60));
      await second.moveBy(const Offset(0, -60));
      await tester.pump(const Duration(milliseconds: 80));
      expect(controller.position.pixels, closeTo(frozenPixels, 0.01));
      await first.up();
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isA<NeverScrollableScrollPhysics>(),
        reason: 'The remaining finger must not be handed back to ListView.',
      );
      await second.moveBy(const Offset(0, -80));
      await tester.pump(const Duration(milliseconds: 80));
      expect(controller.position.pixels, closeTo(frozenPixels, 0.01));
      await second.up();
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isNot(isA<NeverScrollableScrollPhysics>()),
      );
      await tester.pump(const Duration(milliseconds: 800));
      expect(
        controller.position.pixels,
        closeTo(frozenPixels, 0.01),
        reason: 'Taking over a live drag must cancel its fling.',
      );

      final cancelledFirst = await tester.startGesture(
        rect.center + const Offset(-20, 0),
        pointer: 293,
      );
      final cancelledSecond = await tester.startGesture(
        rect.center + const Offset(20, 0),
        pointer: 294,
      );
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isA<NeverScrollableScrollPhysics>(),
      );
      await cancelledFirst.cancel();
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isA<NeverScrollableScrollPhysics>(),
        reason: 'A cancelled pointer cannot release a still-active touch lock.',
      );
      await cancelledSecond.cancel();
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isNot(isA<NeverScrollableScrollPhysics>()),
      );

      final resumedPixels = controller.position.pixels;
      await tester.drag(listFinder, const Offset(0, -80));
      await tester.pump(const Duration(milliseconds: 100));
      expect(controller.position.pixels, greaterThan(resumedPixels));
      expect(services.count('recordRead'), 1);
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'Webtoon two-finger pan translates both axes and zoom clamps back to identity',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-two-axis-pan',
        pageCount: 12,
        readMode: ReadMode.webtoon,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();

      final listFinder = find.byType(ListView).first;
      final controller = tester.widget<ListView>(listFinder).controller!;
      final initialPixels = controller.position.pixels;
      final initialPage = _readerPageIndex(tester, 12);
      final initialReads = services.count('recordRead');
      final viewerFinder = find.byType(InteractiveViewer);
      final transform = tester
          .widget<InteractiveViewer>(viewerFinder)
          .transformationController!;
      final viewport = tester.getRect(viewerFinder);
      final center = viewport.center;

      final zoomFirst = await tester.startGesture(
        center + const Offset(-20, 0),
        pointer: 301,
      );
      final zoomSecond = await tester.startGesture(
        center + const Offset(20, 0),
        pointer: 302,
      );
      await tester.pump();
      await zoomFirst.moveTo(center + const Offset(-40, 0));
      await zoomSecond.moveTo(center + const Offset(40, 0));
      await tester.pump();
      expect(transform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));

      final txBeforePan = transform.value.entry(0, 3);
      final tyBeforePan = transform.value.entry(1, 3);
      // Both fingers move by (-50, -45): an unclamped frame must follow the
      // fingers 1:1 on the very first frame, with no sticky anchor lag.
      await zoomFirst.moveTo(center + const Offset(-90, -45));
      await zoomSecond.moveTo(center + const Offset(-10, -45));
      await tester.pump();
      expect(transform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));
      expect(transform.value.entry(0, 3), closeTo(txBeforePan - 50, 0.01));
      expect(transform.value.entry(1, 3), closeTo(tyBeforePan - 45, 0.01));
      expect(controller.position.pixels, closeTo(initialPixels, 0.01));
      expect(_readerPageIndex(tester, 12), initialPage);
      expect(services.count('recordRead'), initialReads);

      await zoomFirst.moveTo(center + const Offset(960, 1000));
      await zoomSecond.moveTo(center + const Offset(1040, 1000));
      await tester.pump();
      expect(transform.value.entry(0, 3), closeTo(0, 0.01));
      expect(transform.value.entry(1, 3), closeTo(0, 0.01));
      await zoomFirst.moveTo(center + const Offset(-1040, -1000));
      await zoomSecond.moveTo(center + const Offset(-960, -1000));
      await tester.pump();
      expect(transform.value.entry(0, 3), closeTo(-viewport.width, 0.01));
      expect(transform.value.entry(1, 3), closeTo(-viewport.height, 0.01));
      expect(controller.position.pixels, closeTo(initialPixels, 0.01));
      expect(_readerPageIndex(tester, 12), initialPage);
      expect(services.count('recordRead'), initialReads);
      await zoomFirst.up();
      await zoomSecond.up();
      await tester.pump();

      final limitFirst = await tester.startGesture(
        center + const Offset(-20, 0),
        pointer: 303,
      );
      final limitSecond = await tester.startGesture(
        center + const Offset(20, 0),
        pointer: 304,
      );
      await tester.pump();
      await limitFirst.moveTo(center + const Offset(-40, 0));
      await limitSecond.moveTo(center + const Offset(40, 0));
      await tester.pump();
      expect(transform.value.getMaxScaleOnAxis(), closeTo(4, 0.01));
      await limitFirst.moveTo(center + const Offset(-5, 0));
      await limitSecond.moveTo(center + const Offset(5, 0));
      await tester.pump();
      expect(transform.value.getMaxScaleOnAxis(), closeTo(1, 0.001));
      expect(transform.value.storage, Matrix4.identity().storage);
      expect(controller.position.pixels, closeTo(initialPixels, 0.01));
      expect(services.count('recordRead'), initialReads);
      await limitFirst.up();
      await limitSecond.up();
      await tester.pump(const Duration(milliseconds: 100));
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'Webtoon pinch keeps the scene point under an edge-adjacent centroid',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-pinch-edge-anchor',
        pageCount: 12,
        readMode: ReadMode.webtoon,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();

      final viewerFinder = find.byType(InteractiveViewer);
      final transform = tester
          .widget<InteractiveViewer>(viewerFinder)
          .transformationController!;
      final viewport = tester.getRect(viewerFinder);
      final center = viewport.center;

      final zoomFirst = await tester.startGesture(
        center + const Offset(-20, 0),
        pointer: 305,
      );
      final zoomSecond = await tester.startGesture(
        center + const Offset(20, 0),
        pointer: 306,
      );
      await tester.pump();
      await zoomFirst.moveTo(center + const Offset(-40, 0));
      await zoomSecond.moveTo(center + const Offset(40, 0));
      await tester.pump();
      expect(transform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));
      await zoomFirst.up();
      await zoomSecond.up();
      await tester.pump(const Duration(milliseconds: 100));

      // Pinch near the right edge (a typical cutout/gutter zone) while the
      // previous frame is not yet clamped: the scene point under the centroid
      // must stay fixed as the scale changes.
      final edgeLocal = Offset(viewport.width - 40, viewport.height * 0.5);
      final edgeGlobal = viewport.topLeft + edgeLocal;
      final edgeFirst = await tester.startGesture(
        edgeGlobal + const Offset(-20, 0),
        pointer: 307,
      );
      final edgeSecond = await tester.startGesture(
        edgeGlobal + const Offset(20, 0),
        pointer: 308,
      );
      await tester.pump();
      final sceneBefore = transform.toScene(edgeLocal);
      await edgeFirst.moveTo(edgeGlobal + const Offset(-30, 0));
      await edgeSecond.moveTo(edgeGlobal + const Offset(30, 0));
      await tester.pump();
      expect(transform.value.getMaxScaleOnAxis(), closeTo(3, 0.01));
      final sceneAfter = transform.toScene(edgeLocal);
      expect(sceneAfter.dx, closeTo(sceneBefore.dx, 0.05));
      expect(sceneAfter.dy, closeTo(sceneBefore.dy, 0.05));
      await edgeFirst.up();
      await edgeSecond.up();
      await tester.pump(const Duration(milliseconds: 100));
      expect(services.count('recordRead'), 1);
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'Webtoon multi-touch lock clears from pointer-router terminal events even if the Listener misses them',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-router-fallback',
        pageCount: 12,
        readMode: ReadMode.webtoon,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();

      final listFinder = find.byType(ListView).first;
      final controller = tester.widget<ListView>(listFinder).controller!;
      final center = tester.getCenter(listFinder);
      final first = await tester.startGesture(
        center + const Offset(-20, 0),
        pointer: 341,
      );
      final second = await tester.startGesture(
        center + const Offset(20, 0),
        pointer: 342,
      );
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isA<NeverScrollableScrollPhysics>(),
      );

      // Simulate a Listener path that misses the terminal events: deliver
      // them only through the pointer router (its global route sees them).
      tester.binding.pointerRouter.route(
        const PointerUpEvent(
          pointer: 341,
          kind: PointerDeviceKind.touch,
          position: Offset.zero,
        ),
      );
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isA<NeverScrollableScrollPhysics>(),
        reason: 'One remaining active touch must keep the lock.',
      );
      tester.binding.pointerRouter.route(
        const PointerUpEvent(
          pointer: 342,
          kind: PointerDeviceKind.touch,
          position: Offset.zero,
        ),
      );
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isNot(isA<NeverScrollableScrollPhysics>()),
        reason: 'Route-level terminal events must release the stuck lock.',
      );

      // Stale Listener terminal events from those touch objects are ignored.
      await first.up();
      await second.up();
      await tester.pump(const Duration(milliseconds: 100));

      final resumedPixels = controller.position.pixels;
      await tester.drag(listFinder, const Offset(0, -120));
      await tester.pump(const Duration(milliseconds: 100));
      await tester.pump();
      expect(controller.position.pixels, greaterThan(resumedPixels));
      expect(services.count('recordRead'), 1);
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'Webtoon pan reversal at a clamped edge moves immediately with the fingers',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-edge-reversal',
        pageCount: 12,
        readMode: ReadMode.webtoon,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();

      final viewerFinder = find.byType(InteractiveViewer);
      final transform = tester
          .widget<InteractiveViewer>(viewerFinder)
          .transformationController!;
      final viewport = tester.getRect(viewerFinder);
      final center = viewport.center;

      // Reach 2x around the viewport center.
      final zoomFirst = await tester.startGesture(
        center + const Offset(-20, 0),
        pointer: 351,
      );
      final zoomSecond = await tester.startGesture(
        center + const Offset(20, 0),
        pointer: 352,
      );
      await tester.pump();
      await zoomFirst.moveTo(center + const Offset(-40, 0));
      await zoomSecond.moveTo(center + const Offset(40, 0));
      await tester.pump();
      expect(transform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));
      await zoomFirst.up();
      await zoomSecond.up();
      await tester.pump(const Duration(milliseconds: 100));

      // Pan to the top-left clamp with fingers staying inside the viewport.
      final startY = viewport.bottom - 40;
      final startRight = viewport.right - 120;
      final panFirst = await tester.startGesture(
        Offset(startRight - 60, startY),
        pointer: 353,
      );
      final panSecond = await tester.startGesture(
        Offset(startRight + 40, startY),
        pointer: 354,
      );
      await tester.pump();
      var x1 = startRight - 60;
      var x2 = startRight + 40;
      var y = startY;
      // Move up-left far enough to hit both clamps in small steps.
      final stepX = -(viewport.width * 0.55) / 20;
      final stepY = -(viewport.height * 0.65) / 20;
      for (var step = 0; step < 20; step++) {
        x1 += stepX;
        x2 += stepX;
        y += stepY;
        await panFirst.moveTo(Offset(x1, y));
        await panSecond.moveTo(Offset(x2, y));
        await tester.pump();
      }
      final clampedTx = transform.value.entry(0, 3);
      final clampedTy = transform.value.entry(1, 3);
      expect(clampedTx, lessThanOrEqualTo(0));
      expect(clampedTy, lessThanOrEqualTo(0));

      // Reverse inward with small symmetric steps: each full frame must move
      // the content immediately in the opposite direction (no 0-delta stick).
      for (var step = 0; step < 5; step++) {
        final beforeTx = transform.value.entry(0, 3);
        final beforeTy = transform.value.entry(1, 3);
        x1 -= stepX * 0.25;
        x2 -= stepX * 0.25;
        y -= stepY * 0.25;
        await panFirst.moveTo(Offset(x1, y));
        await panSecond.moveTo(Offset(x2, y));
        await tester.pump();
        expect(transform.value.entry(0, 3), greaterThan(beforeTx));
        expect(transform.value.entry(1, 3), greaterThan(beforeTy));
      }
      expect(transform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));
      await panFirst.up();
      await panSecond.up();
      await tester.pump(const Duration(milliseconds: 100));
      expect(services.count('recordRead'), 1);
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'Webtoon transform settle updates page and schedules the last-page prompt',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng(height: 2);
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-transform-settle-end',
        pageCount: 4,
        readMode: ReadMode.webtoon,
        initialPage: 2,
        skipFrontCover: false,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();

      final listFinder = find.byType(ListView).first;
      final controller = tester.widget<ListView>(listFinder).controller!;
      controller.position.jumpTo(controller.position.maxScrollExtent);
      await tester.pump();
      expect(
        _readerPageIndex(tester, 4),
        2,
        reason:
            'The short-page fixture should begin just before its final item.',
      );
      expect(find.text('再随机一本'), findsNothing);
      final initialReads = services.count('recordRead');

      final viewerFinder = find.byType(InteractiveViewer);
      final rect = tester.getRect(viewerFinder);
      final center = rect.center;
      final first = await tester.startGesture(
        center + const Offset(-20, 0),
        pointer: 311,
      );
      final second = await tester.startGesture(
        center + const Offset(20, 0),
        pointer: 312,
      );
      await tester.pump();
      await first.moveTo(center + const Offset(-40, 0));
      await second.moveTo(center + const Offset(40, 0));
      await tester.pump();
      await first.moveTo(center + const Offset(-40, -180));
      await second.moveTo(center + const Offset(40, -180));
      await tester.pump();
      expect(_readerPageIndex(tester, 4), 2);
      expect(services.count('recordRead'), initialReads);

      await first.up();
      await tester.pump();
      expect(_readerPageIndex(tester, 4), 2);
      await second.up();
      await tester.pump();
      expect(
        _readerPageIndex(tester, 4),
        3,
        reason:
            'The settled transformed viewport should now center the last page.',
      );
      expect(services.count('recordRead'), initialReads);

      await _pumpClocked(tester, services, const Duration(seconds: 3));
      expect(find.text('再随机一本'), findsOneWidget);
      expect(services.count('recordRead'), initialReads);
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'webtoon single-finger scrolling still works after a pinch zoom',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-scroll-after-zoom',
        pageCount: 12,
        readMode: ReadMode.webtoon,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();
      await tester.pump();

      final listFinder = find.byType(ListView).first;
      final controller = tester.widget<ListView>(listFinder).controller!;
      final initialReads = services.count('recordRead');
      final viewerFinder = find.byType(InteractiveViewer);
      final transform = tester
          .widget<InteractiveViewer>(viewerFinder)
          .transformationController!;
      final center = tester.getRect(viewerFinder).center;
      final first = await tester.startGesture(
        center + const Offset(-20, 0),
        pointer: 321,
      );
      final second = await tester.startGesture(
        center + const Offset(20, 0),
        pointer: 322,
      );
      await tester.pump();
      await first.moveTo(center + const Offset(-40, 0));
      await second.moveTo(center + const Offset(40, 0));
      await tester.pump();
      expect(transform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));
      await first.up();
      await second.up();
      await tester.pump(const Duration(milliseconds: 100));

      final pixelsAfterZoom = controller.position.pixels;
      expect(
        tester.widget<ListView>(listFinder).physics,
        isNot(isA<NeverScrollableScrollPhysics>()),
      );
      await tester.drag(listFinder, const Offset(0, -120));
      await tester.pump(const Duration(milliseconds: 100));
      expect(controller.position.pixels, greaterThan(pixelsAfterZoom));
      expect(transform.value.getMaxScaleOnAxis(), closeTo(2, 0.01));
      expect(services.count('recordRead'), initialReads);
      await tester.pump(const Duration(milliseconds: 100));
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'webtoon multi-touch lock releases and settles when focus is lost',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng(height: 2);
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'webtoon-focus-loss-pinch',
        pageCount: 4,
        readMode: ReadMode.webtoon,
        initialPage: 2,
        skipFrontCover: false,
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();
      await tester.pump();

      final listFinder = find.byType(ListView).first;
      final controller = tester.widget<ListView>(listFinder).controller!;
      controller.position.jumpTo(controller.position.maxScrollExtent);
      await tester.pump();
      expect(_readerPageIndex(tester, 4), 2);
      final initialReads = services.count('recordRead');
      final viewerFinder = find.byType(InteractiveViewer);
      final rect = tester.getRect(viewerFinder);
      final center = rect.center;
      final first = await tester.startGesture(
        center + const Offset(-20, 0),
        pointer: 331,
      );
      final second = await tester.startGesture(
        center + const Offset(20, 0),
        pointer: 332,
      );
      await tester.pump();
      await first.moveTo(center + const Offset(-40, 0));
      await second.moveTo(center + const Offset(40, 0));
      await tester.pump();
      await first.moveTo(center + const Offset(-40, -180));
      await second.moveTo(center + const Offset(40, -180));
      await tester.pump();
      expect(_readerPageIndex(tester, 4), 2);
      expect(services.count('recordRead'), initialReads);

      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      await tester.pump();
      expect(
        tester.widget<ListView>(listFinder).physics,
        isNot(isA<NeverScrollableScrollPhysics>()),
      );
      expect(
        _readerPageIndex(tester, 4),
        3,
        reason:
            'Invalidating an active pinch must settle the transformed viewport.',
      );
      expect(services.count('recordRead'), initialReads);

      await first.up();
      await second.up();
      await tester.pump(const Duration(milliseconds: 100));
      expect(_readerPageIndex(tester, 4), 3);
      expect(services.count('recordRead'), initialReads);

      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pump();
      await tester.pump();
      await _pumpClocked(tester, services, const Duration(seconds: 3));
      expect(find.text('再随机一本'), findsOneWidget);
      expect(services.count('recordRead'), initialReads);
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets('webtoon chrome resize preserves an interior scroll anchor', (
    tester,
  ) async {
    tester.view.padding = const FakeViewPadding(
      left: 8,
      top: 24,
      right: 12,
      bottom: 20,
    );
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });

    final source = BookSource(
      id: 'reader-controls-webtoon-source',
      type: 'local',
      name: 'isolated webtoon fixture',
    );
    // A non-off dual mode disables ReaderPage's wide-page FRB resolution
    // path, which is outside this UI-geometry test's fake-service seam.
    final services = _FakeReaderPageServices(
      pngBytes,
      readMode: ReadMode.webtoon,
      dualPageMode: DualPageMode.force,
      pageCount: 12,
    );
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_webtoon_fixture.cbz',
          title: 'isolated webtoon fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 100)),
    );
    for (var frame = 0; frame < 5; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    final list = find.byType(ListView);
    final controller = tester.widget<ListView>(list).controller!;
    final initialWebtoonOffset = controller.offset;
    final initialListRect = tester.getRect(list);
    final ratio = tester.view.devicePixelRatio;
    final logicalWidth = tester.view.physicalSize.width / ratio;
    // The reading canvas stays full-bleed horizontally; side cutout insets
    // belong to the chrome, not to the page list.
    expect(initialListRect.left, closeTo(0, 0.5));
    expect(initialListRect.right, closeTo(logicalWidth, 0.5));
    await tester.tapAt(tester.getCenter(list));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsNothing);
    expect(services.count('recordRead'), 1);
    expect(controller.offset, closeTo(initialWebtoonOffset, 0.5));
    await tester.tapAt(tester.getCenter(list));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);
    expect(services.count('recordRead'), 1);
    expect(controller.offset, closeTo(initialWebtoonOffset, 0.5));

    await tester.fling(list, const Offset(0, -300), 1200);
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pump();
    expect(controller.offset, greaterThan(0));
    expect(controller.offset, lessThan(controller.position.maxScrollExtent));
    final visibleRect = tester.getRect(list);
    final visibleViewport = controller.position.viewportDimension;
    final visibleMaxExtent = controller.position.maxScrollExtent;
    final visibleContentExtent = visibleViewport + visibleMaxExtent;
    final visibleAnchorY = visibleRect.top - controller.offset;

    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.byType(AppBar), findsNothing);
    final hiddenRect = tester.getRect(list);
    expect(hiddenRect.left, closeTo(0, 0.5));
    expect(hiddenRect.right, closeTo(logicalWidth, 0.5));
    expect(hiddenRect.width, closeTo(initialListRect.width, 0.5));
    final hiddenViewport = controller.position.viewportDimension;
    final hiddenMaxExtent = controller.position.maxScrollExtent;
    final hiddenContentExtent = hiddenViewport + hiddenMaxExtent;
    final hiddenAnchorY = hiddenRect.top - controller.offset;
    expect(hiddenAnchorY, closeTo(visibleAnchorY, 1));
    expect(hiddenContentExtent, closeTo(visibleContentExtent, 2));
    expect(
      hiddenMaxExtent,
      closeTo(visibleMaxExtent - (hiddenViewport - visibleViewport), 2),
    );
    expect(services.count('recordRead'), 1);

    final hiddenScrollTarget = (controller.offset + 120).clamp(
      controller.position.minScrollExtent,
      controller.position.maxScrollExtent,
    );
    controller.jumpTo(hiddenScrollTarget.toDouble());
    await tester.pump();
    final movedHiddenRect = tester.getRect(list);
    final movedHiddenAnchorY = movedHiddenRect.top - controller.offset;
    await tester.tapAt(tester.getCenter(list));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);
    final restoredRect = tester.getRect(list);
    expect(restoredRect.left, closeTo(0, 0.5));
    expect(restoredRect.right, closeTo(logicalWidth, 0.5));
    expect(
      restoredRect.top - controller.offset,
      closeTo(movedHiddenAnchorY, 1),
    );
    expect(controller.position.maxScrollExtent, closeTo(visibleMaxExtent, 2));
    expect(services.count('recordRead'), 1);

    controller.jumpTo(controller.position.minScrollExtent);
    await tester.pump();
    await tester.tapAt(tester.getCenter(list));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsNothing);
    expect(
      controller.offset,
      closeTo(controller.position.minScrollExtent, 0.5),
    );
    await tester.tapAt(tester.getCenter(list));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);
    expect(
      controller.offset,
      closeTo(controller.position.minScrollExtent, 0.5),
    );

    controller.jumpTo(controller.position.maxScrollExtent);
    await tester.pump();
    await tester.tapAt(tester.getCenter(list));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsNothing);
    expect(
      controller.offset,
      closeTo(controller.position.maxScrollExtent, 0.5),
    );
    await tester.tapAt(tester.getCenter(list));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);
    expect(
      controller.offset,
      closeTo(controller.position.maxScrollExtent, 0.5),
    );
    expect(services.count('recordRead'), 1);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('background page prefetch does not reset chrome idle', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });

    final source = BookSource(
      id: 'reader-controls-prefetch-source',
      type: 'local',
      name: 'isolated prefetch fixture',
    );
    final services = _FakeReaderPageServices(
      pngBytes,
      readMode: ReadMode.webtoon,
      dualPageMode: DualPageMode.force,
      pageCount: 12,
    )..holdPrefetchPages.add(1);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_prefetch_fixture.cbz',
          title: 'isolated prefetch fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 100)),
    );
    for (var frame = 0; frame < 5; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    expect(services.pendingPrefetches, contains(1));
    expect(find.byType(AppBar), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(milliseconds: 2900));
    services.pendingPrefetches[1]!.complete(Uint8List.fromList(pngBytes));
    await tester.pump();
    expect(find.byType(AppBar), findsOneWidget);

    await _pumpClocked(tester, services, const Duration(milliseconds: 100));
    expect(find.byType(AppBar), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('chrome gestures recover after app focus is lost and restored', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });

    final source = BookSource(
      id: 'reader-controls-focus-source',
      type: 'local',
      name: 'isolated focus fixture',
    );
    final services = _FakeReaderPageServices(pngBytes);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_focus_fixture.cbz',
          title: 'isolated focus fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    expect(find.byType(AppBar), findsOneWidget);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await _pumpClocked(tester, services, const Duration(seconds: 5));
    expect(find.byType(AppBar), findsOneWidget);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    await tester.tapAt(tester.getCenter(find.byType(PageView)));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsNothing);

    final readerFocus = tester
        .widgetList<Focus>(find.byType(Focus))
        .firstWhere((focus) => focus.onFocusChange != null);
    final focusNode = readerFocus.focusNode!;
    focusNode.unfocus();
    await tester.pump();
    focusNode.requestFocus();
    await tester.pump();
    await tester.tapAt(tester.getCenter(find.byType(PageView)));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('modal preserves the absolute end prompt deadline', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });

    final source = BookSource(
      id: 'reader-controls-modal-source',
      type: 'local',
      name: 'isolated modal fixture',
    );
    final services = _FakeReaderPageServices(pngBytes, pageCount: 1);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_modal_fixture.cbz',
          title: 'isolated modal fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    expect(find.byType(AppBar), findsOneWidget);
    await tester.tap(find.textContaining('isolated modal fixture'));
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('跳转到页码'), findsOneWidget);

    await _pumpClocked(tester, services, const Duration(seconds: 4));
    expect(find.text('已经读到最后一页'), findsNothing);
    Navigator.of(tester.element(find.text('取消'))).pop();
    for (var frame = 0; frame < 5; frame++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
    expect(find.text('跳转到页码'), findsNothing);
    expect(find.byType(AppBar), findsOneWidget);
    await _pumpClocked(tester, services, Duration.zero);
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('已经读到最后一页'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('modal preserves and re-evaluates toolbar idle deadline', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });

    final source = BookSource(
      id: 'reader-controls-settings-source',
      type: 'local',
      name: 'isolated settings fixture',
    );
    final services = _FakeReaderPageServices(pngBytes);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_settings_fixture.cbz',
          title: 'isolated settings fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    await tester.tap(find.textContaining('isolated settings fixture'));
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('跳转到页码'), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(seconds: 4));
    Navigator.of(tester.element(find.text('取消'))).pop();
    for (var frame = 0; frame < 5; frame++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
    expect(find.text('跳转到页码'), findsNothing);
    await _pumpClocked(tester, services, Duration.zero);

    expect(find.byType(AppBar), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets(
    'pending random selection pause composes with reader menu and settings',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'nested-modal',
        pageCount: 1,
      );
      final pending = Completer<RandomReadCandidate?>();
      services.pendingRandomRead = pending;

      await _pumpClocked(tester, services, const Duration(seconds: 3));
      await tester.tap(find.text('再随机一本'));
      await tester.pump(const Duration(milliseconds: 400));
      await tester.pump();
      expect(services.count('pickRandomBook'), 1);

      final rightClick = await tester.startGesture(
        tester.getCenter(find.byType(PageView).first),
        pointer: 182,
        kind: PointerDeviceKind.mouse,
        buttons: kSecondaryMouseButton,
      );
      await rightClick.up();
      await tester.pump(const Duration(milliseconds: 300));
      await tester.pump(const Duration(milliseconds: 300));
      final settingsMenuItem = find.text('阅读设置').hitTestable();
      expect(settingsMenuItem, findsOneWidget);
      await tester.tap(settingsMenuItem);
      await tester.pump(const Duration(milliseconds: 500));
      await tester.pump();
      expect(find.text('阅读设置(仅对本会话)'), findsOneWidget);
      expect(find.text('日漫模式点击区反向'), findsNothing);
      expect(find.textContaining('左右点击翻页已移除'), findsOneWidget);

      await _pumpClocked(tester, services, const Duration(seconds: 5));
      expect(find.text('阅读设置(仅对本会话)'), findsOneWidget);
      expect(find.byType(AppBar), findsOneWidget);
      expect(find.text('已经读到最后一页'), findsNothing);

      pending.complete(null);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      expect(find.text('漫画库里暂时没有别的可随机阅读的漫画'), findsOneWidget);
      await _pumpClocked(tester, services, const Duration(seconds: 5));
      expect(find.text('阅读设置(仅对本会话)'), findsOneWidget);
      expect(find.byType(AppBar), findsOneWidget);
      expect(find.text('已经读到最后一页'), findsNothing);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );
  testWidgets(
    'reader menu and settings modals independently pause and resume idle hide',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'menu-settings-modal-depth',
        pageCount: 3,
      );
      await _pumpClocked(tester, services, const Duration(seconds: 1));

      final rightClick = await tester.startGesture(
        tester.getCenter(find.byType(PageView).first),
        pointer: 183,
        kind: PointerDeviceKind.mouse,
        buttons: kSecondaryMouseButton,
      );
      await rightClick.up();
      await tester.pump(const Duration(milliseconds: 300));
      await tester.pump(const Duration(milliseconds: 300));
      final settingsMenuItem = find.text('阅读设置').hitTestable();
      expect(settingsMenuItem, findsOneWidget);
      await _pumpClocked(tester, services, const Duration(seconds: 4));
      expect(settingsMenuItem, findsOneWidget);
      expect(find.byType(AppBar), findsOneWidget);

      await tester.tap(settingsMenuItem);
      await tester.pump(const Duration(milliseconds: 500));
      await tester.pump();
      expect(
        find
            .byWidgetPredicate(
              (widget) =>
                  widget is PopupMenuItem<String> && widget.value == 'settings',
            )
            .hitTestable(),
        findsNothing,
      );
      expect(find.text('阅读设置(仅对本会话)'), findsOneWidget);
      await _pumpClocked(tester, services, const Duration(seconds: 4));
      expect(find.text('阅读设置(仅对本会话)'), findsOneWidget);
      expect(find.byType(AppBar), findsOneWidget);

      Navigator.of(tester.element(find.text('阅读设置(仅对本会话)'))).pop();
      for (var frame = 0; frame < 5; frame++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
      expect(find.text('阅读设置(仅对本会话)'), findsNothing);
      await _pumpClocked(tester, services, Duration.zero);
      expect(find.byType(AppBar), findsNothing);

      await tester.tapAt(tester.getCenter(find.byType(PageView).first));
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsOneWidget);
      await _pumpClocked(tester, services, const Duration(seconds: 3));
      expect(find.byType(AppBar), findsNothing);
      expect(services.count('pickRandomBook'), 0);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );
  testWidgets(
    'full-bleed canvas keeps controls inside safe area with side insets',
    (tester) async {
      tester.view.padding = const FakeViewPadding(
        left: 8,
        top: 24,
        right: 12,
        bottom: 20,
      );
      final legacyRect = await _pumpLegacyReaderBodyRect(tester);
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });

      final source = BookSource(
        id: 'reader-controls-geometry-source',
        type: 'local',
        name: 'isolated geometry fixture',
      );
      final services = _FakeReaderPageServices(pngBytes);
      final paintKey = GlobalKey();
      await tester.pumpWidget(
        MaterialApp(
          theme: ThemeData(scaffoldBackgroundColor: Colors.green),
          builder: (context, child) =>
              RepaintBoundary(key: paintKey, child: child!),
          home: ReaderPage(
            path: 'reader_controls_geometry_fixture.cbz',
            title: 'isolated geometry fixture',
            source: source,
            skipAiCache: true,
            services: services,
          ),
        ),
      );
      for (var frame = 0; frame < 10; frame++) {
        await tester.pump(const Duration(milliseconds: 20));
      }
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      await tester.pump();

      final surface = find.byType(PageView).first;
      final visibleRect = tester.getRect(surface);
      final ratio = tester.view.devicePixelRatio;
      final logicalWidth = tester.view.physicalSize.width / ratio;
      final logicalHeight = tester.view.physicalSize.height / ratio;
      final safeRect = Rect.fromLTRB(
        tester.view.padding.left / ratio,
        tester.view.padding.top / ratio,
        logicalWidth - tester.view.padding.right / ratio,
        logicalHeight - tester.view.padding.bottom / ratio,
      );

      // Mainstream reader behavior: the reading canvas is full-bleed
      // horizontally and keeps the legacy Scaffold body rectangle; only the
      // chrome controls stay inside the cutout/safe area.
      expect(visibleRect.left, closeTo(legacyRect.left, 0.5));
      expect(visibleRect.top, closeTo(legacyRect.top, 0.5));
      expect(visibleRect.right, closeTo(legacyRect.right, 0.5));
      expect(visibleRect.bottom, closeTo(legacyRect.bottom, 0.5));

      final settingsButton = tester.getRect(find.byTooltip('阅读设置'));
      expect(settingsButton.left, greaterThanOrEqualTo(safeRect.left - 0.5));
      expect(settingsButton.right, lessThanOrEqualTo(safeRect.right + 0.5));
      final nextButton = tester.getRect(find.byIcon(Icons.chevron_right));
      expect(nextButton.left, greaterThanOrEqualTo(safeRect.left - 0.5));
      expect(nextButton.right, lessThanOrEqualTo(safeRect.right + 0.5));

      // The side inset band is painted by the reading canvas, not by the
      // outer Scaffold background; the page image stays at the center.
      final leftSidePixel = await tester.runAsync(
        () => _sampleRenderedPixel(
          paintKey,
          Offset(1, visibleRect.center.dy),
          ratio,
        ),
      );
      final leftInsidePixel = await tester.runAsync(
        () => _sampleRenderedPixel(
          paintKey,
          Offset(safeRect.left + 4, visibleRect.center.dy),
          ratio,
        ),
      );
      final rightSidePixel = await tester.runAsync(
        () => _sampleRenderedPixel(
          paintKey,
          Offset(logicalWidth - 2, visibleRect.center.dy),
          ratio,
        ),
      );
      final rightInsidePixel = await tester.runAsync(
        () => _sampleRenderedPixel(
          paintKey,
          Offset(safeRect.right - 4, visibleRect.center.dy),
          ratio,
        ),
      );
      final visibleContentPixel = await tester.runAsync(
        () => _sampleRenderedPixel(paintKey, visibleRect.center, ratio),
      );
      expect(leftSidePixel!.toARGB32(), isNot(Colors.green.toARGB32()));
      expect(rightSidePixel!.toARGB32(), isNot(Colors.green.toARGB32()));
      expect(leftSidePixel.toARGB32(), leftInsidePixel!.toARGB32());
      expect(rightSidePixel.toARGB32(), rightInsidePixel!.toARGB32());
      expect(visibleContentPixel, const Color(0xFF42A5F5));

      // Taps in the old side-inset band now hit the full-bleed canvas.
      await tester.tapAt(Offset(safeRect.left / 2, visibleRect.center.dy));
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsNothing);
      await tester.tapAt(
        Offset(
          safeRect.right + (logicalWidth - safeRect.right) / 2,
          visibleRect.center.dy,
        ),
      );
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsOneWidget);
      await tester.tapAt(Offset(logicalWidth - 2, visibleRect.center.dy));
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsNothing);
      expect(services.count('recordRead'), 1);

      final hiddenRect = tester.getRect(surface);
      expect(hiddenRect.left, closeTo(legacyRect.left, 0.5));
      expect(hiddenRect.right, closeTo(legacyRect.right, 0.5));
      expect(hiddenRect.top, closeTo(safeRect.top, 0.5));
      expect(hiddenRect.bottom, closeTo(safeRect.bottom, 0.5));
      expect(hiddenRect.width, closeTo(visibleRect.width, 0.5));
      final hiddenLeftSidePixel = await tester.runAsync(
        () => _sampleRenderedPixel(
          paintKey,
          Offset(1, hiddenRect.center.dy),
          ratio,
        ),
      );
      final hiddenRightSidePixel = await tester.runAsync(
        () => _sampleRenderedPixel(
          paintKey,
          Offset(logicalWidth - 2, hiddenRect.center.dy),
          ratio,
        ),
      );
      final hiddenContentPixel = await tester.runAsync(
        () => _sampleRenderedPixel(paintKey, hiddenRect.center, ratio),
      );
      expect(hiddenLeftSidePixel!.toARGB32(), isNot(Colors.green.toARGB32()));
      expect(hiddenRightSidePixel!.toARGB32(), isNot(Colors.green.toARGB32()));
      expect(hiddenContentPixel, const Color(0xFF42A5F5));

      // Outside the vertical safe area (not part of the canvas) taps do not
      // toggle chrome.
      await tester.tapAt(Offset(safeRect.center.dx, safeRect.top / 2));
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsNothing);
      await tester.tapAt(
        Offset(
          safeRect.center.dx,
          safeRect.bottom + (logicalHeight - safeRect.bottom) / 2,
        ),
      );
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsNothing);

      await tester.tapAt(
        Offset(
          safeRect.right + (logicalWidth - safeRect.right) / 2,
          hiddenRect.center.dy,
        ),
      );
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsOneWidget);
      await tester.tapAt(Offset(safeRect.left / 2, visibleRect.center.dy));
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsNothing);
      await tester.tapAt(Offset(safeRect.left + 4, hiddenRect.center.dy));
      await tester.pump(const Duration(milliseconds: 350));
      expect(find.byType(AppBar), findsOneWidget);

      await _pumpClocked(tester, services, const Duration(seconds: 3));
      final autoHiddenRect = tester.getRect(surface);
      expect(find.byType(AppBar), findsNothing);
      expect(autoHiddenRect.left, closeTo(legacyRect.left, 0.5));
      expect(autoHiddenRect.right, closeTo(legacyRect.right, 0.5));
      expect(autoHiddenRect.top, closeTo(safeRect.top, 0.5));
      expect(autoHiddenRect.bottom, closeTo(safeRect.bottom, 0.5));
      expect(
        autoHiddenRect.height - visibleRect.height,
        closeTo(
          (visibleRect.top - safeRect.top) +
              (safeRect.bottom - visibleRect.bottom),
          1,
        ),
      );
      expect(services.count('recordRead'), 1);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets('active drag and partial multi-touch release pause auto-hide', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final source = BookSource(
      id: 'reader-controls-pointer-source',
      type: 'local',
      name: 'isolated pointer fixture',
    );
    final services = _FakeReaderPageServices(pngBytes);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_pointer_fixture.cbz',
          title: 'isolated pointer fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    final surface = find.byType(PageView).first;
    final drag = await tester.startGesture(
      tester.getCenter(surface),
      pointer: 101,
    );
    await drag.moveBy(const Offset(-48, 0));
    await _pumpClocked(tester, services, const Duration(seconds: 5));
    expect(find.byType(AppBar), findsOneWidget);
    await drag.up();
    await tester.pump(const Duration(milliseconds: 500));
    await tester.pump();
    await _pumpClocked(tester, services, const Duration(milliseconds: 2900));
    expect(find.byType(AppBar), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(milliseconds: 100));
    expect(find.byType(AppBar), findsNothing);

    await tester.tapAt(tester.getCenter(find.byType(PageView).first));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);
    final wakeDeadline = services.clock.scheduledDeadlines.last;
    final rect = tester.getRect(find.byType(PageView).first);
    final first = await tester.startGesture(
      Offset(rect.left + rect.width * 0.3, rect.center.dy),
      pointer: 102,
    );
    final second = await tester.startGesture(
      Offset(rect.left + rect.width * 0.7, rect.center.dy),
      pointer: 103,
    );
    await first.moveBy(const Offset(24, 0));
    await second.moveBy(const Offset(-24, 0));
    expect(
      services.clock.cancelledDeadlines,
      contains(wakeDeadline),
      reason: 'Pointer down must cancel the pending idle timer.',
    );
    final deadlinesBeforeRelease = services.clock.scheduledDeadlines.length;
    await _pumpClocked(tester, services, const Duration(seconds: 2));
    expect(find.byType(AppBar), findsOneWidget);
    await first.up();
    await tester.pump();
    expect(services.clock.scheduledDeadlines.length, deadlinesBeforeRelease);
    await _pumpClocked(tester, services, const Duration(seconds: 2));
    expect(find.byType(AppBar), findsOneWidget);
    await second.up();
    await tester.pump();
    expect(
      services.clock.scheduledDeadlines.length,
      greaterThan(deadlinesBeforeRelease),
      reason: 'The last pointer-up must resume the idle timer.',
    );
    expect(
      services.clock.scheduledDeadlines.last,
      services.clock.now + const Duration(seconds: 3),
      reason: 'The last active pointer must start one fresh idle interval.',
    );
    await _pumpClocked(tester, services, const Duration(milliseconds: 2900));
    expect(find.byType(AppBar), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(milliseconds: 100));
    expect(find.byType(AppBar), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('late pointer-up after focus loss cannot toggle chrome', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final source = BookSource(
      id: 'reader-controls-stale-pointer-source',
      type: 'local',
      name: 'isolated stale pointer fixture',
    );
    final services = _FakeReaderPageServices(pngBytes);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_stale_pointer_fixture.cbz',
          title: 'isolated stale pointer fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    final historyCount = services.count('recordRead');
    final held = await tester.startGesture(
      tester.getCenter(find.byType(PageView).first),
      pointer: 111,
    );
    await held.moveBy(const Offset(36, 0));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pump();
    await _pumpClocked(tester, services, const Duration(seconds: 5));
    expect(find.byType(AppBar), findsOneWidget);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    await tester.pump();
    await held.up();
    await tester.pump();
    expect(find.byType(AppBar), findsOneWidget);
    expect(services.count('recordRead'), historyCount);
    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.byType(AppBar), findsNothing);

    await tester.tapAt(tester.getCenter(find.byType(PageView).first));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets(
    'a held pointer on the last page can leave without a stale prompt',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'held-terminal-leave',
        pageCount: 2,
      );

      await tester.tap(find.byIcon(Icons.chevron_left));
      await tester.pump(const Duration(milliseconds: 350));
      await tester.pump();
      expect(services.count('recordRead'), greaterThan(1));
      expect(
        find.descendant(
          of: find.byType(AppBar),
          matching: find.textContaining('2 / 2'),
        ),
        findsOneWidget,
      );
      final held = await tester.startGesture(
        tester.getCenter(find.byType(PageView).first),
        pointer: 141,
      );
      await tester.tap(find.byIcon(Icons.chevron_right));
      await tester.pump(const Duration(milliseconds: 350));
      await tester.pump();
      expect(
        find.descendant(
          of: find.byType(AppBar),
          matching: find.textContaining('1 / 2'),
        ),
        findsOneWidget,
      );
      expect(services.count('recordRead'), greaterThan(2));

      await _pumpClocked(tester, services, const Duration(seconds: 5));
      expect(find.text('已经读到最后一页'), findsNothing);
      await held.up();
      await tester.pump();
      await _pumpClocked(tester, services, const Duration(seconds: 5));
      expect(find.text('已经读到最后一页'), findsNothing);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets(
    'stale pointer terminal cannot release a concurrent new pointer',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'stale-and-new-pointers',
      );

      final oldPointer = await tester.startGesture(
        tester.getCenter(find.byType(PageView).first),
        pointer: 151,
      );
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      await tester.pump();
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pump();
      await tester.pump();
      final readerFocus = tester
          .widgetList<Focus>(find.byType(Focus))
          .firstWhere((focus) => focus.onFocusChange != null);
      final focusNode = readerFocus.focusNode!;
      focusNode.unfocus();
      await tester.pump();
      focusNode.requestFocus();
      await tester.pump();
      expect(focusNode.hasFocus, isTrue);
      final newPointer = await tester.startGesture(
        tester.getCenter(find.byType(PageView).first),
        pointer: 152,
      );

      await _pumpClocked(tester, services, const Duration(seconds: 4));
      expect(find.byType(AppBar), findsOneWidget);
      await oldPointer.up();
      await tester.pump();
      // If the stale terminal is incorrectly allowed to release the active
      // pointer, idle would hide the toolbar during this interval.
      await _pumpClocked(tester, services, const Duration(seconds: 4));
      expect(find.byType(AppBar), findsOneWidget);

      await newPointer.up();
      await tester.pump();

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets('page navigation resets idle and dispose cancels its timer', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'page-timer-dispose',
    );
    final originalDeadline = services.clock.scheduledDeadlines.last;
    await _pumpClocked(tester, services, const Duration(seconds: 1));
    await tester.tap(find.byIcon(Icons.chevron_left));
    await tester.pump(const Duration(milliseconds: 350));
    await tester.pump();
    expect(services.clock.cancelledDeadlines, contains(originalDeadline));
    final refreshedDeadline = services.clock.scheduledDeadlines.last;
    expect(refreshedDeadline, services.clock.now + const Duration(seconds: 3));

    await _pumpClocked(tester, services, const Duration(seconds: 2));
    expect(find.byType(AppBar), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(seconds: 1));
    expect(find.byType(AppBar), findsNothing);

    await tester.tapAt(tester.getCenter(find.byType(PageView).first));
    await tester.pump();
    final disposeDeadline = services.clock.scheduledDeadlines.last;
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
    expect(services.clock.cancelledDeadlines, contains(disposeDeadline));
    services.clock.advance(const Duration(seconds: 5));
    await tester.pump(const Duration(seconds: 5));
    expect(find.byType(AppBar), findsNothing);
  });
  testWidgets('equal end-prompt and chrome deadlines show the prompt first', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final source = BookSource(
      id: 'reader-controls-equal-deadline-source',
      type: 'local',
      name: 'isolated equal deadline fixture',
    );
    final services = _FakeReaderPageServices(pngBytes, pageCount: 1);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_equal_deadline_fixture.cbz',
          title: 'isolated equal deadline fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.text('已经读到最后一页'), findsOneWidget);
    expect(find.byType(AppBar), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('earlier end deadline wins over a later chrome idle deadline', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'early-end-deadline',
      pageCount: 1,
    );

    await _pumpClocked(tester, services, const Duration(seconds: 1));
    final surface = find.byType(PageView).first;
    await tester.tapAt(tester.getCenter(surface));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsNothing);
    await tester.tapAt(tester.getCenter(surface));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);

    // The original end deadline is t=3s; the refreshed toolbar deadline is
    // t=4s. The end prompt must win before the later idle hide.
    await _pumpClocked(tester, services, const Duration(seconds: 2));
    expect(find.text('已经读到最后一页'), findsOneWidget);
    expect(find.byType(AppBar), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('end-first equal deadline honors prompt priority after reveal', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'end-first-equal-deadline',
      pageCount: 2,
    );
    final surface = find.byType(PageView).first;
    await tester.tapAt(tester.getCenter(surface));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsNothing);

    await tester.fling(surface, const Offset(-300, 0), 1200);
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pump();
    expect(services.count('recordRead'), greaterThan(1));
    expect(find.byType(AppBar), findsNothing);

    // The last-page timer is established while chrome is hidden. Revealing
    // chrome then registers an equal idle deadline second.
    await tester.tapAt(tester.getCenter(surface));
    await tester.pump(const Duration(milliseconds: 350));
    expect(find.byType(AppBar), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.text('已经读到最后一页'), findsOneWidget);
    expect(find.byType(AppBar), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });
  testWidgets('delayed end readiness lets chrome hide before the prompt', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final source = BookSource(
      id: 'reader-controls-late-deadline-source',
      type: 'local',
      name: 'isolated late deadline fixture',
    );
    final services = _FakeReaderPageServices(pngBytes, pageCount: 2)
      ..holdPageLoads.add(1)
      ..holdPrefetchPages.add(1);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_late_deadline_fixture.cbz',
          title: 'isolated late deadline fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }
    expect(find.byType(AppBar), findsOneWidget);

    await _pumpClocked(tester, services, const Duration(seconds: 1));
    await tester.tap(find.byIcon(Icons.chevron_left));
    await tester.pump(const Duration(milliseconds: 350));
    await tester.pump();
    expect(services.count('recordRead'), greaterThanOrEqualTo(2));
    expect(services.pendingPageLoads, contains(1));

    await _pumpClocked(tester, services, const Duration(seconds: 1));
    services.pendingPageLoads[1]!.complete(Uint8List.fromList(pngBytes));
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    await _pumpClocked(tester, services, const Duration(seconds: 2));
    expect(find.byType(AppBar), findsNothing);
    expect(find.text('已经读到最后一页'), findsNothing);
    await _pumpClocked(tester, services, const Duration(seconds: 1));
    expect(find.byType(AppBar), findsOneWidget);
    expect(find.text('已经读到最后一页'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('right-click menu pauses an overdue end prompt', (tester) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final source = BookSource(
      id: 'reader-controls-menu-source',
      type: 'local',
      name: 'isolated menu fixture',
    );
    final services = _FakeReaderPageServices(pngBytes, pageCount: 1);
    await tester.pumpWidget(
      MaterialApp(
        home: ReaderPage(
          path: 'reader_controls_menu_fixture.cbz',
          title: 'isolated menu fixture',
          source: source,
          skipAiCache: true,
          services: services,
        ),
      ),
    );
    for (var frame = 0; frame < 10; frame++) {
      await tester.pump(const Duration(milliseconds: 20));
    }

    final rightClick = await tester.startGesture(
      tester.getCenter(find.byType(PageView).first),
      pointer: 121,
      kind: PointerDeviceKind.mouse,
      buttons: kSecondaryMouseButton,
    );
    await rightClick.up();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('界面旋转'), findsOneWidget);

    await _pumpClocked(tester, services, const Duration(seconds: 4));
    expect(find.text('已经读到最后一页'), findsNothing);
    Navigator.of(tester.element(find.text('界面旋转'))).pop();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 350));
    await _pumpClocked(tester, services, Duration.zero);
    expect(find.text('界面旋转'), findsNothing);
    expect(find.text('已经读到最后一页'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('pending random selection ignores surface drag idle reset', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'random-drag-pending',
      pageCount: 1,
    );
    final pending = Completer<RandomReadCandidate?>();
    services.pendingRandomRead = pending;

    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.text('已经读到最后一页'), findsOneWidget);
    await tester.tap(find.text('再随机一本'));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
    expect(services.count('pickRandomBook'), 1);

    final drag = await tester.startGesture(
      tester.getCenter(find.byType(PageView).first),
      pointer: 181,
    );
    await drag.moveBy(const Offset(0, 32));
    await drag.up();
    await tester.pump();
    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(
      find.byType(AppBar),
      findsOneWidget,
      reason:
          'A surface drag must not re-arm idle while random selection waits.',
    );
    expect(find.text('已经读到最后一页'), findsNothing);

    pending.complete(null);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
    expect(find.text('漫画库里暂时没有别的可随机阅读的漫画'), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.byType(AppBar), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('pending random selection ignores focus-regain idle reset', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'random-focus-pending',
      pageCount: 1,
    );
    final pending = Completer<RandomReadCandidate?>();
    services.pendingRandomRead = pending;

    await _pumpClocked(tester, services, const Duration(seconds: 3));
    await tester.tap(find.text('再随机一本'));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
    expect(services.count('pickRandomBook'), 1);

    final readerFocus = tester
        .widgetList<Focus>(find.byType(Focus))
        .firstWhere((focus) => focus.onFocusChange != null);
    final focusNode = readerFocus.focusNode!;
    focusNode.unfocus();
    await tester.pump();
    focusNode.requestFocus();
    await tester.pump();
    await tester.pump();
    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(
      find.byType(AppBar),
      findsOneWidget,
      reason: 'Focus regain must not re-arm idle while random selection waits.',
    );
    expect(find.text('已经读到最后一页'), findsNothing);

    pending.complete(null);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('漫画库里暂时没有别的可随机阅读的漫画'), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.byType(AppBar), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('random success keeps idle paused through candidate handoff', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'random-success-pending',
      pageCount: 1,
      withParentRoute: true,
    );
    final candidate = RandomReadCandidate(
      bookKey: 'isolated-random-candidate',
      source: BookSource(
        id: 'reader-controls-candidate-source',
        type: 'local',
        name: 'isolated random candidate',
      ),
      path: 'not-a-real-library-book.cbz',
      title: 'isolated random candidate',
    );
    final pending = Completer<RandomReadCandidate?>();
    services.pendingRandomRead = pending;

    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.text('已经读到最后一页'), findsOneWidget);
    await tester.tap(find.text('再随机一本'));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
    expect(services.count('pickRandomBook'), 1);
    expect(find.byType(ReaderPage), findsOneWidget);

    await _pumpClocked(tester, services, const Duration(seconds: 5));
    expect(find.byType(AppBar), findsOneWidget);
    expect(find.text('已经读到最后一页'), findsNothing);

    pending.complete(candidate);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 1000));
    await tester.pump();
    expect(services.count('openRandomCandidate'), 1);
    expect(services.openedRandomCandidates, <RandomReadCandidate>[candidate]);
    expect(find.byType(ReaderPage), findsNothing);
    expect(find.text('reader parent'), findsOneWidget);
    expect(services.count('closeBook'), 1);
    expect(services.count('leaseRelease'), 1);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets(
    'no random candidate resumes idle only after selection completes',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });
      final services = await _mountReaderFixture(
        tester,
        pngBytes: pngBytes,
        fixture: 'random-no-candidate-pending',
        pageCount: 1,
      );
      final pending = Completer<RandomReadCandidate?>();
      services.pendingRandomRead = pending;

      await _pumpClocked(tester, services, const Duration(seconds: 3));
      await tester.tap(find.text('再随机一本'));
      await tester.pump(const Duration(milliseconds: 400));
      await tester.pump();
      expect(services.count('pickRandomBook'), 1);
      await _pumpClocked(tester, services, const Duration(seconds: 5));
      expect(find.byType(AppBar), findsOneWidget);
      expect(find.text('已经读到最后一页'), findsNothing);

      pending.complete(null);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      await tester.pump();
      expect(find.text('漫画库里暂时没有别的可随机阅读的漫画'), findsOneWidget);
      expect(find.byType(AppBar), findsOneWidget);
      await _pumpClocked(tester, services, const Duration(milliseconds: 2900));
      expect(find.byType(AppBar), findsOneWidget);
      await _pumpClocked(tester, services, const Duration(milliseconds: 100));
      expect(find.byType(AppBar), findsNothing);
      expect(find.text('已经读到最后一页'), findsNothing);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    },
  );

  testWidgets('random selection exception resumes idle after it completes', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'random-error-pending',
      pageCount: 1,
    );
    final pending = Completer<RandomReadCandidate?>();
    services.pendingRandomRead = pending;

    await _pumpClocked(tester, services, const Duration(seconds: 3));
    await tester.tap(find.text('再随机一本'));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
    await _pumpClocked(tester, services, const Duration(seconds: 5));
    expect(find.byType(AppBar), findsOneWidget);
    expect(find.text('已经读到最后一页'), findsNothing);

    pending.completeError(StateError('isolated selector failure'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
    expect(find.text('随机挑选失败，请稍后重试'), findsOneWidget);
    expect(find.byType(AppBar), findsOneWidget);
    await _pumpClocked(tester, services, const Duration(seconds: 3));
    expect(find.byType(AppBar), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });

  testWidgets('disposed reader ignores a late random candidate', (
    tester,
  ) async {
    late Uint8List pngBytes;
    await tester.runAsync(() async {
      pngBytes = await _fakePng();
    });
    final services = await _mountReaderFixture(
      tester,
      pngBytes: pngBytes,
      fixture: 'random-route-dispose',
      pageCount: 1,
      withParentRoute: true,
    );
    final candidate = RandomReadCandidate(
      bookKey: 'disposed-reader-candidate',
      source: BookSource(
        id: 'reader-controls-disposed-candidate-source',
        type: 'local',
        name: 'isolated disposed candidate',
      ),
      path: 'not-a-real-disposed-candidate.cbz',
      title: 'isolated disposed candidate',
    );
    final pending = Completer<RandomReadCandidate?>();
    services.pendingRandomRead = pending;

    await _pumpClocked(tester, services, const Duration(seconds: 3));
    await tester.tap(find.text('再随机一本'));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
    expect(services.count('pickRandomBook'), 1);
    Navigator.of(tester.element(find.byType(ReaderPage))).pop();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 1000));
    await tester.pump();
    expect(find.byType(ReaderPage), findsNothing);
    expect(find.text('reader parent'), findsOneWidget);

    pending.complete(candidate);
    await tester.pump();
    await tester.pump();
    expect(services.count('openRandomCandidate'), 0);
    expect(services.openedRandomCandidates, isEmpty);
    expect(services.count('closeBook'), 1);
    expect(services.count('leaseRelease'), 1);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });
  testWidgets(
    'actual ReaderPage opens with isolated PNG bytes and no production effects',
    (tester) async {
      late Uint8List pngBytes;
      await tester.runAsync(() async {
        pngBytes = await _fakePng();
      });

      final source = BookSource(
        id: 'reader-controls-test-source',
        type: 'local',
        name: 'isolated fixture',
      );
      final services = _FakeReaderPageServices(pngBytes)
        ..reportImageFolder = true;
      expect(
        () => services.updateSource('unused-recovery'),
        throwsA(isA<UnimplementedError>()),
      );
      expect(
        () => services.quarkSessionFor(source),
        throwsA(isA<UnimplementedError>()),
      );
      expect(
        () => services.rescanQuarkFull(source, BigInt.zero),
        throwsA(isA<UnimplementedError>()),
      );
      expect(
        () => services.loadCatalogTree(),
        throwsA(isA<UnimplementedError>()),
      );

      await tester.pumpWidget(
        MaterialApp(
          home: ReaderPage(
            path: 'reader_controls_isolated_fixture.cbz',
            title: 'isolated fixture',
            source: source,
            skipAiCache: true,
            services: services,
          ),
        ),
      );
      for (var frame = 0; frame < 10; frame++) {
        await tester.pump(const Duration(milliseconds: 20));
      }

      expect(find.byType(ReaderPage), findsOneWidget);
      expect(services.count('settings'), greaterThanOrEqualTo(2));
      expect(services.count('readBookMeta'), 1);
      expect(services.count('acquireBookUseLease'), 2);
      expect(services.count('openSession'), 1);
      expect(services.count('readerPageSplitOverride'), 1);
      expect(services.count('bookPage'), 1);
      expect(services.count('bookPagePrefetch'), 0);
      expect(services.count('pickRandomBook'), 0);
      expect(services.count('logReaderTiming'), greaterThanOrEqualTo(1));
      expect(services.count('recordRead'), 1);
      expect(services.recordedPages, <int?>[null]);
      expect(services.count('aiListenerAdd'), 1);
      expect(services.count('setReadingBook'), 1);
      expect(services.count('orientationEnter'), 1);
      expect(services.count('unexpectedAiCacheLookup'), 0);
      expect(services.count('unexpectedBookPageDimensions'), 0);
      expect(services.count('unexpectedRawPackageCleanup'), 0);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();

      expect(services.count('closeBook'), 1);
      expect(services.count('leaseRelease'), 2);
      expect(services.leaseReleaseCandidates, <bool>[false, false]);
      expect(services.count('aiListenerRemove'), 1);
      expect(services.count('clearReadingBook'), 1);
      expect(services.count('orientationLeave'), 1);
      expect(services.count('unexpectedRawPackageCleanup'), 0);

      late String readerSource;
      late String adapterSource;
      await tester.runAsync(() async {
        readerSource = await File('lib/ui/reader_page.dart').readAsString();
        adapterSource = await File(
          'lib/ui/reader_page_services.dart',
        ).readAsString();
      });
      for (final forbidden in <String>[
        'LibraryStore.instance',
        'LibraryCatalogStore.instance',
        'RemoteBookUseRegistry.instance',
        'ForegroundWorkCoordinator.instance',
        'BookOpenCoordinator.instance',
        'AiUpscaleManager.instance',
        'RustLib.instance',
        'rust_book.bookPage(',
        'rust_source.logReaderTiming(',
        'rust_cache.deleteRawPackage(',
      ]) {
        expect(
          readerSource,
          isNot(contains(forbidden)),
          reason:
              'ReaderPage must reach effects only through its service seam.',
        );
      }

      expect(adapterSource, contains('LibraryStore.instance'));
      expect(adapterSource, contains('RemoteBookUseRegistry.instance'));
      expect(adapterSource, contains('rust_book.bookPage('));
      expect(adapterSource, contains('rust_cache.deleteRawPackage('));
    },
  );
}
