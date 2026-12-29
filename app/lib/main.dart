import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show AppExitResponse;

import 'package:app/src/rust/api/cache.dart';
import 'package:app/src/rust/api/db.dart';
import 'package:app/src/rust/api/pdf.dart';
import 'package:app/src/rust/api/remote_scan.dart';
import 'package:app/src/rust/frb_generated.dart';
import 'package:app/store/ai_upscale_manager.dart';
import 'package:app/store/automation_coordinator.dart';
import 'package:app/store/eh_daily_coordinator.dart';
import 'package:app/store/eh_daily_background_bootstrap.dart';
import 'package:app/store/eh_daily_background_sources.dart';
import 'package:app/store/credential_vault.dart';
import 'package:app/store/desktop_tray_controller.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/cloud115_bt_daily_workflow.dart';
import 'package:app/store/cloud115_session.dart';
import 'package:app/store/cloud115_bt_monitor.dart';
import 'package:app/store/folder_snapshot_store.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/native_library_path.dart';
import 'package:app/store/models.dart';
import 'package:app/store/remote_scan_coordinator.dart';
import 'package:app/store/scan_diag_log.dart';
import 'package:app/store/cache_root_marker.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/store/window_material_controller.dart';
import 'package:app/theme/app_theme.dart';
import 'package:app/store/storage_access.dart';
import 'package:app/store/storage_layout.dart';
import 'package:app/store/sync_manager.dart';
import 'package:app/theme/system_dynamic_color_scope.dart';
import 'package:app/theme/window_material_scope.dart';
import 'package:app/theme/overlay_material_scope.dart';
import 'package:app/ui/home_page.dart';
import 'package:app/ui/long_task_surface.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:app/ui/exit_work_dialog.dart';
import 'package:dynamic_color/dynamic_color.dart';
import 'package:app/ui/rch_overlay.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show ExternalLibrary;
import 'package:path_provider/path_provider.dart';

