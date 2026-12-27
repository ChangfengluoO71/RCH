import 'dart:async';

import 'package:app/ui/eh_import_button.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

Widget _host(EhImportRunner runner, {Duration? revealDelay}) => MaterialApp(
  home: Scaffold(
    body: Center(
      child: EhImportButton(
        runner: runner,
        revealDelay: revealDelay ?? const Duration(milliseconds: 800),
      ),
    ),
  ),
);

void main() {
  testWidgets('空闲态：图标正常、按钮可点、没有转圈', (tester) async {
    await tester.pumpWidget(_host((_) async {}));
    await tester.pump();

    expect(find.text('从 E 站导入'), findsOneWidget);
    expect(find.byIcon(Icons.cloud_download_outlined), findsOneWidget);
    expect(find.byKey(const ValueKey('eh_import_spinner')), findsNothing);
    expect(find.byKey(const ValueKey('eh_import_stage')), findsNothing);

    final button = tester.widget<TextButton>(
      find.byKey(const ValueKey('eh_import_button')),
    );
    expect(button.onPressed, isNotNull, reason: '空闲时必须可点');
  });

  testWidgets('点击后立刻禁用并转圈，图标尺寸不变', (tester) async {
    final gate = Completer<void>();
    await tester.pumpWidget(_host((report) => gate.future));
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('eh_import_button')));
    await tester.pump();

    final button = tester.widget<TextButton>(
      find.byKey(const ValueKey('eh_import_button')),
    );
    expect(button.onPressed, isNull, reason: '等待期间必须禁用');

    final spinner = find.byKey(const ValueKey('eh_import_spinner'));
    expect(spinner, findsOneWidget);
    // 与图标同尺寸，避免按钮宽度跳动。
    final size = tester.getSize(spinner);
    expect(size.width, 18);
    expect(size.height, 18);
    expect(find.byIcon(Icons.cloud_download_outlined), findsNothing);

    gate.complete();
    await tester.pumpAndSettle();
  });

  testWidgets('连点只触发一次', (tester) async {
    var calls = 0;
    final gate = Completer<void>();
    await tester.pumpWidget(
      _host((report) {
        calls++;
        return gate.future;
      }),
    );
    await tester.pump();

    final button = find.byKey(const ValueKey('eh_import_button'));
    await tester.tap(button);
    await tester.pump();
    // 第二、三次点击落在已禁用的按钮上。
    await tester.tap(button, warnIfMissed: false);
    await tester.pump();
    await tester.tap(button, warnIfMissed: false);
    await tester.pump();

    expect(calls, 1);

    gate.complete();
    await tester.pumpAndSettle();
  });

  testWidgets('阶段文案默认不显示：800ms 内完成就不该闪一下', (tester) async {
    await tester.pumpWidget(
      _host((report) async {
        report('读取刮削结果…');
        await Future<void>.delayed(const Duration(milliseconds: 100));
      }),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_import_button')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));

    expect(find.byKey(const ValueKey('eh_import_stage')), findsNothing);
    await tester.pumpAndSettle();
  });

  testWidgets('超过 800ms 才把阶段文案露出来', (tester) async {
    final gate = Completer<void>();
    await tester.pumpWidget(
      _host((report) {
        report('读取刮削结果…');
        return gate.future;
      }),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_import_button')));
    await tester.pump();

    // 799ms：还没到窗口。
    await tester.pump(const Duration(milliseconds: 799));
    expect(find.byKey(const ValueKey('eh_import_stage')), findsNothing);

    // 801ms：露出来，且是最新阶段。
    await tester.pump(const Duration(milliseconds: 2));
    expect(find.text('读取刮削结果…'), findsOneWidget);

    gate.complete();
    await tester.pumpAndSettle();
  });

  testWidgets('联网段一律立即可见，即使远不到 800ms', (tester) async {
    final stageGate = Completer<void>();
    final gate = Completer<void>();
    await tester.pumpWidget(
      _host((report) async {
        report('读取刮削结果…');
        await stageGate.future;
        report('正在搜索 E 站…', alwaysShow: true);
        await gate.future;
      }),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_import_button')));
    await tester.pump();

    // 只过了 10ms：防抖窗口远未到，本地阶段不该显示。
    await tester.pump(const Duration(milliseconds: 10));
    expect(find.byKey(const ValueKey('eh_import_stage')), findsNothing);

    // 进入联网段 → 立刻显示，不等 800ms。
    stageGate.complete();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 10));
    expect(find.text('正在搜索 E 站…'), findsOneWidget);

    gate.complete();
    await tester.pumpAndSettle();
  });

  testWidgets('流程结束后恢复成空闲态，阶段文案清空', (tester) async {
    await tester.pumpWidget(_host((report) async {}));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_import_button')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('eh_import_spinner')), findsNothing);
    expect(find.byKey(const ValueKey('eh_import_stage')), findsNothing);
    expect(find.byIcon(Icons.cloud_download_outlined), findsOneWidget);
    final button = tester.widget<TextButton>(
      find.byKey(const ValueKey('eh_import_button')),
    );
    expect(button.onPressed, isNotNull);
  });

  testWidgets('流程抛错时也必须退出忙碌态，不能把按钮永久锁死', (tester) async {
    await tester.pumpWidget(
      _host((report) async => throw StateError('boom')),
    );
    await tester.pump();

    await tester.tap(find.byKey(const ValueKey('eh_import_button')));
    await tester.pump();

    // 错误被上报而不是变成未处理异步异常；同时忙碌态必须收干净。
    expect(tester.takeException(), isA<StateError>());
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('eh_import_spinner')), findsNothing);
    final button = tester.widget<TextButton>(
      find.byKey(const ValueKey('eh_import_button')),
    );
    expect(button.onPressed, isNotNull, reason: '失败后用户必须能重试');
  });

  testWidgets('等待中离开页面不报错（timer 已取消）', (tester) async {
    final gate = Completer<void>();
    await tester.pumpWidget(
      _host((report) {
        report('读取刮削结果…');
        return gate.future;
      }),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('eh_import_button')));
    await tester.pump();

    // 卸载组件，之后 timer 到点不应触发 setState。
    await tester.pumpWidget(const SizedBox());
    await tester.pump(const Duration(seconds: 2));
    expect(tester.takeException(), isNull);

    gate.complete();
    await tester.pump();
  });
}
