import 'dart:async';

import 'package:flutter/foundation.dart';

typedef PrepareLongTaskForExit = Future<void> Function();

/// Unknown monitor status is not proof of active work.
bool shouldPromptBeforeExit({
  required bool hasActiveTasks,
  required bool hasActiveMonitorPolling,
  required bool monitorStatusKnown,
  bool? hasActiveNativeWork,
}) => hasActiveTasks || hasActiveMonitorPolling || hasActiveNativeWork == true;

/// Detects work that appeared after the initial exit snapshot. Native activity
/// is checked again while its admission barrier is still held.
bool exitRequestFoundNewActivity({
  required Set<int> initiallyKnownTaskIds,
  required Iterable<LongTaskSnapshot> currentTasks,
  required bool? initiallyKnownNativeActivity,
  required bool? currentNativeActivity,
}) =>
    currentTasks.any((task) => !initiallyKnownTaskIds.contains(task.id)) ||
    (currentNativeActivity == true && initiallyKnownNativeActivity != true);

/// Queries native activity and takes one confirming snapshot only after the
/// Dart-side activity callback says the app is idle. This narrows, but does
/// not atomically eliminate, a worker-start race after the final native read.
Future<bool?> queryNativeActivityForExit({
  required Future<bool?> Function() readNativeActivity,
  required bool Function() hasActiveDartWork,
}) async {
  var nativeActivity = await readNativeActivity();
  // Read Dart work after the await: a lease may have ended while the native
  // snapshot was in flight, making a confirming native read necessary.
  if (!hasActiveDartWork() && nativeActivity == false) {
    nativeActivity = await readNativeActivity();
  }
  return nativeActivity;
}

/// Serializes concurrent platform close requests. A second request is rejected
/// without running another dialog or preparation callback.
class ExitRequestGate {
  bool _inProgress = false;

  bool get inProgress => _inProgress;

  Future<T> run<T>({
    required T duplicateResult,
    required Future<T> Function() action,
  }) async {
    if (_inProgress) return duplicateResult;
    _inProgress = true;
    try {
      return await action();
    } finally {
      _inProgress = false;
    }
  }
}

class LongTaskSnapshot {
  const LongTaskSnapshot({
    required this.id,
    required this.kind,
    required this.label,
    required this.phase,
    required this.startedAt,
    required this.resumable,
    required this.canPrepareForExit,
    this.progress,
    this.canDismiss = true,
  });

  final int id;
  final String kind;
  final String label;
  final String phase;
  final DateTime startedAt;
  final bool resumable;
  final bool canPrepareForExit;

  /// 0..1 的完成度；null 表示该任务不报告可量化进度。
  final double? progress;

  /// 是否允许用户从浮窗关闭该任务的显示（关闭只隐藏，不影响任务本身）。
  final bool canDismiss;
}

class ExitPreparationResult {
  const ExitPreparationResult({
    required this.completed,
    required this.failedLabels,
    required this.unpreparedLabels,
    required this.timedOut,
  });

  final bool completed;
  final List<String> failedLabels;
  final List<String> unpreparedLabels;
  final bool timedOut;
}

class LongTaskRegistry extends ChangeNotifier {
  LongTaskRegistry();

  static final LongTaskRegistry instance = LongTaskRegistry();

  final Map<int, _LongTaskEntry> _entries = {};
  int _nextId = 1;
  int _exitBarrierCount = 0;
  Completer<void>? _admissionResumed;

  /// Prevents new tracked tasks from starting while an exit request is being
  /// decided. Existing leases remain visible and can finish normally.
  LongTaskExitBarrier beginExitBarrier() {
    if (_exitBarrierCount == 0) _admissionResumed = Completer<void>();
    _exitBarrierCount++;
    return LongTaskExitBarrier._(this);
  }

  void _releaseExitBarrier() {
    assert(_exitBarrierCount > 0);
    if (_exitBarrierCount > 0) _exitBarrierCount--;
    if (_exitBarrierCount == 0) {
      _admissionResumed?.complete();
      _admissionResumed = null;
    }
  }

  bool get exitBarrierActive => _exitBarrierCount > 0;

