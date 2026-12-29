// 数据模型:书源与阅读记录(JSON 持久化)。

import 'dart:convert';
import 'package:flutter/services.dart';

/// A concrete item selected for a batch tag operation.
///
/// Comic folders must keep their directory type when they are written to the
/// offline index; using only a path would make them look like files there.
class BatchTagTarget {
  final String path;
  final String entryType;

  const BatchTagTarget._(this.path, this.entryType);

  const BatchTagTarget.file(String path) : this._(path, 'file');

  const BatchTagTarget.directory(String path) : this._(path, 'dir');

  @override
  bool operator ==(Object other) =>
      other is BatchTagTarget &&
      other.path == path &&
      other.entryType == entryType;

  @override
  int get hashCode => Object.hash(path, entryType);
}

/// 书源:本地 / WebDAV / SMB / SFTP / FTP / S3 / 百度网盘 / 115 网盘 / 夸克网盘。
class BookSource {
  final String id;
  final String
  type; // 'local' | 'webdav' | 'smb' | 'sftp' | 'ftp' | 's3' | 'baidu' | '115' | 'quark' | '139'
  String name;
  String path; // local: 目录路径;webdav: 初始浏览路径
  String? url;
  String? username;
  String? password;
  String? hostKeyFingerprint; // Locally trusted SFTP SHA-256 host-key pin
  String? hostKeyEndpoint; // Endpoint (host:port) the host-key pin belongs to
  String? sftpAuthMethod; // 'password' | 'privateKey'; old rows default safely
  String? privateKey; // Stored only in the system credential vault
  String? privateKeyPassphrase; // Stored only in the system credential vault
  int? port; // SFTP 端口（默认 22）
  String? refreshToken; // 百度/115：刷新令牌
  String? clientId; // 百度 AppKey / 115 APP ID（必填，无内置）
  String? clientSecret; // 百度 SecretKey（115 无）
  String? rootId; // 115 根文件夹 ID / S3 bucket 名
  String? s3Region; // S3 区域（默认 us-east-1）
  String? cookie; // 夸克网盘 Cookie（pan.quark.cn 登录后粘贴）
  /// Android Keystore 中凭据包的引用。桌面端可为空，旧明文字段仍保留
  /// 作为兼容输入，但新导出的脱敏 JSON 永不包含这些字段。
  String? credentialRef;

  /// Transient guard set when a native vault read fails. It is intentionally
  /// excluded from persistence and prevents unrelated saves from replacing a
  /// still-valid credential bundle with an empty one.
  bool credentialHydrationFailed = false;
  String note; // 用户备注
  String capabilityLabel; // "local" | "webdav_range" | "webdav_norange"
  bool remoteOnly; // 其他设备的本地书源：仅元数据，不可阅读
  String? originDeviceId; // 幽灵书源的来源设备

  BookSource({
    required this.id,
    required this.type,
    required this.name,
    this.path = '',
    this.url,
    this.username,
    this.password,
    this.port,
    this.hostKeyFingerprint,
    this.hostKeyEndpoint,
    this.sftpAuthMethod,
    this.privateKey,
    this.privateKeyPassphrase,
    this.refreshToken,
    this.clientId,
    this.clientSecret,
    this.rootId,
    this.s3Region,
    this.cookie,
    this.credentialRef,
    this.note = '',
    this.capabilityLabel = '',
    this.remoteOnly = false,
    this.originDeviceId,
  });

  bool get isWebDav => type == 'webdav';
  bool get isSftp => type == 'sftp';
  String get effectiveSftpAuthMethod =>
      sftpAuthMethod ??
      (privateKey?.isNotEmpty == true ? 'privateKey' : 'password');
  bool get isSmb => type == 'smb';
  bool get isFtp => type == 'ftp';
  bool get isS3 => type == 's3';
  bool get isBaidu => type == 'baidu';
  bool get is115 => type == '115';
  bool get isQuark => type == 'quark';
  bool get isMobile139 => type == '139';

  /// Effective starting directory used by remote catalog/browser operations.
  ///
  /// 115 and Quark identify folders by a stable root id. Older persisted rows
  /// may only have the legacy `path` value, so retain it as a migration
  /// fallback; a completely empty root is the service root (`0`). Other source
  /// types continue to use their configured path unchanged.
  String get effectiveRootPath {
    if (isSmb) {
      final normalized = path.replaceAll('\\', '/');
      final segments = normalized
          .split('/')
          .where((segment) => segment.isNotEmpty)
          .toList(growable: false);
      if ((url ?? '').trim().isEmpty) {
        var offset = 0;
        if (segments.length >= 4 &&
            segments[0] == '?' &&
            segments[1].toLowerCase() == 'unc') {
          offset = 2;
        }
        if (segments.length >= offset + 2 && normalized.startsWith('//')) {
          // Legacy UNC rows keep the share in their logical path so their
          // catalog identity remains stable after the source is normalized.
          return segments.skip(offset + 1).join('/');
        }
      }
      return segments.join('/');
    }
    if (is115 || isQuark || isMobile139) {
      final configured = rootId?.trim();
      final fallback = isMobile139 ? '/' : '0';
      if (configured != null) return configured.isEmpty ? fallback : configured;
      final legacy = path.trim();
      return legacy.isEmpty ? fallback : legacy;
    }
    return path;
  }

