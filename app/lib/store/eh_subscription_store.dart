import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:app/store/eh_daily_coordinator.dart';
import 'package:app/src/rust/api/eh_subscription.dart' as eh_api;
import 'package:app/store/long_task_registry.dart';
import 'package:app/store/eh_daily_task_view.dart';
import 'package:app/store/eh_daily_result_retention.dart';
import 'package:flutter/foundation.dart';
import 'package:path_provider/path_provider.dart';

typedef EhRulesWriter = Future<void> Function(String rulesJson);
typedef EhCollectRunner = Future<String> Function(String rulesJson);
typedef EhProbeRunner = Future<EhProbe> Function(String rulesJson);
const ehDailyNoNetworkMessage = 'E 站无网络连接，已取消每日任务。';

class _EhDailyNetworkUnavailable implements Exception {
  const _EhDailyNetworkUnavailable();

  @override
  String toString() => ehDailyNoNetworkMessage;
}

typedef EhLiveImportPlanner =
    Future<String> Function({
      required String rulesJson,
      required String workTitle,
      required String creatorsJson,
      required String snapshotJson,
      required String number,
    });
typedef EhDailyCloudStageRunner =
    Future<EhDailyCloudStageResult> Function(
      List<EhCheckedManifestEntry> entries,
    );

/// 一条已保存的种子（对应 Rust 侧 `EhSavedItem` 的 JSON 形状）。
class EhSavedItem {
  const EhSavedItem({
    required this.infohash,
    required this.titleJpn,
    required this.rating,
    required this.downloads,
    required this.requiredDl,
    required this.postedUtc,
    required this.ageYears,
    required this.category,
    required this.filecount,
    required this.filesize,
    required this.tags,
    required this.file,
    required this.bytes,
    this.torrentName = '',
    this.savedAtUtc = '未知',
  });

  final String infohash;
  final String titleJpn;
  final double rating;
  final int downloads;
  final int requiredDl;
  final String postedUtc;
  final double? ageYears;
  final String category;
  final int? filecount;
  final int? filesize;
  final List<String> tags;
  final String file;
  final int bytes;
  final String torrentName;
  final String savedAtUtc;

  static EhSavedItem fromJson(Map<String, dynamic> j) => EhSavedItem(
    infohash: j['infohash'] as String? ?? '',
    titleJpn: j['title_jpn'] as String? ?? '',
    rating: (j['rating'] as num?)?.toDouble() ?? 0,
    downloads: (j['downloads'] as num?)?.toInt() ?? 0,
    requiredDl: (j['required_dl'] as num?)?.toInt() ?? 0,
    postedUtc: j['posted_utc'] as String? ?? '未知',
    ageYears: (j['age_years'] as num?)?.toDouble(),
    category: j['category'] as String? ?? '',
    filecount: (j['filecount'] as num?)?.toInt(),
    filesize: (j['filesize'] as num?)?.toInt(),
    tags: (j['tags'] as List?)?.map((e) => e.toString()).toList() ?? const [],
    file: j['file'] as String? ?? '',
    bytes: (j['bytes'] as num?)?.toInt() ?? 0,
    torrentName: j['torrent_name'] as String? ?? '',
    savedAtUtc: j['saved_at_utc'] as String? ?? '未知',
  );
}

enum EhManifestReadStatus {
  unconfigured,
  missing,
  empty,
  ready,
  damaged,
  unreadable,
}

enum EhSavedFileStatus {
  present,
  missing,
  unsafePath,
  notRegularFile,
  unreadable,
  notChecked,
}

enum EhTorrentValidationStatus {
  valid,
  sizeMismatch,
  invalidTorrent,
  infohashMismatch,
  tooLarge,
  unreadable,
  notChecked,
}

class EhCheckedManifestEntry {
  const EhCheckedManifestEntry({
    required this.item,
    required this.fileStatus,
    required this.validationStatus,
    required this.fullPath,
  });

  final EhSavedItem item;
  final EhSavedFileStatus fileStatus;
  final EhTorrentValidationStatus validationStatus;
  final String? fullPath;

  static EhCheckedManifestEntry fromJson(Map<String, dynamic> json) =>
      EhCheckedManifestEntry(
        item: EhSavedItem.fromJson(
          Map<String, dynamic>.from(json['item'] as Map),
        ),
        fileStatus: switch (json['file_status']) {
          'present' => EhSavedFileStatus.present,
          'missing' => EhSavedFileStatus.missing,
          'unsafe_path' => EhSavedFileStatus.unsafePath,
          'not_regular_file' => EhSavedFileStatus.notRegularFile,
          'unreadable' => EhSavedFileStatus.unreadable,
          _ => EhSavedFileStatus.notChecked,
        },
        validationStatus: switch (json['validation_status']) {
          'valid' => EhTorrentValidationStatus.valid,
          'size_mismatch' => EhTorrentValidationStatus.sizeMismatch,
          'invalid_torrent' => EhTorrentValidationStatus.invalidTorrent,
          'infohash_mismatch' => EhTorrentValidationStatus.infohashMismatch,
          'too_large' => EhTorrentValidationStatus.tooLarge,
          'unreadable' => EhTorrentValidationStatus.unreadable,
          _ => EhTorrentValidationStatus.notChecked,
        },
        fullPath: json['full_path'] as String?,
      );
}

class EhManifestReport {
  const EhManifestReport({
    required this.status,
    this.entries = const [],
    this.invalidEntries = 0,
    this.errorCode,
  });

  final EhManifestReadStatus status;
  final List<EhCheckedManifestEntry> entries;
  final int invalidEntries;
  final String? errorCode;

  factory EhManifestReport.fromJson(Map<String, dynamic> json) {
    final rawEntries = json['entries'] as List? ?? const [];
    return EhManifestReport(
      status: switch (json['status']) {
        'unconfigured' => EhManifestReadStatus.unconfigured,
        'missing' => EhManifestReadStatus.missing,
        'empty' => EhManifestReadStatus.empty,
        'ready' => EhManifestReadStatus.ready,
        'damaged' => EhManifestReadStatus.damaged,
        _ => EhManifestReadStatus.unreadable,
      },
      entries: rawEntries
          .map(
            (entry) => EhCheckedManifestEntry.fromJson(
              Map<String, dynamic>.from(entry as Map),
            ),
          )
          .toList(),
      invalidEntries: (json['invalid_entries'] as num?)?.toInt() ?? 0,
      errorCode: json['error_code'] as String?,
    );
  }