int _nextNativeExitBarrierRequestId = 0;

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  _installErrorLog();
  await RustLib.init(
    externalLibrary: Platform.isWindows
        ? ExternalLibrary.open(
            packagedWindowsRustLibraryPath(Platform.resolvedExecutable),
          )
        : null,
  );

  // Android：把 jniLibs 的原生库目录传给 Rust，供 pdfium 加载 libpdfium.so。
  if (defaultTargetPlatform == TargetPlatform.android) {
    final dir = await nativeLibraryDir();
    if (dir != null && dir.isNotEmpty) {
      await setNativeLibDir(dir: dir);
    }
  }

  // 启动恢复自定义根：标记文件优先，library.json 兜底（在打开数据库之前）。
  final customRoot =
      await readCacheRootMarker() ?? await _cacheDirFromLibraryJson();
  if (customRoot != null && customRoot.isNotEmpty) {
    if (_isInvalidRootForPlatform(customRoot)) {
      // 移动端残留 Windows 绝对路径（如 D:\...）：直接忽略并清掉标记，回退默认根，
      // 否则 SQLite 会在不存在的路径上打开失败导致启动崩溃。
      await writeCacheRootMarker('');
      debugPrint('[main] 忽略跨平台无效缓存根: $customRoot');
    } else {
      await setCacheRootPath(path: customRoot);
    }
  }
  if (Platform.isAndroid) {
    try {
      await _prepareAndroidDatabase(headless: false);
      await LibraryStore.instance.load(persist: false);
    } catch (error) {
      // No home screen, background jobs or automatic save after failed admission.
      final conflict = error.toString().contains('发现多个');
      runApp(
        MaterialApp(
          home: Scaffold(
            body: SafeArea(
              child: Center(
                child: Padding(
                  padding: const EdgeInsets.all(24),
                  child: Text(
                    conflict
                        ? '发现多个资料库，无法确定最新版本。已停止启动，请保留所有副本，核对备份后再恢复。'
                        : '无法安全打开资料库。请勿清除缓存或卸载应用。请检查可用空间和旧目录权限，保留备份后重新打开应用。',
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      return;
    }
  } else {
    await _loadLegacyDesktopLibrary();
  }

  // 检测未完成的根目录迁移（源根上的 migration.partial 标记）。
  final root = await cacheRootPath();
  final pending = await pendingMigration(root: root);
  final ehStore = EhSubscriptionStore.instance;
  final dailyCloudWorkflow = Cloud115BtDailyWorkflow(
    restoreCookieSession: Platform.isAndroid
        ? restoreCloud115CookieSessionWithoutInteraction
        : null,
  );
  ehStore.configureDailyCloudStageRunner(
    runCloudStage: (entries) =>
        dailyCloudWorkflow.run(entries: entries, outputDir: ehStore.outDir),
  );
  EhDailyCoordinator.initialize(ehStore);
  runApp(RchApp(startupPending: pending));

  // 非关键初始化放到首帧之后：保留原有自动同步/刮削与 AI 续跑语义，
  // 但不再让目录快照、资料库树、同步配置和自动流程阻塞用户进入首页。
  WidgetsBinding.instance.addPostFrameCallback((_) {
    unawaited(_initializeAfterFirstFrame());
  });
}

Future<String> _prepareAndroidDatabase({required bool headless}) async {
  final support = (await getApplicationSupportDirectory()).path;
  final dataRoot = StorageLayout.androidDataRoot(support);
  await dbPrepareAndroidStorage(
    dataRoot: dataRoot,
    legacyPaths: StorageLayout.legacyDatabaseCandidates(
      dataRoot: dataRoot,
      markerRoot: await cacheRootPath(),
      defaultCacheRoot: await defaultCacheRootPath(),
      supportRoot: support,
    ),
    headless: headless,
  );
  return dataRoot;
}

Future<void> _loadLegacyDesktopLibrary() async {
  // 数据愈合：当前根缺 database.db 时，从旧位置挑最新的一份搬入。
  await _healDatabaseLocation();

  // SQLite 迁移：library.json → database.db（幂等）
  if (!await dataIsMigrated()) {
    final lib = await LibraryStore.instance.filePath();
    try {
      await dataMigrateFromJson(jsonPath: lib);
    } catch (e) {
      // 迁移失败不阻塞启动：回退到纯 JSON 模式
      debugPrint('[main] SQLite 迁移失败，继续使用 JSON: $e');
    }
  }

  // 首帧只等待首页真正依赖的数据。启动时不再为了 JSON 备份阻塞 800ms 防抖保存。
  await LibraryStore.instance.load(persist: false);
}

Future<void> _initializeAfterFirstFrame() async {
  // 保留启动时刷新 JSON 备份的语义，但不等待它再启动其他后台服务。
  unawaited(LibraryStore.instance.saveToDisk());

  // 本地只读/轻量状态先恢复，再启动可能涉及同步与刮削的较重流程。
  await FolderSnapshotStore.instance.load();
  await LibraryCatalogStore.instance.loadTree();
  // Rebuild the read-only 115 status projection from the write ledger, then
  // poll only through already-cached Cookie sessions. No write is reachable.
  unawaited(Cloud115BtMonitor.instance.start());
  // RG-B 健壮性修复（A）：把崩溃/强制退出留下的 `running` 扫描残留恢复为中断终态，
  // 否则这些源会永久无法扫描。启动时内存 job 表为空 ⇒ 此调用安全（运行期不得调用）。
  try {
    final recovered = await remoteScanRecoverInterruptedAll();
    if (recovered > 0) {
      await appendScanDiag('startup_recovered_residual_running=$recovered');
    }
  } catch (error) {
    await appendScanDiag('startup_recovery_failed=$error');
  }
  await RemoteScanCoordinator.instance.restoreStatuses(
    LibraryStore.instance.sources,
  );
  // 用户要求：重启后**自动重连已保存凭据的书源**。会话是进程内的，否则每个
  // 远程源都要手点一次（第 60/63 轮实测：重启后封面队列完全静止）。
  // 非阻塞：连接是网络操作，不能让首帧后的初始化等它。
  unawaited(
    RemoteScanCoordinator.instance.warmUpSessions(
      LibraryStore.instance.sources,
    ),
  );

  // P1-E：启动**唯一**的 cover revision stream 订阅（进程级一次）。
  // 事件只是 wake-up，coordinator 收到后会重读 durable revision 并刷新本地聚合。
  RemoteScanCoordinator.instance.startCoverRevisionWatch();
  await SyncManager.instance.init();
  await AiUpscaleManager.instance.init();
  await AutomationCoordinator.instance.init();

  // Android also registers persistent WorkManager wakeups when opted in.
  if (Platform.isWindows || Platform.isAndroid) {
    await EhSubscriptionStore.instance.init();
    // 种子目录的统计要在启动时就有一份，否则"我这台机器上有多少种子"
    // 只有进 EH 面板才看得到。非阻塞：它扫的是目录，不该拖住启动。
    unawaited(EhSubscriptionStore.instance.refreshManifest());
    unawaited(EhSubscriptionStore.instance.refreshTorrentDirectory());
    await EhDailyCoordinator.instance.start();
  }
}

/// Android WorkManager launches this separate Flutter engine after the app
/// process is gone. No widget, dialog, QR login, or process-local session is
/// needed to restore the persisted workflow.
@pragma('vm:entry-point')
Future<void> ehDailyBackgroundMain() async {
  WidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('rch/eh_daily_worker');
  final store = EhSubscriptionStore.instance;
  var stopRequested = false;
  channel.setMethodCallHandler((call) async {
    if (call.method == 'stop') {
      stopRequested = true;
      if (store.busy) await store.cancel();
    }
  });
  var status = 'initialization_failed';
  EhDailyCoordinator? coordinator;
  try {
    await RustLib.init();
    final vault = platformCredentialVault();
    var sources = <BookSource>[];
    Future<List<BookSource>> readSources() => loadEhDailyBackgroundSources(
      readSources: dbLoadAllSources,
      vault: vault,
    );
    await bootstrapEhDailyStorage(
      readMarker: readCacheRootMarker,
      readLegacyRoot: _cacheDirFromLibraryJson,
      invalidRoot: _isInvalidRootForPlatform,
      setRoot: (root) => setCacheRootPath(path: root),
      currentRoot: () => _prepareAndroidDatabase(headless: true),
      loadLibrary: () async {
        final root = await cacheRootPath();
        if (await pendingMigration(root: root) != null) {
          throw StateError('缓存目录迁移尚未完成。');
        }
        sources = await readSources();
      },
    );
    await store.init();
    if (!store.dailyReady) throw StateError('每日工作流配置不可用。');
    final workflow = Cloud115BtDailyWorkflow(
      sources: () => sources,
      restoreCookieSession: (source) async {
        final latest = await readSources();
        final matching = latest.where((candidate) => candidate.id == source.id);
        if (matching.length != 1 ||
            matching.single.cookie != source.cookie ||
            matching.single.rootId != source.rootId ||
            matching.single.remoteOnly != source.remoteOnly ||
            matching.single.credentialRef != source.credentialRef) {
          throw StateError('115 书源已更改，请在应用中重新检查。');
        }
        await restoreCloud115CookieSessionWithoutInteraction(source);
      },
    );
    store.configureDailyCloudStageRunner(
      runCloudStage: (entries) =>
          workflow.run(entries: entries, outputDir: store.outDir),
    );
    if (stopRequested) {
      status = 'cancelled';
    } else if (store.dailyAutomation.dailyEnabled &&
        store.hasOutDir &&
        !await _backgroundOutputDirectoryWritable(store.outDir)) {
      status = 'waitingForOutputDirectory';
    } else {
      coordinator = EhDailyCoordinator(
        host: store,
        isAndroid: true,
        headless: true,
      );
      await coordinator.start();
      status = coordinator.status.name;
    }
  } catch (_) {
    // Native status stores a bounded category only, never credentials or paths.
    status = 'initialization_failed';
  } finally {
    coordinator?.dispose();
    try {
      await closeHeadlessCloud115CookieSessions();
    } catch (_) {
      // Cleanup cannot turn a completed remote write into a retry.
    }
    await channel.invokeMethod<void>('complete', {'status': status});
  }
}

Future<bool> _backgroundOutputDirectoryWritable(String path) async {
  final directory = Directory(path);
  if (!await directory.exists()) return false;
  final probe = File(
    '${directory.path}${Platform.pathSeparator}.rch_daily_probe_${DateTime.now().microsecondsSinceEpoch}',
  );
  try {
    await probe.writeAsBytes(const []);
    await probe.delete();
    return true;
  } catch (_) {
    try {
      if (await probe.exists()) await probe.delete();
    } catch (_) {
      // Surface the unavailable directory without exposing its path.
    }
    return false;
  }
}

/// 移动端（Android）拒绝 Windows 风格绝对路径（盘符 / UNC）作为缓存根。
bool _isInvalidRootForPlatform(String root) {
  if (Platform.isWindows || Platform.isMacOS || Platform.isLinux) return false;
  return RegExp(r'^[A-Za-z]:[\\/]').hasMatch(root) || root.startsWith(r'\\');
}

/// 全局错误日志：未捕获异常（含完整堆栈）追加写入缓存根目录 errors.log，
/// 用于远程排查（例如进入 115 子目录时的 RangeError）。
void _installErrorLog() {
  final prev = FlutterError.onError;
  FlutterError.onError = (details) {
    prev?.call(details);
    unawaited(
      _appendErrorLog(
        details.exceptionAsString(),
        details.stack?.toString() ?? '',
      ),
    );
  };
  PlatformDispatcher.instance.onError = (error, stack) {
    unawaited(_appendErrorLog(error.toString(), stack.toString()));
    return false; // 交给默认错误处理
  };
}

Future<void> _appendErrorLog(String error, String stack) async {
  try {
    final root = await cacheRootPath();
    final f = File('$root${Platform.pathSeparator}errors.log');
    final sink = f.openWrite(mode: FileMode.append);
    sink.writeln('--- ${DateTime.now().toIso8601String()} ---');
    sink.writeln(error);
    sink.writeln(stack);
    sink.writeln();
    await sink.close();
  } catch (_) {
    // 日志写入失败不影响应用
  }
}

/// 从 library.json 读取 settings.cacheDir（标记文件缺失时的兜底）。
Future<String?> _cacheDirFromLibraryJson() async {
  try {
    final dir = await getApplicationSupportDirectory();
    final f = File('${dir.path}${Platform.pathSeparator}library.json');
    if (!await f.exists()) return null;
    final j = jsonDecode(await f.readAsString()) as Map<String, dynamic>;
    return (j['settings'] as Map?)?['cacheDir'] as String?;
  } catch (_) {
    return null;
  }
}

/// 数据愈合：当前根目录缺 database.db 时，从候选位置
/// （支持目录、默认根）挑最新的一份复制过来，校验后删除源。
Future<void> _healDatabaseLocation() async {
  final currentRoot = await cacheRootPath();
  final dbFile = File('$currentRoot${Platform.pathSeparator}database.db');
  if (await dbFile.exists()) return;

  final candidates = <String>{
    (await getApplicationSupportDirectory()).path,
    await defaultCacheRootPath(),
  };
  String? best;
  DateTime? bestTime;
  for (final c in candidates) {
    if (c == currentRoot) continue;
    final f = File('$c${Platform.pathSeparator}database.db');
    if (!await f.exists()) continue;
    final t = await f.lastModified();
    if (best == null || t.isAfter(bestTime!)) {
      best = f.path;
      bestTime = t;
    }
  }
  if (best == null) return;
  try {
    final src = File(best);
    await src.copy(dbFile.path);
    final ok =
        await dbFile.exists() && await dbFile.length() == await src.length();
    if (ok) {
      await src.delete();
      debugPrint('[main] database.db 已搬入当前根目录: $currentRoot');
    } else {
      await dbFile.delete();
    }
  } catch (e) {
    debugPrint('[main] 搬入 database.db 失败: $e');
  }
}

class RchApp extends StatefulWidget {
  const RchApp({super.key, this.startupPending});
  final (String, String)? startupPending;

  @override
  State<RchApp> createState() => _RchAppState();
}

class _RchAppState extends State<RchApp> with WidgetsBindingObserver {
  bool _micaSupported = false;
  bool _micaCapabilityLoaded = false;
  bool _micaApplied = false;
  int _materialRequestGeneration = 0;
  String? _lastWindowMaterialSetting;
  String? _lastWindowThemeModeSetting;
  String? _lastWindowCaptionKey;
  late final AppLifecycleListener _windowLifecycleListener;
  final ExitRequestGate _exitRequestGate = ExitRequestGate();
  bool _bypassTrayOnce = false;

  bool get _isWindows => defaultTargetPlatform == TargetPlatform.windows;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _windowLifecycleListener = AppLifecycleListener(onResume: _onWindowResume);
    if (_isWindows) {
      DesktopTrayController.install(
        onTrayExitRequested: _handleTrayExitRequested,
      );
      final settings = LibraryStore.instance.settings;
      _lastWindowMaterialSetting = settings.windowMaterial;
      _lastWindowThemeModeSetting = settings.themeMode;
      LibraryStore.instance.addListener(_onSettingsChanged);
      unawaited(_loadWindowMaterialCapability());
    }
  }

  @override
  Future<AppExitResponse> didRequestAppExit() => _exitRequestGate.run(
    duplicateResult: AppExitResponse.cancel,
    action: _handleAppExitRequest,
  );

  Future<void> _handleTrayExitRequested() async {
    if (!mounted) return;
    // Tray menu "退出 RCH" must run the real exit flow once, bypassing the
    // tray-hide branch while still honoring active-task protection.
    _bypassTrayOnce = true;
    await DesktopTrayController.requestClose();
  }

  Future<AppExitResponse> _handleAppExitRequest() async {
    if (_isWindows) {
      final bypassTray = _bypassTrayOnce;
      _bypassTrayOnce = false;
      var saved = LibraryStore.instance.settings.desktopExitBehavior;
      var route = DesktopExitBehavior.route(
        savedBehavior: saved,
        bypassTray: bypassTray,
      );
      if (route == DesktopExitRoute.ask) {
        final dialogContext = AiUpscaleManager.navigatorKey.currentContext;
        if (dialogContext == null || !dialogContext.mounted) {
          return AppExitResponse.cancel;
        }
        final choice = await showRchDialog<String>(
          context: dialogContext,
          barrierDismissible: false,
          builder: (_) => const DesktopExitBehaviorDialog(),
        );
        if (choice == null) return AppExitResponse.cancel;
        saved = DesktopExitBehavior.normalize(choice);
        route = DesktopExitBehavior.route(savedBehavior: saved);
        final store = LibraryStore.instance;
        store.settings.desktopExitBehavior = saved;
        store.updateSettings(store.settings);
      }
      if (route == DesktopExitRoute.hideToTray) {
        // Hiding keeps the process alive and must not wait on a batch task.
        unawaited(LibraryStore.instance.flushPendingSave());
        // Do NOT take the exit barriers: background scan/cover/monitor work
        // must keep running while the main window is hidden in the tray.
        final hidden = await DesktopTrayController.hideToTray();
        if (!hidden) {
          final ctx = AiUpscaleManager.navigatorKey.currentContext;
          if (ctx != null && ctx.mounted) {
            ScaffoldMessenger.maybeOf(ctx)?.showSnackBar(
              const SnackBar(content: Text('无法隐藏到系统托盘，RCH 保持打开。')),
            );
          }
        }
        return AppExitResponse.cancel;
      }
    }
    final registry = LongTaskRegistry.instance;
    final taskAdmissionBarrier = registry.beginExitBarrier();
    final nativeBarrierRequestId = BigInt.from(
      ++_nextNativeExitBarrierRequestId,
    );
    final monitor = Cloud115BtMonitor.instance;
    var nativeBarrierMayBeHeld = false;
    var keepBarriersForExit = false;
    void restoreMonitorAfterFailedExit(bool wasStarted) {
      if (!wasStarted) return;
      unawaited(monitor.start());
    }

    try {
      // Set the native gate before reading activity. A worker admitted just
      // before the gate is visible in this atomic snapshot; later wakes defer.
      nativeBarrierMayBeHeld = true;
      bool? hasActiveRemoteCoverWorkers;
      try {
        hasActiveRemoteCoverWorkers = await remoteCoverWorkersBeginExitBarrier(
          requestId: nativeBarrierRequestId,
        ).timeout(const Duration(seconds: 2));
      } catch (_) {
        // Unknown remains distinct from confirmed activity. If no other known
        // work exists, preserve the user's fast-exit policy.
        hasActiveRemoteCoverWorkers = null;
      }

      var monitorStatusKnown = false;
      if (registry.activeSnapshot().isNotEmpty || monitor.isPolling) {
        try {
          await monitor.refreshSummary().timeout(const Duration(seconds: 2));
          monitorStatusKnown = true;
        } catch (_) {
          // Retain the last in-memory summary; the exit prompt must remain usable
          // if the operational status query itself is unavailable.
          monitorStatusKnown = false;
        }
      }
      if (!mounted) {
        keepBarriersForExit = true;
        return AppExitResponse.exit;
      }
      var tasks = registry.activeSnapshot();
      var monitorIsPolling = monitor.isPolling;
      var monitorSummary = monitor.summaryValue;
      if (!shouldPromptBeforeExit(
        hasActiveTasks: tasks.isNotEmpty,
        // Tracked cloud records alone do not establish active local work.
        hasActiveMonitorPolling: monitorIsPolling,
        monitorStatusKnown: monitorStatusKnown,
        hasActiveNativeWork: hasActiveRemoteCoverWorkers,
      )) {
        // onDetach is too late to await SQLite writes. Flush before the
        // final activity check, not before asking active tasks to stop.
        final store = LibraryStore.instance;
        await store.flushPendingSave();
        if (store.lastSaveError != null) {
          final ctx = AiUpscaleManager.navigatorKey.currentContext;
          if (ctx == null || !ctx.mounted) return AppExitResponse.cancel;
          final leave = await showRchDialog<bool>(
            context: ctx,
            builder: (context) => AlertDialog(
              title: const Text('本地数据未确认保存'),
              content: const Text('部分阅读记录或设置可能未保存。直接退出可能丢失最近的更改。'),
              actions: [
                TextButton(
                  onPressed: () => Navigator.pop(context, true),
                  child: const Text('仍然退出'),
                ),
                FilledButton(
                  onPressed: () => Navigator.pop(context, false),
                  child: const Text('留在应用'),
                ),
              ],
            ),
          );
          if (leave != true) return AppExitResponse.cancel;
        }
        // Recheck immediately before the no-prompt exit path. Both task
        // admission barriers remain held across this await.
        final finalNativeActivity = await _readNativeCoverActivityForExit();
        final finalTasks = registry.activeSnapshot();
        final newActivity = exitRequestFoundNewActivity(
          initiallyKnownTaskIds: tasks.map((task) => task.id).toSet(),
          currentTasks: finalTasks,
          initiallyKnownNativeActivity: hasActiveRemoteCoverWorkers,
          currentNativeActivity: finalNativeActivity,
        );
        final monitorBecameActive = monitor.isPolling;
        if (!newActivity && !monitorBecameActive) {
          keepBarriersForExit = true;
          return AppExitResponse.exit;
        }

        tasks = finalTasks;
        hasActiveRemoteCoverWorkers = finalNativeActivity;
        monitorIsPolling = monitor.isPolling;
        monitorSummary = monitor.summaryValue;
        if (monitorIsPolling && !monitorStatusKnown) {
          try {
            await monitor.refreshSummary().timeout(const Duration(seconds: 2));
            monitorStatusKnown = true;
            monitorSummary = monitor.summaryValue;
          } catch (_) {
            monitorStatusKnown = false;
          }
        }
      }
      final initiallyKnownTaskIds = tasks.map((task) => task.id).toSet();
      final dialogContext = AiUpscaleManager.navigatorKey.currentContext;
      if (dialogContext == null || !dialogContext.mounted) {
        return AppExitResponse.cancel;
      }

      final shouldExit = await showRchDialog<bool>(
        context: dialogContext,
        barrierDismissible: false,
        builder: (_) => ExitWorkDialog(
          tasks: tasks,
          monitorSummary: monitorSummary,
          monitorIsPolling: monitorIsPolling,
          monitorStatusUnknown: !monitorStatusKnown,
          hasActiveRemoteCoverWorkers: hasActiveRemoteCoverWorkers == true,
          prepareForExit: () async {
            final prepared = await registry.prepareForExit(
              registry.activeSnapshot(),
              timeout: const Duration(seconds: 15),
            );
            if (!prepared.completed) return prepared;
            final monitorWasStarted = monitor.isStarted;
            try {
              await monitor.stopForExit();
            } catch (_) {
              restoreMonitorAfterFailedExit(monitorWasStarted);
              return const ExitPreparationResult(
                completed: false,
                failedLabels: ['115 本地核对暂停失败'],
                unpreparedLabels: [],
                timedOut: false,
              );
            }
            try {
              await LibraryStore.instance.flushPendingSave();
              if (LibraryStore.instance.lastSaveError != null) {
                throw StateError('Local save not confirmed');
              }
              await FolderSnapshotStore.instance.flush();
            } catch (_) {
              restoreMonitorAfterFailedExit(monitorWasStarted);
              return const ExitPreparationResult(
                completed: false,
                failedLabels: ['本地数据保存'],
                unpreparedLabels: [],
                timedOut: false,
              );
            }
            // The gate prevents new admissions; this snapshot verifies it
            // immediately before committing an exit that required a dialog.
            final finalNativeActivity = await _readNativeCoverActivityForExit();
            final finalTasks = registry.activeSnapshot();
            final newActivity = exitRequestFoundNewActivity(
              initiallyKnownTaskIds: initiallyKnownTaskIds,
              currentTasks: finalTasks,
              initiallyKnownNativeActivity: hasActiveRemoteCoverWorkers,
              currentNativeActivity: finalNativeActivity,
            );
            if (newActivity) {
              initiallyKnownTaskIds.addAll(finalTasks.map((task) => task.id));
              if (finalNativeActivity == true) {
                hasActiveRemoteCoverWorkers = true;
              }
              restoreMonitorAfterFailedExit(monitorWasStarted);
              return const ExitPreparationResult(
                completed: false,
                failedLabels: ['退出确认期间发现新的后台活动，请再次确认'],
                unpreparedLabels: [],
                timedOut: false,
              );
            }
            return prepared;
          },
        ),
      );
      if (shouldExit == true) {
        keepBarriersForExit = true;
        return AppExitResponse.exit;
      }
      return AppExitResponse.cancel;
    } finally {
      if (!keepBarriersForExit) {
        if (nativeBarrierMayBeHeld) {
          try {
            await remoteCoverWorkersEndExitBarrier(
              requestId: nativeBarrierRequestId,
            );
          } catch (error) {
            debugPrint(
              '[exit] failed to release native worker barrier: $error',
            );
          }
        }
        taskAdmissionBarrier.release();
      }
    }
  }

  Future<bool?> _readNativeCoverActivityForExit() async {
    try {
      return await remoteCoverWorkersActive().timeout(
        const Duration(seconds: 2),
      );
    } catch (_) {
      // Per the chosen policy, an unavailable status is not positive evidence
      // of work and must not create an idle-exit prompt.
      return null;
    }
  }

  Future<void> _loadWindowMaterialCapability() async {
    _applyWindowCaptionTheme();
    final supported = await WindowMaterialController.isMicaSupported();
    if (!mounted) return;
    setState(() {
      _micaSupported = supported;
      _micaCapabilityLoaded = true;
    });
    await _applyWindowMaterial();
  }

  void _onSettingsChanged() {
    if (!_isWindows) return;
    _applyWindowCaptionTheme();
    final settings = LibraryStore.instance.settings;
    final material = settings.windowMaterial;
    final themeMode = settings.themeMode;
    if (material == _lastWindowMaterialSetting &&
        themeMode == _lastWindowThemeModeSetting) {
      return;
    }
    _lastWindowMaterialSetting = material;
    _lastWindowThemeModeSetting = themeMode;
    if (_micaCapabilityLoaded) unawaited(_applyWindowMaterial());
  }

  void _onWindowResume() {
    if (_isWindows && _micaCapabilityLoaded) {
      _applyWindowCaptionTheme();
      unawaited(_applyWindowMaterial());
    }
  }

  @override
  void didChangePlatformBrightness() {
    if (_isWindows) _applyWindowCaptionTheme();
  }

  void _applyWindowCaptionTheme() {
    if (!_isWindows) return;
    final settings = LibraryStore.instance.settings;
    final brightness = switch (settings.themeMode) {
      'light' => Brightness.light,
      'dark' => Brightness.dark,
      _ => WidgetsBinding.instance.platformDispatcher.platformBrightness,
    };
    final scheme = AppTheme.build(
      brightness: brightness,
      palette: settings.themePalette,
      font: settings.appFont,
    ).colorScheme;
    final caption = scheme.surface;
    final text = scheme.onSurface;
    final border = Color.lerp(scheme.surface, scheme.onSurface, 0.18)!;
    final key =
        '${caption.toARGB32()}-${text.toARGB32()}-${border.toARGB32()}';
    if (key == _lastWindowCaptionKey) return;
    _lastWindowCaptionKey = key;
    unawaited(
      WindowMaterialController.setCaptionColors(
        caption: caption.toARGB32(),
        text: text.toARGB32(),
        border: border.toARGB32(),
      ),
    );
  }

  Future<void> _applyWindowMaterial() async {
    if (!_isWindows || !_micaCapabilityLoaded) return;
    final generation = ++_materialRequestGeneration;
    final settings = LibraryStore.instance.settings;
    final useMica = _micaSupported && settings.windowMaterial == 'mica';
    final applied = await WindowMaterialController.setMaterial(
      useMica ? 'mica' : 'standard',
      themeMode: settings.themeMode,
    );
    if (!mounted || generation != _materialRequestGeneration) return;

    final micaApplied = useMica && applied;
    final micaSupported = useMica && !applied ? false : _micaSupported;
    if (_micaApplied != micaApplied || _micaSupported != micaSupported) {
      setState(() {
        _micaApplied = micaApplied;
        _micaSupported = micaSupported;
      });
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    if (_isWindows) {
      LibraryStore.instance.removeListener(_onSettingsChanged);
      DesktopTrayController.uninstall();
    }
    _windowLifecycleListener.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    // 监听设置变化，亮度、配色与应用字体即时生效。
    return AnimatedBuilder(
      animation: LibraryStore.instance,
      builder: (context, _) {
        final settings = LibraryStore.instance.settings;
        final themeMode = switch (settings.themeMode) {
          'light' => ThemeMode.light,
          'system' => ThemeMode.system,
          _ => ThemeMode.dark,
        };
        return DynamicColorBuilder(
          builder: (lightDynamic, darkDynamic) {
            final isAndroid = defaultTargetPlatform == TargetPlatform.android;
            final useDynamicColors =
                isAndroid && settings.useSystemDynamicColors;
            final lightScheme = useDynamicColors && lightDynamic != null
                ? AppTheme.fromSystemDynamicColor(
                    lightDynamic,
                    brightness: Brightness.light,
                  )
                : null;
            final darkScheme = useDynamicColors && darkDynamic != null
                ? AppTheme.fromSystemDynamicColor(
                    darkDynamic,
                    brightness: Brightness.dark,
                  )
                : null;
            return SystemDynamicColorScope(
              dynamicColorsAvailable:
                  isAndroid && (lightDynamic != null || darkDynamic != null),
              child: WindowMaterialScope(
                micaSupported: _micaSupported,
                child: OverlayMaterialScope(
                  acrylicSelected: settings.overlayMaterial == 'acrylic',
                  child: MaterialApp(
                    debugShowCheckedModeBanner: false,
                    title: 'RCH',
                    color: _micaApplied ? Colors.transparent : null,
                    navigatorKey: AiUpscaleManager.navigatorKey,
                    builder: (context, child) => MediaQuery(
                      // 安卓触屏：降低手势判定阈值（touchSlop 18→13.5,panSlop 36→27），
                      // 双指缩放/滑动更容易触发（指甲长、小幅捏合也能识别）。
                      data: MediaQuery.of(context).copyWith(
                        gestureSettings:
                            defaultTargetPlatform == TargetPlatform.android
                            ? const DeviceGestureSettings(touchSlop: 13.5)
                            : null,
                      ),
                      child: Stack(
                        children: [
                          ?child,
                          // 全局长任务浮层：所有后台任务统一在一条长条里显示进度，
                          // 点击才展开明细。AI 超分也走这里（不再单独常驻）。
                          Align(
                            alignment: Alignment.topRight,
                            child: SafeArea(
                              child: LongTaskSurface(
                                style: settings.taskIndicatorStyle,
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                    theme: AppTheme.build(
                      brightness: Brightness.light,
                      palette: settings.themePalette,
                      font: settings.appFont,
                      dynamicColorScheme: lightScheme,
                      transparentWindowBackdrop: _micaApplied,
                    ),
                    darkTheme: AppTheme.build(
                      brightness: Brightness.dark,
                      palette: settings.themePalette,
                      font: settings.appFont,
                      dynamicColorScheme: darkScheme,
                      transparentWindowBackdrop: _micaApplied,
                    ),
                    themeMode: themeMode,
                    home: PopScope(
                      canPop: defaultTargetPlatform != TargetPlatform.android,
                      onPopInvokedWithResult: (didPop, result) async {
                        if (didPop ||
                            defaultTargetPlatform != TargetPlatform.android) {
                          return;
                        }
                        if (await didRequestAppExit() == AppExitResponse.exit) {
                          await SystemNavigator.pop();
                        }
                      },
                      child: _LifecycleFlush(
                        startupPending: widget.startupPending,
                        child: const HomePage(),
                      ),
                    ),
                  ),
                ),
              ),
            );
          },
        );
      },
    );
  }
}

/// 应用生命周期兜底：退出时强制 flush 待保存的库数据，
/// 配合 LibraryStore 的防抖全量保存，避免正常退出丢标签。
class _LifecycleFlush extends StatefulWidget {
  const _LifecycleFlush({required this.child, this.startupPending});
  final Widget child;
  final (String, String)? startupPending;

  @override
  State<_LifecycleFlush> createState() => _LifecycleFlushState();
}

class _LifecycleFlushState extends State<_LifecycleFlush> {
  late final AppLifecycleListener _listener;

  @override
  void initState() {
    super.initState();
    _listener = AppLifecycleListener(onHide: _flush, onDetach: _flush);
    final pending = widget.startupPending;
    WidgetsBinding.instance.addPostFrameCallback(
      (_) => unawaited(_runStartupPrompts(pending)),
    );
  }

  Future<void> _runStartupPrompts((String, String)? pending) async {
    if (pending != null) await _offerResumeMigration(pending);
    if (!mounted) return;
    final shouldPrompt = await claimStartupAllFilesAccessPrompt();
    if (!mounted || !shouldPrompt) return;
    await ensureAllFilesAccess(
      context,
      explanation: '读取手机共享存储中的漫画、识别本地文件夹、访问外部文件以及导出文件，需要此权限。',
    );
  }

  Future<void> _flush() async {
    await LibraryStore.instance.flushPendingSave();
    await FolderSnapshotStore.instance.flush();
  }

  /// 启动时检测到未完成的根目录迁移 → 提供"继续迁移"。
  Future<void> _offerResumeMigration((String, String) pending) async {
    final (from, to) = pending;
    final messenger = ScaffoldMessenger.of(context);
    final resume = await showRchDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('检测到未完成的缓存迁移'),
        content: Text('上次迁移根目录时应用被中断：\n$from\n → \n$to\n\n数据未受影响，是否继续迁移？'),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(false),
            child: const Text('稍后'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(ctx).pop(true),
            child: const Text('继续迁移'),
          ),
        ],
      ),
    );
    if (resume != true) return;
    final taskLease = LongTaskRegistry.instance.tryRegister(
      kind: 'cache_root_migration_recovery',
      label: '恢复缓存根目录迁移',
      phase: '继续复制数据库与缓存',
    );
    if (taskLease == null) return;
    try {
      final supportDir = (await getApplicationSupportDirectory()).path;
      await migrateCacheRoot(from: from, to: to, supportDir: supportDir);
      await setCacheRootPath(path: to);
      await writeCacheRootMarker(to);
      await reopenDataDb();
      final store = LibraryStore.instance;
      store.settings.cacheDir = to;
      store.updateSettings(store.settings);
      try {
        await deleteMigratedItems(root: from);
      } catch (_) {
        // 旧目录清理失败不阻断恢复完成提示
      }
      messenger.showSnackBar(const SnackBar(content: Text('缓存迁移已恢复完成')));
    } catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('恢复迁移失败: $e')));
    } finally {
      taskLease.dispose();
    }
  }

  @override
  void dispose() {
    _listener.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