  /// 幽灵书源：来自其他设备的本地书源，仅元数据、不可打开阅读。
  bool get isGhost => remoteOnly;

  /// Only local directories use host filesystem APIs. SMB is a remote source
  /// even when it points at a LAN share.
  bool get isLocalFs => type == 'local';

  /// 需要会话连接的远程来源（含 SMB）。
  bool get needsSession =>
      type == 'webdav' ||
      type == 'smb' ||
      type == 'sftp' ||
      type == 'ftp' ||
      type == 's3' ||
      type == 'baidu' ||
      type == '115' ||
      type == 'quark' ||
      type == '139';

  /// 能力标记的显示颜色。
  /// 🟢 本地/NAS  🟡 WebDAV(Range)  🔴 WebDAV(无Range)
  ({String emoji, String label}) get capabilityDisplay {
    if (type == 'local') return (emoji: '\u{1F7E2}', label: '本地');
    if (type == 'smb') return (emoji: '\u{1F7E1}', label: 'SMB');
    if (type == 'sftp') return (emoji: '\u{1F7E1}', label: 'SFTP');
    if (type == 'ftp') return (emoji: '\u{1F7E1}', label: 'FTP');
    if (type == 's3') return (emoji: '\u{1F7E1}', label: 'S3');
    if (type == 'baidu') return (emoji: '\u{1F7E2}', label: '百度网盘');
    if (type == '115') return (emoji: '\u{1F7E1}', label: '115 网盘');
    if (type == 'quark') return (emoji: '\u{1F7E1}', label: '夸克网盘');
    if (type == '139') return (emoji: '\u{1F7E1}', label: '移动云盘');
    if (capabilityLabel == 'local') {
      return (emoji: '\u{1F7E2}', label: 'WebDAV 高速');
    }
    if (capabilityLabel == 'webdav_range') {
      return (emoji: '\u{1F7E1}', label: 'WebDAV 远程');
    }
    return (emoji: '\u{1F534}', label: 'WebDAV 无Range');
  }

  Map<String, dynamic> toJson({bool includeSensitive = true}) => {
    'id': id,
    'type': type,
    'name': name,
    'path': path,
    if (url != null) 'url': url,
    if (username != null) 'username': username,
    if (includeSensitive && password != null) 'password': password,
    if (port != null) 'port': port,
    if (hostKeyFingerprint != null) 'hostKeyFingerprint': hostKeyFingerprint,
    if (hostKeyEndpoint != null) 'hostKeyEndpoint': hostKeyEndpoint,
    if (sftpAuthMethod != null) 'sftpAuthMethod': sftpAuthMethod,
    if (includeSensitive && privateKey != null) 'privateKey': privateKey,
    if (includeSensitive && privateKeyPassphrase != null)
      'privateKeyPassphrase': privateKeyPassphrase,
    if (includeSensitive && refreshToken != null) 'refreshToken': refreshToken,
    if (clientId != null) 'clientId': clientId,
    if (includeSensitive && clientSecret != null) 'clientSecret': clientSecret,
    if (rootId != null) 'rootId': rootId,
    if (s3Region != null) 's3Region': s3Region,
    if (includeSensitive && cookie != null) 'cookie': cookie,
    if (credentialRef != null) 'credentialRef': credentialRef,
    'note': note,
    if (capabilityLabel.isNotEmpty) 'capabilityLabel': capabilityLabel,
    if (remoteOnly) 'remoteOnly': true,
    if (originDeviceId != null) 'originDeviceId': originDeviceId,
  };

  factory BookSource.fromJson(Map<String, dynamic> j) => BookSource(
    id: j['id'] as String,
    type: j['type'] as String,
    name: j['name'] as String,
    path: j['path'] as String? ?? '/',
    url: j['url'] as String?,
    username: j['username'] as String?,
    password: j['password'] as String?,
    port: j['port'] as int?,
    hostKeyFingerprint: j['hostKeyFingerprint'] as String?,
    hostKeyEndpoint: j['hostKeyEndpoint'] as String?,
    sftpAuthMethod: j['sftpAuthMethod'] as String?,
    privateKey: j['privateKey'] as String?,
    privateKeyPassphrase: j['privateKeyPassphrase'] as String?,
    refreshToken: j['refreshToken'] as String?,
    clientId: j['clientId'] as String?,
    clientSecret: j['clientSecret'] as String?,
    rootId: j['rootId'] as String?,
    s3Region: j['s3Region'] as String?,
    cookie: j['cookie'] as String?,
    credentialRef: j['credentialRef'] as String?,
    note: (j['note'] as String?) ?? '',
    capabilityLabel: (j['capabilityLabel'] as String?) ?? '',
    remoteOnly: j['remoteOnly'] as bool? ?? false,
    originDeviceId: j['originDeviceId'] as String?,
  );
}

