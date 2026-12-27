import 'package:app/store/long_task_registry.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/long_task_surface.dart';
import 'package:flutter/material.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('paused leases remain visible but are not active until resumed', () {
    final registry = LongTaskRegistry();
    final lease = registry.register(kind: 'scan', label: 'scan');
    expect(registry.activeSnapshot(), hasLength(1));
    lease.setActive(false);
    expect(registry.snapshot(), hasLength(1));
    expect(registry.activeSnapshot(), isEmpty);
    lease.setActive(true);
    expect(registry.activeSnapshot(), hasLength(1));
    lease.dispose();
    expect(registry.activeSnapshot(), isEmpty);
  });
  test('indicator style persists and defaults safely', () {
    expect(AppSettings.fromJson({}).taskIndicatorStyle, 'bar');
    expect(
      AppSettings.fromJson({'taskIndicatorStyle': 'bad'}).taskIndicatorStyle,
      'bar',
    );
    final settings = AppSettings(taskIndicatorStyle: 'circle');
    expect(
      AppSettings.fromJson(settings.toJson()).taskIndicatorStyle,
      'circle',
    );
  });
  for (final platform in [TargetPlatform.android, TargetPlatform.windows]) {
    testWidgets('$platform circle and bar show activity and unknown progress', (
      tester,
    ) async {
      debugDefaultTargetPlatformOverride = platform;
      addTearDown(() => debugDefaultTargetPlatformOverride = null);
      final registry = LongTaskRegistry();
      final first = registry.register(kind: 'a', label: 'a', progress: 0.2);
      final second = registry.register(kind: 'b', label: 'b', progress: 0.8);
      await tester.pumpWidget(
        MaterialApp(
          home: LongTaskSurface(registry: registry, style: 'circle'),
        ),
      );
      expect(
        tester
            .widget<CircularProgressIndicator>(
              find.byKey(const ValueKey('task_indicator_circle')),
            )
            .value,
        closeTo(0.5, 0.0001),
      );
      second.dispose();
      first.dispose();
      final unknown = registry.register(kind: 'a', label: 'a');
      await tester.pump();
      expect(
        tester
            .widget<CircularProgressIndicator>(
              find.byKey(const ValueKey('task_indicator_circle')),
            )
            .value,
        isNull,
      );
      unknown.dispose();
      await tester.pumpWidget(const SizedBox());
      debugDefaultTargetPlatformOverride = null;
    });
  }
  test('unknown monitor does not prove active work', () {
    expect(
      shouldPromptBeforeExit(
        hasActiveTasks: false,
        hasActiveMonitorPolling: false,
        monitorStatusKnown: false,
      ),
      isFalse,
    );
  });
  testWidgets('idle surface remains visible without text', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(body: LongTaskSurface(registry: LongTaskRegistry())),
      ),
    );
    expect(find.byKey(const ValueKey('long_task_bar')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('long_task_bar')),
        matching: find.byType(Text),
      ),
      findsNothing,
    );
  });
}
