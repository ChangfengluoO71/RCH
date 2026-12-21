import 'package:app/store/eh_daily_result_retention.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

/// 用 `testWidgets` 而不是 `test`：它跑在 fake async 区里，
/// `tester.pump(duration)` 能直接推进定时器，不用额外引 fake_async 依赖。
void main() {
  late LongTaskRegistry registry;
  late EhDailyResultRetention retention;

  setUp(() {
    registry = LongTaskRegistry();
    retention = EhDailyResultRetention(
      registry: registry,
      holdFor: const Duration(seconds: 30),
    );
  });

  tearDown(() => retention.clear());

  void show({bool keepUntilDismissed = false, String phase = '已保存 3 个种子'}) {
    retention.show(
      kind: 'eh_daily_result',
      label: 'EH 每日订阅',
      phase: phase,
      progress: 1,
      keepUntilDismissed: keepUntilDismissed,
    );
  }

  Future<void> mount(WidgetTester tester) =>
      tester.pumpWidget(const MaterialApp(home: SizedBox()));

  testWidgets('成功结果会出现在浮层上', (tester) async {
    await mount(tester);
    show();
    expect(retention.visible, isTrue);
    expect(registry.snapshot().single.phase, '已保存 3 个种子');
    expect(registry.activeSnapshot(), isEmpty, reason: '完成结果只是历史展示，不是后台工作');
    retention.clear(); // 收掉 30 秒定时器，否则测试结束时会报 pending timer
  });

  testWidgets('30 秒后自动收起', (tester) async {
    await mount(tester);
    show();

    await tester.pump(const Duration(seconds: 29));
    expect(retention.visible, isTrue, reason: '还不到 30 秒不该收');

    await tester.pump(const Duration(seconds: 2));
    expect(retention.visible, isFalse);
    expect(registry.snapshot(), isEmpty);
  });

  testWidgets('失败结果不自动收起，只能由用户关掉', (tester) async {
    await mount(tester);
    show(keepUntilDismissed: true, phase: 'cookie 已过期');
    expect(registry.activeSnapshot(), isEmpty, reason: '失败结果不是活动工作');

    await tester.pump(const Duration(minutes: 10));
    expect(retention.visible, isTrue, reason: '失败不该在没人注意时静静消失');

    retention.clear();
    expect(registry.snapshot(), isEmpty);
  });

  testWidgets('下一轮开始时替换上一条，不会在浮层里堆一排旧结果', (tester) async {
    await mount(tester);
    show(phase: '旧结果');
    await tester.pump(const Duration(seconds: 5));
    show(phase: '新结果');

    final snapshots = registry.snapshot();
    expect(snapshots, hasLength(1));
    expect(snapshots.single.phase, '新结果');

    // 旧结果留下的定时器必须被取消，否则会在新结果身上提前开火。
    await tester.pump(const Duration(seconds: 26));
    expect(retention.visible, isTrue, reason: '老的 30 秒计时不该把新结果收掉');

    await tester.pump(const Duration(seconds: 5));
    expect(retention.visible, isFalse);
  });

  testWidgets('失败结果可以被下一条成功结果正常替换', (tester) async {
    await mount(tester);
    show(keepUntilDismissed: true, phase: '失败');
    show(phase: '已保存 1 个种子');
    expect(registry.snapshot().single.phase, '已保存 1 个种子');
    retention.clear();
  });

  testWidgets('clear 可重复调用', (tester) async {
    await mount(tester);
    show();
    retention.clear();
    retention.clear();
    expect(registry.snapshot(), isEmpty);
    expect(retention.visible, isFalse);
  });
}