/// 阅读记录:最近/最多阅读、阅读进度。
class ReadRecord {
  final String key; // 唯一键:type|sourceId|path
  final String path;
  final String sourceId;
  final String sourceType;
  final String title;
  int lastPage;
  int readCount;
  int lastReadAt; // 毫秒时间戳

  ReadRecord({
    required this.key,
    required this.sourceId,
    required this.sourceType,
    required this.path,
    required this.title,
    this.lastPage = 0,
    this.readCount = 0,
    this.lastReadAt = 0,
  });

  Map<String, dynamic> toJson() => {
    'key': key,
    'sourceId': sourceId,
    'sourceType': sourceType,
    'path': path,
    'title': title,
    'lastPage': lastPage,
    'readCount': readCount,
    'lastReadAt': lastReadAt,
  };

  factory ReadRecord.fromJson(Map<String, dynamic> j) => ReadRecord(
    key: j['key'] as String,
    sourceId: j['sourceId'] as String,
    sourceType: j['sourceType'] as String,
    path: j['path'] as String,
    title: j['title'] as String,
    lastPage: j['lastPage'] as int? ?? 0,
    readCount: j['readCount'] as int? ?? 0,
    lastReadAt: j['lastReadAt'] as int? ?? 0,
  );
}

/// 封面质量(影响扫描速度与清晰度)。
enum CoverQuality { low, medium, high }

/// 阅读页渲染宽度（2026-09-21，D7）。
///
/// 背景：一页 1600 宽的渲染结果约 **1.9 MB** 要经 FRB 交给 Dart（外加解码/上传），
/// 这才是"翻页重"的主要来源（网络那部分已由 G1 / 页表缓存处理）。
/// 降低渲染宽度能显著减小这笔开销，代价是清晰度 —— 因此交给用户选。
enum RenderWidth {
  /// 省流：1080 px（约省一半字节，长条页尤其明显）。
  dataSaver(1080, '省流 1080'),

  /// 标准：沿用既有行为（1600 px，**不改变任何缓存路径**）。
  standard(0, '标准 1600'),

  /// 跟随屏幕：按"逻辑宽 × 设备像素比"渲染（上限 4096、下限 640）。
  screen(0, '跟随屏幕');

  const RenderWidth(this.fixedPixels, this.label);

  /// 固定像素宽；0 表示"需要按屏幕计算 / 沿用默认"。
  final int fixedPixels;
  final String label;
}

/// 把渲染宽度模式解析成**具体像素宽**；`null` 表示"沿用 Rust 侧默认（1600）"。
///
/// 单独抽成纯函数是为了可测：标准档必须返回 `null`，这样页缓存的命名空间
/// 与历史完全一致（否则会一次性作废用户已有的页缓存）。
int? renderWidthPixels(
  RenderWidth mode, {
  required double screenWidth,
  required double devicePixelRatio,
}) {
  switch (mode) {
    case RenderWidth.dataSaver:
      return 1080;
    case RenderWidth.standard:
      return null;
    case RenderWidth.screen:
      final px = (screenWidth * devicePixelRatio).round();
      return px.clamp(640, 4096);
  }
}

/// 远程书源（WebDAV / SFTP）打开书籍的策略。
enum BookOpenStrategy {
  /// 自动（默认）：**流式优先**（第 69 轮语义翻转）——命中 raw 缓存则本地打开，
  /// 否则按需 range 流式读，失败才整本下载到缓存。
  auto('自动（流式优先，失败转整本）'),

  /// 优先下载整本：有进度条、之后秒开。
  download('优先下载整本'),

  /// 直接流式：即点即读、不占缓存。
  stream('直接流式');

  const BookOpenStrategy(this.label);
  final String label;
}

/// 阅读模式。
enum ReadMode {
  /// 日漫:从右到左翻页。
  manga('日漫'),

  /// 美漫:从左到右翻页。
  comic('美漫'),

  /// 条漫:垂直连续滚动。
  webtoon('条漫');

  const ReadMode(this.label);
  final String label;
}

/// 双页拼接模式。
enum DualPageMode {
  /// 单页显示。
  off('关'),

  /// 固定双页拼接。
  force('开');

  const DualPageMode(this.label);
  final String label;
}

/// How wide images are represented by the reader on phones.
enum WidePageMode {
  /// Split only when a clear page gutter is found in a portrait viewport.
  smart('智能'),

  /// Always expose a wide image as two virtual pages.
  split('强制拆分'),

  /// Keep a wide image as one spread.
  keepWhole('保持整页');

  const WidePageMode(this.label);
  final String label;
}

extension CoverQualitySize on CoverQuality {
  /// 封面缩略图的目标 (宽,高) 像素。
  (int, int) get size => switch (this) {
    CoverQuality.low => (170, 240),
    CoverQuality.medium => (340, 480),
    CoverQuality.high => (510, 720),
  };

