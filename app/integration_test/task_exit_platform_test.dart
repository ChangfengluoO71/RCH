import 'dart:async';
import 'dart:ffi';
import 'dart:io';

import 'package:app/main.dart';
import 'package:app/src/rust/frb_generated.dart';
import 'package:app/store/native_library_path.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:app/ui/exit_work_dialog.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show ExternalLibrary;

void postWindowsCloseMessage() {
  final user32 = DynamicLibrary.open('user32.dll');
  final getActiveWindow = user32
      .lookupFunction<Pointer<Void> Function(), Pointer<Void> Function()>(
        'GetActiveWindow',
      );
  final postMessage = user32
      .lookupFunction<
        Int32 Function(Pointer<Void>, Uint32, UintPtr, IntPtr),
        int Function(Pointer<Void>, int, int, int)
      >('PostMessageW');
  final hwnd = getActiveWindow();
  if (hwnd.address == 0) {
    throw StateError('No active RCH window is available for WM_CLOSE');
  }
  if (postMessage(hwnd, 0x0010, 0, 0) == 0) {
    throw StateError('Windows rejected the WM_CLOSE test event');
  }
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  Future<void> pumpUntilVisible(WidgetTester tester, Finder finder) async {
    // RchApp contains ongoing ambient animations; pumpAndSettle can never be
    // used as a completion condition for this full-app integration test.
    for (var frame = 0; frame < 80; frame++) {
      if (finder.evaluate().isNotEmpty) return;
      await tester.pump(const Duration(milliseconds: 100));
    }
  }

  Future<void> pumpAFewFrames(WidgetTester tester) async {
    for (var frame = 0; frame < 8; frame++) {
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  setUpAll(() async {
    await RustLib.init(
      externalLibrary: Platform.isWindows
          ? ExternalLibrary.open(
              packagedWindowsRustLibraryPath(Platform.resolvedExecutable),
            )
          : null,
    );
  });

  Future<LongTaskLease> pumpAppWithActiveTask(WidgetTester tester) async {
    await tester.pumpWidget(const RchApp());
    await tester.pump();
    final lease = LongTaskRegistry.instance.register(
      kind: 'platform_exit_integration',
      label: '双端退出提示集成测试',
      phase: '验证退出确认入口',
      progress: 0.5,
    );
    return lease;
  }

  testWidgets(
    'Android root back shows the shared exit prompt and can be canceled',
    (tester) async {
      final lease = await pumpAppWithActiveTask(tester);
      addTearDown(lease.dispose);

      // This checks the framework PopScope path. A separate smoke run against
      // the normal Android activity is required for an OS Back event.
      unawaited(tester.binding.handlePopRoute());
      await pumpUntilVisible(tester, find.byType(ExitWorkDialog));
      await pumpAFewFrames(tester);

      expect(find.byType(ExitWorkDialog), findsOneWidget);
      expect(find.text('双端退出提示集成测试'), findsOneWidget);
      await tester.tap(find.text('继续使用 RCH'));
      await pumpAFewFrames(tester);
      expect(find.byType(ExitWorkDialog), findsNothing);
      expect(tester.takeException(), isNull);
    },
    skip: defaultTargetPlatform != TargetPlatform.android,
  );

  testWidgets(
    'Windows close request shows the shared exit prompt and can be canceled',
    (tester) async {
      final lease = await pumpAppWithActiveTask(tester);
      addTearDown(lease.dispose);

      postWindowsCloseMessage();
      await pumpUntilVisible(tester, find.byType(ExitWorkDialog));
      await pumpAFewFrames(tester);

      expect(find.byType(ExitWorkDialog), findsOneWidget);
      expect(find.text('双端退出提示集成测试'), findsOneWidget);
      await tester.tap(find.text('继续使用 RCH'));
      await pumpAFewFrames(tester);
      expect(find.byType(ExitWorkDialog), findsNothing);
      expect(tester.takeException(), isNull);
    },
    skip: defaultTargetPlatform != TargetPlatform.windows,
  );
}