  /// Waits while an exit decision blocks task admission. Queue workers can
  /// resume normally if the user cancels the close request.
  Future<void> waitForAdmission() async {
    while (_exitBarrierCount > 0) {
      final resumed = _admissionResumed ??= Completer<void>();
      await resumed.future;
    }
  }

  /// 注册一个长任务。
  ///
  /// [label] 是用户在浮窗里看到的标题，[phase] 是可选的阶段文案，
  /// [progress] 是可选的 0..1 完成度。注册表只负责记录，不负责展示。
  LongTaskLease register({
    required String kind,
    required String label,
    String phase = '',
    bool resumable = false,
    PrepareLongTaskForExit? prepareForExit,
    double? progress,
    bool canDismiss = true,
    bool active = true,
  }) {
    final lease = tryRegister(
      kind: kind,
      label: label,
      phase: phase,
      resumable: resumable,
      prepareForExit: prepareForExit,
      progress: progress,
      canDismiss: canDismiss,
      active: active,
    );
    if (lease == null) {
      throw StateError('long task registration blocked during exit request');
    }
    return lease;
  }

  /// Returns null rather than starting work while an exit decision is active.
  /// Callers must check this before any side effect begins.
  LongTaskLease? tryRegister({
    required String kind,
    required String label,
    String phase = '',
    bool resumable = false,
    PrepareLongTaskForExit? prepareForExit,
    double? progress,
    bool canDismiss = true,
    bool active = true,
  }) {
    if (_exitBarrierCount > 0) return null;
    final normalizedKind = kind.trim();
    final normalizedLabel = label.trim();
    if (normalizedKind.isEmpty || normalizedLabel.isEmpty) {
      throw ArgumentError('kind and label must be non-empty');
    }
    final id = _nextId++;
    _entries[id] = _LongTaskEntry(
      id: id,
      kind: normalizedKind,
      label: normalizedLabel,
      phase: phase.trim(),
      startedAt: DateTime.now(),
      resumable: resumable,
      prepareForExit: prepareForExit,
      progress: _normalizeProgress(progress),
      canDismiss: canDismiss,
      active: active,
    );
    notifyListeners();
    return LongTaskLease._(this, id);
  }

  void update(
    LongTaskLease lease, {
    String? phase,
    bool? resumable,
    double? progress,
  }) {
    final current = _entries[lease.id];
    if (current == null || !identical(lease._registry, this)) return;
    if (phase != null) current.phase = phase.trim();
    if (resumable != null) current.resumable = resumable;
    if (progress != null) current.progress = _normalizeProgress(progress);
    notifyListeners();
  }

  /// 进度越界按边界收口，避免调用方的浮点误差把界面画到条外。
  static double? _normalizeProgress(double? value) {
    if (value == null) return null;
    if (!value.isFinite) return null;
    return value.clamp(0.0, 1.0);
  }

  List<LongTaskSnapshot> snapshot() => _entries.values
      .map(
        (entry) => LongTaskSnapshot(
          id: entry.id,
          kind: entry.kind,
          label: entry.label,
          phase: entry.phase,
          startedAt: entry.startedAt,
          resumable: entry.resumable,
          canPrepareForExit: entry.prepareForExit != null,
          progress: entry.progress,
          canDismiss: entry.canDismiss,
        ),
      )
      .toList(growable: false);

  /// Tasks explicitly paused are visible but do not execute in the background.
  List<LongTaskSnapshot> activeSnapshot() {
    final activeIds = _entries.values
        .where((entry) => entry.active)
        .map((entry) => entry.id)
        .toSet();
    return snapshot()
        .where((task) => activeIds.contains(task.id))
        .toList(growable: false);
  }