  String get label => switch (this) {
    CoverQuality.low => '低(默认，最快)',
    CoverQuality.medium => '中',
    CoverQuality.high => '高(最清晰)',
  };
}

/// 自定义键盘绑定(5 个动作,只存 keyId;键盘 only,不含鼠标组合键)。
class KeyBinds {
  int forward; // 前进
  int back; // 后退
  int zoomIn; // 放大
  int zoomOut; // 缩小
  int zoomReset; // 缩放还原

  KeyBinds({int? forward, int? back, int? zoomIn, int? zoomOut, int? zoomReset})
    : forward = forward ?? LogicalKeyboardKey.arrowRight.keyId,
      back = back ?? LogicalKeyboardKey.arrowLeft.keyId,
      zoomIn = zoomIn ?? LogicalKeyboardKey.equal.keyId,
      zoomOut = zoomOut ?? LogicalKeyboardKey.minus.keyId,
      zoomReset = zoomReset ?? LogicalKeyboardKey.digit0.keyId;

  LogicalKeyboardKey get forwardKey =>
      LogicalKeyboardKey.findKeyByKeyId(forward) ??
      LogicalKeyboardKey.arrowRight;
  LogicalKeyboardKey get backKey =>
      LogicalKeyboardKey.findKeyByKeyId(back) ?? LogicalKeyboardKey.arrowLeft;
  LogicalKeyboardKey get zoomInKey =>
      LogicalKeyboardKey.findKeyByKeyId(zoomIn) ?? LogicalKeyboardKey.equal;
  LogicalKeyboardKey get zoomOutKey =>
      LogicalKeyboardKey.findKeyByKeyId(zoomOut) ?? LogicalKeyboardKey.minus;
  LogicalKeyboardKey get zoomResetKey =>
      LogicalKeyboardKey.findKeyByKeyId(zoomReset) ?? LogicalKeyboardKey.digit0;

  Map<String, dynamic> toJson() => {
    'forward': forward,
    'back': back,
    'zoomIn': zoomIn,
    'zoomOut': zoomOut,
    'zoomReset': zoomReset,
  };

  factory KeyBinds.fromJson(Map<String, dynamic>? j) => KeyBinds(
    forward: j?['forward'] as int?,
    back: j?['back'] as int?,
    zoomIn: j?['zoomIn'] as int?,
    zoomOut: j?['zoomOut'] as int?,
    zoomReset: j?['zoomReset'] as int?,
  );
}

/// 应用设置。
class AppSettings {
  CoverQuality coverQuality;

  /// 阅读页渲染宽度（默认标准 1600，与历史行为一致）。
  RenderWidth renderWidth;
  String themeMode; // 'dark' | 'light' | 'system'
  String themePalette; // classic | seaGlass | warmPaper | inkNight
  String appFont; // systemDefault | systemSerif | wenKaiGbLite | zhiMangXing
  bool useSystemDynamicColors;
  String windowMaterial; // standard | mica
  /// Desktop close behavior: '' = not chosen yet (ask on first exit),
  /// 'tray' = hide to system tray and keep background tasks running,
  /// 'exit' = run the normal exit flow.
  String desktopExitBehavior;
  String overlayMaterial; // standard | acrylic
  String taskIndicatorStyle; // bar | circle
  String tabletOverlayMaterial; // standard | frosted (Android tablet)
  ReadMode readMode; // 阅读模式:日漫/美漫/条漫
  bool invertTap; // 日漫模式下点击区是否反向
  DualPageMode dualPageMode; // 双页拼接模式
  WidePageMode widePageMode; // 宽页处理
  int dualPageGap; // 双页拼接中间缝隙像素
  bool skipFrontCover; // 首页不拼
  KeyBinds keys; // 自定义按键
  String? cacheDir; // 自定义缓存目录（null = 默认）
  bool autoConvertCbz; // 刷新本地书源时自动将漫画文件夹/zip 转为 CBZ
  BookOpenStrategy bookOpenStrategy; // 远程书源打开策略（WebDAV/SFTP 共用）
  /// 整包下载模式下，阅读完成后自动删除 raw 整包（封面缓存保留）。
  bool deletePackageAfterReading;
  String tabletLayout; // auto | desktop | tablet | mobile
  String updateMirror; // GitHub 下载镜像前缀（''=官方直连；自定义镜像也存这里）
  String updateMirrorList; // 远程拉取的镜像列表 JSON（[{name,url}]），供自动更新
  int updateMirrorFetchedAt; // 镜像列表最后成功拉取时间（ms epoch，0=从未）
  bool remoteBackgroundScanEnabled;
  bool remoteCoverFetchEnabled;

  /// Phone-layout comic poster density. Desktop keeps its adaptive grid.
  int mobilePosterColumns;

  /// When enabled, tapping a readable comic on any platform opens the reader.
  bool tapComicFileWithoutDetails;

  /// Canonical keys for the most recently selected random-reading comics.
  List<String> recentRandomBookKeys;

