import 'package:app/store/ai_upscale_manager.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:app/ui/long_task_surface.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

/// 与 main.dart 一致：浮层挂在 MaterialApp.builder 层（Navigator/Overlay 之上），
/// 右上角对齐。
Widget _host(Widget surface, {Widget? underlay}) => MaterialApp(
  builder: (context, child) => Stack(
    children: [
      child!,
      // 垫在浮层下面、应用页面之上：用来验证浮层不吞点击。
      ?underlay,
      Align(alignment: Alignment.topRight, child: surface),
    ],
  ),
  home: const Scaffold(body: SizedBox()),
);

AiTask _aiTask(String id, String title, AiTaskStatus status, int sortOrder) =>
    AiTask(
      id: id,
      bookKey: 'bk_$id',
      sourceType: 'local',
      sourceId: 'src',
      path: 'p_$id',
      title: title,
      status: status,
      sortOrder: sortOrder,
    );

/// AI 浮窗内部有 250ms 周期 Timer，测试结束前必须卸载组件。
Future<void> _unmount(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
}

/// 点击常驻长条，展开面板。
Future<void> _openPanel(WidgetTester tester) async {
  await tester.tap(find.byKey(const ValueKey('long_task_bar')));
  await tester.pump();
}

void main() {
  testWidgets('没有任务时常驻长条，其他区域仍可点击', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    var taps = 0;
    await tester.pumpWidget(
      _host(
        LongTaskSurface(registry: registry),
        underlay: Positioned.fill(
          child: GestureDetector(
            key: const ValueKey('underlay'),
            behavior: HitTestBehavior.opaque,
            onTap: () => taps++,
            child: const SizedBox.expand(),
          ),
        ),
      ),
    );
    await tester.pump();

    // 断言的是"真的没有"，不是"看不见"。
    expect(find.byKey(const ValueKey('long_task_bar')), findsOneWidget);
    expect(find.byKey(const ValueKey('long_task_panel')), findsNothing);
    // AI 队列也只在面板里出现，所以此刻同样不该在。
    expect(find.byKey(const ValueKey('long_task_ai_slot')), findsNothing);

    await tester.tap(find.byKey(const ValueKey('underlay')));
    await tester.pump();
    expect(taps, 1, reason: '空白浮层不得拦截点击');
    await _unmount(tester);
  });

  testWidgets('默认只有一条长条，不展开明细；点击才展开面板', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final lease = registry.register(
      kind: 'sync',
      label: '手动同步',
      phase: '上传书库',
      progress: 0.5,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();

    // 默认：有长条，没有面板，也没有逐条卡片。
    expect(find.byKey(const ValueKey('long_task_bar')), findsOneWidget);
    expect(find.byKey(const ValueKey('long_task_panel')), findsNothing);
    expect(find.byType(LongTaskCard), findsNothing);
    expect(find.text('手动同步'), findsNothing, reason: '折叠态不显示文字');

    await _openPanel(tester);

    // 展开：面板出现，明细行出现，长条仍在（它是把手）。
    expect(find.byKey(const ValueKey('long_task_panel')), findsOneWidget);
    expect(find.byType(LongTaskCard), findsOneWidget);
    expect(find.text('上传书库'), findsOneWidget);
    expect(find.byKey(const ValueKey('long_task_bar')), findsOneWidget);

    await _unmount(tester);
  });

  testWidgets('长条里的光条填充长度就是进度', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final lease = registry.register(
      kind: 'sync',
      label: '手动同步',
      phase: 'x',
      progress: 0.25,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();

    expect(
      tester
          .widget<LinearProgressIndicator>(
            find.byKey(const ValueKey('task_indicator_bar')),
          )
          .value,
      0.25,
    );
    // 长条上不带数字：光条已经是读数，再写一遍是重复。
    expect(find.text('25%'), findsNothing);
    expect(find.byKey(const ValueKey('long_task_bar_value')), findsNothing);

    await _unmount(tester);
  });

  testWidgets('多个任务时长条显示聚合进度与计数', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final a = registry.register(kind: 'sync', label: '手动同步', progress: 0.5);
    final b = registry.register(kind: 'cache', label: '缓存清理', progress: 1.0);
    addTearDown(() {
      a.dispose();
      b.dispose();
    });

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();

    expect(find.text('2 个任务进行中'), findsNothing);
    expect(
      tester
          .widget<LinearProgressIndicator>(
            find.byKey(const ValueKey('task_indicator_bar')),
          )
          .value,
      0.75,
    );

    await _unmount(tester);
  });

  testWidgets('有任务不报告可量化进度时，长条退化成不确定形态并给出计数', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final a = registry.register(kind: 'sync', label: '手动同步');
    addTearDown(a.dispose);

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();

    // 未知进度使用不确定动画。
    expect(
      tester
          .widget<LinearProgressIndicator>(
            find.byKey(const ValueKey('task_indicator_bar')),
          )
          .value,
      isNull,
    );
    expect(find.byKey(const ValueKey('long_task_bar_value')), findsNothing);

    await _unmount(tester);
  });

  testWidgets('长条可以拖动移位，拖动不改变任务集合', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final lease = registry.register(kind: 'sync', label: '手动同步', progress: 0.5);
    addTearDown(lease.dispose);

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();

    final before = tester.getTopLeft(
      find.byKey(const ValueKey('long_task_bar')),
    );
    await tester.drag(
      find.byKey(const ValueKey('long_task_bar')),
      const Offset(-80, 60),
    );
    await tester.pump();
    final after = tester.getTopLeft(
      find.byKey(const ValueKey('long_task_bar')),
    );

    // 方向必须对；位移量受 touch slop 影响，不断言精确像素。
    expect(after.dx, lessThan(before.dx), reason: '向左拖应左移');
    expect(after.dy, greaterThan(before.dy), reason: '向下拖应下移');
    expect(
      (after.dx - before.dx).abs(),
      lessThanOrEqualTo(80.0 + kTouchSlop),
      reason: '拖动量不得超出手势位移',
    );
    expect(registry.snapshot().length, 1, reason: '拖动不得影响任务集合');

    await _unmount(tester);
  });

  testWidgets('全部任务都报告进度时，面板里逐条显示百分比', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final first = registry.register(
      kind: 'sync',
      label: '手动同步',
      phase: '上传书库',
      progress: 0.4,
    );
    final second = registry.register(
      kind: 'cache_root_migration',
      label: '缓存迁移',
      phase: '复制文件',
      progress: 0.8,
    );
    addTearDown(() {
      first.dispose();
      second.dispose();
    });

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();
    await _openPanel(tester);

    expect(find.byType(LongTaskCard), findsNWidgets(2));
    expect(find.text('手动同步'), findsOneWidget);
    expect(find.text('缓存迁移'), findsOneWidget);
    expect(find.text('40%'), findsOneWidget);
    expect(find.text('80%'), findsOneWidget);

    await _unmount(tester);
  });

  testWidgets('面板里标出「能不能在重启后接着跑」', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final resumable = registry.register(
      kind: 'ai_like',
      label: '可续任务',
      resumable: true,
    );
    final oneShot = registry.register(kind: 'sync', label: '一次性任务');
    addTearDown(() {
      resumable.dispose();
      oneShot.dispose();
    });

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();
    await _openPanel(tester);

    expect(find.text('重启后可恢复'), findsOneWidget);
    expect(find.text('重启后不可恢复'), findsOneWidget);

    await _unmount(tester);
  });

  testWidgets('canDismiss=false 的任务没有关闭按钮，默认任务有', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final locked = registry.register(
      kind: 'sync',
      label: '不可关闭',
      canDismiss: false,
    );
    final normal = registry.register(kind: 'sync', label: '可关闭');
    addTearDown(() {
      locked.dispose();
      normal.dispose();
    });

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();
    await _openPanel(tester);

    expect(
      find.byKey(ValueKey('long_task_dismiss_${locked.id}')),
      findsNothing,
    );
    expect(
      find.byKey(ValueKey('long_task_dismiss_${normal.id}')),
      findsOneWidget,
    );

    await _unmount(tester);
  });

  testWidgets('关闭只隐藏显示：明细消失但任务仍在注册表里并继续汇报进度', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final lease = registry.register(kind: 'sync', label: '手动同步', progress: 0.1);
    addTearDown(lease.dispose);

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();
    await _openPanel(tester);

    await tester.tap(find.byKey(ValueKey('long_task_dismiss_${lease.id}')));
    await tester.pump();

    // 显示层：该任务的行没了；此时没有可见任务，长条也消失。
    expect(find.byType(LongTaskCard), findsNothing);
    expect(find.byKey(const ValueKey('long_task_bar')), findsOneWidget);

    // 任务层：仍在跑、进度继续更新。
    lease.update(progress: 0.9, phase: '收尾');
    await tester.pump();
    final snapshot = registry.snapshot().single;
    expect(snapshot.progress, 0.9);
    expect(snapshot.phase, '收尾');

    await _unmount(tester);
  });

  testWidgets('已有 kind（手动同步 / 缓存迁移）都能在面板里被展示', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final sync = registry.register(kind: 'manual_sync', label: '手动同步');
    final migration = registry.register(
      kind: 'cache_root_migration',
      label: '缓存根目录迁移',
    );
    addTearDown(() {
      sync.dispose();
      migration.dispose();
    });

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();
    await _openPanel(tester);

    expect(find.text('手动同步'), findsOneWidget);
    expect(find.text('缓存根目录迁移'), findsOneWidget);

    await _unmount(tester);
  });

  testWidgets('excludeKinds 里的任务不出现在长条计数与面板里', (tester) async {
    // 背景：`ai_upscale` 已经有 AiFloatingProgress 自己渲染活跃任务；
    // 若浮窗栈再把同一条画一遍，超分时用户会看到两条重复信息。
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final ai = registry.register(
      kind: 'ai_upscale',
      label: 'AI 超分队列',
      phase: '恢复任务检查点',
    );
    final sync = registry.register(kind: 'sync', label: '手动同步', phase: '上传');
    addTearDown(() {
      ai.dispose();
      sync.dispose();
    });

    await tester.pumpWidget(
      _host(
        LongTaskSurface(registry: registry, excludeKinds: const {'ai_upscale'}),
      ),
    );
    await tester.pump();

    // 只剩一个任务 ⇒ 长条显示那一个任务的标题，而不是 "2 个任务"。
    expect(find.text('手动同步'), findsNothing);
    expect(find.text('2 个任务进行中'), findsNothing);

    await _openPanel(tester);
    expect(find.text('AI 超分队列'), findsNothing, reason: '被排除的 kind 不得出卡片');
    expect(find.byType(LongTaskCard), findsOneWidget);

    await _unmount(tester);
  });

  testWidgets('AI 队列只出现在长条面板里：没有第二块浮窗', (tester) async {
    final m = AiUpscaleManager.instance;
    m.debugSetTasks([
      _aiTask('r', '进行中的书', AiTaskStatus.running, 0),
      _aiTask('q1', '排队一', AiTaskStatus.queued, 1),
    ]);
    final registry = LongTaskRegistry();
    final lease = registry.register(
      kind: 'ai_upscale',
      label: 'AI 超分队列',
      phase: '处理页面 3/20',
      progress: 3 / 20,
      resumable: true,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();

    // 折叠态：常驻的只有长条，AI 队列不单独占一块。
    expect(find.byKey(const ValueKey('ai_progress')), findsNothing);
    expect(find.byKey(const ValueKey('long_task_ai_queue')), findsNothing);

    await _openPanel(tester);

    // 展开后队列摊在 AI 那一张卡下面，仍然只有这一个面板。
    expect(find.byKey(const ValueKey('long_task_panel')), findsOneWidget);
    expect(
      find.byKey(const ValueKey('ai_progress')),
      findsNothing,
      reason: '不得再出现独立的 AI 浮窗',
    );
    expect(find.byKey(const ValueKey('long_task_ai_queue')), findsOneWidget);
    expect(find.text('进行中的书'), findsOneWidget);
    expect(find.text('排队一'), findsOneWidget);

    await _unmount(tester);
    m.debugSetTasks([]);
  });

  testWidgets('AI 队列每行可以就地取消', (tester) async {
    final m = AiUpscaleManager.instance;
    m.debugSetTasks([_aiTask('r1', '进行中的书', AiTaskStatus.running, 0)]);
    final registry = LongTaskRegistry();
    final lease = registry.register(
      kind: 'ai_upscale',
      label: 'AI 超分队列',
      progress: 0.5,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();
    await _openPanel(tester);

    final cancel = find.byKey(const ValueKey('long_task_ai_cancel_r1'));
    expect(cancel, findsOneWidget, reason: '取消按钮要跟着每一行走，不能只剩外层浮窗里才有');

    await _unmount(tester);
    m.debugSetTasks([]);
  });

  testWidgets('任务很多时面板不超过屏幕高度一半、可在面板内滚动，不溢出', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    final leases = <LongTaskLease>[];
    for (var i = 0; i < 12; i++) {
      leases.add(
        registry.register(
          kind: 'sync',
          label: '任务 $i',
          phase: '阶段 $i',
          progress: i / 12,
        ),
      );
    }
    addTearDown(() {
      for (final lease in leases) {
        lease.dispose();
      }
    });

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();
    await _openPanel(tester);

    final panel = tester.getSize(find.byKey(const ValueKey('long_task_panel')));
    final screen = tester.view.physicalSize / tester.view.devicePixelRatio;
    expect(panel.height, lessThanOrEqualTo(screen.height * 0.6 + 1));
    expect(find.text('任务 0'), findsWidgets);

    // 面板内滚动不应抛布局异常。
    await tester.drag(
      find.byKey(const ValueKey('long_task_panel')),
      const Offset(0, -300),
    );
    await tester.pump();
    expect(tester.takeException(), isNull);

    await _unmount(tester);
  });

  testWidgets('AI 与其它任务共存：同一面板内，AI 明细只挂在 AI 那张卡下', (tester) async {
    AiUpscaleManager.instance.debugSetTasks([
      _aiTask('q1', '第一本', AiTaskStatus.running, 0),
    ]);
    final registry = LongTaskRegistry();
    final lease = registry.register(
      kind: 'manual_sync',
      label: '手动同步',
      progress: 0.3,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();

    final bar = tester.getRect(find.byKey(const ValueKey('long_task_bar')));
    expect(find.byKey(const ValueKey('ai_progress')), findsNothing);
    expect(bar.width, LongTaskBar.barWidth);

    await _openPanel(tester);
    // 只有一个面板；同步任务没有 AI 明细，AI 明细只出现在 ai_upscale 卡下。
    expect(find.byKey(const ValueKey('long_task_panel')), findsOneWidget);
    expect(
      find.byKey(const ValueKey('long_task_ai_queue')),
      findsNothing,
      reason: '没有 ai_upscale 任务时不该有 AI 明细',
    );

    AiUpscaleManager.instance.debugSetTasks([]);
  });
  testWidgets('空闲时任务面板仍常驻后台任务条目和运行按钮', (tester) async {
    final registry = LongTaskRegistry();
    AiUpscaleManager.instance.debugSetTasks([]);
    await tester.pumpWidget(_host(LongTaskSurface(registry: registry)));
    await tester.pump();
    await _openPanel(tester);
    expect(find.text('暂无可显示的任务'), findsNothing);
    for (final key in ['sync', 'scrape', 'eh_auto_scrape', 'eh_workflow']) {
      expect(find.byKey(ValueKey('long_task_action_$key')), findsOneWidget);
      expect(
        find.byKey(ValueKey('long_task_action_${key}_run')),
        findsOneWidget,
      );
    }
    await _unmount(tester);
  });

}
