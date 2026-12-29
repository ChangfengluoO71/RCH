import 'package:app/store/library_catalog.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/src/rust/api/library.dart' as frb;
import 'package:app/ui/adaptive_library_shell.dart';
import 'package:app/ui/adaptive_search_scope.dart';
import 'package:app/ui/common.dart';
import 'package:app/ui/desktop_home_task_lane.dart';
import 'package:app/ui/home_page.dart';
import 'package:app/ui/source_tree.dart';
import 'package:app/ui/tablet_home_viewport.dart';
import 'package:app/ui/tablet_sidebar_presentation.dart';
import 'package:app/ui/wide_continue_reading.dart';
import 'package:app/ui/windows_workspace_rail.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('resolveAdaptiveLibraryShell', () {
    AdaptiveLibraryShell resolve(
      TargetPlatform platform,
      Size size, {
      bool tablet = false,
      bool web = false,
      bool displayFeaturesKnownSafe = true,
    }) => resolveAdaptiveLibraryShell(
      platform: platform,
      tabletProfile: tablet,
      web: web,
      usableWindow: size,
      displayFeaturesKnownSafe: displayFeaturesKnownSafe,
    );

    test('Windows thresholds: sidebar >=1024, rail 720-1023, header <720', () {
      expect(
        resolve(TargetPlatform.windows, const Size(1024, 700)),
        AdaptiveLibraryShell.windowsSidebar,
      );
      expect(
        resolve(TargetPlatform.windows, const Size(1023, 700)),
        AdaptiveLibraryShell.windowsRail,
      );
      expect(
        resolve(TargetPlatform.windows, const Size(720, 700)),
        AdaptiveLibraryShell.windowsRail,
      );
      expect(
        resolve(TargetPlatform.windows, const Size(719, 700)),
        AdaptiveLibraryShell.windowsHeader,
      );
    });

    test('Android tablet two-pane needs landscape, safe features and 712dp', () {
      expect(
        resolve(
          TargetPlatform.android,
          const Size(1024, 700),
          tablet: true,
        ),
        AdaptiveLibraryShell.tabletTwoPane,
      );
      expect(
        resolve(
          TargetPlatform.android,
          const Size(712, 700),
          tablet: true,
        ),
        AdaptiveLibraryShell.tabletTwoPane,
      );
      expect(
        resolve(
          TargetPlatform.android,
          const Size(711, 700),
          tablet: true,
        ),
        AdaptiveLibraryShell.tabletSinglePane,
      );
      expect(
        resolve(
          TargetPlatform.android,
          const Size(800, 1200),
          tablet: true,
        ),
        AdaptiveLibraryShell.tabletSinglePane,
      );
      expect(
        resolve(
          TargetPlatform.android,
          const Size(1024, 700),
          tablet: true,
          displayFeaturesKnownSafe: false,
        ),
        AdaptiveLibraryShell.tabletSinglePane,
      );
      expect(
        resolve(
          TargetPlatform.android,
          const Size(1024, 700),
          tablet: false,
        ),
        AdaptiveLibraryShell.legacy,
      );
    });

    test('web and invalid windows stay legacy', () {
      expect(
        resolve(
          TargetPlatform.windows,
          const Size(1400, 900),
          web: true,
        ),
        AdaptiveLibraryShell.legacy,
      );
      expect(
        resolve(TargetPlatform.windows, const Size(double.infinity, 800)),
        AdaptiveLibraryShell.legacy,
      );
      expect(
        resolve(TargetPlatform.windows, const Size(0, 800)),
        AdaptiveLibraryShell.legacy,
      );
    });
  });

  test('tabletSidebarPresentation widens and uses touch targets on tall two-pane', () {
    final tall = tabletSidebarPresentation(
      shell: AdaptiveLibraryShell.tabletTwoPane,
      usableHeight: 480,
    );
    expect(tall.width, 260);
    expect(tall.touchTargets, isTrue);

    final short = tabletSidebarPresentation(
      shell: AdaptiveLibraryShell.tabletTwoPane,
      usableHeight: 479,
    );
    expect(short.width, 230);
    expect(short.touchTargets, isFalse);

    final single = tabletSidebarPresentation(
      shell: AdaptiveLibraryShell.tabletSinglePane,
      usableHeight: 900,
    );
    expect(single.width, 230);
    expect(single.touchTargets, isFalse);
  });

  test('wide continue reading appears only for unfiltered wide layouts', () {
    expect(
      showWideContinueReading(
        TargetPlatform.windows,
        tablet: false,
        unfiltered: true,
      ),
      isTrue,
    );
    expect(
      showWideContinueReading(
        TargetPlatform.windows,
        tablet: false,
        unfiltered: false,
      ),
      isFalse,
    );
    expect(
      showWideContinueReading(
        TargetPlatform.android,
        tablet: true,
        unfiltered: true,
      ),
      isTrue,
    );
    expect(
      showWideContinueReading(
        TargetPlatform.android,
        tablet: false,
        unfiltered: true,
      ),
      isFalse,
    );
  });

  test('latestReadable picks the newest readable record only', () {
    final records = [
      (title: 'old', at: 10, readable: true),
      (title: 'unreadable newest', at: 30, readable: false),
      (title: 'newest readable', at: 20, readable: true),
    ];
    final latest = latestReadable(
      records,
      compareFreshness: (a, b) => a.at.compareTo(b.at),
      canRead: (r) => r.readable,
    );
    expect(latest?.title, 'newest readable');
    expect(
      latestReadable(
        records,
        compareFreshness: (a, b) => a.at.compareTo(b.at),
        canRead: (r) => false,
      ),
      isNull,
    );
  });

  testWidgets('AdaptiveSearchSummary and WideContinueReading render actions', (
    tester,
  ) async {
    var opened = false;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Column(
            children: [
              const AdaptiveSearchSummary(global: false, count: 3),
              WideContinueReading(
                title: '测试漫画',
                page: 4,
                onOpen: () => opened = true,
              ),
            ],
          ),
        ),
      ),
    );
    expect(find.text('当前视图筛选'), findsOneWidget);
    expect(find.text('3 本'), findsOneWidget);
    expect(find.text('测试漫画'), findsOneWidget);
    expect(find.text('读到第 4 页'), findsOneWidget);
    await tester.tap(find.text('继续阅读'));
    expect(opened, isTrue);
  });

  testWidgets('DesktopHomeTaskLane reserves 40dp on wide Windows', (
    tester,
  ) async {
    await tester.pumpWidget(
      MediaQuery(
        data: const MediaQueryData(size: Size(1280, 800)),
        child: Directionality(
          textDirection: TextDirection.ltr,
          child: DesktopHomeTaskLane(
            windows: true,
            child: SizedBox(key: const ValueKey('lane-child')),
          ),
        ),
      ),
    );
    expect(tester.getTopLeft(find.byKey(const ValueKey('lane-child'))).dy, 40);
  });

  testWidgets('TabletHomeViewport keeps wide tablet content inside safe area', (
    tester,
  ) async {
    await tester.pumpWidget(
      MediaQuery(
        data: const MediaQueryData(
          size: Size(1024, 700),
          padding: EdgeInsets.all(16),
        ),
        child: Directionality(
          textDirection: TextDirection.ltr,
          child: TabletHomeViewport(
            profile: const LayoutProfile(
              tablet: true,
              compact: false,
              lockPortrait: false,
            ),
            child: SizedBox(key: const ValueKey('tablet-child')),
          ),
        ),
      ),
    );
    expect(
      tester.getTopLeft(find.byKey(const ValueKey('tablet-child'))),
      const Offset(16, 16),
    );
  }, variant: TargetPlatformVariant.only(TargetPlatform.android));

  group('HomePage adaptive shells', () {
    Future<void> pumpHome(WidgetTester tester, Size size) async {
      tester.view.physicalSize = size;
      tester.view.devicePixelRatio = 1;
      tester.view.display.size = size;
      tester.view.display.devicePixelRatio = 1;
      await tester.pumpWidget(
        const MaterialApp(home: HomePage.forLayoutTesting(tagNames: [])),
      );
      await tester.pump();
    }

    void resetViews(WidgetTester tester) {
      addTearDown(tester.view.reset);
      addTearDown(tester.view.display.reset);
    }

    testWidgets('Windows wide shows sidebar, adaptive search and task lane', (
      tester,
    ) async {
      resetViews(tester);
      await pumpHome(tester, const Size(1280, 800));

      expect(find.byType(NavigationBar), findsNothing);
      expect(find.byType(DesktopHomeTaskLane), findsOneWidget);
      expect(find.text('当前视图筛选'), findsNothing);
      expect(find.text('搜索漫画或 #标签'), findsOneWidget);
      expect(find.byTooltip('重载书源列表与本机索引视图'), findsOneWidget);
      expect(find.byType(WindowsWorkspaceRail), findsNothing);
      expect(find.byType(TabletHomeViewport), findsNothing);
    }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

    testWidgets('Windows 720-1023 uses the navigation rail flyout', (
      tester,
    ) async {
      resetViews(tester);
      await pumpHome(tester, const Size(800, 700));

      expect(find.byType(WindowsWorkspaceRail), findsOneWidget);
      expect(find.byTooltip('打开书库导航'), findsOneWidget);
      expect(
        find.byKey(const ValueKey('windows-home-navigation-header')),
        findsNothing,
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

    testWidgets('Windows below 720 uses the header navigation', (tester) async {
      resetViews(tester);
      await pumpHome(tester, const Size(600, 700));

      expect(
        find.byKey(const ValueKey('windows-home-navigation-header')),
        findsOneWidget,
      );
      expect(find.byType(WindowsWorkspaceRail), findsOneWidget);
      expect(find.byTooltip('打开书库导航'), findsOneWidget);
    }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

    testWidgets('Android tablet shows tablet viewport and touch sidebar', (
      tester,
    ) async {
      resetViews(tester);
      final store = LibraryStore.instance;
      final originalLayout = store.settings.tabletLayout;
      store.settings.tabletLayout = 'auto';
      addTearDown(() {
        store.settings.tabletLayout = originalLayout;
        store.notifyListeners();
      });
      await pumpHome(tester, const Size(1024, 700));

      expect(find.byType(TabletHomeViewport), findsOneWidget);
      expect(find.byType(NavigationBar), findsNothing);
      expect(find.byType(WindowsWorkspaceRail), findsNothing);
      expect(find.byTooltip('刷新书源'), findsOneWidget);
      expect(find.byTooltip('添加书源'), findsOneWidget);
      expect(find.byTooltip('导入本地漫画'), findsNothing);
      expect(find.text('最近阅读'), findsWidgets);
    }, variant: TargetPlatformVariant.only(TargetPlatform.android));

    testWidgets('Android tablet portrait uses the phone template', (
      tester,
    ) async {
      resetViews(tester);
      final store = LibraryStore.instance;
      final originalLayout = store.settings.tabletLayout;
      store.settings.tabletLayout = 'auto';
      addTearDown(() {
        store.settings.tabletLayout = originalLayout;
        store.notifyListeners();
      });
      tester.view.physicalSize = const Size(1000, 1600);
      tester.view.devicePixelRatio = 1.5;
      tester.view.display.size = const Size(1000, 1600);
      tester.view.display.devicePixelRatio = 1.5;
      await tester.pumpWidget(
        const MaterialApp(home: HomePage.forLayoutTesting(tagNames: [])),
      );
      await tester.pump();

      expect(find.byType(NavigationBar), findsOneWidget);
      expect(find.byType(TabletHomeViewport), findsNothing);
      expect(find.byType(WindowsWorkspaceRail), findsNothing);
      expect(find.byTooltip('打开书库导航'), findsNothing);
      expect(find.byType(SourceTreePanel), findsNothing);
      expect(find.text('最近'), findsOneWidget);
      expect(find.text('设置'), findsOneWidget);

      await tester.tap(find.text('设置'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(
        find.byKey(const ValueKey('mobile-settings-category-阅读')),
        findsOneWidget,
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.android));
  });

  testWidgets('Windows empty library offers adding a local source', (
    tester,
  ) async {
    final store = LibraryStore.instance;
    final originalSources = List<BookSource>.of(store.sources);
    final originalRecords = Map<String, ReadRecord>.of(store.records);
    final originalMetas = Map<String, BookMeta>.of(store.metas);
    final originalLoaded = store.loaded;
    final catalog = LibraryCatalogStore.instance;
    final originalDevices = List<frb.SourceTreeNodeDto>.of(catalog.devices);
    final originalCatalogLoaded = catalog.loaded;
    final originalCatalogError = catalog.loadError;
    addTearDown(() async {
      await tester.pumpWidget(const SizedBox.shrink());
      store.sources
        ..clear()
        ..addAll(originalSources);
      store.records
        ..clear()
        ..addAll(originalRecords);
      store.metas
        ..clear()
        ..addAll(originalMetas);
      store.debugSetLoaded(originalLoaded);
      store.notifyListeners();
      catalog.devices = originalDevices;
      catalog.loaded = originalCatalogLoaded;
      catalog.loadError = originalCatalogError;
      catalog.notifyListeners();
      tester.view.reset();
      tester.view.display.reset();
    });

    store.sources.clear();
    store.records.clear();
    store.metas.clear();
    store.debugSetLoaded(true);
    store.notifyListeners();
    catalog.devices = [];
    catalog.loaded = true;
    catalog.loadError = null;
    catalog.notifyListeners();

    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1;
    tester.view.display.size = const Size(1280, 800);
    tester.view.display.devicePixelRatio = 1;
    await tester.pumpWidget(
      const MaterialApp(home: HomePage.forLayoutTesting(tagNames: [])),
    );
    await tester.pump();

    expect(find.text('还没有书源'), findsOneWidget);
    expect(find.text('添加本地书源'), findsOneWidget);
    await tester.tap(find.text('添加本地书源'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AddSourceDialog), findsOneWidget);
    expect(find.text('本地目录'), findsWidgets);
    await tester.tap(find.text('取消'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byType(AddSourceDialog), findsNothing);
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  test('adaptive search scope only applies to Windows and Android tablet', () {
    expect(
      useAdaptiveSearchScope(TargetPlatform.windows, tablet: false, web: false),
      isTrue,
    );
    expect(
      useAdaptiveSearchScope(TargetPlatform.android, tablet: true, web: false),
      isTrue,
    );
    expect(
      useAdaptiveSearchScope(TargetPlatform.android, tablet: false, web: false),
      isFalse,
    );
    expect(
      useAdaptiveSearchScope(TargetPlatform.windows, tablet: false, web: true),
      isFalse,
    );
  });
}