  AppSettings({
    this.coverQuality = CoverQuality.low,
    this.renderWidth = RenderWidth.standard,
    this.themeMode = 'dark',
    this.themePalette = 'classic',
    this.appFont = 'systemDefault',
    this.useSystemDynamicColors = false,
    this.windowMaterial = 'standard',
    this.desktopExitBehavior = '',
    this.overlayMaterial = 'standard',
    this.taskIndicatorStyle = 'bar',
    this.tabletOverlayMaterial = 'standard',
    this.readMode = ReadMode.manga,
    this.invertTap = false,
    this.dualPageMode = DualPageMode.off,
    this.widePageMode = WidePageMode.smart,
    this.dualPageGap = 0,
    this.skipFrontCover = true,
    KeyBinds? keys,
    this.cacheDir,
    this.autoConvertCbz = true,
    // 默认流式（第 69 轮）：实测 115 的 ZIP 在 auto/整包模式下会把**整本下载**到
    // raw 缓存（一本 49MB 的漫画 = 一次 49MB 传输；`RCH_PERF_LOG` 里表现为
    // 数百次 256KB 的顺序 range 读），打开时间因此 ∝ 文件大小，用户感知为
    // "ZIP 特别慢、页数越多越慢"。流式则按页 range 读，打开只需读目录。
    this.bookOpenStrategy = BookOpenStrategy.stream,
    // 第 71 轮：整包下载模式下，阅读完成后自动删除 raw 整包以节省空间。
    // **封面缓存不删**（列表页资产）。默认关，用户在设置里自行开启。
    this.deletePackageAfterReading = false,
    this.tabletLayout = 'auto',
    this.updateMirror = '',
    this.updateMirrorList = '[]',
    this.updateMirrorFetchedAt = 0,
    this.remoteBackgroundScanEnabled = true,
    this.remoteCoverFetchEnabled = true,
    this.mobilePosterColumns = 3,
    this.tapComicFileWithoutDetails = false,
    List<String>? recentRandomBookKeys,
  }) : keys = keys ?? KeyBinds(),
       recentRandomBookKeys = recentRandomBookKeys ?? [];

  Map<String, dynamic> toJson() => {
    'coverQuality': coverQuality.name,
    'renderWidth': renderWidth.name,
    'themeMode': themeMode,
    'themePalette': themePalette,
    'appFont': appFont,
    'useSystemDynamicColors': useSystemDynamicColors,
    'windowMaterial': windowMaterial,
    'desktopExitBehavior': desktopExitBehavior,
    'overlayMaterial': overlayMaterial,
    'taskIndicatorStyle': taskIndicatorStyle,
    'tabletOverlayMaterial': tabletOverlayMaterial,
    'readMode': readMode.name,
    'invertTap': invertTap,
    'dualPageMode': dualPageMode.name,
    'widePageMode': widePageMode.name,
    'dualPageGap': dualPageGap,
    'skipFrontCover': skipFrontCover,
    'keys': keys.toJson(),
    if (cacheDir != null) 'cacheDir': cacheDir,
    'autoConvertCbz': autoConvertCbz,
    'bookOpenStrategy': bookOpenStrategy.name,
    'deletePackageAfterReading': deletePackageAfterReading,
    'tabletLayout': tabletLayout,
    'updateMirror': updateMirror,
    'updateMirrorList': updateMirrorList,
    'updateMirrorFetchedAt': updateMirrorFetchedAt,
    'remoteBackgroundScanEnabled': remoteBackgroundScanEnabled,
    'remoteCoverFetchEnabled': remoteCoverFetchEnabled,
    'mobilePosterColumns': mobilePosterColumns,
    'tapComicFileWithoutDetails': tapComicFileWithoutDetails,
    'recentRandomBookKeys': recentRandomBookKeys,
  };

