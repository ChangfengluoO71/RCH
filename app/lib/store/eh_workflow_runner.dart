import 'package:app/store/cloud115_bt_batch.dart' as bt_batch;
import 'package:app/store/cloud115_bt_daily_workflow.dart' as bt_daily;
import 'package:app/store/cloud115_session.dart';
import 'package:app/store/eh_daily_coordinator.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/library_store.dart';
import 'package:flutter/foundation.dart';

/// Configuration guidance details for the task-panel shortcut.
class EhWorkflowConfigIssue {
  const EhWorkflowConfigIssue(this.message, this.settingsTitle);
  final String message;
  final String settingsTitle;
}

class EhWorkflowRunResult {
  const EhWorkflowRunResult({required this.ok, required this.message});
  final bool ok;
  final String message;
}

/// Headless runner for the manual "E站订阅完整工作流".
///
/// The settings page keeps switches, page count and time; the run button lives
/// in the task progress panel. This runner reuses the same stores and 115
/// batch processor as the settings UI, without depending on widget state.
class EhWorkflowRunner extends ChangeNotifier {
  EhWorkflowRunner._();
  static final instance = EhWorkflowRunner._();

  bool _running = false;
  String _phase = '';
  String lastStatus = '尚未运行';
  String? _lastError;

  bool get running => _running;
  String get phase => _phase;
  String? get lastError => _lastError;

  Future<EhWorkflowConfigIssue?> configIssue() async {
    final store = EhSubscriptionStore.instance;
    if (!store.rulesLoaded) {
      try {
        await store.init();
      } catch (_) {}
    }
    if (!store.rulesLoaded) {
      return const EhWorkflowConfigIssue(
        'E 站订阅规则尚未加载完成',
        'EH 订阅与自动化',
      );
    }
    if (!store.hasOutDir) {
      return const EhWorkflowConfigIssue(
        '请先在设置 → EH 订阅与自动化 → 常驻选项中选择种子保存目录',
        'EH 订阅与自动化',
      );
    }
    try {
      final ledger = await bt_batch.Cloud115BtBatchLedger
          .inApplicationSupportDirectory();
      final prefs = await ledger.selectionPreferences();
      if (prefs.mode == bt_batch.Cloud115BtDeliveryMode.cloud115) {
        if (prefs.sourceId == null || prefs.target == null) {
          return const EhWorkflowConfigIssue(
            '已选择 115 云下载，但还没配置 115 Cookie 书源和目标目录。请先到设置 → EH 订阅与自动化 → 常驻选项中配置，或改选“仅保存种子到本地”。',
            'EH 订阅与自动化',
          );
        }
        final savedSource = LibraryStore.instance.sourceById(prefs.sourceId!);
        if (savedSource == null ||
            !savedSource.is115 ||
            savedSource.remoteOnly ||
            (savedSource.cookie ?? '').trim().isEmpty) {
          return const EhWorkflowConfigIssue(
            '已保存的 115 Cookie 书源不可用。请先在“书源”中登录 115，再到设置 → EH 订阅与自动化 → 高级选项重新保存 115 书源，或改选“仅保存种子到本地”。',
            'EH 订阅与自动化',
          );
        }
      }
    } catch (e) {
      return EhWorkflowConfigIssue(
        '读取 EH 云下载配置失败：$e',
        'EH 订阅与自动化',
      );
    }
    return null;
  }