  factory EhManifestReport.fromItems(Iterable<EhSavedItem> items) {
    final entries = items
        .map(
          (item) => EhCheckedManifestEntry(
            item: item,
            fileStatus: EhSavedFileStatus.notChecked,
            validationStatus: EhTorrentValidationStatus.notChecked,
            fullPath: null,
          ),
        )
        .toList();
    return EhManifestReport(
      status: entries.isEmpty
          ? EhManifestReadStatus.empty
          : EhManifestReadStatus.ready,
      entries: entries,
    );
  }
}

typedef EhCheckedManifestLoader = Future<String> Function(String outDir);
typedef EhTorrentDirectoryLoader = Future<String> Function(String outDir);

/// 连通性预检结果（对应 Rust 侧 `EhProbe`）。
class EhProbe {
  const EhProbe({
    this.mode = 'system',
    this.checkedAtUnixMs = 0,
    required this.host,
    required this.hostOk,
    required this.hostDetail,
    this.hostElapsedMs = 0,
    this.hostChallengeSuspected = false,
    required this.tracker,
    required this.trackerOk,
    required this.trackerDetail,
    this.trackerElapsedMs = 0,
    this.trackerChallengeSuspected = false,
    this.trackerTorrentValidated = false,
  });

  final String mode;
  final int checkedAtUnixMs;
  final String host;
  final bool hostOk;
  final String hostDetail;
  final int hostElapsedMs;
  final bool hostChallengeSuspected;
  final String tracker;
  final bool trackerOk;
  final String trackerDetail;
  final int trackerElapsedMs;
  final bool trackerChallengeSuspected;
  final bool trackerTorrentValidated;

  static EhProbe fromJson(Map<String, dynamic> j) => EhProbe(
    mode: j['mode'] as String? ?? 'system',
    checkedAtUnixMs: (j['checked_at_unix_ms'] as num?)?.toInt() ?? 0,
    host: j['host'] as String? ?? '',
    hostOk: j['host_ok'] as bool? ?? false,
    hostDetail: j['host_detail'] as String? ?? '',
    hostElapsedMs: (j['host_elapsed_ms'] as num?)?.toInt() ?? 0,
    hostChallengeSuspected: j['host_challenge_suspected'] as bool? ?? false,
    tracker: j['tracker'] as String? ?? '',
    trackerOk: j['tracker_ok'] as bool? ?? false,
    trackerDetail: j['tracker_detail'] as String? ?? '',
    trackerElapsedMs: (j['tracker_elapsed_ms'] as num?)?.toInt() ?? 0,
    trackerChallengeSuspected:
        j['tracker_challenge_suspected'] as bool? ?? false,
    trackerTorrentValidated: j['tracker_torrent_validated'] as bool? ?? false,
  );
}

/// 一轮扫描的进度/统计（对应 Rust 侧 `EhProgress`）。
class EhProgress {
  const EhProgress({
    this.running = false,
    this.stage = 'idle',
    this.message = '',
    this.page = 0,
    this.pages = 0,
    this.candidates = 0,
    this.processed = 0,
    this.workTotal = 0,
    this.checked = 0,
    this.saved = 0,
    this.noRating = 0,
    this.noMarker = 0,
    this.noTorrent = 0,
    this.noDownloads = 0,
    this.tooRecent = 0,
    this.unmapped = 0,
    this.activityStartedAtUnixMs = 0,
    this.error,
  });

  final bool running;
  final String stage;
  final String message;
  final int page;
  final int pages;
  final int candidates;
  final int processed;
  final int workTotal;
  final int checked;
  final int saved;
  final int noRating;
  final int noMarker;
  final int noTorrent;
  final int noDownloads;
  final int tooRecent;
  final int unmapped;
  final int activityStartedAtUnixMs;
  final String? error;

  static EhProgress fromJson(Map<String, dynamic> j) => EhProgress(
    running: j['running'] as bool? ?? false,
    stage: j['stage'] as String? ?? 'idle',
    message: j['message'] as String? ?? '',
    page: (j['page'] as num?)?.toInt() ?? 0,
    pages: (j['pages'] as num?)?.toInt() ?? 0,
    candidates: (j['candidates'] as num?)?.toInt() ?? 0,
    processed: (j['processed'] as num?)?.toInt() ?? 0,
    workTotal: (j['work_total'] as num?)?.toInt() ?? 0,
    checked: (j['checked'] as num?)?.toInt() ?? 0,
    saved: (j['saved'] as num?)?.toInt() ?? 0,
    noRating: (j['no_rating'] as num?)?.toInt() ?? 0,
    noMarker: (j['no_marker'] as num?)?.toInt() ?? 0,
    noTorrent: (j['no_torrent'] as num?)?.toInt() ?? 0,
    noDownloads: (j['no_downloads'] as num?)?.toInt() ?? 0,
    tooRecent: (j['too_recent'] as num?)?.toInt() ?? 0,
    unmapped: (j['unmapped'] as num?)?.toInt() ?? 0,
    activityStartedAtUnixMs:
        (j['activity_started_at_unix_ms'] as num?)?.toInt() ?? 0,
    error: j['error'] as String?,
  );

  EhProgress copyWith({
    bool? running,
    String? stage,
    String? message,
    String? error,
  }) => EhProgress(
    running: running ?? this.running,
    stage: stage ?? this.stage,
    message: message ?? this.message,
    page: page,
    pages: pages,
    candidates: candidates,
    processed: processed,
    workTotal: workTotal,
    checked: checked,
    saved: saved,
    noRating: noRating,
    noMarker: noMarker,
    noTorrent: noTorrent,
    noDownloads: noDownloads,
    tooRecent: tooRecent,
    unmapped: unmapped,
    activityStartedAtUnixMs: activityStartedAtUnixMs,
    error: error ?? this.error,
  );

