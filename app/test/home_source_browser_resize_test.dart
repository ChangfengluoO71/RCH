import 'dart:io';
import 'dart:ui' as ui;

import 'package:app/src/rust/api/book.dart' show DirEntry;
import 'package:app/src/rust/api/library.dart' as catalog_api;
import 'package:app/src/rust/frb_generated.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/store/library_store.dart';
import 'package:app/ui/home_page.dart';
import 'package:app/ui/common.dart';
import 'package:app/ui/source_browser.dart';
import 'package:app/ui/source_tree.dart';
import 'package:flutter/foundation.dart' show debugDefaultTargetPlatformOverride;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show PlatformInt64Util;
import 'package:flutter_test/flutter_test.dart';

class _SyntheticDirectoryProvider implements RustLibApi {
  _SyntheticDirectoryProvider(this.root);

  final String root;
  final seen = <(String, String)>[];
  final folderClassifications = <String>[];
  final classificationListings = <String>[];
  final unexpected = <Symbol>[];
  final unexpectedPaths = <String>[];

  String get levelOne => '$root${Platform.pathSeparator}one';
  String get levelTwo => '$levelOne${Platform.pathSeparator}two';

  static catalog_api.LibEntryDto _directory(String id, String path) =>
      catalog_api.LibEntryDto(id: id, name: id, path: path, entryType: 'dir');

  @override
  Future<List<catalog_api.LibEntryDto>> crateApiLibraryDbSourceDirEntries({
    required String sourceId,
    required String dirPath,
  }) async {
    seen.add((sourceId, dirPath));
    return switch (dirPath) {
      final path when path == root => [_directory('one', levelOne)],
      final path when path == levelOne => [_directory('two', levelTwo)],
      final path when path == levelTwo => [],
      _ => throw StateError('Unexpected directory: $dirPath'),
    };
  }

  @override
  Future<bool> crateApiBookIsComicFolder({required String dirPath}) async {
    if (dirPath != levelOne && dirPath != levelTwo) {
      unexpectedPaths.add(dirPath);
      throw StateError('Unexpected folder classification: $dirPath');
    }
    folderClassifications.add(dirPath);
    return false;
  }

  @override
  Future<List<DirEntry>> crateApiBookListLocalDir({required String path}) async {
    // Plain folder classification only; navigation uses the synthetic index.
    if (path != levelOne && path != levelTwo) {
      unexpectedPaths.add(path);
      throw StateError('Unexpected classification listing: $path');
    }
    classificationListings.add(path);
    return [];
  }

  @override
  dynamic noSuchMethod(Invocation invocation) {
    unexpected.add(invocation.memberName);
    return super.noSuchMethod(invocation);
  }
}

void _testAndroidWidgets(
  String name,
  Future<void> Function(WidgetTester tester) body,
) {
  testWidgets(name, (tester) async {
    final previousPlatform = debugDefaultTargetPlatformOverride;
    debugDefaultTargetPlatformOverride = TargetPlatform.android;
    try {
      await body(tester);
    } finally {
      debugDefaultTargetPlatformOverride = previousPlatform;
    }
  });
}