  Future<EhWorkflowRunResult> runManual({
    Future<bool> Function(String message)? confirmCloudWrite,
  }) async {
    if (_running) {
      return const EhWorkflowRunResult(ok: false, message: '完整工作流正在运行');
    }
    final issue = await configIssue();
    if (issue != null) {
      return EhWorkflowRunResult(ok: false, message: issue.message);
    }
    final store = EhSubscriptionStore.instance;
    _running = true;
    _phase = '准备运行';
    _lastError = null;
    notifyListeners();
    BigInt? lease;
    try {
      lease = await store.tryAcquireWorkflowLease();
      if (lease == null) {
        _lastError = '另一个完整工作流正在运行';
        return const EhWorkflowRunResult(ok: false, message: '另一个完整工作流正在运行');
      }
      await store.saveRules();
      _phase = 'EH 订阅扫描';
      notifyListeners();
      final outcome = await store.run(
        source: EhDailyRunSource.manual,
        workflowLease: lease,
      );
      if (!outcome.started) {
        _lastError = outcome.error ?? 'EH 检查未启动';
        lastStatus = _lastError!;
        return EhWorkflowRunResult(ok: false, message: lastStatus);
      }
      _phase = '检查本地种子目录';
      notifyListeners();
      await store.refreshTorrentDirectory();
      final inventory = store.torrentDirectoryReport;
      final scanCompleted = outcome.status == EhDailyRunStatus.completed;
      if (inventory.status != EhManifestReadStatus.ready &&
          inventory.status != EhManifestReadStatus.empty) {
        final error =
            '${scanCompleted ? '' : '${outcome.error ?? 'EH 扫描未完整结束'}；'}'
            '种子保存目录未能读取或校验；未启动 115 批次。';
        await _recordResult(
          store,
          outcome,
          status: EhDailyRunStatus.partial,
          error: error,
        );
        _lastError = error;
        lastStatus = error;
        return EhWorkflowRunResult(ok: false, message: error);
      }
      final entries = inventory.entries
          .where(
            (entry) =>
                entry.fileStatus == EhSavedFileStatus.present &&
                entry.validationStatus == EhTorrentValidationStatus.valid &&
                entry.item.file.isNotEmpty,
          )
          .toList()
          .reversed
          .toList();
      final ledger = await bt_batch.Cloud115BtBatchLedger
          .inApplicationSupportDirectory();
      final prefs = await ledger.selectionPreferences();
      final cloudMode = prefs.mode == bt_batch.Cloud115BtDeliveryMode.cloud115;
      if (cloudMode && entries.isNotEmpty) {
        final confirmed = confirmCloudWrite == null
            ? true
            : await confirmCloudWrite(
                '将处理 ${entries.length} 个通过校验的本地种子，并按设置向 115 提交；已有记录由 115 在提交时处理。接口接受请求不代表云端下载已完成。',
              );
        if (!confirmed) {
          const message = '已取消：未启动 115 批次';
          await _recordResult(
            store,
            outcome,
            status: scanCompleted
                ? EhDailyRunStatus.completed
                : EhDailyRunStatus.partial,
            error: scanCompleted ? null : outcome.error,
            cloudStage: const EhDailyCloudStageResult(
              status: EhDailyCloudStageStatus.notRun,
              message: message,
            ),
          );
          lastStatus = message;
          return const EhWorkflowRunResult(ok: false, message: message);
        }
      }
      _phase = cloudMode ? '处理 115 批次' : '整理本地种子';
      notifyListeners();
      EhDailyCloudStageResult cloudStage;
      if (!cloudMode) {
        cloudStage = const EhDailyCloudStageResult(
          status: EhDailyCloudStageStatus.notRun,
          message: '按选择仅运行到本地种子保存；本次未访问或写入 115。',
        );
      } else {
        final workflow = bt_daily.Cloud115BtDailyWorkflow(
          restoreCookieSession: restoreCloud115CookieSessionWithoutInteraction,
        );
        cloudStage = await workflow.run(
          entries: entries,
          outputDir: store.outDir,
        );
      }
      final runStatus =
          scanCompleted &&
              (cloudStage.status == EhDailyCloudStageStatus.completed ||
                  cloudStage.status == EhDailyCloudStageStatus.notRun)
          ? EhDailyRunStatus.completed
          : EhDailyRunStatus.partial;
      final errorParts = <String>[
        if (!scanCompleted) outcome.error ?? 'EH 扫描未完整结束',
        if (cloudStage.message?.trim().isNotEmpty == true)
          cloudStage.message!.trim(),
        if (cloudStage.status == EhDailyCloudStageStatus.failed)
          cloudStage.message ?? '115 批次失败',
      ];
      final error = errorParts.isEmpty ? null : errorParts.join('；');
      await _recordResult(
        store,
        outcome,
        status: runStatus,
        error: error,
        cloudStage: cloudStage,
      );
      final verified = inventory.entries
          .where(
            (entry) =>
                entry.fileStatus == EhSavedFileStatus.present &&
                entry.validationStatus == EhTorrentValidationStatus.valid,
          )
          .length;
      lastStatus =
          '${scanCompleted ? 'EH 检查完成' : 'EH 扫描未完整结束'}；'
          '新增 ${outcome.saved} 个，已校验 $verified 个'
          '${cloudStage.message?.trim().isNotEmpty == true ? '；${cloudStage.message}' : ''}';
      return EhWorkflowRunResult(ok: runStatus == EhDailyRunStatus.completed, message: lastStatus);
    } catch (error) {
      _lastError = '$error';
      lastStatus = '完整工作流未完成：$error';
      return EhWorkflowRunResult(ok: false, message: lastStatus);
    } finally {
      if (lease != null) {
        try {
          await store.releaseWorkflowLease(lease);
        } catch (_) {}
      }
      _running = false;
      _phase = '';
      notifyListeners();
    }
  }

  Future<void> _recordResult(
    EhSubscriptionStore store,
    EhRunOutcome outcome, {
    required EhDailyRunStatus status,
    String? error,
    EhDailyCloudStageResult cloudStage = const EhDailyCloudStageResult(),
  }) async {
    final previous = store.dailyAutomation.lastRun;
    final run = previous != null && previous.source == EhDailyRunSource.manual
        ? previous.copyWith(
            status: status,
            saved: outcome.saved,
            error: error,
            cloudStage: cloudStage,
          )
        : EhDailyRunRecord(
            date: ehLocalDateKey(DateTime.now()),
            source: EhDailyRunSource.manual,
            status: status,
            saved: outcome.saved,
            error: error,
            cloudStage: cloudStage,
          );
    try {
      await store.updateDailyRun(run);
    } catch (_) {}
  }
}
