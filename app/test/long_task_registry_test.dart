import 'dart:async';

import 'package:app/store/long_task_registry.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('unknown monitor status does not establish active work', () {
    expect(
      shouldPromptBeforeExit(
        hasActiveTasks: false,
        hasActiveMonitorPolling: false,
        monitorStatusKnown: false,
      ),
      isFalse,
    );
    expect(
      shouldPromptBeforeExit(
        hasActiveTasks: false,
        hasActiveMonitorPolling: false,
        monitorStatusKnown: true,
      ),
      isFalse,
    );
    expect(
      shouldPromptBeforeExit(
        hasActiveTasks: false,
        hasActiveMonitorPolling: true,
        monitorStatusKnown: true,
      ),
      isTrue,
    );
  });

  test(
    'confirmed native worker activity prompts when Dart leases are empty',
    () {
      expect(
        shouldPromptBeforeExit(
          hasActiveTasks: false,
          hasActiveMonitorPolling: false,
          monitorStatusKnown: false,
          hasActiveNativeWork: true,
        ),
        isTrue,
      );
    },
  );

  test('unknown native worker activity does not establish active work', () {
    expect(
      shouldPromptBeforeExit(
        hasActiveTasks: false,
        hasActiveMonitorPolling: false,
        monitorStatusKnown: false,
        hasActiveNativeWork: null,
      ),
      isFalse,
    );
  });

  test(
    'rechecks native activity after the last Dart task ends during query',
    () async {
      final registry = LongTaskRegistry();
      final lease = registry.register(
        kind: 'remote_scan',
        label: 'remote scan',
      );
      final firstNativeRead = Completer<bool?>();
      final firstReadStarted = Completer<void>();
      var nativeWorkerActive = false;
      var nativeReadCount = 0;

      final query = queryNativeActivityForExit(
        readNativeActivity: () async {
          nativeReadCount++;
          if (nativeReadCount == 1) {
            firstReadStarted.complete();
            return firstNativeRead.future;
          }
          return nativeWorkerActive;
        },
        hasActiveDartWork: () => registry.activeSnapshot().isNotEmpty,
      );

      await firstReadStarted.future;
      lease.dispose();
      nativeWorkerActive = true;
      firstNativeRead.complete(false);

      final hasNativeWork = await query;
      expect(nativeReadCount, 2);
      expect(hasNativeWork, isTrue);
      expect(
        shouldPromptBeforeExit(
          hasActiveTasks: registry.activeSnapshot().isNotEmpty,
          hasActiveMonitorPolling: false,
          monitorStatusKnown: false,
          hasActiveNativeWork: hasNativeWork,
        ),
        isTrue,
      );
    },
  );

  test('same-label leases stay independent and snapshots are stable', () async {
    final registry = LongTaskRegistry();
    final first = registry.register(
      kind: 'eh_scan',
      label: 'EH 扫描',
      phase: '搜索',
    );
    final second = registry.register(
      kind: 'remote_scan',
      label: 'EH 扫描',
      phase: '目录读取',
    );

    registry.update(first, phase: '下载 Torrent');
    final snapshot = registry.snapshot();
    expect(snapshot, hasLength(2));
    expect(snapshot.map((task) => task.phase), ['下载 Torrent', '目录读取']);
    first.dispose();
    expect(registry.snapshot().map((task) => task.kind), ['remote_scan']);
    second.dispose();
    expect(registry.snapshot(), isEmpty);
  });

  test('exit barrier rejects new leases until every barrier is released', () {
    final registry = LongTaskRegistry();
    final firstBarrier = registry.beginExitBarrier();
    final secondBarrier = registry.beginExitBarrier();

    expect(registry.tryRegister(kind: 'scan', label: 'deferred scan'), isNull);
    expect(registry.snapshot(), isEmpty);

    firstBarrier.release();
    expect(registry.tryRegister(kind: 'scan', label: 'still deferred'), isNull);

    secondBarrier.release();
    final lease = registry.tryRegister(kind: 'scan', label: 'released scan');
    expect(lease, isNotNull);
    expect(registry.activeSnapshot().map((task) => task.label), [
      'released scan',
    ]);
    lease!.dispose();
  });

  test('queued work waits for exit cancellation before registering', () async {
    final registry = LongTaskRegistry();
    final barrier = registry.beginExitBarrier();
    var actionStarted = false;

    final blocked = await registry.tryRun<int>(
      kind: 'sync',
      label: '延后同步',
      action: (_) async {
        actionStarted = true;
        return 1;
      },
    );
    expect(blocked, isNull);
    expect(actionStarted, isFalse);

    final resumed = registry.waitForAdmission();
    barrier.release();
    await resumed;
    expect(registry.exitBarrierActive, isFalse);

    final result = await registry.tryRun<int>(
      kind: 'sync',
      label: '退出取消后同步',
      action: (_) async {
        actionStarted = true;
        return 2;
      },
    );
    expect(result, 2);
    expect(actionStarted, isTrue);
    expect(registry.snapshot(), isEmpty);
  });

  test('final exit snapshot detects only newly appearing work', () {
    final registry = LongTaskRegistry();
    final known = registry.register(kind: 'scan', label: '既有扫描');
    final knownIds = {known.id};

    expect(
      exitRequestFoundNewActivity(
        initiallyKnownTaskIds: knownIds,
        currentTasks: registry.activeSnapshot(),
        initiallyKnownNativeActivity: false,
        currentNativeActivity: false,
      ),
      isFalse,
    );

    final late = registry.register(kind: 'sync', label: '新同步');
    expect(
      exitRequestFoundNewActivity(
        initiallyKnownTaskIds: knownIds,
        currentTasks: registry.activeSnapshot(),
        initiallyKnownNativeActivity: false,
        currentNativeActivity: false,
      ),
      isTrue,
    );
    expect(
      exitRequestFoundNewActivity(
        initiallyKnownTaskIds: knownIds,
        currentTasks: [registry.activeSnapshot().first],
        initiallyKnownNativeActivity: null,
        currentNativeActivity: true,
      ),
      isTrue,
    );
    expect(
      exitRequestFoundNewActivity(
        initiallyKnownTaskIds: knownIds,
        currentTasks: [registry.activeSnapshot().first],
        initiallyKnownNativeActivity: true,
        currentNativeActivity: true,
      ),
      isFalse,
    );

    known.dispose();
    late.dispose();
  });

  test('exit preparation runs callbacks and reports failures', () async {
    final registry = LongTaskRegistry();
    var prepared = 0;
    registry.register(
      kind: 'eh_scan',
      label: 'EH 扫描',
      phase: '运行中',
      prepareForExit: () async => prepared++,
    );
    registry.register(
      kind: 'sync',
      label: '同步',
      phase: '上传',
      prepareForExit: () async => throw StateError('flush failed'),
    );

    final result = await registry.prepareForExit(
      registry.snapshot(),
      timeout: const Duration(seconds: 1),
    );
    expect(prepared, 1);
    expect(result.completed, isFalse);
    expect(result.failedLabels, ['同步']);
    expect(result.timedOut, isFalse);
  });

  test(
    'exit preparation reports timeout without claiming completion',
    () async {
      final registry = LongTaskRegistry();
      final release = Completer<void>();
      registry.register(
        kind: 'sync',
        label: '同步',
        phase: '运行中',
        prepareForExit: () => release.future,
      );

      final result = await registry.prepareForExit(
        registry.snapshot(),
        timeout: const Duration(milliseconds: 10),
      );
      expect(result.completed, isFalse);
      expect(result.timedOut, isTrue);
      release.complete();
    },
  );

  test('run releases its lease after success and error', () async {
    final registry = LongTaskRegistry();
    await registry.run<void>(
      kind: 'short',
      label: '短任务',
      phase: '运行中',
      action: (_) async {},
    );
    expect(registry.snapshot(), isEmpty);

    await expectLater(
      registry.run<void>(
        kind: 'short',
        label: '失败任务',
        phase: '运行中',
        action: (_) async => throw StateError('expected'),
      ),
      throwsStateError,
    );
    expect(registry.snapshot(), isEmpty);
  });

  test(
    'exit request gate rejects a duplicate and reopens afterwards',
    () async {
      final gate = ExitRequestGate();
      final release = Completer<int>();
      var actions = 0;
      final first = gate.run<int>(
        duplicateResult: -1,
        action: () {
          actions++;
          return release.future;
        },
      );
      expect(gate.inProgress, isTrue);
      final duplicate = await gate.run<int>(
        duplicateResult: -1,
        action: () async {
          actions++;
          return 2;
        },
      );
      expect(duplicate, -1);
      expect(actions, 1);

      release.complete(1);
      expect(await first, 1);
      expect(gate.inProgress, isFalse);
      expect(
        await gate.run<int>(
          duplicateResult: -1,
          action: () async {
            actions++;
            return 3;
          },
        ),
        3,
      );
      expect(actions, 2);
    },
  );

  test('progress task fields: title/phase/progress/canDismiss round-trip', () {
    final registry = LongTaskRegistry();
    final lease = registry.register(
      kind: 'sync',
      label: '手动同步',
      phase: '上传书库',
      progress: 0.25,
    );
    var snapshot = registry.snapshot().single;
    expect(snapshot.label, '手动同步');
    expect(snapshot.phase, '上传书库');
    expect(snapshot.progress, 0.25);
    expect(snapshot.canDismiss, isTrue, reason: '默认允许从浮窗关闭显示');

    // phase 与 progress 都是可选的进度型任务表达。
    final bare = registry.register(kind: 'eh_scan', label: 'EH 扫描');
    snapshot = registry.snapshot().last;
    expect(snapshot.phase, isEmpty);
    expect(snapshot.progress, isNull);
    expect(snapshot.canDismiss, isTrue);

    lease.update(progress: 0.8, phase: '上传封面');
    final updated = registry.snapshot().first;
    expect(updated.progress, 0.8);
    expect(updated.phase, '上传封面');

    final locked = registry.register(
      kind: 'cache_root_migration',
      label: '缓存迁移',
      canDismiss: false,
    );
    expect(registry.snapshot().last.canDismiss, isFalse);
    lease.dispose();
    bare.dispose();
    locked.dispose();
  });

  test('progress is normalized into 0..1 and NaN is not reported', () {
    final registry = LongTaskRegistry();
    final lease = registry.register(kind: 'sync', label: '手动同步', progress: 1.4);
    expect(registry.snapshot().single.progress, 1.0);

    lease.update(progress: -0.5);
    expect(registry.snapshot().single.progress, 0.0);

    lease.update(progress: double.nan);
    expect(registry.snapshot().single.progress, isNull);
    expect(registry.snapshot().single.label, '手动同步');
    lease.dispose();
  });
}
