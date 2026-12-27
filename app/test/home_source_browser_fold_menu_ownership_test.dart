import 'dart:io';
import 'dart:ui' as ui;

import 'package:app/src/rust/api/book.dart' show DirEntry;
import 'package:app/src/rust/api/library.dart' as catalog_api;
import 'package:app/src/rust/frb_generated.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/store/library_store.dart';
import 'package:app/ui/home_page.dart';
import 'package:app/ui/source_browser.dart';
import 'package:app/ui/source_tree.dart';
import 'package:flutter/foundation.dart' show debugDefaultTargetPlatformOverride;
import 'package:flutter/material.dart';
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
    if (path != root && path != levelOne && path != levelTwo) {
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
  _testAndroidWidgets('tablet folding retires only SourceBrowser-owned toolbar menus', (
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


    const hinge = ui.DisplayFeature(
      bounds: Rect.fromLTRB(500, 0, 520, 800),
      type: ui.DisplayFeatureType.hinge,
      state: ui.DisplayFeatureState.unknown,
    );
    final wide = find.byTooltip('更多');
    final compact = find.byTooltip('其他操作');

    await tester.tap(wide);
    await tester.pumpAndSettle();
    expect(find.text('按加入时间'), findsOneWidget);
    tester.view.displayFeatures = const [hinge];
    await tester.pumpAndSettle();
    expect(find.text('按加入时间'), findsNothing);
    expect(compact, findsOneWidget);
    expect(tester.state(browser), same(originalBrowser));
    expect(ModalRoute.of(tester.element(browser)), same(originalRoute));

    await tester.tap(compact);
    await tester.pumpAndSettle();
    expect(find.text('退出离线浏览'), findsOneWidget);
    // A later dialog must not be popped instead of the old compact menu.
    final dialog = showDialog<void>(
      context: tester.element(browser),
      builder: (_) => const AlertDialog(content: Text('Unrelated overlay')),
    );
    await tester.pumpAndSettle();
    expect(find.text('Unrelated overlay'), findsOneWidget);
    tester.view.displayFeatures = const [];
    await tester.pumpAndSettle();
    expect(find.text('Unrelated overlay'), findsOneWidget);
    navigator.pop();
    await tester.pumpAndSettle();
    await dialog;
    expect(find.text('退出离线浏览'), findsNothing);
    expect(wide, findsOneWidget);
    expect(tester.state(browser), same(originalBrowser));
    expect(ModalRoute.of(tester.element(browser)), same(originalRoute));
    expect(insideText(provider.levelTwo), findsOneWidget);
    expect(provider.seen, firstTraversal);
    expect(provider.folderClassifications, touchedFolders);
    expect(provider.classificationListings, touchedFolders);
    expect(tester.takeException(), isNull);

    // Ordinary cancellation still dismisses only the actual menu.
    await tester.tap(wide);
    await tester.pumpAndSettle();
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text('按加入时间'), findsNothing);
    expect(tester.state(browser), same(originalBrowser));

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

  _testAndroidWidgets('online toolbar roles retire both ways without removing a later dialog', (
    tester,
  ) async {
    const sourceId = 'synthetic-tablet-directory-route';
    const sourceName = 'Synthetic tablet directory route';
    final scratch = Directory.systemTemp.createTempSync('rch-source-route-qa-');
    addTearDown(() => scratch.deleteSync());
    final provider = _SyntheticDirectoryProvider(scratch.path);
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
              hasLocalResource: true,
              hasCredentials: false,
              deviceId: 'synthetic-tablet-device',
              deviceName: 'Synthetic tablet',
              isRemote: false,
              comicCount: PlatformInt64Util.from(0),
              offlineIndexCount: PlatformInt64Util.from(2),
              canBrowseOffline: false,
              requiresNetwork: false,
              status: 'read',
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
    expect(find.byTooltip('退出离线浏览（切换在线）'), findsNothing);
    expect(provider.classificationListings, [provider.root]);
    expect(provider.seen, isEmpty);

    const hinge = ui.DisplayFeature(
      bounds: Rect.fromLTRB(500, 0, 520, 800),
      type: ui.DisplayFeatureType.hinge,
      state: ui.DisplayFeatureState.unknown,
    );
    final wide = find.byTooltip('更多');
    final compact = find.byTooltip('其他操作');

    await tester.tap(wide);
    await tester.pumpAndSettle();
    expect(find.text('按加入时间'), findsOneWidget);
    tester.view.displayFeatures = const [hinge];
    await tester.pumpAndSettle();
    expect(find.text('按加入时间'), findsNothing);
    expect(compact, findsOneWidget);
    expect(tester.state(browser), same(originalBrowser));
    expect(ModalRoute.of(tester.element(browser)), same(originalRoute));

    await tester.tap(compact);
    await tester.pumpAndSettle();
    expect(find.widgetWithText(PopupMenuItem<String>, '刷新'), findsOneWidget);
    // A later dialog must not be popped instead of the old compact menu.
    final dialog = showDialog<void>(
      context: tester.element(browser),
      builder: (_) => const AlertDialog(content: Text('Unrelated overlay')),
    );
    await tester.pumpAndSettle();
    expect(find.text('Unrelated overlay'), findsOneWidget);
    tester.view.displayFeatures = const [];
    await tester.pumpAndSettle();
    expect(find.text('Unrelated overlay'), findsOneWidget);
    navigator.pop();
    await tester.pumpAndSettle();
    await dialog;
    expect(find.widgetWithText(PopupMenuItem<String>, '刷新'), findsNothing);
    expect(wide, findsOneWidget);
    expect(tester.state(browser), same(originalBrowser));
    expect(ModalRoute.of(tester.element(browser)), same(originalRoute));
    expect(insideText(provider.root), findsOneWidget);
    expect(provider.classificationListings, [provider.root]);
    expect(provider.seen, isEmpty);
    expect(tester.takeException(), isNull);

    // Ordinary cancellation still dismisses only the actual menu.
    await tester.tap(wide);
    await tester.pumpAndSettle();
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text('按加入时间'), findsNothing);
    expect(tester.state(browser), same(originalBrowser));

    await tester.tap(find.byTooltip('返回书源列表'));
    await tester.pumpAndSettle();
    expect(browser, findsNothing);
    expect(sourceTree, findsOneWidget);
    expect(provider.unexpected, isEmpty);
    expect(provider.unexpectedPaths, isEmpty);
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
