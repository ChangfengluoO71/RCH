import 'package:app/store/ai_upscale_manager.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:flutter/material.dart';

/// 全局长任务浮层。
///
/// 形状按「常驻一小条、点开才看细节」设计：
///
/// * **折叠态**是一条薄长条，默认挤在右上角。长条内部有一条光条，
///   光条填充到多长就是整体进度（刻意不再叠一个百分比文字）。
/// * **点击**（不是悬停、不是自动）展开一个面板，逐条列出每个任务的
///   阶段、进度、以及它**能不能在重启后接着跑**。
/// * **可拖动**：整条/整块可以拖到别的位置，位置只在本会话内记住。
///
/// 只做显示层：不注册任务、不取消任务、不影响任何任务的生命周期。
/// 关闭一个任务的显示只是把它从本次会话的显示里隐藏，
/// 任务本身仍在 [LongTaskRegistry] 里继续跑。
class LongTaskSurface extends StatefulWidget {
  const LongTaskSurface({
    super.key,
    this.registry,
    this.excludeKinds = const <String>{},
    this.style = 'bar',
  });

  /// 默认读全局单例；测试可注入独立实例。
  final LongTaskRegistry? registry;
  final String style;

  /// 不在本浮层里渲染的任务 kind。
  ///
  /// 为什么需要：某些 kind 已经有自己的专属 UI，在注册表里再画一遍
  /// 会变成两条重复信息。典型例子：`ai_upscale` 对应 [AiFloatingProgress]
  /// （它自己就渲染活跃 AI 任务）。
  final Set<String> excludeKinds;

  @override
  State<LongTaskSurface> createState() => _LongTaskSurfaceState();
}

class _LongTaskSurfaceState extends State<LongTaskSurface> {
  /// 被用户关闭（仅隐藏）的任务 id。
  final Set<int> _dismissed = <int>{};

  /// 面板是否展开。默认不展开 —— 常驻的只有那一条。
  bool _panelOpen = false;

  /// 拖动偏移（只在本会话内记住，不持久化）。
  Offset _drag = Offset.zero;

  LongTaskRegistry get _registry =>
      widget.registry ?? LongTaskRegistry.instance;

  void _dismiss(int id) {
    // 只隐藏显示，不调用任何取消接口：任务本身不受影响。
    setState(() => _dismissed.add(id));
  }

  void _onPanUpdate(DragUpdateDetails details) {
    setState(() => _drag += details.delta);
  }

  /// 面板高度上限：不超过屏幕 60%，且不超过 420。
  /// 任务再多也不能铺满整屏遮住应用（超出则在面板内滚动）。
  double _panelMaxHeight(BuildContext context) {
    final screenHeight = MediaQuery.sizeOf(context).height;
    final cap = screenHeight > 0 ? screenHeight * 0.6 : 420.0;
    return cap < 420 ? cap : 420;
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: _registry,
      builder: (context, _) {
        final tasks = _registry.snapshot();
        final liveIds = {for (final task in tasks) task.id};
        // 任务结束后 id 不会复用，顺手清掉失效的显示状态。
        _dismissed.retainWhere(liveIds.contains);
        final visible = tasks
            .where(
              (task) =>
                  !_dismissed.contains(task.id) &&
                  !widget.excludeKinds.contains(task.kind),
            )
            .toList(growable: false);

        // 用 Transform 而不是 Positioned：只改绘制位置、不改布局，
        // 拖完不会引起上层重排，点击区域也会跟着走。
        return Transform.translate(
          offset: _drag,
          child: Column(
            key: const ValueKey('long_task_surface'),
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.end,
            children: [
              GestureDetector(
                onPanUpdate: _onPanUpdate,
                child: LongTaskBar(
                  tasks: _registry
                      .activeSnapshot()
                      .where((task) => !widget.excludeKinds.contains(task.kind))
                      .toList(growable: false),
                  expanded: _panelOpen,
                  style: widget.style,
                  onTap: () => setState(() => _panelOpen = !_panelOpen),
                ),
              ),
              if (_panelOpen) ...[
                const SizedBox(height: 8),
                if (visible.isNotEmpty)
                  LongTaskPanel(
                    tasks: visible,
                    onDismiss: _dismiss,
                    maxHeight: _panelMaxHeight(context),
                  )
                else
                  const Material(
                    child: Padding(
                      padding: EdgeInsets.all(12),
                      child: Text('暂无可显示的任务'),
                    ),
                  ),
              ],
            ],
          ),
        );
      },
    );
  }
}