  Future<ExitPreparationResult> prepareForExit(
    List<LongTaskSnapshot> tasks, {
    required Duration timeout,
  }) async {
    final selected = <_LongTaskEntry>[];
    final seen = <int>{};
    for (final task in tasks) {
      if (!seen.add(task.id)) continue;
      final entry = _entries[task.id];
      if (entry != null) selected.add(entry);
    }
    final unprepared = selected
        .where((entry) => entry.prepareForExit == null)
        .map((entry) => entry.label)
        .toList(growable: false);
    final preparable = selected
        .where((entry) => entry.prepareForExit != null)
        .toList(growable: false);
    final failures = <String>[];
    try {
      await Future.wait(
        preparable.map((entry) async {
          try {
            await entry.prepareForExit!();
          } catch (_) {
            failures.add(entry.label);
          }
        }),
      ).timeout(timeout);
      return ExitPreparationResult(
        // This means every available safe-preparation callback succeeded.
        // Tasks without one remain explicitly listed as non-checkpointable,
        // but do not trap the user in the exit prompt forever.
        completed: failures.isEmpty,
        failedLabels: List.unmodifiable(failures),
        unpreparedLabels: List.unmodifiable(unprepared),
        timedOut: false,
      );
    } on TimeoutException {
      return ExitPreparationResult(
        completed: false,
        failedLabels: List.unmodifiable(failures),
        unpreparedLabels: List.unmodifiable(unprepared),
        timedOut: true,
      );
    }
  }

  Future<T> run<T>({
    required String kind,
    required String label,
    String phase = '',
    bool resumable = false,
    PrepareLongTaskForExit? prepareForExit,
    double? progress,
    bool canDismiss = true,
    required Future<T> Function(LongTaskLease lease) action,
  }) async {
    final lease = register(
      kind: kind,
      label: label,
      phase: phase,
      resumable: resumable,
      prepareForExit: prepareForExit,
      progress: progress,
      canDismiss: canDismiss,
    );
    try {
      return await action(lease);
    } finally {
      lease.dispose();
    }
  }

  /// Runs work only when task admission is open. Returns null without invoking
  /// [action] when an exit request is being decided.
  Future<T?> tryRun<T>({
    required String kind,
    required String label,
    String phase = '',
    bool resumable = false,
    PrepareLongTaskForExit? prepareForExit,
    double? progress,
    bool canDismiss = true,
    required Future<T> Function(LongTaskLease lease) action,
  }) async {
    final lease = tryRegister(
      kind: kind,
      label: label,
      phase: phase,
      resumable: resumable,
      prepareForExit: prepareForExit,
      progress: progress,
      canDismiss: canDismiss,
    );
    if (lease == null) return null;
    try {
      return await action(lease);
    } finally {
      lease.dispose();
    }
  }

  void _remove(int id) {
    if (_entries.remove(id) != null) notifyListeners();
  }

  bool _setActive(int id, bool active) {
    if (active && _exitBarrierCount > 0) return false;
    final entry = _entries[id];
    if (entry == null) return false;
    if (entry.active == active) return true;
    entry.active = active;
    notifyListeners();
    return true;
  }
}

class LongTaskLease {
  LongTaskLease._(this._registry, this.id);

  final LongTaskRegistry _registry;
  final int id;
  bool _disposed = false;

  bool setActive(bool active) {
    if (_disposed) return false;
    return _registry._setActive(id, active);
  }

  void update({String? phase, bool? resumable, double? progress}) {
    if (_disposed) return;
    _registry.update(
      this,
      phase: phase,
      resumable: resumable,
      progress: progress,
    );
  }

  void dispose() {
    if (_disposed) return;
    _disposed = true;
    _registry._remove(id);
  }
}

class LongTaskExitBarrier {
  LongTaskExitBarrier._(this._registry);

  final LongTaskRegistry _registry;
  bool _released = false;

  void release() {
    if (_released) return;
    _released = true;
    _registry._releaseExitBarrier();
  }
}

class _LongTaskEntry {
  _LongTaskEntry({
    required this.id,
    required this.kind,
    required this.label,
    required this.phase,
    required this.startedAt,
    required this.resumable,
    required this.prepareForExit,
    required this.progress,
    required this.canDismiss,
    this.active = true,
  });

  final int id;
  final String kind;
  final String label;
  String phase;
  final DateTime startedAt;
  bool resumable;
  final PrepareLongTaskForExit? prepareForExit;
  double? progress;
  final bool canDismiss;
  bool active;
}
