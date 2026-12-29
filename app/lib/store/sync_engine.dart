// 自动同步引擎（ADR-024 Phase 4）。
//
// 触发：本地变更防抖（2s）、启动、定时（60s）、手动立即同步。
// 传输：WebDAV Sync State（复用 SyncManager 的 WebDAV 配置）。

import 'dart:async';
import 'dart:io';

import 'package:app/src/rust/api/db.dart' as dbapi;
import 'package:app/src/rust/api/source.dart';
import 'package:app/src/rust/api/sync.dart' as syncapi;
import 'package:app/store/library_index_service.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/store/foreground_work_coordinator.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:app/store/sync_manager.dart';
import 'package:flutter/foundation.dart';

/// 脱敏摘要的固定前缀。历史行在 UI 里紧跟在时间之后，前缀让“这是建连阶段失败”一眼可读。
const String syncErrorPrefix = '连接同步服务失败';

/// 无法归类时的固定文案。绝不回显原文片段。
const String syncErrorUnknownKind = '未识别的错误';

/// 白名单：(原文标记, 固定安全文案)。
///
/// 命中即折叠成文案，输出**只由本表与下方状态码提示拼装**，不从原文切片。
const List<(String, String)> syncErrorKinds = <(String, String)>[
  ('读取 PROPFIND 响应失败', '同步服务响应读取失败'),
  ('PROPFIND 请求失败', '无法连接同步服务'),
  ('PROPFIND 失败', '同步服务拒绝了目录请求'),
  ('无效的 WebDAV URL', '同步地址格式无效'),
  ('URL 缺少主机', '同步地址缺少主机'),
  ('创建 HTTP 客户端失败', '同步客户端初始化失败'),
  ('HttpStatus {', '同步服务返回异常状态'),
  ('TransientNetwork', '同步连接中断'),
  ('Unauthorized', '认证失败'),
  ('Forbidden', '没有访问权限'),
  ('RateLimited', '请求过于频繁'),
  ('RangeUnavailable', '同步服务不支持断点读取'),
  ('MalformedResponse', '同步服务响应无法解析'),
  ('Provider(', '同步服务返回错误'),
  ('Io(', '本地读写失败'),
];

/// HTTP 状态码 → 固定安全提示。
const Map<int, String> syncErrorStatusHints = <int, String>{
  400: '请求不被接受',
  401: '认证失败',
  403: '没有访问权限',
  404: '路径不存在',
  405: '服务不支持该操作',
  409: '目录冲突',
  423: '资源被锁定',
  429: '请求过于频繁',
  507: '存储空间不足',
};

final RegExp _syncErrorStatusPattern = RegExp(
  r'(?:HTTP\s+|\bstatus:\s*)(\d{3})(?!\d)',
);

/// 同步历史记录用的**白名单式**错误摘要。
///
/// 为什么不能直接存原文：`sync_history` 长期落库、会被导出到 Evidence 并进 git，
/// 而建连失败的错误文本里确实会带敏感信息——
/// * `source/webdav.rs` 的正文分支把服务端响应正文（最多 300 字符）**拼在同一行**；
/// * 正文为空的分支把完整 URL 写在括号里；
/// * anyhow 的 `Caused by:` 链里，reqwest 会打印 `error sending request for url (<url>)`；
/// * FRB 以 `format!("{:?}")` 传输，所以 Dart 拿到的是多行文本并包在 `AnyhowException(…)` 里。
///
/// 因此这里**不做正则抹除**（同行的服务端正文无法靠 pattern 可靠清干净），
/// 而是只从已知错误形态里摘出“错误类别 + HTTP 状态码”，再用固定词表拼回一段短文；
/// 识别不出的内容一律降级为固定文案。
///
/// 仅用于 `sync_history.error`；`syncSetLastError` 的既有文案不受影响。
@visibleForTesting
String sanitizeSyncError(String raw) {
  final text = raw.trim();
  if (text.isEmpty) return '';

  final kind = _syncErrorKindLabel(text);
  final status = _syncErrorStatus(text);
  final hint = status == null ? null : _syncErrorStatusHint(status);

  final buffer = StringBuffer(syncErrorPrefix)
    ..write('：')
    ..write(kind ?? syncErrorUnknownKind);
  if (status != null) {
    buffer.write('（HTTP $status');
    if (hint != null) buffer.write(' $hint');
    buffer.write('）');
  }

  final out = buffer.toString();
  // 白名单拼接后天然有界（最长约 36 字符），不再做截断分支：
  // 那个分支在固定词表下不可达，留着会误导读者以为可靠原始文本的变长。
  return out;
}

