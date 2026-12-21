import 'dart:io';

import 'package:app/src/rust/frb_generated.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/ui/home_page.dart';
import 'package:app/ui/source_tree.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
// The platform interface is used here to seal the real support-directory path.
// ignore: depend_on_referenced_packages
import 'package:path_provider_platform_interface/path_provider_platform_interface.dart';

class _DenyRustApi implements RustLibApi {
  int calls = 0;

  @override
  dynamic noSuchMethod(Invocation invocation) {
    calls++;
    throw StateError('TEST_DENIED_RUST_CALL ${invocation.memberName}');
  }
}

class _DenyPaths extends PathProviderPlatform {
  int supportRequests = 0;

  @override
  Future<String?> getApplicationSupportPath() async {
    supportRequests++;
    throw StateError('TEST_DENIED_APPLICATION_SUPPORT_PATH');
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('manual refresh reports a failed source tree load', (
    tester,
  ) async {
    final catalog = LibraryCatalogStore.instance;
    expect(RustLib.instance.initialized, isFalse);
    expect(catalog.loaded, isFalse);
    expect(catalog.devices, isEmpty);

    final oldPaths = PathProviderPlatform.instance;
    final oldDevices = catalog.devices;
    final oldLoaded = catalog.loaded;
    final oldLoadError = catalog.loadError;
    final denyPaths = _DenyPaths();
    final denyRust = _DenyRustApi();
    var httpAttempts = 0;
    PathProviderPlatform.instance = denyPaths;
    RustLib.initMock(api: denyRust);

    try {
      await HttpOverrides.runZoned(
        () async {
          // Set the same failure state that a failed catalog load leaves behind.
          await catalog.loadTree();
          expect(catalog.loaded, isFalse);
          expect(catalog.loadError, isNotNull);

          tester.view.physicalSize = const Size(1200, 800);
          tester.view.devicePixelRatio = 1;
          await tester.pumpWidget(const MaterialApp(home: HomePage()));
          await tester.pump();
          await tester.pump(const Duration(seconds: 1));

          final tree = find.byType(SourceTreePanel, skipOffstage: false);
          final spinner = find.descendant(
            of: tree,
            matching: find.byType(
              CircularProgressIndicator,
              skipOffstage: false,
            ),
            skipOffstage: false,
          );
          expect(spinner, findsNothing);
          expect(
            find.descendant(
              of: tree,
              matching: find.text('书源加载失败，请点击刷新重试', skipOffstage: false),
              skipOffstage: false,
            ),
            findsOneWidget,
          );

          final refresh = find.byTooltip('重载书源列表与本机索引视图');
          expect(refresh, findsOneWidget);
          await tester.tap(refresh);

          const failureText = '刷新失败：书源树加载失败';
          const successText = '书源列表与本机索引视图已重载';
          var foundFailure = false;
          for (var i = 0; i < 20; i++) {
            await tester.pump(const Duration(milliseconds: 100));
            if (find.text(failureText).evaluate().isNotEmpty) {
              foundFailure = true;
              break;
            }
          }

          expect(foundFailure, isTrue);
          expect(find.text(successText), findsNothing);
          expect(catalog.loaded, isFalse);
          expect(spinner, findsNothing);
          expect(denyRust.calls, greaterThanOrEqualTo(3));
          expect(denyPaths.supportRequests, greaterThan(0));
          expect(httpAttempts, 0);
        },
        createHttpClient: (_) {
          httpAttempts++;
          throw StateError('TEST_DENIED_HTTP_CLIENT');
        },
      );
    } finally {
      catalog.devices = oldDevices;
      catalog.loaded = oldLoaded;
      catalog.loadError = oldLoadError;
      PathProviderPlatform.instance = oldPaths;
      tester.view.reset();
    }
  });
}