  factory AppSettings.fromJson(Map<String, dynamic> j) => AppSettings(
    renderWidth: RenderWidth.values.firstWhere(
      (q) => q.name == j['renderWidth'],
      orElse: () => RenderWidth.standard,
    ),
    coverQuality: CoverQuality.values.firstWhere(
      (q) => q.name == j['coverQuality'],
      orElse: () => CoverQuality.low,
    ),
    themeMode: const {'dark', 'light', 'system'}.contains(j['themeMode'])
        ? j['themeMode'] as String
        : 'dark',
    themePalette:
        const {
          'classic',
          'seaGlass',
          'warmPaper',
          'inkNight',
        }.contains(j['themePalette'])
        ? j['themePalette'] as String
        : 'classic',
    appFont:
        const {
          'systemDefault',
          'systemSerif',
          'wenKaiGbLite',
          'zhiMangXing',
        }.contains(j['appFont'])
        ? j['appFont'] as String
        : 'systemDefault',
    useSystemDynamicColors: j['useSystemDynamicColors'] == true,
    windowMaterial: const {'standard', 'mica'}.contains(j['windowMaterial'])
        ? j['windowMaterial'] as String
        : 'standard',
    desktopExitBehavior:
        const {'tray', 'exit'}.contains(j['desktopExitBehavior'])
        ? j['desktopExitBehavior'] as String
        : '',
    taskIndicatorStyle:
        const {'bar', 'circle'}.contains(j['taskIndicatorStyle'])
        ? j['taskIndicatorStyle'] as String
        : 'bar',
    overlayMaterial:
        const {'standard', 'acrylic'}.contains(j['overlayMaterial'])
        ? j['overlayMaterial'] as String
        : 'standard',
    tabletOverlayMaterial:
        const {'standard', 'frosted'}.contains(j['tabletOverlayMaterial'])
        ? j['tabletOverlayMaterial'] as String
        : 'standard',
    readMode: ReadMode.values.firstWhere(
      (r) => r.name == j['readMode'],
      orElse: () => ReadMode.manga,
    ),
    invertTap: (j['invertTap'] as bool?) ?? false,
    dualPageMode: DualPageMode.values.firstWhere(
      (d) => d.name == j['dualPageMode'],
      orElse: () => DualPageMode.off,
    ),
    widePageMode: WidePageMode.values.firstWhere(
      (m) => m.name == j['widePageMode'],
      orElse: () => WidePageMode.smart,
    ),
    dualPageGap: (j['dualPageGap'] as int?) ?? 0,
    skipFrontCover: (j['skipFrontCover'] as bool?) ?? true,
    keys: KeyBinds.fromJson(_asStringMap(j['keys'])),
    cacheDir: j['cacheDir'] as String?,
    autoConvertCbz: (j['autoConvertCbz'] as bool?) ?? true,
    bookOpenStrategy: BookOpenStrategy.values.firstWhere(
      (s) => s.name == j['bookOpenStrategy'],
      orElse: () => BookOpenStrategy.auto,
    ),
    deletePackageAfterReading:
        (j['deletePackageAfterReading'] as bool?) ?? false,
    tabletLayout:
        const {
          'auto',
          'desktop',
          'tablet',
          'mobile',
        }.contains(j['tabletLayout'])
        ? j['tabletLayout'] as String
        : 'auto',
    updateMirror: (j['updateMirror'] as String?) ?? '',
    updateMirrorList: _stringFromJson(j['updateMirrorList'], '[]'),
    updateMirrorFetchedAt: (j['updateMirrorFetchedAt'] as int?) ?? 0,
    remoteBackgroundScanEnabled:
        (j['remoteBackgroundScanEnabled'] as bool?) ?? true,
    remoteCoverFetchEnabled: (j['remoteCoverFetchEnabled'] as bool?) ?? true,
    mobilePosterColumns: ((j['mobilePosterColumns'] as num?)?.toInt() ?? 3)
        .clamp(2, 4)
        .toInt(),
    tapComicFileWithoutDetails:
        (j['tapComicFileWithoutDetails'] as bool?) ?? false,
    recentRandomBookKeys: _stringListFromJson(j['recentRandomBookKeys']),
  );
}

/// 兼容 `updateMirrorList` 的两种存储形态：JSON 字符串或已解析的 List/Map。
///
/// SQLite 落库时该字段是 JSON 数组字符串，加载时 `_tryParseJson` 会把它解成
/// List；直接按 String 强转会导致整个设置加载失败并回退 JSON 模式。
String _stringFromJson(dynamic raw, String fallback) {
  if (raw is String) return raw;
  if (raw is List || raw is Map) return jsonEncode(raw);
  return fallback;
}

List<String> _stringListFromJson(dynamic raw) {
  dynamic value = raw;
  if (value is String) {
    try {
      value = jsonDecode(value);
    } catch (_) {
      return [];
    }
  }
  if (value is! List) return [];
  return value.whereType<String>().toList();
}

/// 兼容 `keys` 设置的两种存储形态：Map 或 JSON 字符串。
///
/// 历史版本误用 `Map.toString()` 落库（键无引号），jsonDecode 失败时返回 null，
/// 让 KeyBinds 回落默认值，避免 SQLite 加载整体失败。
Map<String, dynamic>? _asStringMap(dynamic raw) {
  if (raw is Map) return Map<String, dynamic>.from(raw);
  if (raw is String) {
    try {
      final v = jsonDecode(raw);
      if (v is Map) return Map<String, dynamic>.from(v);
    } catch (_) {}
  }
  return null;
}

/// 卷/话号口径：**话优先于卷**；两者都空则返回空串（不显示、也不默认成 1）。
///
/// 抽成共用纯函数，避免三个显示出口（「E 站自动刮削」结果行、详情页标题、
/// 导入预览的「匹配输入」）各写一份优先级而互相漂移。
String sequenceNumberOf({String chapter = '', String volume = ''}) {
  final chp = chapter.trim();
  if (chp.isNotEmpty) return chp;
  return volume.trim();
}

