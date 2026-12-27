import 'dart:async';

import 'package:app/store/long_task_registry.dart';

/// 让「跑完了」这件事在浮层上多留一会儿。
///
/// 为什么需要：一轮每日扫描结束时人通常不在看屏幕，任务一结束卡片就没了，
/// 结果只剩在 EH 面板里 —— 而那正是他当时不会去翻的地方。
///
/// 失败态不自动收起：它需要被看见，而不是在没人注意的时候静静消失。
class EhDailyResultRetention {
  EhDailyResultRetention({
    required this.registry,
    this.holdFor = const Duration(seconds: 30),
  });

  final LongTaskRegistry registry;

  /// 成功/取消的结果停留多久。
  final Duration holdFor;

  LongTaskLease? _lease;
  Timer? _timer;

  /// 关掉之后 [show] 什么都不做。
  ///
  /// 给测试用：真实的 30 秒定时器会让 widget 测试在结束时抱怨
  /// "A Timer is still pending"。这个类的行为另有针对性的单测。
  bool enabled = true;

  /// 当前是否正显示一条结果（测试与调用方用来判断能不能显示下一条）。
  bool get visible => _lease != null;

  /// 显示一条终态结果，替换上一条。
  ///
  /// [keepUntilDismissed] 为 true 时不排定时器，只能由用户关掉
  /// 或下一轮开始时替换。
  void show({
    required String kind,
    required String label,
    required String phase,
    required bool keepUntilDismissed,
    double? progress,
  }) {
    if (!enabled) return;
    clear();
    _lease = registry.tryRegister(
      kind: kind,
      label: label,
      phase: phase,
      progress: progress,
      active: false,
    );
    if (_lease == null) return;
    if (!keepUntilDismissed) {
      _timer = Timer(holdFor, clear);
    }
  }

  /// 收起当前结果（下一轮开始、用户关掉、或到时）。
  void clear() {
    _timer?.cancel();
    _timer = null;
    _lease?.dispose();
    _lease = null;
  }
}
