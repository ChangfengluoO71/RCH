import 'package:app/store/cloud115_bt_monitor.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:flutter/material.dart';

class ExitWorkDialog extends StatefulWidget {
  const ExitWorkDialog({
    super.key,
    required this.tasks,
    required this.monitorSummary,
    this.monitorStatusUnknown = false,
    this.monitorIsPolling = false,
    this.hasActiveRemoteCoverWorkers = false,
    required this.prepareForExit,
  });

  final List<LongTaskSnapshot> tasks;
  final Cloud115MonitorSummary monitorSummary;
  final bool monitorStatusUnknown;
  final bool monitorIsPolling;
  final bool hasActiveRemoteCoverWorkers;
  final Future<ExitPreparationResult> Function() prepareForExit;

  @override
  State<ExitWorkDialog> createState() => _ExitWorkDialogState();
}

class _ExitWorkDialogState extends State<ExitWorkDialog> {
  bool _busy = false;
  String? _error;

  Future<void> _exit() async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final result = await widget.prepareForExit();
      if (!mounted) return;
      if (!result.completed) {
        final reasons = <String>[
          if (result.timedOut) '等待本地任务保存进度超时',
          if (result.failedLabels.isNotEmpty)
            '无法暂停：${result.failedLabels.join('、')}',
        ];
        setState(() {
          _error = reasons.isEmpty ? '部分本地任务尚未完成退出准备' : reasons.join('；');
          _busy = false;
        });
        return;
      }
      Navigator.of(context).pop(true);
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _error = '本地任务退出准备失败。请继续使用 RCH，或稍后重试。';
        _busy = false;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final unpreparable = widget.tasks
        .where((task) => !task.canPrepareForExit && !task.resumable)
        .map((task) => task.label)
        .toSet()
        .toList(growable: false);
    final resumable = widget.tasks
        .where((task) => task.resumable && !task.canPrepareForExit)
        .map((task) => task.label)
        .toSet()
        .toList(growable: false);
    final monitorCount = widget.monitorSummary.trackedCount;
    return AlertDialog(
      title: const Text('RCH 仍有任务'),
      content: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 520, maxHeight: 480),
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              for (final task in widget.tasks)
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  dense: true,
                  leading: const Icon(Icons.sync),
                  title: Text(
                    task.label,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                  ),
                  subtitle: Text(task.phase),
                ),
              if (widget.hasActiveRemoteCoverWorkers)
                const ListTile(
                  contentPadding: EdgeInsets.zero,
                  dense: true,
                  leading: Icon(Icons.image_search),
                  title: Text('远程封面处理'),
                  subtitle: Text('正在后台处理封面队列'),
                ),
              if (widget.monitorIsPolling)
                const Text('正在核对 115 云端任务；退出会中断本次本地核对，云端下载继续。'),
              if (monitorCount > 0) ...[
                const Divider(),
                Text(
                  '另有 $monitorCount 项 RCH 关联的 115 任务待只读核对。退出后本地轮询暂停；115 云端下载继续，下次打开 RCH 后恢复核对。',
                ),
              ],
              if (widget.monitorStatusUnknown) ...[
                if (monitorCount == 0) const Divider(),
                const Text(
                  '未能确认本地 115 监控状态，因此不能确认是否有待核对任务。退出后本地轮询会暂停；已接受的 115 云端下载不受影响，下次打开 RCH 后可继续核对。',
                ),
              ],
              if (resumable.isNotEmpty) ...[
                const SizedBox(height: 12),
                Text('以下任务已有本地检查点，退出后会在下次启动时按各自规则恢复：${resumable.join('、')}。'),
              ],
              if (unpreparable.isNotEmpty) ...[
                const SizedBox(height: 12),
                Text(
                  '以下任务没有安全的暂停检查点，退出时可能中断：${unpreparable.join('、')}。',
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
              ],
              if (_error != null) ...[
                const SizedBox(height: 12),
                Text(
                  _error!,
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
              ],
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: _busy ? null : () => Navigator.of(context).pop(false),
          child: const Text('继续使用 RCH'),
        ),
        FilledButton(
          onPressed: _busy ? null : _exit,
          child: _busy
              ? const SizedBox(
                  width: 18,
                  height: 18,
                  child: CircularProgressIndicator(strokeWidth: 2),
                )
              : const Text('退出并暂停可暂停任务'),
        ),
      ],
    );
  }
}

/// First-exit (and reusable) choice for the desktop window close behavior.
/// Pops [DesktopExitBehavior.tray] or [DesktopExitBehavior.direct], or null
/// when the user cancels.
class DesktopExitBehaviorDialog extends StatelessWidget {
  const DesktopExitBehaviorDialog({super.key});

  static const String trayValue = 'tray';
  static const String directValue = 'exit';

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return AlertDialog(
      key: const ValueKey('desktop-exit-behavior-dialog'),
      icon: const Icon(Icons.power_settings_new_outlined),
      title: const Text('选择关闭窗口的方式'),
      content: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 500),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('这是你第一次退出 RCH，请选择以后关闭主窗口时的行为，之后可在「设置 → 外观与布局 → 退出行为」中修改。'),
            const SizedBox(height: 12),
            _ExitOptionCard(
              icon: Icons.minimize_outlined,
              title: '退出到托盘',
              description: '隐藏主窗口并保留系统托盘图标，扫描、封面、监控等桌面后台任务继续以低占用运行；点击托盘图标可恢复窗口或从托盘完全退出。',
              onTap: () => Navigator.of(context).pop(trayValue),
            ),
            const SizedBox(height: 8),
            _ExitOptionCard(
              icon: Icons.power_settings_new,
              title: '直接退出',
              description: '结束 RCH。如果仍有正在运行的本地任务，会先提示确认并暂停可暂停的任务。',
              onTap: () => Navigator.of(context).pop(directValue),
            ),
            const SizedBox(height: 6),
            Text(
              '可在设置中随时更改。',
              style: theme.textTheme.bodySmall?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          key: const ValueKey('desktop-exit-cancel'),
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('取消'),
        ),
      ],
    );
  }
}

class _ExitOptionCard extends StatelessWidget {
  const _ExitOptionCard({
    required this.icon,
    required this.title,
    required this.description,
    required this.onTap,
  });

  final IconData icon;
  final String title;
  final String description;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final key = title == '退出到托盘' ? 'desktop-exit-choose-tray' : 'desktop-exit-choose-direct';
    return Material(
      color: theme.colorScheme.surfaceContainerLow,
      borderRadius: BorderRadius.circular(12),
      child: InkWell(
        key: ValueKey(key),
        borderRadius: BorderRadius.circular(12),
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(icon, color: theme.colorScheme.primary),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(title, style: theme.textTheme.titleSmall?.copyWith(fontWeight: FontWeight.w600)),
                    const SizedBox(height: 3),
                    Text(description, style: theme.textTheme.bodySmall?.copyWith(color: theme.colorScheme.onSurfaceVariant)),
                  ],
                ),
              ),
              const Icon(Icons.chevron_right, size: 20),
            ],
          ),
        ),
      ),
    );
  }
}