/// 折叠态：一条薄长条，内含光条（填充长度 = 整体进度）。
///
/// 多个任务等权聚合；任一任务进度未知时显示不确定动画。
class LongTaskBar extends StatelessWidget {
  const LongTaskBar({
    super.key,
    required this.tasks,
    required this.expanded,
    required this.onTap,
    this.style = 'bar',
  });
  final List<LongTaskSnapshot> tasks;
  final bool expanded;
  final VoidCallback onTap;
  final String style;
  static const double barWidth = 84;
  static const double barHeight = 20;

  double? get aggregateProgress {
    if (tasks.isEmpty ||
        tasks.any((t) => t.progress == null || !t.progress!.isFinite)) {
      return null;
    }
    return tasks.fold<double>(
          0,
          (sum, t) => sum + t.progress!.clamp(0.0, 1.0),
        ) /
        tasks.length;
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final progress = aggregateProgress;
    final value = tasks.isEmpty ? 0.0 : progress;
    final circle = style == 'circle';
    return Semantics(
      button: true,
      label: tasks.isEmpty ? '暂无任务，查看详情' : '后台任务进度，查看详情',
      value: tasks.isEmpty
          ? '空闲'
          : progress == null
          ? '进度未知'
          : '${(progress * 100).round()}%',
      child: Material(
        key: const ValueKey('long_task_bar'),
        color: scheme.surfaceContainerHighest,
        elevation: 3,
        borderRadius: BorderRadius.circular(20),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          child: SizedBox(
            width: circle ? 32 : barWidth,
            height: circle ? 32 : barHeight,
            child: Center(
              child: circle
                  ? SizedBox(
                      width: 20,
                      height: 20,
                      child: CircularProgressIndicator(
                        key: const ValueKey('task_indicator_circle'),
                        value: value,
                        strokeWidth: 3,
                      ),
                    )
                  : Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      child: ClipRRect(
                        borderRadius: BorderRadius.circular(5),
                        child: LinearProgressIndicator(
                          key: const ValueKey('task_indicator_bar'),
                          value: value,
                          minHeight: 4,
                        ),
                      ),
                    ),
            ),
          ),
        ),
      ),
    );
  }
}

/// 展开态：逐条列出任务的阶段、进度，以及**重启后能不能接着跑**。
/// 长条面板里 AI 超分那张卡下面的排队明细。
///
/// 这里是**唯一**展示 AI 队列的地方 —— 取消按钮跟着每一行走，
/// 不再需要外部那套独立浮窗。
class _AiQueueRows extends StatelessWidget {
  const _AiQueueRows();

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return AnimatedBuilder(
      animation: AiUpscaleManager.instance,
      builder: (context, _) {
        final active = AiUpscaleManager.instance.activeTasks;
        if (active.isEmpty) return const SizedBox.shrink();
        return Padding(
          key: const ValueKey('long_task_ai_queue'),
          padding: const EdgeInsets.only(left: 12, right: 12, bottom: 8),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              for (final task in active)
                Padding(
                  padding: const EdgeInsets.only(top: 4),
                  child: Row(
                    children: [
                      Expanded(
                        child: Text(
                          task.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: scheme.onSurfaceVariant,
                            fontSize: 11,
                          ),
                        ),
                      ),
                      Text(
                        task.total > 0
                            ? '${task.done}/${task.total}'
                            : task.status.name,
                        style: TextStyle(
                          color: scheme.onSurfaceVariant,
                          fontSize: 11,
                        ),
                      ),
                      const SizedBox(width: 8),
                      InkWell(
                        key: ValueKey('long_task_ai_cancel_${task.id}'),
                        onTap: () => AiUpscaleManager.instance.cancel(task.id),
                        child: Text(
                          '取消',
                          style: TextStyle(color: scheme.error, fontSize: 11),
                        ),
                      ),
                    ],
                  ),
                ),
            ],
          ),
        );
      },
    );
  }
}

class LongTaskPanel extends StatelessWidget {
  const LongTaskPanel({
    super.key,
    required this.tasks,
    required this.onDismiss,
    this.maxHeight = 420,
  });