/// 自动同步开关默认关闭：只有显式保存过 `'true'` 才开启。
@visibleForTesting
bool autoSyncSettingEnabled(String? value) => value == 'true';

/// 取**最早出现**的白名单标记。
///
/// 按位置而非表序选择：真实错误的类别写在最前，服务端正文里偶巧拼出的词在很后面；
/// 按位置能减少把正文里的词当类别的机会。
String? _syncErrorKindLabel(String text) {
  String? label;
  var bestAt = -1;
  for (final (needle, value) in syncErrorKinds) {
    final at = text.indexOf(needle);
    if (at < 0) continue;
    if (bestAt < 0 || at < bestAt) {
      bestAt = at;
      label = value;
    }
  }
  return label;
}

/// 只从 `HTTP <code>` / `status: <code>` 两种已知形态里取状态码。
int? _syncErrorStatus(String text) {
  final match = _syncErrorStatusPattern.firstMatch(text);
  if (match == null) return null;
  final value = int.tryParse(match.group(1) ?? '');
  if (value == null || value < 100 || value > 599) return null;
  return value;
}

String? _syncErrorStatusHint(int status) {
  final exact = syncErrorStatusHints[status];
  if (exact != null) return exact;
  if (status >= 500) return '服务端错误';
  if (status >= 400) return '请求被拒绝';
  return null;
}

enum SyncRunStatus { completed, remoteUnchanged, skipped, failed }

// ---- 测试注入点（生产默认即真实实现） ----
//
// 四个注入点故意做成独立的单函数字段而不是一个依赖容器：
// * 每个只在 `SyncEngine` 内部的一处或两处被调用；
// * 测试只改它需要的那一个，其余保持生产实现，避免隐藏耦合；
// * `setUp` 设值，`tearDown` 恢复默认，不让一个用例影响下一个。
//
// 注：`_remoteUnchanged()` 的轻量探针仍直接用真实 `webdavConnect`，
// 因为它不属于本次补的记录路径，也不在 `_runSyncNowWithOutcome` 内。

/// WebDAV 建连（默认 `webdavConnect`）。
typedef WebdavConnectFn =
    Future<WebDavSession> Function({
      required String url,
      required String username,
      required String password,
    });

/// 执行一次同步（默认 `syncapi.syncNow`）。
typedef SyncNowFn =
    Future<syncapi.SyncOutcomeDto> Function({
      required BigInt session,
      required String dir,
      required String platform,
    });

/// 写入一条“同步前阶段失败”历史（默认 `syncapi.syncRecordSyncFailure`）。
typedef RecordSyncFailureFn =
    Future<void> Function({required String stage, required String message});

/// 记录“上次同步错误”（默认 `syncapi.syncSetLastError`）。
typedef SetLastErrorFn = Future<void> Function({required String message});

/// 清除“上次同步错误”标记（默认 `syncapi.syncClearLastError`）。
///
/// 第四个以外的补充点：成功路径会调它，而它同样需要跨 FRB。
/// 不加这个点，任何“成功路径”测试都会去碰真实 FFI 或真实数据库。
typedef ClearLastErrorFn = Future<void> Function();

class SyncRunOutcome {
  const SyncRunOutcome({
    required this.status,
    required this.message,
    this.revision,
    this.changedEntities = const <String, int>{},
    this.changesKnown = true,
  });

  final SyncRunStatus status;
  final String message;
  final int? revision;
  final Map<String, int> changedEntities;
  final bool changesKnown;

  bool get hasChanges => changedEntities.values.any((count) => count > 0);
}

class SyncEngine {
  // Keep the stored sync_auto preference intact. Neither an old preference
  // nor a manual action may opt into an unsafe protocol during the hold.
  SyncEngine._() : protectionActive = true;

  @visibleForTesting
  SyncEngine.forTransportTest() : protectionActive = false;

  final bool protectionActive;
  static const protectionMessage = '为保护阅读记录和元数据，本版本已暂停跨设备同步。';
  static const _held = SyncRunOutcome(
    status: SyncRunStatus.skipped,
    message: protectionMessage,
    changesKnown: false,
  );
  static final SyncEngine instance = SyncEngine._();

  static const _kAutoSync = 'sync_auto';