  /// 规则明细里"是否被挡住"的可读标签。
  String get stageLabel => switch (stage) {
    'preparing' => '准备扫描',
    'searching' => '搜索候选',
    'metadata' => '拉取元数据',
    'filtering' => '筛选与保存',
    'probing' => '查询下载数',
    'done' => '已完成',
    'failed' => '已失败',
    'cancelled' => '已取消',
    'downloading_torrent' => '下载 Torrent',
    _ => '待运行',
  };
}

/// EH 订阅面板的状态：
/// 规则以 **Rust 侧的 JSON** 为准（单一事实来源），这里只做读写与轮询。
class EhSubscriptionStore extends ChangeNotifier implements EhDailyHost {
  EhSubscriptionStore._();

  static const officialHost = 'e-hentai.org';
  static const minimumRating = 4.4;

  static final EhSubscriptionStore instance = EhSubscriptionStore._();

  /// 仅测试使用：构造一个不触碰磁盘/FFI 的实例，用给定规则与清单预置状态，
  /// 便于在无设备环境下渲染面板做视觉核对。
  @visibleForTesting
  factory EhSubscriptionStore.forTest({
    Map<String, dynamic> rules = const {},
    List<EhSavedItem> manifest = const [],
    EhManifestReport? manifestReport,
    EhManifestReport? torrentDirectoryReport,
    EhCheckedManifestLoader? checkedManifestLoader,
    EhTorrentDirectoryLoader? torrentDirectoryLoader,
    bool autoRefreshTorrentDirectory = false,
    VoidCallback? onScanRequested,
    EhRulesWriter? rulesWriter,
    EhCollectRunner? collectRunner,
    EhProbeRunner? probeRunner,
    EhLiveImportPlanner? liveImportPlanner,
    EhProgress progress = const EhProgress(),
    String? rulesPath,
    EhDailyCloudStageRunner? dailyCloudStageRunner,
  }) {
    final store = EhSubscriptionStore._();
    if (rules.isNotEmpty) {
      store._rules = Map<String, dynamic>.from(rules);
      store._normalizeHost();
      store._encodeRules();
    }
    store.manifestReport =
        manifestReport ?? EhManifestReport.fromItems(manifest.reversed);
    store.torrentDirectoryReport =
        torrentDirectoryReport ??
        const EhManifestReport(status: EhManifestReadStatus.unconfigured);
    store.manifest = manifestReport == null
        ? manifest
        : manifestReport.entries
              .map((entry) => entry.item)
              .toList()
              .reversed
              .toList();
    store._checkedManifestLoader = checkedManifestLoader;
    store._torrentDirectoryLoader = torrentDirectoryLoader;
    store.autoRefreshTorrentDirectory = autoRefreshTorrentDirectory;
    store._onScanRequested = onScanRequested;
    store._rulesWriter = rulesWriter;
    store._collectRunner = collectRunner;
    store._probeRunner = probeRunner;
    store._liveImportPlanner = liveImportPlanner;
    store._dailyCloudStageRunner = dailyCloudStageRunner;
    store.progress = progress;
    // 测试实例不挂真实定时器（见 EhDailyResultRetention.enabled）。
    store._resultRetention.enabled = false;
    if (rulesPath != null) {
      store._rulesPath = rulesPath;
      store._persistedRulesJson = store._rulesJson;
      store._initialized = store._rules.isNotEmpty;
    }
    return store;
  }

  @visibleForTesting
  static Map<String, dynamic> migrateFilterPolicyRules({
    required Map<String, dynamic> oldRules,
    required Map<String, dynamic> defaultRules,
  }) {
    final defaultTiers = defaultRules['age_tiers'];
    if (defaultTiers is! List) {
      throw StateError('EH 默认下载阶梯无效，未迁移现有规则。');
    }

    final savedRating = oldRules['min_rating'];
    final configuredRating = savedRating is num
        ? savedRating.toDouble()
        : minimumRating;
    final savedTiers = oldRules['age_tiers'];
    return {
      ...oldRules,
      'filter_policy_version': 1,
      'min_rating': configuredRating < minimumRating
          ? minimumRating
          : configuredRating,
      // Upgrade the policy without overwriting a user's existing ladder.
      'age_tiers': savedTiers is List ? savedTiers : defaultTiers,
    };
  }

  @visibleForTesting
  static Map<String, dynamic> migrateScanPolicyRules({
    required Map<String, dynamic> oldRules,
    required Map<String, dynamic> defaultRules,
  }) {
    final version = (oldRules['scan_policy_version'] as num?)?.toInt() ?? 0;
    if (version >= 1) return oldRules;
    final savedPages = oldRules['pages'];
    final defaultPages = defaultRules['pages'];
    // The previous default was 10 pages; only replace that legacy default,
    // keeping any explicit non-10 choice the user made.
    final pages = savedPages is num && savedPages.toInt() != 10
        ? savedPages
        : defaultPages ?? 50;
    return {
      ...oldRules,
      'scan_policy_version': 1,
      'pages': pages,
      'incremental_scan':
          oldRules['incremental_scan'] ??
          defaultRules['incremental_scan'] ??
          true,
      'full_scan_interval_days':
          oldRules['full_scan_interval_days'] ??
          defaultRules['full_scan_interval_days'] ??
          7,
    };
  }

  static const _pollInterval = Duration(milliseconds: 600);

  String? _rulesPath;
  String _rulesJson = '';
  String? _persistedRulesJson;
  Map<String, dynamic> _rules = const {};
  Future<void> _rulesWriteTail = Future<void>.value();
  Future<void>? _initTask;
  bool _initialized = false;

  List<EhSavedItem> manifest = const [];
  EhManifestReport manifestReport = const EhManifestReport(
    status: EhManifestReadStatus.unconfigured,
  );

  /// Direct inventory of top-level `.torrent` files under the configured
  /// output directory. It is independent of `manifest.json`.
  EhManifestReport torrentDirectoryReport = const EhManifestReport(
    status: EhManifestReadStatus.unconfigured,
  );
  bool refreshingManifest = false;
  bool refreshingTorrentDirectory = false;
  bool autoRefreshTorrentDirectory = true;
  EhProgress progress = const EhProgress();
  EhProbe? probe;
  bool probing = false;
  @override
  bool busy = false;
  String? loadError;
  EhCheckedManifestLoader? _checkedManifestLoader;
  EhTorrentDirectoryLoader? _torrentDirectoryLoader;
  VoidCallback? _onScanRequested;
  EhRulesWriter? _rulesWriter;
  BigInt? _testWorkflowLease;
  static int _nextTestWorkflowLease = 0;
  EhCollectRunner? _collectRunner;
  EhProbeRunner? _probeRunner;
  EhLiveImportPlanner? _liveImportPlanner;
  bool _cancelRequested = false;
  EhDailyCloudStageRunner? _dailyCloudStageRunner;

