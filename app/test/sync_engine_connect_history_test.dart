import 'dart:async';

import 'package:app/src/rust/api/source.dart' as rustsource;
import 'package:app/src/rust/api/sync.dart' as syncapi;
import 'package:app/store/sync_engine.dart';
import 'package:app/store/sync_manager.dart';
import 'package:flutter_test/flutter_test.dart';

/// `10-01-sync-connect-history` 的 Dart 行为测试。
///
/// **本文件证明什么、不证明什么**：
/// * 证明：Dart 侧在“建连阶段失败”时调用一次历史写入、且消息已脱敏；
///   在“同步阶段失败”时不再重复写入；历史写入或 lastError 写入失败都不改变
///   对用户的失败结果与原始异常文案。
/// * **不证明**：Rust 真的把行落进了 `sync_history`。那由
///   `sync/history.rs` 的单元测试（`record_stage_on` 系列）与 S2 门禁证明。
///   这里所有 `syncapi.*` 调用都被替换成内存假实现，不碰网络、不碰数据库。
///
/// 四个（外加一个补充）注入点的默认值都是真实实现；本文件在 `setUp` 里改成假实现，
/// `tearDown` 恢复，避免用例之间互相污染。

/// 真实错误文本，取自 Rust 侧的构造方式（`app/rust/src/source/webdav.rs`）：
/// `:230` 把服务端正文拼在状态码后（同一行、无分隔符）；
/// `:244` 把完整 URL 写在括号里；anyhow 的 `Caused by:` 链是多行。
const String _rawConnectError =
    'AnyhowException(PROPFIND 失败:HTTP 401 用户名或密码错误'
    '<?xml version="1.0"?><s:exception>NotAuthenticated</s:exception>'
    '<s:href>/dav/internal/private-share/plan.cbz</s:href>';

class _RecordedFailure {
  _RecordedFailure(this.stage, this.message);
  final String stage;
  final String message;
}