  /// 测试注入点：WebDAV 建连。
  @visibleForTesting
  WebdavConnectFn webdavConnectFn = webdavConnect;

  /// 测试注入点：执行一次同步。
  @visibleForTesting
  SyncNowFn syncNowFn = syncapi.syncNow;

  /// 测试注入点：写入一条同步前阶段失败历史。
  @visibleForTesting
  RecordSyncFailureFn recordSyncFailureFn = syncapi.syncRecordSyncFailure;

  /// 测试注入点：记录上次同步错误。
  @visibleForTesting
  SetLastErrorFn setLastErrorFn = syncapi.syncSetLastError;

  /// 测试注入点：清除上次同步错误。
  @visibleForTesting
  ClearLastErrorFn syncClearLastErrorFn = syncapi.syncClearLastError;

  Timer? _debounce;
  Timer? _poll;
  bool _syncing = false;
  bool _automaticTriggerRunning = false;
  bool _enabled = false;
  bool _managedByCoordinator = false;
  int _retryCount = 0;
  DateTime? _rateLimitUntil;
  DateTime? _backoffUntil;
  DateTime? _lastAttemptAt;

  /// 自动触发最小间隔：防止本地变更防抖+轮询叠加高频请求。
  static const _minAutoInterval = Duration(seconds: 15);

  /// 失败指数退避上限。
  static const _maxBackoff = Duration(minutes: 15);

  bool get autoSync => _enabled;
  String lastStatus = '尚未同步';
  int lastAt = 0;

  /// 仅供测试：释放本实例的退避/限流瞬时状态与它自己建的定时器。
  ///
  /// 职责边界（Reviewer Finding 1）：
  /// * **只**清理测试自己所依赖的瞬时字段与异步资源；
  /// * **绝不**碰 `_syncing`。那是生产的生命周期状态，由 `_runSyncNowWithOutcome`
  ///   的 `finally` 负责；在这里强行置 `false` 会把“上一轮是否真的走完 finally”
  ///   这个唯一可观测信号抹平。
  /// * `_debounce` 必须取消并置 null：`_scheduleBackoffRetry()` 会建一个 30s Timer，
  ///   而清除 `_backoffUntil`/`_retryCount` 恰好拆掉了拦住它的守卫，
  ///   不取消就会在用例结束后带着注入的假实现再跑一轮同步。
  @visibleForTesting
  void debugSetAutoSyncForTesting(bool value) {
    _enabled = value;
  }

  @visibleForTesting
  void resetTransientStateForTesting() {
    _debounce?.cancel();
    _debounce = null;
    _retryCount = 0;
    _rateLimitUntil = null;
    _backoffUntil = null;
  }

  /// 只读：当前是否处于一次同步中。供测试断言 `_syncing` 真的被 `finally` 复位。
  @visibleForTesting
  bool get isSyncingForTesting => _syncing;

  /// 只读：是否还有一个活着的退避/防抖定时器。
  ///
  /// 用 `isActive` 而不是 `_debounce != null`：取消后的 Timer 对象仍非空，
  /// 但 `isActive == false` 才是“回调不会再执行”的确定信号。
  ///
  /// **局限（Reviewer Finding 2）**：`_debounce` 被置 null 后，这个 getter
  /// 只能答“现在没有引用”，不能答“那个已经被丢掉引用的 Timer 还在不在跑”。
  /// 因此单独用它会漏掉“只删 cancel、仍置 null”的回退。
  /// 需要精确判定时，用 [debugDebounceTimerForTesting] 在复位**前**抓下引用，
  /// 复位后再查那个 Timer 自己的 `isActive`。
  @visibleForTesting
  bool get hasPendingDebounceForTesting => _debounce?.isActive ?? false;

  /// 只读：当前退避/防抖定时器的引用（可能为 null）。
  ///
  /// 给测试在复位前抓取用。因为复位会把字段置 null，
  /// “那个 Timer 现在还在不在跑”必须靠复位前抓住的引用自己的 `isActive` 判定。
  @visibleForTesting
  Timer? get debugDebounceTimerForTesting => _debounce;