  Timer? _poll;

  /// 正在运行的那一轮在长任务浮层里的租约。
  ///
  /// 轮询回调靠它把每次快照推给浮层；不在跑的时候为 null。
  LongTaskLease? _activeLongTaskLease;

  /// 跑完之后把结果在浮层上多留一会儿。
  final EhDailyResultRetention _resultRetention = EhDailyResultRetention(
    registry: LongTaskRegistry.instance,
  );

  // ---- 规则读写 ----

  /// 规则字段（UI 直接读写这几个键）。
  String get search => _str('search');
  double get minRating {
    final configured = _num('min_rating', minimumRating).toDouble();
    return configured < minimumRating ? minimumRating : configured;
  }

  String get titleMarkers => _str('title_markers');
  List<String> get excludeMarkers =>
      (_rules['exclude_markers'] as List?)?.map((e) => e.toString()).toList() ??
      const [];
  List<Map<String, dynamic>> get ageTiers =>
      (_rules['age_tiers'] as List?)
          ?.map((e) => Map<String, dynamic>.from(e as Map))
          .toList() ??
      const [];
  String get outDir => _str('out_dir');
  int get pages => _num('pages', 50).toInt();
  String get host => officialHost;
  double get intervalSecs => _num('request_interval_secs', 2.5).toDouble();
  Map<String, dynamic> get networkSettings =>
      Map<String, dynamic>.from(_rules['network'] as Map? ?? const {});
  String get proxyMode {
    final value = networkSettings['mode'] as String? ?? 'system';
    return const {'system', 'direct', 'manual'}.contains(value)
        ? value
        : 'system';
  }

  String get proxyUrl => networkSettings['proxy_url'] as String? ?? '';

  @override
  bool get dailyReady => _initialized && loadError == null;

  void configureDailyCloudStageRunner({
    required EhDailyCloudStageRunner runCloudStage,
  }) {
    _dailyCloudStageRunner = runCloudStage;
    notifyListeners();
  }

  @override
  EhDailyAutomationState get dailyAutomation {
    final raw = _rules['automation'];
    return raw is Map
        ? EhDailyAutomationState.fromJson(Map<String, Object?>.from(raw))
        : const EhDailyAutomationState();
  }

  String _str(String k) => _rules[k] as String? ?? '';
  num _num(String k, num fallback) => (_rules[k] as num?) ?? fallback;

  bool _normalizeHost() {
    if (_rules['host'] == officialHost) return false;
    _rules = {..._rules, 'host': officialHost};
    _encodeRules();
    return true;
  }

  void _encodeRules() {
    _rulesJson = const JsonEncoder.withIndent('  ').convert(_rules);
  }

  @override
  bool get hasOutDir => outDir.trim().isNotEmpty;

  /// 规则是否已从磁盘/默认值加载完成。
  bool get rulesLoaded => _rules.isNotEmpty;

  Future<void> init() {
    if (_initialized) return Future<void>.value();
    final active = _initTask;
    if (active != null) return active;
    final task = _initInternal();
    _initTask = task;
    return task.whenComplete(() {
      if (identical(_initTask, task)) _initTask = null;
    });
  }

  Future<void> _initInternal() async {
    try {
      final support = await getApplicationSupportDirectory();
      final path = '${support.path}/RCH/data/eh_subscription_rules.json';
      _rulesPath = path;
      try {
        _rulesJson = await eh_api.ehLoadRules(path: path);
        _persistedRulesJson = _rulesJson;
        _rules = Map<String, dynamic>.from(jsonDecode(_rulesJson) as Map);
        var needsSave = false;
        final policyVersion =
            (_rules['filter_policy_version'] as num?)?.toInt() ?? 0;
        final scanPolicyVersion =
            (_rules['scan_policy_version'] as num?)?.toInt() ?? 0;
        if (policyVersion < 1 || scanPolicyVersion < 1) {
          final defaults = Map<String, dynamic>.from(
            jsonDecode(await eh_api.ehDefaultRules()) as Map,
          );
          if (policyVersion < 1) {
            _rules = migrateFilterPolicyRules(
              oldRules: _rules,
              defaultRules: defaults,
            );
          }
          if (scanPolicyVersion < 1) {
            _rules = migrateScanPolicyRules(
              oldRules: _rules,
              defaultRules: defaults,
            );
          }
          _encodeRules();
          needsSave = true;
        }
        final hostNormalized = _normalizeHost();
        if (needsSave || hostNormalized) await saveRules();
        loadError = null;
      } catch (e) {
        loadError = '$e';
      }
      await refreshManifest();
      _initialized = loadError == null && _rules.isNotEmpty;
    } catch (e) {
      loadError = '$e';
      _initialized = false;
    }
    notifyListeners();
  }

  /// 局部更新规则字段（保持其余字段不变，符合"字段即用户可编辑键"的设计）。
  void patch(String key, Object? value) {
    _rules = {..._rules, key: key == 'host' ? officialHost : value};
    _normalizeHost();
    _encodeRules();
    notifyListeners();
  }

  void patchNetwork({String? mode, String? proxyUrl, bool notify = true}) {
    final network = networkSettings;
    _rules = {
      ..._rules,
      'network': {...network, 'mode': ?mode, 'proxy_url': ?proxyUrl},
    };
    _encodeRules();
    if (notify) notifyListeners();
  }

  Future<void> saveRules() async {
    _normalizeHost();
    _encodeRules();
    final path = _rulesPath;
    final writer = _rulesWriter;
    if (path == null && writer == null) return;

    final write = _rulesWriteTail.catchError((Object _) {}).then((_) async {
      final currentJson = _rulesJson;
      if (writer != null) {
        await writer(currentJson);
        _persistedRulesJson = currentJson;
      } else {
        final savedJson = await eh_api.ehSaveRules(
          path: path!,
          baseJson: _persistedRulesJson ?? currentJson,
          rulesJson: currentJson,
        );
        _applyPersistedRules(savedJson, submittedJson: currentJson);
      }
    });
    _rulesWriteTail = write.catchError((Object _) {});
    await write;
  }

