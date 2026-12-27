import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/home_page.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

Future<void> _pumpPhoneHome(
  WidgetTester tester, {
  required Size size,
  required double textScale,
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
    store.settings = original;
    store.notifyListeners();
    await tester.pump(const Duration(seconds: 1));
    tester.view.reset();
  });
}

Future<void> _sweepSettings(
  WidgetTester tester, {
  required Size size,
  required double textScale,
}) async {
  await _pumpPhoneHome(tester, size: size, textScale: textScale);
  await tester.tap(
    find.descendant(of: find.byType(NavigationBar), matching: find.text('设置')),
  );
  await tester.pumpAndSettle();

  final settingsList = find.byKey(
    const PageStorageKey<String>('compact-settings'),
  );
  final rootScrollable = find
      .descendant(of: settingsList, matching: find.byType(Scrollable))
      .first;
  final failures = <String>[];
  void check(String label) {
    Object? error;
    while ((error = tester.takeException()) != null) {
      failures.add('$label: $error');
    }
  }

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
    await tester.scrollUntilVisible(entry, 180, scrollable: rootScrollable);
    await tester.pumpAndSettle();
    await tester.tap(entry);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    check('$title 进入');

    final pageList = find.byKey(
      PageStorageKey<String>('compact-settings-category-$title'),
    );
    final pageScrollable = find
        .descendant(of: pageList, matching: find.byType(Scrollable))
        .first;
    for (var i = 0; i < 18; i++) {
      await tester.drag(pageScrollable, const Offset(0, -260));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 250));
      check('$title 滚动 #$i');
    }
    await tester.pageBack();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    check('$title 返回');
  }
  expect(failures, isEmpty, reason: failures.join(' | '));
}

void main() {
  testWidgets('手机设置每个分类在 360dp/1.3x 字体下滚动到底不溢出', (tester) async {
    await _sweepSettings(
      tester,
      size: const Size(360, 640),
      textScale: 1.3,
    );
  });

  testWidgets('手机设置每个分类在 320dp/1.0x 字体下滚动到底不溢出', (tester) async {
    await _sweepSettings(
      tester,
      size: const Size(320, 640),
      textScale: 1,
    );
  });
}