  /// 启动：读开关、注册变更监听与定时轮询；由 main 调用。
  Future<void> init({bool managedByCoordinator = false}) async {
    _managedByCoordinator = managedByCoordinator;
    if (protectionActive) {
      _enabled = false;
      lastStatus = protectionMessage;
      return;
    }
    try {
      final entries = await dbapi.dbLoadAllSettings();
      // 默认关闭：设置缺失（首次安装）不自动同步；显式 'true' 才开启。
      final auto = entries.where((e) => e.key == _kAutoSync);
      _enabled = auto.isEmpty ? false : autoSyncSettingEnabled(auto.first.value);
    } catch (_) {
      _enabled = false; // 默认关闭
    }
    if (!managedByCoordinator) {
      LibraryStore.instance.addListener(markDirty);
    }
    _poll?.cancel();
    _debounce?.cancel();
    if (managedByCoordinator) return;
    // ADR-028 §12.6：轮询走轻量 revision 检查，远端未变化不触发全量同步。
    _poll = Timer.periodic(
      const Duration(seconds: 60),
      (_) => _autoTrigger(quickPoll: true),
    );
    if (_enabled) await syncNow(background: true);
  }

  Future<void> setAutoSync(bool v) async {
    if (protectionActive) return;
    _enabled = v;
    try {
      await dbapi.dbSaveSetting(key: _kAutoSync, value: '$v');
    } catch (_) {}
  }

  /// 本地数据变化 → 防抖合并为一批。
  void markDirty() {
    if (_managedByCoordinator || !_enabled || _syncing) return;
    _debounce?.cancel();
    _debounce = Timer(const Duration(seconds: 2), _autoTrigger);
  }

  /// Coordinator entry point for the lightweight periodic revision check.
  /// It is intentionally separate from [syncNow] so a timer does not perform
  /// a full WebDAV sync when the remote revision is unchanged.
  Future<void> triggerAutomatic({
    bool quickPoll = false,
    bool refreshCatalog = true,
  }) => _autoTrigger(quickPoll: quickPoll, refreshCatalog: refreshCatalog);

  /// Performs the cheap remote revision check before local catalog scanning.
  /// A null result means a full sync should follow; a typed result means the
  /// periodic attempt is safely skipped or the remote revision is unchanged.
  Future<SyncRunOutcome?> probeQuickPoll({bool background = false}) async {
    if (protectionActive) return _held;
    if (background) {
      await ForegroundWorkCoordinator.instance.waitForMaintenanceTurn();
    }
    if (!_enabled || _syncing) {
      return SyncRunOutcome(
        status: SyncRunStatus.skipped,
        message: lastStatus,
        changesKnown: !_syncing,
      );
    }
    if (_inRateLimitCooldown() || _inBackoffCooldown()) {
      return SyncRunOutcome(status: SyncRunStatus.skipped, message: lastStatus);
    }
    if (_retryCount > 0) {
      return SyncRunOutcome(status: SyncRunStatus.skipped, message: lastStatus);
    }
    final last = _lastAttemptAt;
    if (last != null && DateTime.now().difference(last) < _minAutoInterval) {
      return SyncRunOutcome(status: SyncRunStatus.skipped, message: lastStatus);
    }
    if (await _remoteUnchanged()) {
      return const SyncRunOutcome(
        status: SyncRunStatus.remoteUnchanged,
        message: '远端 revision 未变化',
      );
    }
    return null;
  }

  Future<void> _autoTrigger({
    bool fromBackoff = false,
    bool quickPoll = false,
    bool refreshCatalog = true,
  }) async {
    if (!_enabled || _syncing || _automaticTriggerRunning) return;
    _automaticTriggerRunning = true;
    try {
      await ForegroundWorkCoordinator.instance.waitForMaintenanceTurn();
      if (!_enabled || _syncing || _inRateLimitCooldown()) return;
      // 失败退避期间，定时轮询/变更防抖都不得触发新一轮同步；
      // 否则每 60 秒盲重试会把服务端打到限流（截图中的每分钟失败循环）。
      if (_inBackoffCooldown()) return;
      // 失败后重试节奏完全交给退避定时器（fromBackoff），轮询/防抖让位。
      if (!fromBackoff && _retryCount > 0) return;
      final last = _lastAttemptAt;
      if (last != null && DateTime.now().difference(last) < _minAutoInterval) {
        return;
      }
      if (quickPoll && await _remoteUnchanged()) return;
      await syncNow(refreshCatalog: refreshCatalog, background: true);
    } finally {
      _automaticTriggerRunning = false;
    }
  }

  bool _inRateLimitCooldown() {
    final until = _rateLimitUntil;
    return until != null && DateTime.now().isBefore(until);
  }