/// 显示用标题：有号码就拼在作品名后面（用户口径），没有就保持原样。
///
/// 与 [sequenceNumberOf] 同源共用，保证「结果行 / 详情页标题 / 导入预览」三处口径一致；
/// 注意这是**显示**规则，不写回 `BookMeta.title`。
String titleWithSequence(String title, String number) =>
    number.isEmpty ? title : '$title $number';

/// 一本书的元数据(自定义封面 / 标签 / 简介 / 感想)。
class BookMeta {
  final String key; // type|sourceId|path

  int coverPage;
  double? cropX, cropY, cropW, cropH; // 裁剪区域(相对 0-1),null=整页
  List<String> tags;

  /// 每页旋转: pageIndex -> 度数(0/90/180/270)。仅记录非 0 的页。
  Map<int, int> rotations;
  // 元数据标签(作者/类别/系列,智能扫描用)
  String author; // 作者
  String genre; // 类别
  String series; // 系列
  /// 卷（M8 解析产物 `semantic.volume`，物化落库）。
  String volume;

  /// 话/章（M8 解析产物 `semantic.chapter`，物化落库）。
  String chapter;
  String summary; // 简介
  String comment; // 感想
  String title; // 标题(默认原文件名)
  String chineseTitle; // 中文标题

  BookMeta({
    required this.key,
    this.coverPage = 0,
    this.cropX,
    this.cropY,
    this.cropW,
    this.cropH,
    List<String>? tags,
    Map<int, int>? rotations,
    this.author = '',
    this.genre = '',
    this.series = '',
    this.volume = '',
    this.chapter = '',
    this.summary = '',
    this.comment = '',
    this.title = '',
    this.chineseTitle = '',
  }) : tags = tags ?? [],
       rotations = rotations ?? {};

  bool get hasCrop => cropX != null;

  List<String> get metaTags => [
    if (author.isNotEmpty) author,
    if (genre.isNotEmpty) genre,
    if (series.isNotEmpty) series,
  ];

  Map<String, dynamic> toJson() => {
    'key': key,
    'coverPage': coverPage,
    if (cropX != null) 'cropX': cropX,
    if (cropY != null) 'cropY': cropY,
    if (cropW != null) 'cropW': cropW,
    if (cropH != null) 'cropH': cropH,
    'tags': tags,
    'author': author,
    'genre': genre,
    'series': series,
    'volume': volume,
    'chapter': chapter,
    'title': title,
    'chineseTitle': chineseTitle,
    'summary': summary,
    'comment': comment,
    'rotations': rotations.map((k, v) => MapEntry('$k', v)),
  };

  factory BookMeta.fromJson(Map<String, dynamic> j) => BookMeta(
    key: j['key'] as String,
    coverPage: j['coverPage'] as int? ?? 0,
    cropX: (j['cropX'] as num?)?.toDouble(),
    cropY: (j['cropY'] as num?)?.toDouble(),
    cropW: (j['cropW'] as num?)?.toDouble(),
    cropH: (j['cropH'] as num?)?.toDouble(),
    tags: (j['tags'] as List?)?.map((e) => '$e').toList() ?? [],
    author: (j['author'] as String?) ?? '',
    genre: (j['genre'] as String?) ?? '',
    series: (j['series'] as String?) ?? '',
    // 与 toJson 对称：漏读会让 library.json 回退路径把已落库的卷/话丢掉。
    volume: (j['volume'] as String?) ?? '',
    chapter: (j['chapter'] as String?) ?? '',
    title: (j['title'] as String?) ?? '',
    chineseTitle: (j['chineseTitle'] as String?) ?? '',
    summary: (j['summary'] as String?) ?? '',
    comment: (j['comment'] as String?) ?? '',
    rotations: parseBookRotations(j['rotations']),
  );
}

/// 解析每页旋转数据：兼容 JSON 对象（{"0":90}）或 JSON 字符串。
Map<int, int> parseBookRotations(dynamic raw) {
  final out = <int, int>{};
  Object? data = raw;
  if (raw is String) {
    try {
      data = jsonDecode(raw);
    } catch (_) {
      return out;
    }
  }
  if (data is Map) {
    for (final e in data.entries) {
      final k = int.tryParse('${e.key}');
      final v = e.value is num
          ? (e.value as num).toInt()
          : int.tryParse('${e.value}');
      if (k != null && k >= 0 && v != null && v > 0) {
        out[k] = v;
      }
    }
  }
  return out;
}

/// 漫画路径规范化（与 Rust `document/mod.rs` 分发列表保持一致）：
/// - zip 家族（zip/cbz/cbr/rar/cb7/7z/cbt/tar）去掉扩展名 → 与同名漫画文件夹
///   视为同一本漫画。自动转 CBZ 后，文件夹/zip 与生成的 .cbz 的 key 一致，
///   阅读进度、标签、封面无缝延续（呼应"后缀名变更识别"）。
/// - mobi/azw/azw3 归一到 .mobi。
/// - 其余格式（epub/pdf 等）保持不变。
String normalizeLocalFilesystemPath(
  String path, {
  required bool isLocalFs,
  required bool isWindows,
}) {
  if (!isLocalFs || !isWindows || path.length < 4) return path;
  final driveLetter = path.codeUnitAt(1);
  final isAsciiLetter =
      (driveLetter >= 0x41 && driveLetter <= 0x5A) ||
      (driveLetter >= 0x61 && driveLetter <= 0x7A);
  if (path.codeUnitAt(0) != 0x2F ||
      !isAsciiLetter ||
      path.codeUnitAt(2) != 0x3A ||
      (path.codeUnitAt(3) != 0x2F && path.codeUnitAt(3) != 0x5C)) {
    return path;
  }
  return path.substring(1);
}