void main() {
  final engine = SyncEngine.forTransportTest();

  late WebdavConnectFn defaultConnect;
  late SyncNowFn defaultSyncNow;
  late RecordSyncFailureFn defaultRecord;
  late SetLastErrorFn defaultSetLastError;
  late ClearLastErrorFn defaultClearLastError;

  late List<_RecordedFailure> recorded;
  late List<String> lastErrors;
  late int clearCount;
  late int syncNowCount;

  setUp(() {
    // 上一个用例不应该把 `_syncing` 留成 true。复位函数已不再碰它，
    // 所以这条断言现在是真实的泄漏检测（而不是被搏平的）。
    expect(
      engine.isSyncingForTesting,
      isFalse,
      reason: '上一个用例泄漏了 _syncing（生产 finally 未跑完）',
    );
    // 这些用例验证“自动同步开启时”的退避重试语义；默认关闭由
    // sync_auto_default_test.dart 单独锁定。
    engine.debugSetAutoSyncForTesting(true);
    // 清理上一轮可能遗留的定时器与退避/限流瞬时状态。
    engine.resetTransientStateForTesting();
    expect(
      engine.hasPendingDebounceForTesting,
      isFalse,
      reason: '复位后不应还有活的退避定时器',
    );
    defaultConnect = engine.webdavConnectFn;
    defaultSyncNow = engine.syncNowFn;
    defaultRecord = engine.recordSyncFailureFn;
    defaultSetLastError = engine.setLastErrorFn;
    defaultClearLastError = engine.syncClearLastErrorFn;

    recorded = <_RecordedFailure>[];
    lastErrors = <String>[];
    clearCount = 0;
    syncNowCount = 0;

    // 有 URL 才会走到建连；这里只改内存字段，不写数据库。
    SyncManager.instance.webdavUrl = 'https://nas.example.test:5006/dav';

    engine.recordSyncFailureFn = ({
      required String stage,
      required String message,
    }) async {
      recorded.add(_RecordedFailure(stage, message));
    };
    engine.setLastErrorFn = ({required String message}) async {
      lastErrors.add(message);
    };
    engine.syncClearLastErrorFn = () async {
      clearCount++;
    };
  });

  tearDown(() {
    // 先恢复定时器与注入点：这两步不能因为后面的断言失败而跳过。
    engine.resetTransientStateForTesting();
    engine.webdavConnectFn = defaultConnect;
    engine.syncNowFn = defaultSyncNow;
    engine.recordSyncFailureFn = defaultRecord;
    engine.setLastErrorFn = defaultSetLastError;
    engine.syncClearLastErrorFn = defaultClearLastError;
    SyncManager.instance.webdavUrl = '';
    engine.debugSetAutoSyncForTesting(false);
    // 最后再做生命周期断言：生产 `finally` 必须已经把 `_syncing` 复位。
    // 这里**不**用复位函数把它搏平：如果它没被复位，就该红。
    expect(
      engine.isSyncingForTesting,
      isFalse,
      reason: '上一个用例结束后 _syncing 必须已由 finally 复位（复位函数不负责这个）',
    );
    expect(
      engine.hasPendingDebounceForTesting,
      isFalse,
      reason: '用例结束后不得残留活的退避/防抖定时器',
    );
  });

  rustsource.WebDavSession sessionOf() => rustsource.WebDavSession(
    id: BigInt.from(7),
    root: '/dav',
    capabilityLabel: 'webdav_range',
  );

  syncapi.SyncOutcomeDto outcomeOf() => syncapi.SyncOutcomeDto(
    initialized: true,
    revision: 12,
    changedEntities: const <syncapi.EntityCountDto>[],
    pullCount: 0,
    pushCount: 0,
    mergeCount: 0,
    deletedCount: 0,
    planJson: '[]',
  );

  Future<SyncRunOutcome> run() =>
      engine.syncNowWithOutcome(refreshCatalog: false, background: true);

  // ── A 建连失败 ────────────────────────────────────────────────
  group('A 建连失败', () {
    setUp(() {
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async {
        throw Exception(_rawConnectError);
      };
      engine.syncNowFn = ({
        required BigInt session,
        required String dir,
        required String platform,
      }) async {
        syncNowCount++;
        return outcomeOf();
      };
    });

    test('返回 failed，且历史写入恰好一次、stage=connect', () async {
      final outcome = await run();

      expect(outcome.status, SyncRunStatus.failed);
      expect(syncNowCount, 0, reason: '建连就失败，不应进入同步阶段');
      expect(recorded, hasLength(1));
      expect(recorded.single.stage, 'connect');
    });

    test('写入历史的消息已脱敏：不含 URL / 服务端正文 / 内部路径', () async {
      await run();

      final msg = recorded.single.message;
      expect(msg, contains('连接同步服务失败'));
      expect(msg, contains('401'));
      expect(msg, isNot(contains('https://')));
      expect(msg, isNot(contains('nas.example.test')));
      expect(msg, isNot(contains('<?xml')));
      expect(msg, isNot(contains('NotAuthenticated')));
      expect(msg, isNot(contains('internal/private-share')));
      expect(msg, isNot(contains('plan.cbz')));
    });

    test('非 429 失败返回退避文案（既有语义），脱敏不进入返回结果', () async {
      final outcome = await run();

      // ⚠ 既有语义（本轮实测确认，与本任务无关但必须如实记录）：
      // 非 429 的失败会调 `_scheduleBackoffRetry()`，它**改写 `lastStatus`** 为
      // `'同步失败，N 秒后重试'`，因此 `outcome.message` 不是原始异常。
      // 原始异常保留在 `lastError`（即 `sync_meta.last_error`，UI 的“上次同步失败”）。
      expect(outcome.message, contains('秒后重试'));
      expect(outcome.message, isNot(contains('PROPFIND 失败')));
      // 脱敏只作用于历史行，不能跑到返回结果或 lastError 里。
      expect(outcome.message, isNot(equals(sanitizeSyncError(_rawConnectError))));
    });

    test('lastError 收到原始异常，且未被脱敏替换（既有语义未变）', () async {
      await run();

      expect(lastErrors, hasLength(1));
      expect(lastErrors.single, contains('PROPFIND 失败'));
      expect(lastErrors.single, contains('NotAuthenticated'));
      expect(lastErrors.single, isNot(equals(sanitizeSyncError(_rawConnectError))));
    });
  });

  // ── A' 限流分支：不走退避，返回文案保留原始异常 ──────────────
  group("A' 限流（429）分支不覆盖返回文案", () {
    const rateLimited =
        'AnyhowException(PROPFIND 失败:HTTP 429 请求过于频繁 '
        '(https://nas.example.test:5006/dav))';

    setUp(() {
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async {
        throw Exception(rateLimited);
      };
    });

    test('返回文案是原始异常，历史行仍脱敏', () async {
      final outcome = await run();

      expect(outcome.status, SyncRunStatus.failed);
      // 429 分支只设冷却、不调 _scheduleBackoffRetry ⇒ lastStatus 保持原始异常。
      expect(outcome.message, contains('PROPFIND 失败'));
      expect(outcome.message, contains('429'));
      // 而历史行仍必须是脱敏文本。
      expect(recorded.single.message, isNot(contains('https://')));
      expect(recorded.single.message, isNot(contains('nas.example.test')));
      expect(recorded.single.message, contains('429'));
    });
  });

  // ── B 同步阶段失败 ────────────────────────────────────────────
  group('B 同步阶段失败', () {
    setUp(() {
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async => sessionOf();
      engine.syncNowFn = ({
        required BigInt session,
        required String dir,
        required String platform,
      }) async {
        syncNowCount++;
        throw Exception('AnyhowException(同步冲突重试次数过多，请稍后再试)');
      };
    });

    test('Dart 不重复记录（Rust 内部已记）', () async {
      final outcome = await run();

      expect(outcome.status, SyncRunStatus.failed);
      expect(syncNowCount, 1);
      // 只证明 Dart 不在 sync 阶段补记。
      // Rust 侧是否真的落了一行，由 sync/mod.rs + sync/history.rs 的测试负责。
      expect(recorded, isEmpty);
      // lastError 仍按既有行为写入。
      expect(lastErrors, hasLength(1));
    });
  });

  // ── C 历史写入失败 ────────────────────────────────────────────
  group('C 历史写入失败', () {
    setUp(() {
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async {
        throw Exception(_rawConnectError);
      };
      engine.recordSyncFailureFn = ({
        required String stage,
        required String message,
      }) async {
        recorded.add(_RecordedFailure(stage, message));
        throw StateError('sync_history insert failed');
      };
    });

    test('setLastError 仍被执行，且返回仍是失败', () async {
      final outcome = await run();

      expect(recorded, hasLength(1), reason: '历史写入被尝试过');
      expect(lastErrors, hasLength(1), reason: 'setLastError 未被历史失败阻断');
      expect(outcome.status, SyncRunStatus.failed);
    });

    test('返回文案未被历史写入错误覆盖（仍是退避文案，非历史异常）', () async {
      final outcome = await run();

      // 非 429 ⇒ 退避文案；关键点是**历史写入的异常没泄漏进来**。
      expect(outcome.message, contains('秒后重试'));
      expect(outcome.message, isNot(contains('sync_history insert failed')));
      expect(outcome.message, isNot(contains('StateError')));
      // 原始异常仍在 lastError（用户可见的“上次失败”）。
      expect(lastErrors.single, contains('PROPFIND 失败'));
    });
  });

  // ── D lastError 也失败 ───────────────────────────────────────
  group('D lastError 写入也失败', () {
    setUp(() {
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async {
        throw Exception(_rawConnectError);
      };
      engine.recordSyncFailureFn = ({
        required String stage,
        required String message,
      }) async {
        recorded.add(_RecordedFailure(stage, message));
        throw StateError('sync_history insert failed');
      };
      engine.setLastErrorFn = ({required String message}) async {
        lastErrors.add(message);
        throw StateError('sync_meta write failed');
      };
    });

    test('最初连接异常仍是最终对外错误（history 与 lastError 的异常都不泄漏）', () async {
      final outcome = await run();

      expect(recorded, hasLength(1));
      expect(lastErrors, hasLength(1), reason: '仍尝试写过 lastError');
      expect(outcome.status, SyncRunStatus.failed);
      expect(outcome.message, isNot(contains('sync_meta write failed')));
      expect(outcome.message, isNot(contains('sync_history insert failed')));
      // 原始异常仍完整地进了 lastError，未被两个辅助写入的错误取代。
      expect(lastErrors.single, contains('PROPFIND 失败'));
      expect(lastErrors.single, contains('NotAuthenticated'));
      expect(lastErrors.single, isNot(contains('sync_meta write failed')));
    });
  });

  // ── E 正常成功路径 ───────────────────────────────────────────
  group('E 正常成功路径', () {
    setUp(() {
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async => sessionOf();
      engine.syncNowFn = ({
        required BigInt session,
        required String dir,
        required String platform,
      }) async {
        syncNowCount++;
        return outcomeOf();
      };
    });

    test('不写历史、不清 lastError 之外的副作用，状态为成功', () async {
      final outcome = await run();

      expect(outcome.status, SyncRunStatus.remoteUnchanged);
      expect(syncNowCount, 1);
      expect(recorded, isEmpty);
      expect(lastErrors, isEmpty);
      expect(clearCount, 1, reason: '成功路径仍清除 lastError（既有行为）');
    });

    test('建连与同步都只发生一次', () async {
      var connectCount = 0;
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async {
        connectCount++;
        return sessionOf();
      };

      await run();

      expect(connectCount, 1);
      expect(syncNowCount, 1);
    });
  });

  // ── F 退避定时器的生命周期（Reviewer Finding 1） ──────────────
  group('F 退避定时器生命周期', () {
    const connectError =
        'AnyhowException(PROPFIND 失败:HTTP 500 服务端错误 '
        '(https://nas.example.test:5006/dav))';

    setUp(() {
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async {
        throw Exception(connectError);
      };
    });

    test('非 429 失败建出 30s 退避 timer；复位取消它且不碰 _syncing', () async {
      // 1. 前置：干净状态，无活 timer，不在同步中。
      expect(engine.hasPendingDebounceForTesting, isFalse);
      expect(engine.isSyncingForTesting, isFalse);

      // 2. 触发退避分支（500 既不是 429 也不是 503）→ _scheduleBackoffRetry()。
      final outcome = await run();
      expect(outcome.status, SyncRunStatus.failed);
      expect(
        outcome.message,
        contains('秒后重试'),
        reason: '非 429 失败应走退避，证明真的进了 _scheduleBackoffRetry',
      );

      // 3. 退避 timer 已建并处于活动状态。
      expect(
        engine.hasPendingDebounceForTesting,
        isTrue,
        reason: '_scheduleBackoffRetry 应该建一个 30s Timer',
      );
      // 在复位**前**抓下 Timer 引用：复位会把字段置 null，
      // 之后只能靠这个引用自己的 isActive 判断“它到底还在不在跑”。
      final scheduled = engine.debugDebounceTimerForTesting;
      expect(scheduled, isNotNull, reason: '退避后应能拿到 Timer 引用');
      expect(scheduled!.isActive, isTrue, reason: '刚建的 30s 退避 timer 应处于活动状态');

      // 4. 生产 finally 已把 _syncing 复位（这里同步已结束）。
      expect(engine.isSyncingForTesting, isFalse);

      // 5. 复位函数必须**真正取消**那个 timer，而不只是丢掉引用。
      //    改从捕获的引用上查 isActive：若只删了 cancel()、仍执行 `_debounce = null`，
      //    hasPendingDebounceForTesting 会因为字段为 null 而返 false（看不出问题），
      //    但 captured.isActive 仍是 true ⇒ 这条断言会红。
      engine.resetTransientStateForTesting();
      expect(
        scheduled.isActive,
        isFalse,
        reason: '复位必须调用 cancel()，让那个 Timer 真的不再回调（仅置 null 不算）',
      );
      expect(
        engine.hasPendingDebounceForTesting,
        isFalse,
        reason: '复位后字段也应清空，不再持有引用',
      );

      // 6. 复位函数不得改变 _syncing：此处的 false 来自生产 finally。
      //    （真正的“不得改动”反证在下一用例：先把它弄成 true 再复位。）
      expect(
        engine.isSyncingForTesting,
        isFalse,
        reason: '此处的 false 来自生产 finally，而不是复位函数',
      );
    });

    test('复位函数不把 _syncing 从 true 改成 false（不掩盖泄漏）', () async {
      // 制造“同步进行中”的状态：用一个永不返回的 syncNowFn 卡住第二次调用。
      final gate = Completer<void>();
      engine.webdavConnectFn = ({
        required String url,
        required String username,
        required String password,
      }) async => sessionOf();
      engine.syncNowFn = ({
        required BigInt session,
        required String dir,
        required String platform,
      }) async {
        syncNowCount++;
        await gate.future; // 卡住，让 _syncing 保持 true
        return outcomeOf();
      };

      final pending = engine.syncNowWithOutcome(
        refreshCatalog: false,
        background: true,
      );
      // 让 _runSyncNowWithOutcome 跑到 syncNowFn 内。
      await Future<void>.delayed(Duration.zero);
      expect(
        engine.isSyncingForTesting,
        isTrue,
        reason: '同步进行中时 _syncing 应为 true',
      );

      // 关键断言：复位函数不得把它搏成 false。
      engine.resetTransientStateForTesting();
      expect(
        engine.isSyncingForTesting,
        isTrue,
        reason: '复位函数绝不能修改 _syncing（否则会掩盖生命周期泄漏）',
      );

      // 收尾：放行，让生产 finally 自己复位。
      gate.complete();
      final outcome = await pending;
      expect(outcome.status, SyncRunStatus.remoteUnchanged);
      expect(
        engine.isSyncingForTesting,
        isFalse,
        reason: '生产 finally 才是复位 _syncing 的唯一地方',
      );
    });
  });
}