  bool _inBackoffCooldown() {
    final until = _backoffUntil;
    return until != null && DateTime.now().isBefore(until);
  }

  /// 轻量轮询：远端 manifest revision 与本机一致 → 无变化，跳过全量同步。
  /// 本机从未同步成功（revision=0）或读取失败时返回 false（必须全量走一次）。
  Future<bool> _remoteUnchanged() async {
    try {
      final mgr = SyncManager.instance;
      final url = mgr.webdavUrl.trim();
      if (url.isEmpty) return true;
      final st = await syncapi.syncStatus();
      if (st.revision <= 0) return false;
      final session = (await webdavConnect(
        url: url,
        username: mgr.webdavUsername.trim(),
        password: mgr.webdavPassword,
      )).id;
      try {
        final dir = mgr.webdavDir.trim().isEmpty
            ? 'RCH/sync'
            : mgr.webdavDir.trim();
        final rev = await syncapi.syncRemoteRevision(
          session: session,
          dir: dir,
        );
        return rev == st.revision;
      } finally {
        await webdavDisconnect(id: session);
      }
    } catch (_) {
      return false;
    }
  }

  /// Refresh local sources and persisted remote snapshots without opening a
  /// sync transport. Automatic catalog scraping uses this phase separately.
  Future<void> refreshCatalogIndexes({bool background = false}) async {
    for (final s in LibraryStore.instance.sources) {
      if (background) {
        await ForegroundWorkCoordinator.instance.waitForMaintenanceTurn();
      }
      try {
        if (s.isLocalFs) {
          await LibraryIndexService.instance.refreshSourceIndex(
            source: s,
            force: false,
            trackLongTask: false,
          );
        } else {
          await LibraryIndexService.buildIndexFromSnapshots(
            s,
            trackLongTask: false,
          );
        }
      } catch (e) {
        debugPrint('[SyncEngine] source index refresh failed ${s.name}: $e');
      }
    }
  }

  /// 立即同步（手动入口与自动共用）。
  Future<String> syncNow({
    bool refreshCatalog = true,
    bool background = false,
  }) async => (await syncNowWithOutcome(
    refreshCatalog: refreshCatalog,
    background: background,
  )).message;

  Future<SyncRunOutcome> syncNowWithOutcome({
    bool refreshCatalog = true,
    bool background = false,
  }) async {
    if (protectionActive) return _held;
    Future<SyncRunOutcome> run() => _runSyncNowWithOutcome(
      refreshCatalog: refreshCatalog,
      background: background,
    );
    if (background) return run();
    return await LongTaskRegistry.instance.tryRun<SyncRunOutcome>(
          kind: 'manual_sync',
          label: '手动同步',
          phase: '连接同步服务',
          action: (_) => ForegroundWorkCoordinator.instance.runForeground(run),
        ) ??
        const SyncRunOutcome(
          status: SyncRunStatus.skipped,
          message: '应用正在退出，操作未启动',
          changesKnown: false,
        );
  }