  Future<void> saveDailyAutomation(EhDailyAutomationState state) async {
    if (_rulesPath != null && _rulesWriter == null) {
      throw StateError('生产 Daily 状态必须通过专用的原子操作写入。');
    }
    final previous = _rules;
    final updated = {..._rules, 'automation': state.toJson()};
    _rules = updated;
    _encodeRules();
    notifyListeners();
    try {
      await saveRules();
    } catch (_) {
      if (identical(_rules, updated)) {
        _rules = previous;
        _encodeRules();
        notifyListeners();
      }
      rethrow;
    }
  }

  Future<void> setDailyTime(int minuteOfDay) async {
    final current = dailyAutomation;
    final updated = current.copyWith(
      dailyTimeMinutes: minuteOfDay.clamp(0, 1439),
    );
    final previous = _rules;
    _rules = {..._rules, 'automation': updated.toJson()};
    _encodeRules();
    notifyListeners();
    try {
      await saveRules();
    } catch (_) {
      _rules = previous;
      _encodeRules();
      notifyListeners();
      rethrow;
    }
  }

  @override
  Future<void> setDailyEnabled(bool enabled) async {
    final path = _rulesPath;
    if (path == null || _rulesWriter != null) {
      await saveDailyAutomation(
        dailyAutomation.copyWith(dailyEnabled: enabled),
      );
      return;
    }
    final savedJson = await eh_api.ehSetDailyEnabled(
      path: path,
      enabled: enabled,
    );
    _applyPersistedRules(savedJson);
  }

  @override
  Future<bool> claimDailyRun(String date) async {
    final path = _rulesPath;
    if (path == null || _rulesWriter != null) {
      final current = dailyAutomation;
      if (!current.dailyEnabled ||
          (current.lastAutoAttemptDate != null &&
              date.compareTo(current.lastAutoAttemptDate!) <= 0)) {
        return false;
      }
      await saveDailyAutomation(
        current.copyWith(
          lastAutoAttemptDate: date,
          lastRun: EhDailyRunRecord(
            date: date,
            source: EhDailyRunSource.dailyAuto,
            status: EhDailyRunStatus.claimed,
            runId: 'daily-$date',
          ),
          lastAutoRun: EhDailyRunRecord(
            date: date,
            source: EhDailyRunSource.dailyAuto,
            status: EhDailyRunStatus.claimed,
            runId: 'daily-$date',
          ),
        ),
      );
      return true;
    }

    final result =
        jsonDecode(await eh_api.ehClaimDaily(path: path, date: date)) as Map;
    _applyPersistedRules(result['rules_json'] as String);
    return result['claimed'] as bool? ?? false;
  }

  @override
  Future<void> updateDailyRun(EhDailyRunRecord run) async {
    final path = _rulesPath;
    if (path == null || _rulesWriter != null) {
      await saveDailyAutomation(
        dailyAutomation.copyWith(
          lastRun: run,
          lastAutoRun: run.source == EhDailyRunSource.dailyAuto
              ? run
              : dailyAutomation.lastAutoRun,
        ),
      );
      return;
    }
    final savedJson = await eh_api.ehUpdateDailyRun(
      path: path,
      runJson: jsonEncode(run.toJson()),
    );
    _applyPersistedRules(savedJson);
  }

  @override
  Future<void> recoverDailyRun() async {
    final path = _rulesPath;
    if (path == null || _rulesWriter != null) {
      if (_testWorkflowLease != null) return;
      final current = dailyAutomation.lastRun;
      if (current == null ||
          (current.status != EhDailyRunStatus.claimed &&
              current.status != EhDailyRunStatus.running)) {
        return;
      }
      final recovered = current.copyWith(
        status: EhDailyRunStatus.interruptedUnknown,
        error: '上次运行中断；远端结果未知，恢复时将先核对已有记录。',
      );
      await saveDailyAutomation(
        dailyAutomation.copyWith(
          lastRun: recovered,
          lastAutoRun: current.source == EhDailyRunSource.dailyAuto
              ? recovered
              : dailyAutomation.lastAutoRun,
        ),
      );
      return;
    }
    final savedJson = await eh_api.ehRecoverDailyRun(path: path);
    _applyPersistedRules(savedJson);
  }

  @override
  Future<BigInt?> tryAcquireWorkflowLease() async {
    final path = _rulesPath;
    if (path == null || _rulesWriter != null) {
      if (_testWorkflowLease != null) return null;
      return _testWorkflowLease = BigInt.from(++_nextTestWorkflowLease);
    }
    return eh_api.ehTryAcquireWorkflowLease(path: path);
  }

  @override
  Future<void> releaseWorkflowLease(BigInt lease) async {
    final path = _rulesPath;
    if (path == null || _rulesWriter != null) {
      if (_testWorkflowLease != lease) throw StateError('工作流锁无效');
      _testWorkflowLease = null;
      return;
    }
    await eh_api.ehReleaseWorkflowLease(handle: lease);
  }

  @override
  Future<bool> resumeDailyRun(String date, BigInt lease) async {
    final path = _rulesPath;
    if (path == null || _rulesWriter != null) {
      final state = dailyAutomation;
      final run = state.effectiveLastAutoRun;
      final retryable =
          run != null &&
          (run.status == EhDailyRunStatus.interruptedUnknown ||
              (run.status == EhDailyRunStatus.failed &&
                  run.cloudStage.status == EhDailyCloudStageStatus.notRun) ||
              (run.status == EhDailyRunStatus.partial &&
                  (run.cloudStage.status ==
                          EhDailyCloudStageStatus.needsConfiguration ||
                      run.cloudStage.status ==
                          EhDailyCloudStageStatus.sessionUnavailable)));
      if (_testWorkflowLease != lease ||
          !state.dailyEnabled ||
          run == null ||
          run.date != date ||
          !retryable ||
          run.resumeCount >= 2) {
        return false;
      }
      final resumed = run.copyWith(
        status: EhDailyRunStatus.claimed,
        resumeCount: run.resumeCount + 1,
        error: null,
      );
      await saveDailyAutomation(
        state.copyWith(lastRun: resumed, lastAutoRun: resumed),
      );
      return true;
    }
    final result =
        jsonDecode(
              await eh_api.ehResumeDailyRun(
                path: path,
                date: date,
                handle: lease,
              ),
            )
            as Map;
    _applyPersistedRules(result['rules_json'] as String);
    return result['resumed'] as bool? ?? false;
  }