  final List<LongTaskSnapshot> tasks;
  final void Function(int id) onDismiss;
  final double maxHeight;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return ConstrainedBox(
      constraints: BoxConstraints(maxWidth: 340, maxHeight: maxHeight),
      child: Material(
        key: const ValueKey('long_task_panel'),
        elevation: 8,
        borderRadius: BorderRadius.circular(12),
        color: scheme.surfaceContainerHighest,
        clipBehavior: Clip.antiAlias,
        child: SingleChildScrollView(
          padding: const EdgeInsets.symmetric(vertical: 6),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (var i = 0; i < tasks.length; i++) ...[
                if (i > 0) Divider(height: 1, color: scheme.outlineVariant),
                LongTaskCard(
                  key: ValueKey('long_task_card_${tasks[i].id}'),
                  task: tasks[i],
                  onDismiss: tasks[i].canDismiss
                      ? () => onDismiss(tasks[i].id)
                      : null,
                ),
                // AI 超分的排队明细直接摊在这张卡下面。
                // 以前它是面板外面**另一块**浮窗，同一个队列在同一屏里
                // 出现两次：上面一张「AI 超分队列」卡，下面又一块
                // 「AI 超分任务」。现在只有这一个面板。
                if (tasks[i].kind == 'ai_upscale') const _AiQueueRows(),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// 面板里的一行：标题、阶段、进度条、百分比、能否续跑、关闭。
class LongTaskCard extends StatelessWidget {
  const LongTaskCard({super.key, required this.task, this.onDismiss});

  final LongTaskSnapshot task;

  /// null 表示该任务不允许从浮层关闭（[LongTaskSnapshot.canDismiss] 为 false）。
  final VoidCallback? onDismiss;

  /// 重启后还能不能接着跑。这是「关闭」这个动作的代价提示：
  /// 可恢复的任务关掉只是暂时看不见，不可恢复的任务关掉就真的找不回来了。
  String get resumabilityHint => task.resumable ? '重启后可恢复' : '重启后不可恢复';

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final phase = task.phase.trim();
    final hintColor = task.resumable ? scheme.primary : scheme.error;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  task.label,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: scheme.onSurface,
                    fontWeight: FontWeight.w600,
                    fontSize: 13,
                  ),
                ),
              ),
              const SizedBox(width: 6),
              Text(
                resumabilityHint,
                key: ValueKey('long_task_resumable_${task.id}'),
                style: TextStyle(color: hintColor, fontSize: 10),
              ),
              if (onDismiss != null) _closeIcon(scheme),
            ],
          ),
          if (phase.isNotEmpty) ...[
            const SizedBox(height: 3),
            Text(
              phase,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: scheme.onSurfaceVariant, fontSize: 11),
            ),
          ],
          const SizedBox(height: 6),
          Row(
            children: [
              Expanded(child: _indicator(scheme)),
              const SizedBox(width: 8),
              Text(
                _progressText,
                style: TextStyle(color: scheme.onSurfaceVariant, fontSize: 11),
              ),
            ],
          ),
        ],
      ),
    );
  }

  String get _progressText {
    final progress = task.progress;
    if (progress == null) return '进行中';
    return '${(progress * 100).round()}%';
  }

  /// 有可量化进度就画条，没有就给静态状态图标
  /// （不用不定进度动画，避免无谓的持续重绘与测试不可 settle）。
  Widget _indicator(ColorScheme scheme) {
    final progress = task.progress;
    if (progress == null) {
      return Align(
        alignment: Alignment.centerLeft,
        child: Icon(
          Icons.hourglass_empty,
          key: ValueKey('long_task_progress_${task.id}'),
          size: 16,
          color: scheme.onSurfaceVariant,
        ),
      );
    }
    return LinearProgressIndicator(
      key: ValueKey('long_task_progress_${task.id}'),
      value: progress,
      minHeight: 4,
      backgroundColor: scheme.outlineVariant,
    );
  }

  Widget _closeIcon(ColorScheme scheme) {
    return Semantics(
      label: '关闭显示',
      button: true,
      child: InkWell(
        key: ValueKey('long_task_dismiss_${task.id}'),
        onTap: onDismiss,
        borderRadius: BorderRadius.circular(10),
        child: Padding(
          padding: const EdgeInsets.all(2),
          child: Icon(Icons.close, size: 15, color: scheme.onSurfaceVariant),
        ),
      ),
    );
  }
}