  Future<SyncRunOutcome> _runSyncNowWithOutcome({
    required bool refreshCatalog,
    required bool background,
  }) async {
    if (background) {
      await ForegroundWorkCoordinator.instance.waitForMaintenanceTurn();
    }
    final stopwatch = Stopwatch()..start();
    final mgr = SyncManager.instance;
    final url = mgr.webdavUrl.trim();
    if (_syncing) {
      return SyncRunOutcome(
        status: SyncRunStatus.skipped,
        message: '正在同步…',
        changesKnown: false,
      );
    }
    if (_inRateLimitCooldown()) {
      return SyncRunOutcome(
        status: SyncRunStatus.skipped,
        message: '服务器限流中，15 分钟后自动重试',
      );
    }
    _syncing = true;
    _lastAttemptAt = DateTime.now();
    BigInt? session;
    // 阶段标识：建连前为 `connect`，拿到 session 后立即切为 `sync`。
    // 只有 `connect` 阶段的失败由 Dart 补写历史；`sync` 之后的失败已由 Rust
    // `sync_with_webdav_global` 内部的 `record_outcome_history` 记录，再记一次就是双条。
    var stage = 'connect';
    try {
      if (refreshCatalog) {
        await refreshCatalogIndexes(background: background);
      }
      if (url.isEmpty) {
        lastStatus = '未配置 WebDAV 同步';
        return SyncRunOutcome(
          status: SyncRunStatus.skipped,
          message: lastStatus,
        );
      }
      session = (await webdavConnectFn(
        url: url,
        username: mgr.webdavUsername.trim(),
        password: mgr.webdavPassword,
      )).id;
      stage = 'sync';
      final dir = mgr.webdavDir.trim().isEmpty
          ? 'RCH/sync'
          : mgr.webdavDir.trim();
      final out = await syncNowFn(
        session: session,
        dir: dir,
        platform: Platform.operatingSystem,
      );
      lastAt = DateTime.now().millisecondsSinceEpoch;
      final counts = out.changedEntities
          .map((e) => '${e.entity}=${e.count}')
          .join(' ');
      lastStatus = '同步完成 v${out.revision}${counts.isEmpty ? '' : '（$counts）'}';
      await syncClearLastErrorFn();
      _retryCount = 0;
      _rateLimitUntil = null;
      _backoffUntil = null;
      final changedEntities = <String, int>{
        for (final entity in out.changedEntities)
          if (entity.count > 0) entity.entity: entity.count,
      };
      if (changedEntities.isNotEmpty) {
        // Rust committed authoritative SQLite changes. Reload only when the
        // typed result reports changed entities; no-op syncs need no full store
        // and catalog reload.
        await LibraryStore.instance.load(force: true, persist: false);
        await LibraryCatalogStore.instance.loadTree();
      }
      return SyncRunOutcome(
        status: changedEntities.isEmpty
            ? SyncRunStatus.remoteUnchanged
            : SyncRunStatus.completed,
        message: lastStatus,
        revision: out.revision,
        changedEntities: changedEntities,
      );
    } catch (e) {
      // 原始异常必须在第一时间落到 lastStatus：后续两个辅助写入都不得改写它。
      lastStatus = '同步失败: $e';
      final msg = '$e';
      if (msg.contains('503') ||
          msg.contains('429') ||
          msg.contains('Too many requests')) {
        // 坚果云等限流：进入 15 分钟冷却，不短周期重试轰炸。
        _rateLimitUntil = DateTime.now().add(const Duration(minutes: 15));
        _retryCount = 0;
      } else {
        _scheduleBackoffRetry();
      }
      // 只在建连阶段补历史。`msg` 已脱敏后才进 `sync_history.error`；
      // 写历史失败只吞自己这一步，不影响 setLastError，也不影响返回值。
      if (stage == 'connect') {
        try {
          await recordSyncFailureFn(
            stage: stage,
            message: sanitizeSyncError(msg),
          );
        } catch (_) {}
      }
      try {
        await setLastErrorFn(message: '$e');
      } catch (_) {}
      return SyncRunOutcome(
        status: SyncRunStatus.failed,
        message: lastStatus,
        changesKnown: false,
      );
    } finally {
      if (session != null) {
        try {
          await webdavDisconnect(id: session);
        } catch (_) {}
      }
      _syncing = false;
      if (kProfileMode) {
        debugPrint(
          '[performance] phase=sync_attempt elapsed_ms=${stopwatch.elapsedMilliseconds}',
        );
      }
    }
  }

  /// 失败指数退避重试：30s → 1m → 2m → 4m → 8m → 15m（封顶），成功重置。
  void _scheduleBackoffRetry() {
    if (!_enabled) return;
    _retryCount++;
    final exp = (_retryCount - 1).clamp(0, 5).toInt();
    final backoffMs = (30000 * (1 << exp))
        .clamp(0, _maxBackoff.inMilliseconds)
        .toInt();
    final delay = Duration(milliseconds: backoffMs);
    _backoffUntil = DateTime.now().add(delay);
    lastStatus = '同步失败，${delay.inSeconds} 秒后重试';
    _debounce?.cancel();
    _debounce = Timer(delay, () => _autoTrigger(fromBackoff: true));
  }

  /// 设置页状态文本。
  Future<String> statusText() async {
    try {
      final st = await syncapi.syncStatus();
      if (st.lastError.isNotEmpty) return '上次同步失败: ${st.lastError}';
      if (!st.initialized) return '尚未同步';
      final t = DateTime.fromMillisecondsSinceEpoch(st.lastSyncAt).toLocal();
      final s = t.toString();
      return '上次同步 ${s.substring(0, s.length > 19 ? 19 : s.length)}（v${st.revision}）';
    } catch (_) {
      return lastStatus;
    }
  }
}