  void _applyPersistedRules(String savedJson, {String? submittedJson}) {
    final persisted = Map<String, dynamic>.from(jsonDecode(savedJson) as Map);
    final submitted = Map<String, dynamic>.from(
      jsonDecode(submittedJson ?? _persistedRulesJson ?? savedJson) as Map,
    );
    final merged = Map<String, dynamic>.from(_rules);
    for (final key in {...submitted.keys, ...persisted.keys, ...merged.keys}) {
      final liveMatchesSubmitted =
          merged.containsKey(key) == submitted.containsKey(key) &&
          jsonEncode(merged[key]) == jsonEncode(submitted[key]);
      if (!liveMatchesSubmitted) continue;
      if (persisted.containsKey(key)) {
        merged[key] = persisted[key];
      } else {
        merged.remove(key);
      }
    }
    _rules = merged;
    _persistedRulesJson = savedJson;
    _encodeRules();
    notifyListeners();
  }

  Future<void> resetToDefaults() async {
    _rulesJson = await eh_api.ehDefaultRules();
    _rules = Map<String, dynamic>.from(jsonDecode(_rulesJson) as Map);
    _normalizeHost();
    _encodeRules();
    await saveRules();
    notifyListeners();
  }

  // ---- 运行 ----

  /// 影子模式：规划一次"从 manifest 导入"（**不写库**），返回计划 JSON 解码后的 Map。
  ///
  /// 候选来自已落盘的 manifest，因此离线可复现；`snapshot` 为本地现状
  /// （`{author, series, summary, tags}`），用于"只填空、不覆盖"的判断。
  Future<Map<String, dynamic>?> planImport({
    required String workTitle,
    required List<String> creators,
    required Map<String, dynamic> snapshot,
  }) async {
    if (!rulesLoaded) await init();
    if (!hasOutDir) return null;
    final raw = await eh_api.ehPlanImport(
      manifestDir: outDir,
      workTitle: workTitle,
      creatorsJson: jsonEncode(creators),
      snapshotJson: jsonEncode(snapshot),
    );
    return Map<String, dynamic>.from(jsonDecode(raw) as Map);
  }

  /// **实时搜索**规划一本书的导入（影子模式，不写库）。
  ///
  /// 与 [planImport]（读 manifest、离线）不同：候选来自实时搜索 E 站，
  /// 不受"manifest 只含订阅命中项"的限制——这是识别率的关键。
  Future<Map<String, dynamic>?> planImportLive({
    required String workTitle,
    required List<String> creators,
    required Map<String, dynamic> snapshot,
    String number = '',
  }) async {
    if (!rulesLoaded) await init();
    _normalizeHost();
    _encodeRules();
    final planner = _liveImportPlanner;
    final raw = planner == null
        ? await eh_api.ehPlanBookLive(
            rulesJson: _rulesJson,
            workTitle: workTitle,
            creatorsJson: jsonEncode(creators),
            snapshotJson: jsonEncode(snapshot),
            number: number,
          )
        : await planner(
            rulesJson: _rulesJson,
            workTitle: workTitle,
            creatorsJson: jsonEncode(creators),
            snapshotJson: jsonEncode(snapshot),
            number: number,
          );
    return Map<String, dynamic>.from(jsonDecode(raw) as Map);
  }

  Future<void> refreshManifest() async {
    if (!hasOutDir) {
      manifest = const [];
      manifestReport = const EhManifestReport(
        status: EhManifestReadStatus.unconfigured,
      );
      notifyListeners();
      return;
    }
    if (refreshingManifest) return;
    refreshingManifest = true;
    notifyListeners();
    try {
      final loader = _checkedManifestLoader;
      final raw = loader == null
          ? await eh_api.ehManifestChecked(outDir: outDir)
          : await loader(outDir);
      manifestReport = EhManifestReport.fromJson(
        Map<String, dynamic>.from(jsonDecode(raw) as Map),
      );
      manifest = manifestReport.entries
          .map((entry) => entry.item)
          .toList()
          .reversed
          .toList();
    } catch (_) {
      manifest = const [];
      manifestReport = const EhManifestReport(
        status: EhManifestReadStatus.unreadable,
        errorCode: 'checked_read_failed',
      );
    } finally {
      refreshingManifest = false;
    }
    notifyListeners();
  }

  /// Enumerate actual top-level Torrent files under the configured output
  /// directory. This read never parses or depends on `manifest.json`.
  Future<void> refreshTorrentDirectory() async {
    if (!hasOutDir) {
      torrentDirectoryReport = const EhManifestReport(
        status: EhManifestReadStatus.unconfigured,
      );
      notifyListeners();
      return;
    }
    if (refreshingTorrentDirectory) return;
    refreshingTorrentDirectory = true;
    notifyListeners();
    try {
      final loader = _torrentDirectoryLoader;
      final raw = loader == null
          ? await eh_api.ehTorrentsChecked(outDir: outDir)
          : await loader(outDir);
      torrentDirectoryReport = EhManifestReport.fromJson(
        Map<String, dynamic>.from(jsonDecode(raw) as Map),
      );
    } catch (_) {
      torrentDirectoryReport = const EhManifestReport(
        status: EhManifestReadStatus.unreadable,
        errorCode: 'torrent_directory_check_failed',
      );
    } finally {
      refreshingTorrentDirectory = false;
    }
    notifyListeners();
  }

  /// 连通性预检（主站 / tracker 分别判定，便于定位"到底是哪一段不通"）。
  Future<EhProbe?> runProbe() async {
    if (probing) return probe;
    if (!rulesLoaded) await init();
    _normalizeHost();
    _encodeRules();
    probing = true;
    notifyListeners();
    try {
      final raw = await eh_api.ehProbe(rulesJson: _rulesJson);
      probe = EhProbe.fromJson(
        Map<String, dynamic>.from(jsonDecode(raw) as Map),
      );
    } catch (e) {
      probe = EhProbe(
        mode: proxyMode,
        host: host,
        hostOk: false,
        hostDetail: '$e',
        tracker: 'ehtracker.org',
        trackerOk: false,
        trackerDetail: '未探测',
      );
    } finally {
      probing = false;
      notifyListeners();
    }
    return probe;
  }

