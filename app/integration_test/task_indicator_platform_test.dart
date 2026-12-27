import 'package:app/store/long_task_registry.dart';
import 'package:app/ui/long_task_surface.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  testWidgets('real platform indicator: idle, active, details, circle', (
    tester,
  ) async {
    final registry = LongTaskRegistry();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Align(
            alignment: Alignment.topRight,
            child: LongTaskSurface(registry: registry),
          ),
        ),
      ),
    );
    expect(find.byKey(const ValueKey('task_indicator_bar')), findsOneWidget);
    final lease = registry.register(kind: 'sync', label: '测试任务', progress: 0.4);
    await tester.pump();
    expect(
      tester
          .widget<LinearProgressIndicator>(
            find.byKey(const ValueKey('task_indicator_bar')),
          )
          .value,
      0.4,
    );
    await tester.tap(find.byKey(const ValueKey('long_task_bar')));
    await tester.pump();
    expect(find.text('测试任务'), findsOneWidget);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: LongTaskSurface(registry: registry, style: 'circle'),
        ),
      ),
    );
    await tester.pump();
    expect(
      tester
          .widget<CircularProgressIndicator>(
            find.byKey(const ValueKey('task_indicator_circle')),
          )
          .value,
      0.4,
    );
    lease.dispose();
    await tester.pumpWidget(const SizedBox());
  });
}