String normalizeComicPath(String path) {
  // Book identity is persisted and shared with Rust.  Normalize path spelling
  // before applying archive aliases so legacy `F:\\...` and catalog `f:/...`
  // entries cannot materialize as two metadata rows.
  var normalized = path.trim().replaceAll('\\', '/');
  while (normalized.endsWith('/') && normalized.length > 1) {
    normalized = normalized.substring(0, normalized.length - 1);
  }
  if (normalized.length >= 2 && normalized.codeUnitAt(1) == 0x3A) {
    normalized = '${normalized[0].toLowerCase()}${normalized.substring(1)}';
  }
  final lower = normalized.toLowerCase();
  for (final ext in const [
    '.cbz',
    '.zip',
    '.cbr',
    '.rar',
    '.cb7',
    '.7z',
    '.cbt',
    '.tar',
  ]) {
    if (lower.endsWith(ext)) {
      return normalized.substring(0, normalized.length - ext.length);
    }
  }
  if (lower.endsWith('.azw3')) {
    return '${normalized.substring(0, normalized.length - 5)}.mobi';
  }
  if (lower.endsWith('.azw')) {
    return '${normalized.substring(0, normalized.length - 4)}.mobi';
  }
  return normalized;
}

/// 书 key：type|sourceId|规范化路径。所有读取记录/元数据/标签关联统一走这里。
String bookKeyOf(String sourceType, String sourceId, String path) =>
    '$sourceType|$sourceId|${normalizeComicPath(path)}';

/// Normalize a persisted `book_key` while preserving any `|` characters that
/// may legitimately occur in the path portion. Older tag links were written
/// with the physical archive extension attached; repositories use the logical
/// key produced by [bookKeyOf].
String normalizePersistedBookKey(String key) {
  final first = key.indexOf('|');
  final second = first < 0 ? -1 : key.indexOf('|', first + 1);
  if (first <= 0 || second <= first + 1 || second >= key.length - 1) {
    return key;
  }
  return bookKeyOf(
    key.substring(0, first),
    key.substring(first + 1, second),
    key.substring(second + 1),
  );
}

// ============================================================
// ADR-017: 标签独立建模 — Tag 实体 + BookTag 关联
// ============================================================

/// 标签实体: 独立于 BookMeta 存在（ADR-017）。
/// 即使没有任何漫画关联，标签也能存在于补全列表中。
class Tag {
  final String id; // 唯一标识（用标签名的 stable hash 或时间戳生成）
  String name;
  final int createdAt; // 毫秒时间戳

  Tag({required this.id, required this.name, int? createdAt})
    : createdAt = createdAt ?? DateTime.now().millisecondsSinceEpoch;

  Map<String, dynamic> toJson() => {
    'id': id,
    'name': name,
    'createdAt': createdAt,
  };

  factory Tag.fromJson(Map<String, dynamic> j) => Tag(
    id: j['id'] as String,
    name: j['name'] as String,
    createdAt: (j['createdAt'] as int?) ?? 0,
  );
}

/// 漫画-标签关联: book_key ↔ tag_id（ADR-017）。
class BookTag {
  final String bookKey; // type|sourceId|path
  final String tagId;

  const BookTag({required this.bookKey, required this.tagId});

  /// Set 去重依赖：相同 bookKey + tagId 视为同一关联。
  @override
  bool operator ==(Object other) =>
      other is BookTag && other.bookKey == bookKey && other.tagId == tagId;

  @override
  int get hashCode => Object.hash(bookKey, tagId);

  Map<String, dynamic> toJson() => {'bookKey': bookKey, 'tagId': tagId};

  factory BookTag.fromJson(Map<String, dynamic> j) =>
      BookTag(bookKey: j['bookKey'] as String, tagId: j['tagId'] as String);
}

/// library.json 顶层包装（ADR-016/017），含版本号用于向后兼容数据迁移。
class LibraryData {
  int version;
  List<BookSource> sources;
  Map<String, ReadRecord> records;
  Map<String, BookMeta> metas;
  AppSettings settings;

  LibraryData({
    this.version = 1,
    List<BookSource>? sources,
    Map<String, ReadRecord>? records,
    Map<String, BookMeta>? metas,
    AppSettings? settings,
  }) : sources = sources ?? [],
       records = records ?? {},
       metas = metas ?? {},
       settings = settings ?? AppSettings();
}