  @override
  Future<EhRunOutcome> run({
    EhDailyRunSource source = EhDailyRunSource.manual,
    BigInt? workflowLease,
  }) async {
    if (busy || !hasOutDir) return EhRunOutcome.busy;
    final ownLease = workflowLease == null;
    final lease = workflowLease ?? await tryAcquireWorkflowLease();
    if (lease == null) return EhRunOutcome.busy;
    try {
      return await _runWithWorkflowLease(source);
    } finally {
      if (ownLease) await releaseWorkflowLease(lease);
    }
  }

  Future<EhRunOutcome> _runWithWorkflowLease(EhDailyRunSource source) async {
    final initialAutomation = dailyAutomation;
    if (source == EhDailyRunSource.manual &&
        initialAutomation.lastRun?.source == EhDailyRunSource.dailyAuto &&
        initialAutomation.lastRun?.status == EhDailyRunStatus.claimed) {
      return EhRunOutcome.busy;
    }
    final longTask = LongTaskRegistry.instance.tryRegister(
      kind: source == EhDailyRunSource.dailyAuto
          ? 'eh_daily_subscription'
          : 'eh_subscription_scan',
      label: source == EhDailyRunSource.dailyAuto ? 'EH 每日订阅扫描' : 'EH 订阅扫描',
      phase: '准备扫描',
      prepareForExit: _cancelAndWaitForScan,
    );
    if (longTask == null) return EhRunOutcome.busy;
    _onScanRequested?.call();
    _normalizeHost();
    _encodeRules();
    busy = true;
    progress = const EhProgress(
      running: true,
      stage: 'searching',
      message: '准备中…',
    );
    notifyListeners();
    var started = false;
    var collectStarted = false;
    var outcome = EhRunOutcome.busy;
    var cloudStage = const EhDailyCloudStageResult();
    var manifestRefreshed = false;
    EhDailyRunRecord? activeRun;
    try {
      final previous = dailyAutomation;
      final claimed = previous.effectiveLastAutoRun;
      activeRun =
          source == EhDailyRunSource.dailyAuto &&
              claimed?.status == EhDailyRunStatus.claimed
          ? claimed!.copyWith(status: EhDailyRunStatus.running, error: null)
          : EhDailyRunRecord(
              date: ehLocalDateKey(DateTime.now()),
              source: source,
              status: EhDailyRunStatus.running,
              runId:
                  'manual-${DateTime.now().microsecondsSinceEpoch}-${Random.secure().nextInt(1 << 32)}',
            );
      await updateDailyRun(activeRun);
      started = true;
      _activeLongTaskLease = longTask;
      if (source == EhDailyRunSource.dailyAuto) {
        longTask.update(phase: '检查 E 站连通性');
        await _ensureDailyNetworkAvailable();
      }
      longTask.update(phase: '检索 EH 订阅');
      _startPolling();
      collectStarted = true;
      final runner = _collectRunner;
      final raw = runner == null
          ? await eh_api.ehCollect(
              path: _rulesPath!,
              rulesJson: _rulesJson,
              source: source == EhDailyRunSource.dailyAuto
                  ? 'daily_auto'
                  : 'manual',
              date: activeRun.date,
            )
          : await runner(_rulesJson);
      progress = EhProgress.fromJson(
        Map<String, dynamic>.from(jsonDecode(raw) as Map),
      );
      if (source == EhDailyRunSource.dailyAuto &&
          progress.error != null &&
          _isEhNetworkFailure(progress.error!)) {
        progress = progress.copyWith(
          running: false,
          stage: 'cancelled',
          message: ehDailyNoNetworkMessage,
          error: ehDailyNoNetworkMessage,
        );
      }
      final status = _cancelRequested || progress.stage == 'cancelled'
          ? EhDailyRunStatus.cancelled
          : progress.error == null && progress.stage != 'failed'
          ? EhDailyRunStatus.completed
          : EhDailyRunStatus.failed;
      outcome = EhRunOutcome(
        started: true,
        status: status,
        saved: progress.saved,
        error: progress.error,
      );
      longTask.update(phase: '核对本地 Torrent 清单');
      if (source == EhDailyRunSource.dailyAuto &&
          status == EhDailyRunStatus.completed) {
        await refreshManifest();
        manifestRefreshed = true;
        if (manifestReport.status != EhManifestReadStatus.ready &&
            manifestReport.status != EhManifestReadStatus.empty) {
          cloudStage = EhDailyCloudStageResult(
            status: EhDailyCloudStageStatus.failed,
            message: 'EH 清单未通过检查，115 阶段未启动（${manifestReport.status.name}）。',
          );
        } else {
          final cloudRunner = _dailyCloudStageRunner;
          if (cloudRunner == null) {
            cloudStage = EhDailyCloudStageResult(
              status: EhDailyCloudStageStatus.failed,
              message: '每日云下载处理器未初始化；已保存的 Torrent 保留在本地。',
            );
          } else {
            // The batch processor owns the durable Cloud115 portion. Release
            // the scan lease before handing work to it so the exit prompt
            // reports one active owner at a time.
            longTask.dispose();
            try {
              cloudStage = await cloudRunner(manifestReport.entries);
            } catch (error) {
              cloudStage = EhDailyCloudStageResult(
                status: EhDailyCloudStageStatus.failed,
                total: manifestReport.entries.length,
                message: _safeDailyError(error),
              );
            }
          }
        }
        if (cloudStage.status != EhDailyCloudStageStatus.completed &&
            cloudStage.status != EhDailyCloudStageStatus.notRun) {
          final hasBlockingFailure =
              cloudStage.failed > 0 ||
              cloudStage.status == EhDailyCloudStageStatus.failed ||
              (cloudStage.message?.contains('按安全门禁暂停') ?? false);
          outcome = EhRunOutcome(
            started: true,
            status: EhDailyRunStatus.partial,
            saved: progress.saved,
            error: hasBlockingFailure ? cloudStage.message : null,
          );
        }
      }
    } catch (e) {
      var latest = progress;
      if (collectStarted && _collectRunner == null) {
        try {
          final rawProgress = await eh_api.ehProgress();
          latest = EhProgress.fromJson(
            Map<String, dynamic>.from(jsonDecode(rawProgress) as Map),
          );
        } catch (_) {
          // Preserve the last polled counters if the final snapshot is unavailable.
        }
      }
      final networkUnavailable =
          e is _EhDailyNetworkUnavailable ||
          (source == EhDailyRunSource.dailyAuto &&
              _isEhNetworkFailure(_safeDailyError(e)));
      final cancelled = _cancelRequested || networkUnavailable;
      final safeError = networkUnavailable
          ? ehDailyNoNetworkMessage
          : _safeDailyError(e);
      progress = latest.copyWith(
        running: false,
        stage: cancelled ? 'cancelled' : 'failed',
        message: safeError,
        error: safeError,
      );
      outcome = EhRunOutcome(
        started: started,
        status: cancelled
            ? EhDailyRunStatus.cancelled
            : EhDailyRunStatus.failed,
        saved: progress.saved,
        error: safeError,
      );
    } finally {
      _activeLongTaskLease = null;
      longTask.dispose();
      _stopPolling();
      if (started) _publishResult(source, outcome);
      busy = false;
      if (!manifestRefreshed) await refreshManifest();
      if (started) {
        try {
          await updateDailyRun(
            activeRun!.copyWith(
              status: outcome.status,
              saved: outcome.saved,
              error: outcome.error,
              cloudStage: cloudStage,
            ),
          );
        } catch (e) {
          // If completion state cannot be persisted, the durable `running`
          // marker remains and startup will recover it as unknown.
          loadError ??= '无法保存 EH 自动化运行结果：$e';
        }
      }
      _cancelRequested = false;
      notifyListeners();
    }
    return outcome;
  }