void main() {
  _testAndroidWidgets('real tablet source route retains directory and parent stack on resize', (
    tester,
  ) async {
    const sourceId = 'synthetic-tablet-directory-route';
    const sourceName = 'Synthetic tablet directory route';
    final scratch = Directory.systemTemp.createTempSync('rch-source-route-qa-');
    addTearDown(() => scratch.deleteSync());
    // This child never exists. No local library is read: the real Browser
    // takes its normal offline path and lists through the exact FRB test API.
    final provider = _SyntheticDirectoryProvider(
      '${scratch.path}${Platform.pathSeparator}missing-index-root',
    );
    RustLib.initMock(api: provider);
    addTearDown(() {
      RustLib.dispose();
      // Test-only FRB reset: dispose does not clear the entrypoint.
      // ignore: invalid_use_of_internal_member
      RustLib.instance.resetState();
    });

    final catalog = LibraryCatalogStore.instance;
    final originalDevices = catalog.devices;
    final originalLoaded = catalog.loaded;
    final settings = LibraryStore.instance.settings;
    final originalTabletLayout = settings.tabletLayout;
    addTearDown(() {
      catalog.devices = originalDevices;
      catalog.loaded = originalLoaded;
      settings.tabletLayout = originalTabletLayout;
      tester.view.reset();
      tester.view.display.reset();
    });
    expect(LibraryStore.instance.sourceById(sourceId), isNull);
    settings.tabletLayout = 'auto';
    tester.view.devicePixelRatio = 1;
    tester.view.display.size = const Size(1280, 900);
    tester.view.physicalSize = const Size(1200, 800);
    catalog
      ..loaded = true
      ..devices = [
        catalog_api.SourceTreeNodeDto(
          deviceId: 'synthetic-tablet-device',
          deviceName: 'Synthetic tablet',
          sources: [
            catalog_api.SourceAvailabilityDto(
              sourceId: sourceId,
              fingerprint: 'synthetic-tablet-directory-fingerprint',
              name: sourceName,
              type: 'local',
              path: provider.root,
              hasLocalSource: true,
              hasLocalResource: false,
              hasCredentials: false,
              deviceId: 'synthetic-tablet-device',
              deviceName: 'Synthetic tablet',
              isRemote: false,
              comicCount: PlatformInt64Util.from(0),
              offlineIndexCount: PlatformInt64Util.from(2),
              canBrowseOffline: true,
              requiresNetwork: false,
              status: 'needs_network',
            ),
          ],
        ),
      ];

    await tester.pumpWidget(
      const MaterialApp(home: HomePage.forLayoutTesting(tagNames: [])),
    );
    await tester.pumpAndSettle();
    final sourceTree = find.byType(SourceTreePanel);
    final navigator = Navigator.of(tester.element(sourceTree));
    await tester.tap(
      find.descendant(of: sourceTree, matching: find.text(sourceName)),
    );
    await tester.pumpAndSettle();

    final browser = find.byType(SourceBrowser);
    final originalBrowser = tester.state(browser);
    final originalRoute = ModalRoute.of(tester.element(browser));
    expect(originalRoute, isA<MaterialPageRoute<dynamic>>());
    expect(tester.widget<SourceBrowser>(browser).source.id, sourceId);
    expect(tester.widget<SourceBrowser>(browser).showBack, isTrue);
    Finder insideText(String text) =>
        find.descendant(of: browser, matching: find.text(text));

    expect(insideText(provider.root), findsOneWidget);
    expect(find.byTooltip('退出离线浏览（切换在线）'), findsOneWidget);
    expect(find.text('打开权限设置'), findsNothing);
    expect(find.byType(AlertDialog), findsNothing);
    await tester.tap(insideText('one'));
    await tester.pumpAndSettle();
    expect(insideText(provider.levelOne), findsOneWidget);
    await tester.tap(insideText('two'));
    await tester.pumpAndSettle();
    expect(insideText(provider.levelTwo), findsOneWidget);
    final firstTraversal = [
      (sourceId, provider.root),
      (sourceId, provider.levelOne),
      (sourceId, provider.levelTwo),
    ];
    expect(provider.seen, firstTraversal);
    final touchedFolders = [provider.levelOne, provider.levelTwo];
    expect(provider.folderClassifications, touchedFolders);
    expect(provider.classificationListings, touchedFolders);

    for (final size in const [
      Size(800, 1200),
      Size(700, 900),
      Size(599, 900),
      Size(1200, 800),
    ]) {
      tester.view.physicalSize = size;
      await tester.pumpAndSettle();
      expect(tester.state(browser), same(originalBrowser));
      expect(ModalRoute.of(tester.element(browser)), same(originalRoute));
      expect(Navigator.of(tester.element(browser)), same(navigator));
      expect(insideText(provider.levelTwo), findsOneWidget);
      expect(
        find.byTooltip(
          resolveLayoutProfile(
                    tester.element(browser),
                  ).compact
              ? '其他操作'
              : '更多',
        ),
        findsOneWidget,
      );
      expect(provider.seen, firstTraversal);
      expect(provider.folderClassifications, touchedFolders);
      expect(provider.classificationListings, touchedFolders);
      expect(tester.takeException(), isNull);
    }

    final browserScaffold = find.descendant(
      of: browser,
      matching: find.byType(Scaffold),
    );
    const verticalHinge = ui.DisplayFeature(
      bounds: Rect.fromLTRB(500, 0, 520, 800),
      type: ui.DisplayFeatureType.hinge,
      state: ui.DisplayFeatureState.unknown,
    );
    const chromeInsets = FakeViewPadding(left: 10, top: 24, right: 14, bottom: 20);
    tester.view.viewPadding = chromeInsets;
    tester.view.padding = chromeInsets;
    tester.view.displayFeatures = const [verticalHinge];
    await tester.pumpAndSettle();
    // LTR SourceBrowser uses the leading pane even though the opposite side
    // is wider, to match default Flutter dialogs and keep actions on one side.
    expect(tester.getRect(browserScaffold), const Rect.fromLTRB(0, 0, 500, 800));
    final paneMedia = MediaQuery.of(tester.element(browser));
    expect(paneMedia.size, const Size(500, 800));
    expect(paneMedia.padding, const EdgeInsets.fromLTRB(10, 24, 0, 20));
    expect(tester.state(browser), same(originalBrowser));
    expect(ModalRoute.of(tester.element(browser)), same(originalRoute));
    expect(insideText(provider.levelTwo), findsOneWidget);

    final actions = find.descendant(
      of: browser,
      matching: find.byWidgetPredicate(
        (widget) => widget is PopupMenuButton<String> && widget.tooltip == '其他操作',
      ),
    );
    bool focusInActions() {
      final trigger = tester.element(actions);
      final focused = FocusManager.instance.primaryFocus?.context;
      var inside = identical(focused, trigger);
      focused?.visitAncestorElements((ancestor) {
        if (!identical(ancestor, trigger)) return true;
        inside = true;
        return false;
      });
      return inside;
    }

    for (var i = 0; i < 12 && !focusInActions(); i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
    }
    expect(focusInActions(), isTrue);
    final focusBeforeMenu = FocusManager.instance.primaryFocus;
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    final exitOffline = find.text('退出离线浏览');
    expect(exitOffline, findsOneWidget);
    expect(tester.getRect(exitOffline).right, lessThanOrEqualTo(500));
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(exitOffline, findsNothing);
    expect(FocusManager.instance.primaryFocus, same(focusBeforeMenu));
    expect(Navigator.of(tester.element(browser)), same(navigator));

    tester.view.displayFeatures = const [
      ui.DisplayFeature(
        bounds: Rect.fromLTRB(0, 350, 1200, 370),
        type: ui.DisplayFeatureType.hinge,
        state: ui.DisplayFeatureState.unknown,
      ),
    ];
    await tester.pumpAndSettle();
    expect(tester.getRect(browserScaffold), const Rect.fromLTRB(0, 0, 1200, 350));
    expect(insideText(provider.levelTwo), findsOneWidget);

    // Two separators, or a pane too short for the old toolbar, deliberately
    // leave the existing layout alone instead of separating modal and content.
    for (final geometry in const [
      [
        verticalHinge,
        ui.DisplayFeature(
          bounds: Rect.fromLTRB(920, 0, 940, 800),
          type: ui.DisplayFeatureType.hinge,
          state: ui.DisplayFeatureState.unknown,
        ),
      ],
      [
        verticalHinge,
        ui.DisplayFeature(
          bounds: Rect.fromLTRB(180, 80, 195, 640),
          type: ui.DisplayFeatureType.hinge,
          state: ui.DisplayFeatureState.unknown,
        ),
      ],
      [
        ui.DisplayFeature(
          bounds: Rect.fromLTRB(0, 180, 1200, 200),
          type: ui.DisplayFeatureType.hinge,
          state: ui.DisplayFeatureState.unknown,
        ),
      ],
      <ui.DisplayFeature>[],
    ]) {
      tester.view.displayFeatures = geometry;
      await tester.pumpAndSettle();
      expect(tester.getRect(browserScaffold), const Rect.fromLTRB(0, 0, 1200, 800));
      expect(tester.state(browser), same(originalBrowser));
      expect(insideText(provider.levelTwo), findsOneWidget);
      expect(provider.seen, firstTraversal);
      expect(provider.folderClassifications, touchedFolders);
      expect(provider.classificationListings, touchedFolders);
      expect(tester.takeException(), isNull);
    }

    final up = find.byTooltip('上级目录');
    await tester.tap(up);
    await tester.pumpAndSettle();
    expect(insideText(provider.levelOne), findsOneWidget);
    await tester.tap(up);
    await tester.pumpAndSettle();
    expect(insideText(provider.root), findsOneWidget);
    final upButton = find.ancestor(
      of: up,
      matching: find.byType(IconButton),
    );
    expect(tester.widget<IconButton>(upButton).onPressed, isNull);
    expect(provider.seen, [
      ...firstTraversal,
      (sourceId, provider.levelOne),
      (sourceId, provider.root),
    ]);
    await tester.tap(find.byTooltip('返回书源列表'));
    await tester.pumpAndSettle();
    expect(browser, findsNothing);
    expect(sourceTree, findsOneWidget);
    expect(provider.unexpected, isEmpty);
    expect(provider.unexpectedPaths, isEmpty);
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
