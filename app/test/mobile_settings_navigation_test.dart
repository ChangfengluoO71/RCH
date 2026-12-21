import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/home_page.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

Future<void> _pumpHome(
  WidgetTester tester, {
  required Size size,
  double textScale = 1,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  await tester.pumpWidget(
    MaterialApp(
      home: Builder(
        builder: (context) => MediaQuery(
          data: MediaQuery.of(
            context,
          ).copyWith(textScaler: TextScaler.linear(textScale)),
          child: const HomePage(),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(seconds: 1));

  final store = LibraryStore.instance;
  final original = AppSettings.fromJson(store.settings.toJson());
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    // Restore the singleton before its debounced save runs so this widget
    // fixture cannot leak a preference into another test.
    store.settings = original;
    store.notifyListeners();
    await tester.pump(const Duration(seconds: 1));
    tester.view.reset();
  });
}

Future<void> _openSettings(WidgetTester tester) async {
  await tester.tap(
    find.descendant(of: find.byType(NavigationBar), matching: find.text('设置')),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('手机设置首页的每个原有分类入口都可达', (tester) async {
    await _pumpHome(tester, size: const Size(400, 640));
    await _openSettings(tester);

    final settingsList = find.byKey(
      const PageStorageKey<String>('compact-settings'),
    );
    final scrollable = find
        .descendant(of: settingsList, matching: find.byType(Scrollable))
        .first;
    for (final title in const [
      '阅读',
      '书源与采集',
      'EH 订阅与自动化',
      '网络',
      '缓存与存储',
      '同步与备份',
      '外观与布局',
      '关于与更新',
    ]) {
      final entry = find.byKey(ValueKey('mobile-settings-category-$title'));
      await tester.scrollUntilVisible(entry, 180, scrollable: scrollable);
      await tester.pumpAndSettle();
      expect(entry, findsOneWidget, reason: '$title 分类应可从设置首页访问');
    }
  });

  testWidgets('设置分类 push/pop 保留 Tab、滚动位置和更新后的值', (tester) async {
    await _pumpHome(tester, size: const Size(400, 640));
    await _openSettings(tester);

    final list = find.byKey(const PageStorageKey<String>('compact-settings'));
    await tester.drag(list, const Offset(0, -32));
    await tester.pumpAndSettle();
    final entry = find.byKey(const ValueKey('mobile-settings-category-阅读'));
    final beforeTop = tester.getTopLeft(entry).dy;
    final oldValue = LibraryStore.instance.settings.tapComicFileWithoutDetails;

    await tester.tap(entry);
    await tester.pumpAndSettle();
    expect(
      find.descendant(of: find.byType(AppBar), matching: find.text('阅读')),
      findsOneWidget,
    );
    final switchFinder = find.widgetWithText(SwitchListTile, '点击漫画文件不进入详细页');
    expect(switchFinder, findsOneWidget);
    await tester.tap(switchFinder);
    await tester.pumpAndSettle();
    expect(
      LibraryStore.instance.settings.tapComicFileWithoutDetails,
      !oldValue,
    );
    expect(tester.widget<SwitchListTile>(switchFinder).value, !oldValue);

    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(
      tester.widget<NavigationBar>(find.byType(NavigationBar)).selectedIndex,
      4,
    );
    expect(tester.getTopLeft(entry).dy, closeTo(beforeTop, 1));

    await tester.tap(entry);
    await tester.pumpAndSettle();
    expect(tester.widget<SwitchListTile>(switchFinder).value, !oldValue);
    await tester.pageBack();
    await tester.pumpAndSettle();
  });

  testWidgets('手机设置首页在 360dp 和 1.3 倍字体下不溢出', (tester) async {
    await _pumpHome(tester, size: const Size(360, 640), textScale: 1.3);
    await _openSettings(tester);
    expect(
      find.byKey(const ValueKey('mobile-settings-category-阅读')),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('桌面设置继续使用原有折叠分类布局', (tester) async {
    await _pumpHome(tester, size: const Size(900, 800));
    expect(find.byType(NavigationBar), findsNothing);
    await tester.tap(find.text('设置').first);
    // Desktop has continuously animated dashboard content, so settle only
    // the navigation transition instead of waiting for every ticker.
    await tester.pump(const Duration(milliseconds: 400));

    expect(find.byType(ExpansionTile), findsAtLeastNWidgets(8));
    expect(
      find.byKey(const ValueKey('mobile-settings-category-阅读')),
      findsNothing,
    );
  });
}