  /// 把这一轮的终态放到浮层上。
  ///
  /// 只在真的跑过（`started`）时放：连门都没出就失败的情况，
  /// 用户已经在当前页面看到了 snackbar，再弹一条是噪音。
  void _publishResult(EhDailyRunSource source, EhRunOutcome outcome) {
    final view = EhDailyTaskView.from(progress);
    final isDaily = source == EhDailyRunSource.dailyAuto;
    _resultRetention.show(
      kind: isDaily ? 'eh_daily_result' : 'eh_scan_result',
      label: isDaily ? 'EH 每日订阅' : 'EH 订阅扫描',
      phase: view.phase,
      progress: view.progress,
      // 失败必须被看见：它不会自己消失。
      keepUntilDismissed: outcome.status == EhDailyRunStatus.failed,
    );
  }

  Future<void> _cancelAndWaitForScan() async {
    if (!busy) return;
    await cancel();
    final deadline = DateTime.now().add(const Duration(seconds: 10));
    while (busy && DateTime.now().isBefore(deadline)) {
      await Future<void>.delayed(const Duration(milliseconds: 100));
    }
    if (busy) {
      throw TimeoutException(
        'EH cancellation did not reach a saved checkpoint',
      );
    }
  }

  Future<void> _ensureDailyNetworkAvailable() async {
    EhProbe preflight;
    try {
      final runner = _probeRunner;
      if (runner != null) {
        preflight = await runner(_rulesJson);
      } else {
        final raw = await eh_api.ehProbe(rulesJson: _rulesJson);
        preflight = EhProbe.fromJson(
          Map<String, dynamic>.from(jsonDecode(raw) as Map),
        );
      }
    } catch (e) {
      if (_isEhNetworkFailure(e.toString())) {
        throw const _EhDailyNetworkUnavailable();
      }
      return;
    }
    if (!preflight.hostOk && _isEhNetworkFailure(preflight.hostDetail)) {
      throw const _EhDailyNetworkUnavailable();
    }
  }

  bool _isEhNetworkFailure(String value) {
    final lower = value.toLowerCase();
    if (lower.contains('eh 返回 403') ||
        lower.contains('eh 返回 503') ||
        lower.contains('challenge') ||
        lower.contains('cookie')) {
      return false;
    }
    return lower.contains('连接失败') ||
        lower.contains('超时') ||
        lower.contains('timed out') ||
        lower.contains('timeout') ||
        lower.contains('connection refused') ||
        lower.contains('failed host lookup') ||
        lower.contains('network is unreachable') ||
        lower.contains('no route to host') ||
        lower.contains('socketexception') ||
        lower.contains('无法连接');
  }

  String _safeDailyError(Object error) {
    final value = error.toString().replaceAll(RegExp(r'\s+'), ' ').trim();
    final redacted = value
        .replaceAll(
          RegExp(r'cookie\s*[:=]\s*[^ ]+', caseSensitive: false),
          'Cookie=[redacted]',
        )
        .replaceAll(
          RegExp(r'authorization\s*[:=]\s*[^ ]+', caseSensitive: false),
          'Authorization=[redacted]',
        )
        .replaceAll(
          RegExp(r'token\s*[:=]\s*[^ ]+', caseSensitive: false),
          'token=[redacted]',
        );
    return redacted.length <= 240 ? redacted : '${redacted.substring(0, 240)}…';
  }

  Future<void> cancel() async {
    _cancelRequested = true;
    await eh_api.ehCancel();
  }

  void _startPolling() {
    _poll?.cancel();
    _poll = Timer.periodic(_pollInterval, (_) async {
      try {
        final raw = await eh_api.ehProgress();
        progress = EhProgress.fromJson(
          Map<String, dynamic>.from(jsonDecode(raw) as Map),
        );
        // 仅靠面板里那块进度条不够：人一旦离开设置页就什么都看不到了。
        // 每次轮询顺手把同一个快照喂给浮层。
        final lease = _activeLongTaskLease;
        if (lease != null) {
          final view = EhDailyTaskView.from(progress);
          lease.update(phase: view.phase, progress: view.progress);
        }
        notifyListeners();
      } catch (_) {
        // 轮询失败不打断主流程
      }
    });
  }

  void _stopPolling() {
    _poll?.cancel();
    _poll = null;
  }

  @override
  void dispose() {
    _stopPolling();
    super.dispose();
  }
}
