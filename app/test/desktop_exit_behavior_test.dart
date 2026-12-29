import 'package:app/store/desktop_tray_controller.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/exit_work_dialog.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('desktopExitBehavior defaults to unset, round-trips tray/exit and rejects unknown values', () {
    final defaults = AppSettings.fromJson(const {});
    expect(defaults.desktopExitBehavior, DesktopExitBehavior.unset);
    expect(defaults.toJson()['desktopExitBehavior'], '');
    expect(DesktopExitBehavior.route(savedBehavior: defaults.desktopExitBehavior), DesktopExitRoute.ask);

    final tray = AppSettings()..desktopExitBehavior = DesktopExitBehavior.tray;
    expect(AppSettings.fromJson(tray.toJson()).desktopExitBehavior, 'tray');
    final direct = AppSettings()..desktopExitBehavior = DesktopExitBehavior.direct;
    expect(AppSettings.fromJson(direct.toJson()).desktopExitBehavior, 'exit');
    expect(AppSettings.fromJson(const {'desktopExitBehavior': 'bogus'}).desktopExitBehavior, '');
  });

  test('DesktopExitBehavior routes first exit, tray, direct and tray-menu real exit', () {
    expect(DesktopExitBehavior.route(savedBehavior: null), DesktopExitRoute.ask);
    expect(DesktopExitBehavior.route(savedBehavior: ''), DesktopExitRoute.ask);
    expect(DesktopExitBehavior.route(savedBehavior: 'tray'), DesktopExitRoute.hideToTray);
    expect(DesktopExitBehavior.route(savedBehavior: 'exit'), DesktopExitRoute.directExit);
    expect(DesktopExitBehavior.route(savedBehavior: 'bogus'), DesktopExitRoute.ask);
    // Explicit "退出 RCH" from the tray menu must bypass the hide branch even
    // when the saved preference is tray.
    expect(
      DesktopExitBehavior.route(savedBehavior: 'tray', bypassTray: true),
      DesktopExitRoute.directExit,
    );
  });

  testWidgets('first-exit dialog explains both choices and returns tray / direct', (tester) async {
    for (final entry in const [
      ('desktop-exit-choose-tray', 'tray'),
      ('desktop-exit-choose-direct', 'exit'),
    ]) {
      String? result = 'sentinel';
      await tester.pumpWidget(MaterialApp(
        home: Builder(
          builder: (context) => Scaffold(
            body: TextButton(
              onPressed: () async {
                result = await showDialog<String>(
                  context: context,
                  builder: (_) => const DesktopExitBehaviorDialog(),
                );
              },
              child: const Text('open-exit-dialog'),
            ),
          ),
        ),
      ));
      await tester.tap(find.text('open-exit-dialog'));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('desktop-exit-behavior-dialog')), findsOneWidget);
      expect(find.textContaining('第一次退出'), findsOneWidget);
      expect(find.text('退出到托盘'), findsWidgets);
      expect(find.text('直接退出'), findsWidgets);
      expect(find.textContaining('后台任务继续'), findsWidgets);
      await tester.tap(find.byKey(ValueKey(entry.$1)));
      await tester.pumpAndSettle();
      expect(result, entry.$2);
    }
  });

  testWidgets('first-exit dialog cancel keeps the app open and does not choose', (tester) async {
    String? result = 'sentinel';
    await tester.pumpWidget(MaterialApp(
      home: Builder(
        builder: (context) => Scaffold(
          body: TextButton(
            onPressed: () async {
              result = await showDialog<String>(
                context: context,
                builder: (_) => const DesktopExitBehaviorDialog(),
              );
            },
            child: const Text('open-exit-dialog'),
          ),
        ),
      ),
    ));
    await tester.tap(find.text('open-exit-dialog'));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('desktop-exit-cancel')));
    await tester.pumpAndSettle();
    expect(result, isNull);
  });

  test('DesktopTrayController maps hide/show/close/capabilities to native channel', () async {
    debugDefaultTargetPlatformOverride = TargetPlatform.windows;
    final calls = <MethodCall>[];
    const channel = MethodChannel('rch/desktop_tray');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      if (call.method == 'getCapabilities') return const {'tray': true};
      if (call.method == 'hideToTray') return true;
      return null;
    });
    addTearDown(() {
      debugDefaultTargetPlatformOverride = null;
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, null);
    });
    expect(await DesktopTrayController.getCapabilities(), isTrue);
    expect(await DesktopTrayController.hideToTray(), isTrue);
    await DesktopTrayController.showWindow();
    await DesktopTrayController.requestClose();
    expect(calls.map((call) => call.method).toList(), [
      'getCapabilities',
      'hideToTray',
      'showWindow',
      'requestClose',
    ]);
  });

  test('DesktopTrayController fails closed when tray is unavailable or unsupported', () async {
    const channel = MethodChannel('rch/desktop_tray');
    debugDefaultTargetPlatformOverride = TargetPlatform.windows;
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method == 'hideToTray') return false;
      if (call.method == 'getCapabilities') return const {'tray': false};
      return null;
    });
    addTearDown(() {
      debugDefaultTargetPlatformOverride = null;
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, null);
    });
    expect(await DesktopTrayController.hideToTray(), isFalse);
    expect(await DesktopTrayController.getCapabilities(), isFalse);
    debugDefaultTargetPlatformOverride = TargetPlatform.android;
    expect(await DesktopTrayController.hideToTray(), isFalse);
    expect(await DesktopTrayController.getCapabilities(), isFalse);
  });

  test('DesktopTrayController forwards native trayExitRequested callback', () async {
    debugDefaultTargetPlatformOverride = TargetPlatform.windows;
    var callbacks = 0;
    DesktopTrayController.install(onTrayExitRequested: () async {
      callbacks += 1;
    });
    addTearDown(() {
      DesktopTrayController.uninstall();
      debugDefaultTargetPlatformOverride = null;
    });
    await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.handlePlatformMessage(
      'rch/desktop_tray',
      const StandardMethodCodec().encodeMethodCall(const MethodCall('trayExitRequested')),
      (_) {},
    );
    await Future<void>.delayed(Duration.zero);
    expect(callbacks, 1);
  });
}
