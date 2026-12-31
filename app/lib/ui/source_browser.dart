import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:app/src/rust/api/book.dart';
import 'package:app/src/rust/api/export.dart';
import 'package:app/src/rust/api/library.dart' as frblib;
import 'package:app/src/rust/api/remote_cover.dart' as remote_cover;
import 'package:app/src/rust/api/source.dart';
import 'package:app/store/baidu_session.dart';
import 'package:app/store/ftp_session.dart';
import 'package:app/store/s3_session.dart';
import 'package:app/store/cloud115_session.dart';
import 'package:app/store/folder_snapshot_store.dart';
import 'package:app/store/foreground_work_coordinator.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/store/library_index_service.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/repository/tag_repository.dart';
import 'package:app/store/mobile139_session.dart';
import 'package:app/store/quark_session.dart';
import 'package:app/store/remote_listing.dart';
import 'package:app/store/remote_scan_coordinator.dart';
import 'package:app/store/remote_scan_models.dart';
import 'package:app/store/remote_cover_repository.dart';
import 'package:app/store/storage_access.dart';
import 'package:app/store/smb_session.dart';
import 'package:app/store/sftp_session.dart';
import 'package:app/ui/cloud115_qr_scan.dart';
import 'package:app/ui/mobile139_qr_scan.dart';
import 'package:app/ui/quark_qr_scan.dart';
import 'package:app/ui/book_detail_page.dart';
import 'package:app/ui/book_navigation.dart';
import 'package:app/ui/comic_cover.dart';
import 'package:app/ui/common.dart';
import 'package:app/ui/opener.dart';
import 'package:app/ui/poster_grid.dart';
import 'package:app/ui/remote_scan_status.dart';
import 'package:app/store/webdav_session.dart';
import 'package:app/ui/rch_overlay.dart';
import 'package:app/ui/sftp_host_key_dialog.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';
import 'batch_tagging.dart';

typedef _MarkToolbarMenuItem = Widget Function(Widget child);

Widget _sourceToolbarMenu(
  BuildContext context, {
  required Widget icon,
  required String role,
  required String tooltip,
  required ValueChanged<String> onSelected,
  required List<PopupMenuEntry<String>> Function(_MarkToolbarMenuItem) items,
  String? initialValue,
}) {
  if (!isAndroidPlatform || !resolveLayoutProfile(context).tablet) {
    return PopupMenuButton<String>(
      icon: icon,
      tooltip: tooltip,
      initialValue: initialValue,
      onSelected: onSelected,
      itemBuilder: (_) => items((child) => child),
    );
  }
  return _TabletSourceToolbarMenu(
    key: ValueKey(role),
    icon: icon,
    tooltip: tooltip,
    initialValue: initialValue,
    onSelected: onSelected,
    items: items,
  );
}

class _TabletSourceToolbarMenu extends StatefulWidget {
  const _TabletSourceToolbarMenu({
    required super.key,
    required this.icon,
    required this.tooltip,
    required this.initialValue,
    required this.onSelected,
    required this.items,
  });

  final Widget icon;
  final String tooltip;
  final String? initialValue;
  final ValueChanged<String> onSelected;
  final List<PopupMenuEntry<String>> Function(_MarkToolbarMenuItem) items;

  @override
  State<_TabletSourceToolbarMenu> createState() =>
      _TabletSourceToolbarMenuState();
}

class _TabletSourceToolbarMenuState extends State<_TabletSourceToolbarMenu> {
  final _token = Object();
  final _routes = <Route<Object?>>{};
  bool _retired = false;

  void _removeAfterFrame(Route<Object?> route, NavigatorState owner) {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (owner.mounted &&
          identical(route.navigator, owner) &&
          route.isActive) {
        owner.removeRoute<Object?>(route);
      }
    });
  }

  void _capture(BuildContext markerContext, NavigatorState owner) {
    final route = ModalRoute.of<Object?>(markerContext);
    if (route is! PopupRoute<Object?> ||
        !identical(route.settings.arguments, _token) ||
        !identical(route.navigator, owner) ||
        !_routes.add(route)) {
      return;
    }
    unawaited(
      route.popped.then<void>((_) {
        _routes.remove(route);
      }),
    );
    if (_retired) _removeAfterFrame(route, owner);
  }

  @override
  void dispose() {
    // The old toolbar disappeared (e.g. wide became compact on folding).
    // Invalidate actions before scheduling removal of only its menu route.
    _retired = true;
    for (final route in _routes) {
      final owner = route.navigator;
      if (owner != null) _removeAfterFrame(route, owner);
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final onSelected = widget.onSelected;
    return PopupMenuButton<String>(
      icon: widget.icon,
      tooltip: widget.tooltip,
      initialValue: widget.initialValue,
      routeSettings: RouteSettings(arguments: _token),
      onSelected: (value) {
        if (!_retired && mounted) onSelected(value);
      },
      itemBuilder: (buttonContext) {
        final owner = Navigator.of(buttonContext);
        return widget.items(
          (child) => Builder(
            builder: (markerContext) {
              _capture(markerContext, owner);
              return child;
            },
          ),
        );
      },
    );
  }
}

/// 文件夹卡片封面形态（纯本地判定，不发网盘请求）。
enum _FolderCoverKind {
  /// 普通文件夹：本地确认无漫画文件 → 无封面。
  plain,

  /// 本地无数据（仅网盘）：与漫画文件一致统一显示「等待扫描」。
  uncached,

  /// 文件夹式漫画书（本地图片目录）：封面 = cover.jpg / 首页，点击进详情。
  book,

  /// 容器文件夹（内含漫画包）：封面 = 第一个漫画文件封面，点击下钻。
  container,
}

enum _RemoteRecoveryChoice { retry, offline, cancel }

enum _BatchTagChoiceKind { existing, createNew }

class _BatchTagChoice {
  const _BatchTagChoice.existing(this.tag)
    : kind = _BatchTagChoiceKind.existing;
  const _BatchTagChoice.createNew(this.tag)
    : kind = _BatchTagChoiceKind.createNew;

  final String tag;
  final _BatchTagChoiceKind kind;
}

String? _findExactBatchTag(String value, Iterable<String> tags) {
  final normalizedValue = value.trim().toLowerCase();
  if (normalizedValue.isEmpty) return null;
  for (final tag in tags) {
    if (tag.toLowerCase() == normalizedValue) return tag;
  }
  return null;
}

/// Whether reconnecting from the current logical path can hand its next
/// listing to the automatic scan's root request.
bool shouldDeferRemoteRootListing({
  required String currentLogicalPath,
  required String effectiveRootPath,
}) =>
    _SourceBrowserState._normalizeRemoteLogicalPath(currentLogicalPath) ==
    _SourceBrowserState._normalizeRemoteLogicalPath(effectiveRootPath);

/// A reconnect outside the effective root has no listing handoff to trigger
/// the automatic scan, so it must explicitly ensure a scan after auth.
bool shouldTriggerRemoteScanAfterReconnect({
  required String currentLogicalPath,
  required String effectiveRootPath,
}) => !shouldDeferRemoteRootListing(
  currentLogicalPath: currentLogicalPath,
  effectiveRootPath: effectiveRootPath,
);

/// 书源浏览器:浏览某个书源的漫画。
/// 本地 → 海报墙(目录可下钻);WebDAV → 列表(目录可下钻)。
@visibleForTesting
String sourceBrowserEntryPath({
  required bool isLocalFs,
  required bool usesOpaqueProviderPaths,
  required String currentLogicalPath,
  required String entryName,
  required String entryPath,
}) {
  if (isLocalFs) return entryPath;
  if (usesOpaqueProviderPaths) {
    return _SourceBrowserState._normalizeRemoteLogicalPath(
      '$currentLogicalPath/$entryName',
    );
  }
  return _SourceBrowserState._normalizeRemoteLogicalPath(entryPath);
}

class SourceBrowser extends StatefulWidget {
  final BookSource source;
  final String search;
  final Set<String> selectedTags;

  /// 作为独立路由推入时显示"返回"按钮（桌面端没有系统返回键）。
  final bool showBack;

  const SourceBrowser({
    super.key,
    required this.source,
    this.search = '',
    this.selectedTags = const {},
    this.showBack = false,
  });

  @override
  State<SourceBrowser> createState() => _SourceBrowserState();
}

class _SourceBrowserState extends State<SourceBrowser>
    with WidgetsBindingObserver {
  /// 安全 setState：widget 已从树上移除（页面被 pop / 切换）时静默忽略。
  ///
  /// 背景：本页有多条"异步拉取 → 更新界面"的路径（目录列表、封面、远端探测…），
  /// 用户提前返回时会触发 `setState() called after dispose()`（2026-09-19 16:31:56 实测日志）。
  /// 统一走这里，等于给所有调用点补上 `mounted` 守卫。
  void _safeSetState(VoidCallback fn) {
    if (!mounted) return;
    setState(fn);
  }

  late String _path = widget.source.effectiveRootPath;
  late String _logicalPath = _normalizeRemoteLogicalPath(
    widget.source.effectiveRootPath,
  );
  final List<String> _stack = [];
  final List<String> _logicalStack = [];
  List<DirEntry> _entries = [];
  bool _loading = false;
  String? _error;
  bool _needsAndroidStoragePermission = false;
  bool _storagePermissionPromptScheduled = false;
  bool _storagePermissionPromptShown = false;
  bool _remoteRecoveryDialogOpen = false;
  bool _remoteRecoveryRetrying = false;
  bool _hasOfflineIndex = false;
  Object? _remoteFailure;
  bool _detectingLocalFolders = false;
  int _localFolderDetectionDone = 0;
  int _localFolderDetectionTotal = 0;
  int _localFolderDetectionFailures = 0;
  int _localFolderDetectionGeneration = 0;
  BigInt? _session;
  bool _posterMode = true; // true=海报墙, false=简略列表
  String _sort = 'alpha'; // alpha=按字母, added=按加入时间(最新在前)
  bool _offlineMode = false; // Phase 6.3：离线索引浏览（不连服务器）
  bool _converting = false; // 自动转 CBZ 执行中（防并发触发）
  bool _showConvertProgress = false; // 底部转换进度条可见
  int _convertDone = 0;
  int _convertTotal = 0;
  String _convertCurrent = '';
  bool _convertCancelled = false; // 用户点击取消
  bool _refreshingToken = false; // 百度网盘：正在强制刷新 refresh_token

  /// 扫描完成后重新评估当前目录的远程文件夹类型，让图片文件夹/容器卡片
  /// 不必等用户离开页面再进入才能从「等待扫描」切换为可用封面。
  late final ValueListenable<RemoteScanStatus?> _remoteScanStatus;
  int? _lastAppliedScanGeneration;
  remote_cover.RemoteDirectoryViewDto? _remoteDirectoryView;
  Timer? _remoteViewRefreshTimer;

  /// 漫画文件夹检测结果：path → 封面形态（纯本地判定，不发网盘请求）。
  final Map<String, _FolderCoverKind> _folderKinds = {};

  late final Listenable _browserStoreListenable = Listenable.merge([
    LibraryStore.instance,
    TagRepository.instance,
  ]);

  /// 复用列表预检测与批量标签展开之间的同一路径扫描结果。
  final _comicFolderChecker = MemoizedBatchTagComicFolderChecker(
    (path) => isComicFolder(dirPath: path),
  );

  /// 容器文件夹的第一个漫画文件路径（kind == container 时有效）。
  final Map<String, String> _folderFirstFile = {};

  /// 漫画文件扩展名（与列表过滤一致）。
  static const List<String> _comicExts = [
    '.cbz',
    '.zip',
    '.epub',
    '.cb7',
    '.7z',
    '.cbt',
    '.tar',
    '.pdf',
    '.cbr',
    '.rar',
    '.mobi',
    '.azw',
    '.azw3',
  ];

  static bool _isComicEntry(DirEntry e) =>
      !e.isDir && _comicExts.any((ext) => e.name.toLowerCase().endsWith(ext));

  bool get _usesOpaqueProviderPaths =>
      LibraryIndexService.usesOpaqueProviderPaths(widget.source);

  static String _normalizeRemoteLogicalPath(String path) {
    var value = path.trim().replaceAll('\\', '/');
    while (value.contains('//')) {
      value = value.replaceAll('//', '/');
    }
    if (value.isEmpty) return '/';
    if (!value.startsWith('/')) value = '/$value';
    while (value.length > 1 && value.endsWith('/')) {
      value = value.substring(0, value.length - 1);
    }
    return value;
  }

  String _logicalPathOf(DirEntry entry) => sourceBrowserEntryPath(
    isLocalFs: widget.source.isLocalFs,
    usesOpaqueProviderPaths: _usesOpaqueProviderPaths,
    currentLogicalPath: _logicalPath,
    entryName: entry.name,
    entryPath: entry.path,
  );

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    LibraryStore.instance.addListener(_onStoreChanged);
    _remoteScanStatus = RemoteScanCoordinator.instance.statusFor(
      widget.source.id,
    );
    _remoteScanStatus.addListener(_onRemoteScanStatusChanged);
    _init();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _localFolderDetectionGeneration++;
    LibraryStore.instance.removeListener(_onStoreChanged);
    _remoteScanStatus.removeListener(_onRemoteScanStatusChanged);
    RemoteScanCoordinator.instance.cancelDeferredRootListing(widget.source);
    _remoteViewRefreshTimer?.cancel();
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed &&
        _needsAndroidStoragePermission &&
        !_loading) {
      unawaited(_retryAfterStoragePermissionSettings());
    }
  }

  Future<void> _retryAfterStoragePermissionSettings() async {
    if (!await isAllFilesAccessGranted() || !mounted) return;
    await _init();
  }

  void _scheduleStoragePermissionPrompt() {
    if (_storagePermissionPromptScheduled || _storagePermissionPromptShown) {
      return;
    }
    _storagePermissionPromptScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      _storagePermissionPromptScheduled = false;
      if (!mounted || !_needsAndroidStoragePermission) return;
      _storagePermissionPromptShown = true;
      final granted = await ensureAllFilesAccess(
        context,
        explanation: '打开当前本地书源需要读取手机共享存储中的漫画文件和子文件夹。',
      );
      if (granted && mounted && _needsAndroidStoragePermission) {
        await _init();
      }
    });
  }

  void _onRemoteScanStatusChanged() {
    final status = _remoteScanStatus.value;
    if (status == null) return;
    if (_lastAppliedScanGeneration != status.generation) {
      _lastAppliedScanGeneration = status.generation;
      if (mounted && !_offlineMode && _entries.isNotEmpty) {
        // The manifest is committed before the cover worker finishes. Re-run
        // local classification as a compatibility fallback while the
        // unified projection is refreshed below.
        unawaited(_detectComicFolders());
      }
    }
    // Cover variants are published while the scan is still running, so a
    // terminal-only listener would leave the root grid stale. Coalesce status
    // callbacks into one local catalog read instead of rebuilding per item.
    _queueRemoteDirectoryView();
  }

  /// 阅读记录/元数据变化后重跑网盘目录判定（纯本地），
  /// 例如下载完成 / 记录加载后 等待扫描 → 封面。
  void _onStoreChanged() {
    if (_offlineMode || widget.source.isLocalFs || _entries.isEmpty) return;
    unawaited(_detectComicFolders());
  }

  Future<void> _init() async {
    final src = widget.source;
    final localFs = src.isLocalFs;
    if (localFs &&
        isAndroidPlatform &&
        isAndroidSharedStoragePath(src.path) &&
        !await isAllFilesAccessGranted()) {
      if (mounted) {
        _safeSetState(() {
          _needsAndroidStoragePermission = true;
          _offlineMode = false;
          _loading = false;
          _error = '无法读取手机共享存储目录。请授予“所有文件访问”权限后返回此页；授权后会自动重试。';
        });
        _scheduleStoragePermissionPrompt();
      }
      return;
    }
    _needsAndroidStoragePermission = false;
    _storagePermissionPromptShown = false;
    var localDirectoryExists = false;
    if (localFs) {
      try {
        localDirectoryExists = Directory(src.path).existsSync();
      } catch (_) {
        // A malformed or inaccessible path must not crash the browser before
        // it can fall back to the cached view or explain the permission issue.
      }
    }
    if (localFs && localDirectoryExists) {
      // 本地源：路径在本机存在 → 默认在线浏览（真实目录）
      await _list(_path);
      return;
    }
    if (localFs || src.remoteOnly) {
      // 本地路径不存在（如同步来的其他设备本地源）/ 远端幽灵源 → 只读离线索引；
      // 本地源可随时通过 ☁"退出离线浏览"切回在线尝试。
      _enterOffline();
      return;
    }
    // 云端本机源：默认在线浏览（连接服务器真实目录）。
    // 离线索引浏览作为可选模式：☁ 切换、浏览/触及自动积累、"生成离线索引（本地快照）"进入。
    RemoteScanCoordinator.instance.deferRootListing(src);
    await _connectSession();
    if (_session == null) {
      RemoteScanCoordinator.instance.cancelDeferredRootListing(src);
      final failure =
          _remoteFailure ?? StateError(_error ?? 'Remote connection failed');
      await _promptRemoteRecovery(failure);
      return;
    }
    await _list(_path, promptRecoveryOnFailure: true);
  }

  Future<void> _connectSession() async {
    if (_session != null || !widget.source.needsSession) return;
    // 2026-09-22：先复用**预热阶段已建立**的会话，避免每次进源都完整登录一次 ✗。
    final cached = await cachedRemoteSession(widget.source.id);
    if (cached != null) {
      _session = cached;
      return;
    }
    try {
      _session = widget.source.isWebDav
          ? await webdavSessionFor(widget.source)
          : widget.source.isSmb
          ? await smbSessionFor(widget.source)
          : widget.source.isSftp
          ? await sftpSessionFor(widget.source)
          : widget.source.isFtp
          ? await ftpSessionFor(widget.source)
          : widget.source.isS3
          ? await s3SessionFor(widget.source)
          : widget.source.isBaidu
          ? await baiduSessionFor(widget.source)
          : widget.source.isQuark
          ? await quarkSessionFor(widget.source)
          : widget.source.isMobile139
          ? await mobile139SessionFor(widget.source)
          : await cloud115SessionFor(widget.source);
      // 浏览器自己建立的会话也写回缓存 ⇒ 之后再进这个源直接就命中，不再重复登录 ✓。
      final created = _session;
      if (created != null) cacheRemoteSession(widget.source.id, created);
      _remoteFailure = null;
    } catch (e) {
      if (e is SftpHostKeyTrustRequired && mounted) {
        final trusted = await confirmSftpHostKeyTrust(
          context,
          host: e.host,
          port: e.port,
          expectedFingerprint: e.expectedFingerprint,
          actualFingerprint: e.actualFingerprint,
          expectedEndpoint: e.expectedEndpoint,
          actualEndpoint: e.actualEndpoint,
        );
        if (trusted && mounted) {
          await LibraryStore.instance.updateSource(
            widget.source.id,
            hostKeyFingerprint: e.actualFingerprint,
            hostKeyEndpoint: e.actualEndpoint,
          );
          if (!mounted) return;
          await _connectSession();
          return;
        }
      }
      // 复用/新建失败都清缓存 ⇒ 下一次进源会重新登录（自愈），不会一直卡在失效会话上。
      evictRemoteSession(widget.source.id);
      _remoteFailure = e;
      if (mounted) {
        _safeSetState(() => _error = '连接远程书源失败：${remoteErrorMessage(e)}');
      }
    }
  }

  Future<int> _offlineIndexCount() async {
    try {
      return await frblib.dbSourceIndexCount(sourceId: widget.source.id);
    } catch (_) {
      return 0;
    }
  }

  Future<void> _promptRemoteRecovery(Object failure) async {
    if (!mounted || _remoteRecoveryDialogOpen || _offlineMode) return;
    _remoteRecoveryDialogOpen = true;
    try {
      final canBrowseOffline = await _offlineIndexCount() > 0;
      if (!mounted) return;
      _safeSetState(() => _hasOfflineIndex = canBrowseOffline);
      final cookieMode115 =
          widget.source.is115 && (widget.source.cookie ?? '').trim().isNotEmpty;
      final choice = await showRchDialog<_RemoteRecoveryChoice>(
        context: context,
        builder: (dialogContext) => AlertDialog(
          title: const Text('云端书源连接失败'),
          content: Text(
            '当前连接失败：${remoteErrorMessage(failure)}\n\n'
            '${cookieMode115 ? '重连会重新打开 115 扫码登录。\n\n' : ''}'
            '${canBrowseOffline ? '你可以重连，或使用本地离线索引继续浏览。' : '当前没有本地离线索引，暂时无法离线浏览。'}',
          ),
          actions: [
            TextButton(
              onPressed: () =>
                  Navigator.of(dialogContext).pop(_RemoteRecoveryChoice.cancel),
              child: const Text('稍后处理'),
            ),
            if (canBrowseOffline)
              TextButton(
                onPressed: () => Navigator.of(
                  dialogContext,
                ).pop(_RemoteRecoveryChoice.offline),
                child: const Text('进入离线状态'),
              ),
            FilledButton(
              onPressed: () =>
                  Navigator.of(dialogContext).pop(_RemoteRecoveryChoice.retry),
              child: const Text('重连'),
            ),
          ],
        ),
      );
      if (!mounted) return;
      switch (choice) {
        case _RemoteRecoveryChoice.retry:
          await _retryRemoteConnection();
          break;
        case _RemoteRecoveryChoice.offline:
          _enterOffline();
          break;
        case _RemoteRecoveryChoice.cancel:
        case null:
          break;
      }
    } finally {
      _remoteRecoveryDialogOpen = false;
    }
  }

  void _clearProviderSessionCaches() {
    clearRemoteSessionCache(widget.source);
  }

  Future<void> _retryRemoteConnection() async {
    if (_remoteRecoveryRetrying || !mounted) return;
    _remoteRecoveryRetrying = true;
    final previousFailure = _remoteFailure;
    _safeSetState(() {
      _loading = true;
      _error = null;
    });
    try {
      final src = widget.source;
      if (src.is115 && (src.cookie ?? '').trim().isNotEmpty) {
        String? scanError;
        final cookie = await scanCloud115Cookie(
          context,
          onError: (message) => scanError = message,
        );
        if (!mounted) return;
        if (cookie == null || cookie.trim().isEmpty) {
          _safeSetState(() => _error = scanError ?? '115 扫码已取消，未更换登录信息。');
          return;
        }
        src.cookie = cookie;
        await LibraryStore.instance.updateSource(src.id, cookie: cookie);
      } else if (src.isQuark &&
          previousFailure != null &&
          isQuarkCookieExpiredError(previousFailure)) {
        String? scanError;
        final cookie = await scanQuarkCookie(
          context,
          onError: (message) => scanError = message,
        );
        if (!mounted) return;
        if (cookie == null || cookie.trim().isEmpty) {
          _safeSetState(() => _error = scanError ?? '夸克扫码已取消，未更换登录信息。');
          return;
        }
        src.cookie = cookie;
        await LibraryStore.instance.updateSource(src.id, cookie: cookie);
      } else if (src.isMobile139 &&
          previousFailure != null &&
          isMobile139AuthExpiredError(previousFailure)) {
        String? scanError;
        final auth = await scanMobile139Login(
          context,
          onError: (message) => scanError = message,
        );
        if (!mounted) return;
        if (auth == null || auth.trim().isEmpty) {
          _safeSetState(() => _error = scanError ?? '移动云盘扫码已取消，未更换登录信息。');
          return;
        }
        src.cookie = auth;
        await LibraryStore.instance.updateSource(src.id, cookie: auth);
      }

      if (src.isBaidu) {
        _session = null;
        evictRemoteSession(src.id);
        clearBaiduSession(src.id);
        if (shouldDeferRemoteRootListing(
          currentLogicalPath: _path,
          effectiveRootPath: src.effectiveRootPath,
        )) {
          RemoteScanCoordinator.instance.deferRootListing(src);
        } else {
          RemoteScanCoordinator.instance.cancelDeferredRootListing(src);
        }
        await _refreshBaiduToken();
        if (_error != null) unawaited(_refreshOfflineAvailability());
        return;
      }

      _session = null;
      _remoteFailure = null;
      _clearProviderSessionCaches();
      if (shouldDeferRemoteRootListing(
        currentLogicalPath: _path,
        effectiveRootPath: src.effectiveRootPath,
      )) {
        RemoteScanCoordinator.instance.deferRootListing(src);
      } else {
        RemoteScanCoordinator.instance.cancelDeferredRootListing(src);
      }
      await _connectSession();
      if (_session == null) {
        unawaited(_refreshOfflineAvailability());
        return;
      }
      await _list(_path);
      if (!mounted) return;
      if (_error == null) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(const SnackBar(content: Text('已重新连接云端书源')));
      } else {
        unawaited(_refreshOfflineAvailability());
      }
    } catch (e) {
      _remoteFailure = e;
      if (mounted) {
        _safeSetState(() => _error = '重连失败：${remoteErrorMessage(e)}');
        unawaited(_refreshOfflineAvailability());
      }
    } finally {
      _remoteRecoveryRetrying = false;
      if (mounted) _safeSetState(() => _loading = false);
    }
  }

  Future<void> _refreshOfflineAvailability() async {
    final available = await _offlineIndexCount() > 0;
    if (mounted) _safeSetState(() => _hasOfflineIndex = available);
  }

  void _enterOffline() {
    _safeSetState(() {
      _offlineMode = true;
      _loading = true;
      _error = null;
      _remoteFailure = null;
      _hasOfflineIndex = true;
      _folderKinds.clear();
      _folderFirstFile.clear();
    });
    _listOffline(_path);
  }

  /// 退出离线索引浏览，切回在线浏览（云端源需要已连接会话）。
  Future<void> _exitOffline() async {
    if (!_offlineMode) return;
    _safeSetState(() {
      _offlineMode = false;
      _error = null;
    });
    _session = null;
    _clearProviderSessionCaches();
    final atRoot = shouldDeferRemoteRootListing(
      currentLogicalPath: _path,
      effectiveRootPath: widget.source.effectiveRootPath,
    );
    if (atRoot) {
      RemoteScanCoordinator.instance.deferRootListing(widget.source);
    } else {
      // A non-root reconnect has no root listing to hand off. Clear any
      // stale root deferral so the successful session event can start its
      // normal automatic scan.
      RemoteScanCoordinator.instance.cancelDeferredRootListing(widget.source);
    }
    await _connectSession();
    if (_session == null) {
      // 连不上：提示并留在离线浏览
      RemoteScanCoordinator.instance.cancelDeferredRootListing(widget.source);
      if (mounted) {
        _safeSetState(() {
          _offlineMode = true;
          _error = '连接远程书源失败，无法切换在线浏览';
        });
      }
      return;
    }
    if (shouldTriggerRemoteScanAfterReconnect(
          currentLogicalPath: _path,
          effectiveRootPath: widget.source.effectiveRootPath,
        ) &&
        LibraryStore.instance.settings.remoteBackgroundScanEnabled) {
      // Cached provider sessions no longer emit a synchronous success event;
      // explicitly start the scan when reconnecting at a non-root path.
      unawaited(
        RemoteScanCoordinator.instance
            .ensureForSession(widget.source, _session!)
            .then<void>((_) {}, onError: (_) {}),
      );
    }
    await _list(_path, promptRecoveryOnFailure: true);
  }

  /// 离线浏览：从 library_index 读取当前目录直接子条目（不建会话、不 list 服务器）。
  Future<void> _listOffline(String path) async {
    _safeSetState(() {
      _loading = true;
      _error = null;
      _folderKinds.clear();
      _folderFirstFile.clear();
    });
    try {
      final entries = await frblib.dbSourceDirEntries(
        sourceId: widget.source.id,
        dirPath: path,
      );
      if (!mounted) return;
      _safeSetState(() {
        _path = path;
        _entries = entries
            .map(
              (e) => DirEntry(
                name: e.name,
                path: e.path,
                isDir: e.entryType == 'dir',
                size: BigInt.from(e.size ?? 0),
                mtime: e.modifiedAt ?? 0,
              ),
            )
            .where((e) => e.isDir || _isComicEntry(e))
            .toList();
      });
      await _detectComicFolders();
    } catch (e) {
      if (mounted) _safeSetState(() => _error = remoteErrorMessage(e));
    } finally {
      if (mounted) _safeSetState(() => _loading = false);
    }
  }

  Future<void> _relist() =>
      ForegroundWorkCoordinator.instance.runForeground(() async {
        if (_offlineMode) {
          await _listOffline(_path);
        } else {
          await _list(_path, promptRecoveryOnFailure: true);
        }
      });

  Future<void> _list(
    String path, {
    bool promptRecoveryOnFailure = false,
  }) async {
    if (widget.source.isLocalFs) {
      _localFolderDetectionGeneration++;
    }
    _comicFolderChecker.clear();
    _safeSetState(() {
      _loading = true;
      _error = null;
      _remoteFailure = null;
      _folderKinds.clear();
      _folderFirstFile.clear();
      _detectingLocalFolders = false;
      _localFolderDetectionDone = 0;
      _localFolderDetectionTotal = 0;
      _localFolderDetectionFailures = 0;
    });
    try {
      final list = switch (widget.source.type) {
        'webdav' => await webdavList(session: _session!, path: path),
        'smb' => await smbList(session: _session!, path: path),
        'sftp' => await sftpList(session: _session!, path: path),
        'ftp' => await ftpList(session: _session!, path: path),
        's3' => await s3List(session: _session!, path: path),
        'baidu' => await baiduList(session: _session!, path: path),
        '115' => await cloud115ListFor(
          widget.source,
          session: _session!,
          path: path,
        ),
        'quark' => await quarkList(session: _session!, path: path),
        '139' => await mobile139List(session: _session!, path: path),
        _ => await listLocalDir(path: path),
      };
      if (!mounted) return;
      final isRoot =
          _normalizeRemoteLogicalPath(path) ==
          _normalizeRemoteLogicalPath(widget.source.effectiveRootPath);
      // 远程：把本次列表响应写入本地快照（复用同一次请求，不新增网盘请求）
      if (!widget.source.isLocalFs) {
        final snap = list
            .map(
              (e) => FolderSnapshotEntry(
                name: e.name,
                path: e.path,
                isDir: e.isDir,
                // 浏览即索引时也要带上 size；否则 indexDirSnapshot 会把
                // library_index.size 写成 null，封面管线报 cover_size_missing。
                size: e.size.toInt(),
              ),
            )
            .toList();
        FolderSnapshotStore.instance.put(widget.source, path, snap);
        // ADR-029 浏览即索引只服务本地/自描述路径源。115/夸克等 opaque 源的
        // e.path 是 provider 素材 ID，不能进入规范 library_index；其索引由
        // RemoteScanCoordinator 的扫描发布维护。
        if (!_usesOpaqueProviderPaths) {
          LibraryIndexService.indexDirSnapshot(widget.source, path, snap);
        }
        final session = _session;
        if (session != null && isRoot) {
          final listing = jsonEncode(
            list
                .map(
                  (e) => {
                    'name': e.name,
                    // path is the provider path. Opaque providers need it
                    // to resolve descendants while the logical path keeps
                    // the same hierarchy used by the scan manifest.
                    'path': e.path,
                    'logicalPath': _logicalPathOf(e),
                    'isDir': e.isDir,
                    'size': e.size.toInt(),
                    'mtime': e.mtime == 0 ? null : e.mtime,
                  },
                )
                .toList(),
          );
          unawaited(
            RemoteScanCoordinator.instance
                .noteRootListed(
                  widget.source,
                  session,
                  initialListingJson: listing,
                )
                .then<void>((_) {}, onError: (_) {}),
          );
        }
      }
      _safeSetState(() {
        _path = path;
        _entries = list.where((e) => e.isDir || _isComicEntry(e)).toList();
      });
      await _refreshRemoteDirectoryView();
      if (widget.source.isLocalFs) {
        // Render the directory as soon as it is listed. Classification can
        // involve many filesystem calls on Android, so keep it off the page's
        // blocking loading state and process a few folders at a time.
        unawaited(_detectComicFolders());
      } else {
        await _detectComicFolders();
      }
    } catch (e) {
      final session = _session;
      final isRoot =
          _normalizeRemoteLogicalPath(path) ==
          _normalizeRemoteLogicalPath(widget.source.effectiveRootPath);
      if (session != null && isRoot && !widget.source.isLocalFs) {
        // The deferred session trigger must not remain stuck if the browser
        // request failed. Retry through the coordinator so the status panel
        // still reflects the attempted automatic scan.
        unawaited(
          RemoteScanCoordinator.instance
              .noteRootListed(widget.source, session)
              .then<void>((_) {}, onError: (_) {}),
        );
      }
      _remoteFailure = e;
      if (mounted) _safeSetState(() => _error = remoteErrorMessage(e));
      if (promptRecoveryOnFailure && widget.source.needsSession) {
        unawaited(_promptRemoteRecovery(e));
      }
    } finally {
      if (mounted) _safeSetState(() => _loading = false);
    }
  }

  void _queueRemoteDirectoryView() {
    if (!mounted || _offlineMode || widget.source.isLocalFs) return;
    if (_remoteViewRefreshTimer != null) return;
    _remoteViewRefreshTimer = Timer(const Duration(milliseconds: 180), () {
      _remoteViewRefreshTimer = null;
      unawaited(_refreshRemoteDirectoryView());
    });
  }

  Future<void> _refreshRemoteDirectoryView() async {
    if (!mounted || _offlineMode || widget.source.isLocalFs) return;
    final requestedPath = _logicalPath;
    try {
      final view = await RemoteCoverRepository.instance.directoryView(
        source: widget.source,
        logicalPath: requestedPath,
        limit: 200,
      );
      if (!mounted || _offlineMode || requestedPath != _logicalPath) return;
      if (_remoteDirectoryView?.revision == view.revision &&
          _remoteDirectoryView?.entries.length == view.entries.length &&
          _remoteDirectoryView?.listingComplete == view.listingComplete) {
        // Cover state can change without a listing revision. Compare the
        // compact state tuple before deciding whether a rebuild is needed.
        final old = _remoteDirectoryView!.entries;
        final changed =
            old.length != view.entries.length ||
            old.asMap().entries.any((entry) {
              final before = entry.value.cover;
              final next = view.entries[entry.key];
              final after = next.cover;
              return entry.value.assetId != next.assetId ||
                  entry.value.assetKind != next.assetKind ||
                  entry.value.logicalPath != next.logicalPath ||
                  entry.value.representativeAssetId != next.representativeAssetId ||
                  before.state != after.state ||
                  before.revision != after.revision ||
                  before.ready != after.ready ||
                  before.errorCode != after.errorCode;
            });
        if (!changed) return;
      }
      _safeSetState(() => _remoteDirectoryView = view);
    } catch (_) {
      // The online provider listing remains authoritative for immediate
      // browsing. A missing local projection simply keeps the compatibility
      // card until the scanner publishes one.
    }
  }

  remote_cover.RemoteDirectoryEntryDto? _remoteEntryFor(DirEntry entry) {
    final view = _remoteDirectoryView;
    if (view == null) return null;
    final logical = _logicalPathOf(entry);
    for (final candidate in view.entries) {
      if (_normalizeRemoteLogicalPath(candidate.logicalPath) == logical) {
        return candidate;
      }
    }
    return null;
  }

  /// 检测当前列表中的子目录封面形态。
  /// 本地：图片目录 book / 容器目录 container / 无漫画 plain（本地 IO，无网络）；
  /// 网盘：只读本地快照 + 阅读记录，缺失时视为 uncached，绝不发起网盘请求。
  Future<void> _detectComicFolders() async {
    if (widget.source.isLocalFs) {
      final generation = ++_localFolderDetectionGeneration;
      await _detectLocalComicFolders(
        entries: List<DirEntry>.of(_entries),
        generation: generation,
      );
      return;
    }
    // 网盘：已发布的扫描清单优先；查询仅访问本地 SQLite，不建立新会话。
    for (final e in _entries) {
      if (!e.isDir) continue;
      if (await remoteImageFolderManifestComplete(
        sourceId: widget.source.id,
        path: _logicalPathOf(e),
      )) {
        _setFolderKind(e.path, _FolderCoverKind.book);
      } else if (mounted) {
        _safeSetState(() => _detectRemoteFolderKind(e));
      }
    }
  }

  Future<void> _detectLocalComicFolders({
    required List<DirEntry> entries,
    required int generation,
  }) async {
    final folders = entries.where((entry) => entry.isDir).toList();
    if (!mounted || generation != _localFolderDetectionGeneration) return;
    _safeSetState(() {
      _detectingLocalFolders = folders.isNotEmpty;
      _localFolderDetectionDone = 0;
      _localFolderDetectionTotal = folders.length;
      _localFolderDetectionFailures = 0;
    });
    if (folders.isEmpty) return;

    const batchSize = 4;
    try {
      for (var start = 0; start < folders.length; start += batchSize) {
        if (!mounted || generation != _localFolderDetectionGeneration) return;
        final end = (start + batchSize).clamp(0, folders.length);
        final batch = folders.sublist(start, end);
        final results = await Future.wait(
          batch.map((entry) async {
            try {
              if (await _comicFolderChecker(entry.path)) {
                return (
                  path: entry.path,
                  kind: _FolderCoverKind.book,
                  firstFile: null as String?,
                  failed: false,
                );
              }
              final first = _firstComicFileOf(
                await listLocalDir(path: entry.path),
              );
              return (
                path: entry.path,
                kind: first == null
                    ? _FolderCoverKind.plain
                    : _FolderCoverKind.container,
                firstFile: first,
                failed: false,
              );
            } catch (_) {
              return (
                path: entry.path,
                kind: _FolderCoverKind.plain,
                firstFile: null as String?,
                failed: true,
              );
            }
          }),
        );
        if (!mounted || generation != _localFolderDetectionGeneration) return;
        _safeSetState(() {
          for (final result in results) {
            _folderKinds[result.path] = result.kind;
            if (result.firstFile == null) {
              _folderFirstFile.remove(result.path);
            } else {
              _folderFirstFile[result.path] = result.firstFile!;
            }
            if (result.failed) _localFolderDetectionFailures++;
          }
          _localFolderDetectionDone += batch.length;
        });
        // Give Flutter a frame between batches so a large mobile directory
        // stays responsive while its folders are classified.
        await Future<void>.delayed(Duration.zero);
      }
    } finally {
      if (mounted && generation == _localFolderDetectionGeneration) {
        _safeSetState(() => _detectingLocalFolders = false);
      }
    }
  }

  /// 网盘子目录封面判定（纯本地，无任何网盘请求）。
  void _detectRemoteFolderKind(DirEntry e) {
    final snap = FolderSnapshotStore.instance.entriesFor(widget.source, e.path);
    final first = snap != null
        ? _firstComicFileOfSnapshot(snap)
        : _firstRecordedComicUnder(e.path);
    if (first == null) {
      _folderKinds[e.path] = snap != null
          ? _FolderCoverKind.plain
          : _FolderCoverKind.uncached;
      _folderFirstFile.remove(e.path);
    } else {
      _folderKinds[e.path] = _FolderCoverKind.container;
      _folderFirstFile[e.path] = first;
    }
  }

  void _setFolderKind(String path, _FolderCoverKind kind) {
    if (!mounted) return;
    _safeSetState(() => _folderKinds[path] = kind);
  }

  /// 返回列表中按自然序第一个漫画文件路径；无则 null。
  String? _firstComicFileOf(List<DirEntry> list) {
    final comics = list.where(_isComicEntry).toList();
    if (comics.isEmpty) return null;
    comics.sort((a, b) => _naturalCompare(a.name, b.name));
    return comics.first.path;
  }

  /// 从目录快照条目中按自然序找第一个漫画文件路径；无则 null。
  String? _firstComicFileOfSnapshot(List<FolderSnapshotEntry> list) {
    final comics = list
        .where(
          (e) =>
              !e.isDir &&
              _comicExts.any((ext) => e.name.toLowerCase().endsWith(ext)),
        )
        .toList();
    if (comics.isEmpty) return null;
    comics.sort((a, b) => _naturalCompare(a.name, b.name));
    return comics.first.path;
  }

  /// 从本地阅读记录找该目录下按自然序最小的漫画路径（用户已打开/下载过）。
  String? _firstRecordedComicUnder(String dirPath) {
    final prefix = dirPath.endsWith('/') ? dirPath : '$dirPath/';
    final candidates = LibraryStore.instance.records.values
        .where(
          (r) =>
              r.sourceType == widget.source.type &&
              r.sourceId == widget.source.id &&
              r.path.startsWith(prefix),
        )
        .map((r) => r.path)
        .toList();
    if (candidates.isEmpty) return null;
    candidates.sort(_naturalCompare);
    return candidates.first;
  }

  void _openDir(String path, String name) {
    if (widget.source.isLocalFs &&
        _detectingLocalFolders &&
        !_folderKinds.containsKey(path)) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(const SnackBar(content: Text('正在识别文件夹，请稍等片刻')));
      return;
    }
    _safeSetState(() {
      _stack.add(_path);
      _logicalStack.add(_logicalPath);
      _path = path;
      _logicalPath = _usesOpaqueProviderPaths
          ? _normalizeRemoteLogicalPath('$_logicalPath/$name')
          : _normalizeRemoteLogicalPath(path);
    });
    _relist();
  }

  void _goUp() {
    if (_stack.isEmpty) return;
    _safeSetState(() {
      _path = _stack.removeLast();
      _logicalPath = _logicalStack.removeLast();
    });
    _relist();
  }

  /// 刷新：重新列出目录；本地来源且开启"自动转 CBZ"时，后台转换后再次列出。
  Future<void> _refresh() async {
    if (_loading) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(const SnackBar(content: Text('当前目录正在刷新')));
      return;
    }
    await _relist();
    if (!mounted) return;
    final error = _error;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(content: Text(error == null ? '当前书源目录已刷新' : '刷新失败：$error')),
    );
    // 2026-09-21（真机："墙上大片获取失败，可图其实抓得到" + "反复刷新也没用"）：
    // 刷新时顺带把该源**当前档**的终态失败封面重新排队 —— 失败是粘性的（只有 6h 补偿/重置
    // 才会重来），而失败原因往往早已修好（DB 里成片的 `cover_native_lib_missing` 就是缺
    // pdfium.dll 那几分钟留下的）。
    //
    // ⚠️ 必须在 `_relist()`（建立/复用会话）**之后**：Rust 侧 `wake_cover_worker_for_source`
    // 要求存在可用的会话绑定，**没有活会话时它直接返回**（绝不伪造 session）⇒ 任务只会停在
    // pending、没人去抓，表现就是"反复刷新也没用"（这就是真机上遇到的那个 bug）。
    unawaited(_retryFailedCovers());
    if (!mounted || _offlineMode || !widget.source.isLocalFs) return;
    await _autoConvertToCbz();
    if (mounted) await _relist();
  }

  /// 主动重试失败封面（见 `RemoteCoverRepository.retryFailed`）。
  Future<void> _retryFailedCovers() async {
    if (!widget.source.needsSession) return;
    try {
      final requeued = await RemoteCoverRepository.instance.retryFailed(
        sourceId: widget.source.id,
      );
      if (!mounted || requeued == 0) return;
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text('已重新排队 $requeued 张失败封面')));
    } catch (_) {
      // 重试失败不影响刷新主流程。
    }
  }

  /// 生成离线索引（本地化）：从本地浏览快照构建，零网络请求（ADR-029）。
  /// 本地源直接全量扫描（本地 IO）；云端源只用 FolderSnapshotStore 已有缓存。
  Future<void> _refreshIndex() async {
    final src = widget.source;
    if (src.isLocalFs) {
      await _rebuildIndexFull();
      return;
    }
    if (LibraryIndexService.usesOpaqueProviderPaths(src)) {
      // opaque 源由 RemoteScanCoordinator 维护规范索引；这里只切到已发布索引的
      // 离线浏览，不再从 provider ID 浏览快照补写 library_index。
      _enterOffline();
      await LibraryCatalogStore.instance.loadTree();
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text('该云端书源由自动扫描维护规范索引，已切换为离线索引浏览'),
        ),
      );
      return;
    }
    final n = await LibraryIndexService.buildIndexFromSnapshots(src);
    if (!mounted) return;
    _enterOffline();
    await LibraryCatalogStore.instance.loadTree();
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          n == 0 ? '本地暂无浏览记录：在线浏览过的目录会自动积累离线索引' : '已从本地浏览记录生成 $n 条离线索引（未联网）',
        ),
      ),
    );
  }

  /// 全量重建索引（联网）：枚举整棵树写入 library_index + 快照。
  /// 高级选项：会遍历整个云端书源，可能耗时较长。
  Future<void> _rebuildIndexFull() async {
    final src = widget.source;
    if (LibraryIndexService.usesOpaqueProviderPaths(src)) {
      // 旧版整源爬取会把 opaque provider ID 写进 library_index，生成与规范
      // 扫描并存的影子行；此类源现由 RemoteScanCoordinator 维护规范索引。
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(
            content: Text('该云端书源由自动扫描维护规范索引，无需手动重建；可在扫描状态中重试远程扫描'),
          ),
        );
      }
      return;
    }
    try {
      await _connectSession();
      final session = _session;
      if (src.needsSession && session == null) {
        if (mounted) _safeSetState(() => _error = '连接远程书源失败，无法重建索引');
        return;
      }
      await LibraryIndexService.instance.refreshSourceIndex(
        source: src,
        force: true,
        listRemote: session == null
            ? null
            : (p) => listRemoteDirFor(src, session: session, path: p),
      );
      if (!mounted) return;
      _enterOffline();
      await LibraryCatalogStore.instance.loadTree();
      if (!mounted) return;
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(const SnackBar(content: Text('已全量重建离线索引（联网）')));
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('重建索引失败：\${remoteErrorMessage(e)}')),
        );
      }
    }
  }

  /// 百度网盘：强制重新连接并刷新 refresh_token（每次 connect 都会调用
  /// refresh_token 接口轮换 token 并回写 DB），成功后重新列出当前目录。
  Future<void> _refreshBaiduToken() async {
    if (_refreshingToken) return;
    _refreshingToken = true;
    final old = _session;
    try {
      if (old != null) await baiduDisconnect(id: old);
      final s = await baiduRefreshTokenFor(widget.source);
      if (!mounted) return;
      _safeSetState(() {
        _session = s;
        _error = null;
      });
      await _list(_path);
      if (!mounted) return;
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(const SnackBar(content: Text('refresh_token 已重新刷新并保存')));
    } catch (e) {
      if (mounted) {
        _safeSetState(
          () => _error = '刷新 refresh_token 失败：\${remoteErrorMessage(e)}',
        );
      }
      await _reauthorizeBaidu(e);
    } finally {
      _refreshingToken = false;
      if (mounted) _safeSetState(() {});
    }
  }

  /// 百度网盘 refresh_token 已失效时的重新授权流程：
  /// 打开官方授权页（redirect_uri=oob）→ 用户粘贴授权码 → 换新 token →
  /// 回写 DB 并重连，成功后重新列出当前目录。
  Future<void> _reauthorizeBaidu(Object error) async {
    final appKey = widget.source.clientId ?? '';
    final secret = widget.source.clientSecret ?? '';
    if (appKey.isEmpty || secret.isEmpty) {
      if (mounted) {
        _safeSetState(
          () => _error =
              '刷新 refresh_token 失败：${remoteErrorMessage(error)}\n'
              '（未配置 AppKey/SecretKey，请编辑书源填写）',
        );
      }
      return;
    }
    try {
      final url = await baiduAuthUrl(appKey: appKey);
      await launchUrl(Uri.parse(url), mode: LaunchMode.externalApplication);
    } catch (_) {}
    if (!mounted) return;
    final codeCtrl = TextEditingController();
    final ok = await showRchDialog<bool>(
      context: context,
      builder: (c) => AlertDialog(
        title: const Text('百度网盘授权已失效'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              '刷新失败：${remoteErrorMessage(error)}\n'
              '浏览器已打开百度授权页，登录并同意后把页面显示的授权码粘贴到这里。',
              style: const TextStyle(fontSize: 12),
            ),
            const SizedBox(height: 10),
            OutlinedButton.icon(
              onPressed: () async {
                try {
                  final url = await baiduAuthUrl(appKey: appKey);
                  await launchUrl(
                    Uri.parse(url),
                    mode: LaunchMode.externalApplication,
                  );
                } catch (_) {}
              },
              icon: const Icon(Icons.open_in_browser, size: 18),
              label: const Text('重新打开授权页面'),
            ),
            const SizedBox(height: 10),
            TextField(
              controller: codeCtrl,
              decoration: const InputDecoration(
                labelText: '授权码',
                border: OutlineInputBorder(),
                isDense: true,
              ),
            ),
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(c).pop(false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(c).pop(true),
            child: const Text('提交授权码'),
          ),
        ],
      ),
    );
    if (ok != true || codeCtrl.text.trim().isEmpty) return;
    try {
      final pair = await baiduExchangeCode(
        appKey: appKey,
        clientSecret: secret,
        code: codeCtrl.text.trim(),
      );
      widget.source.refreshToken = pair.refreshToken;
      await LibraryStore.instance.updateSource(
        widget.source.id,
        refreshToken: pair.refreshToken,
      );
      final s = await baiduRefreshTokenFor(widget.source);
      if (!mounted) return;
      _safeSetState(() {
        _session = s;
        _error = null;
      });
      await _list(_path);
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('授权成功，refresh_token 已更新并重连')),
      );
    } catch (e) {
      if (mounted) {
        _safeSetState(() => _error = '重新授权失败：\${remoteErrorMessage(e)}');
      }
    }
  }

  /// 后台自动转 CBZ：漫画文件夹 → `name.cbz`；zip → `stem.cbz`。
  /// 转换产物与原路径 key 一致（见 normalizeComicPath），进度/标签自动延续。
  Future<void> _autoConvertToCbz() async {
    if (_converting) return;
    if (!LibraryStore.instance.settings.autoConvertCbz) return;
    _converting = true;
    _convertCancelled = false;
    try {
      final tasks = <String>[]; // 目标 cbz 路径
      final targets = <String, String>{}; // 目标 → 源
      for (final e in _entries) {
        final dirTarget = '${e.path}.cbz';
        if (e.isDir) {
          if (!await _comicFolderChecker(e.path)) continue;
          if (!File(dirTarget).existsSync()) {
            tasks.add(dirTarget);
            targets[dirTarget] = e.path;
          }
        } else if (e.name.toLowerCase().endsWith('.zip')) {
          if (e.path.length < 4) continue; // 防御：路径过短/为空时跳过
          final target = '${e.path.substring(0, e.path.length - 4)}.cbz';
          if (!File(target).existsSync()) {
            tasks.add(target);
            targets[target] = e.path;
          }
        }
      }
      if (tasks.isEmpty) return;
      _convertTotal = tasks.length;
      _convertDone = 0;
      if (mounted) _safeSetState(() => _showConvertProgress = true);
      for (final target in tasks) {
        if (_convertCancelled) break;
        _convertCurrent = target.split(Platform.pathSeparator).last;
        if (mounted) _safeSetState(() {});
        try {
          final src = targets[target]!;
          if (Directory(src).existsSync()) {
            await exportFolderToCbz(srcDir: src, outPath: target);
          } else {
            await exportZipAsCbz(srcPath: src, outPath: target);
          }
        } catch (_) {
          // 单个失败不中断其余转换
        }
        _convertDone++;
        if (mounted) _safeSetState(() {});
      }
      if (mounted) {
        _safeSetState(() => _showConvertProgress = false);
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text(
              _convertCancelled
                  ? '已取消转换（完成 $_convertDone/$_convertTotal 项）'
                  : 'CBZ 转换完成：$_convertDone/$_convertTotal 项',
            ),
          ),
        );
      }
    } finally {
      _converting = false;
    }
  }

  /// 底部转换进度条（非模态，转换期间不阻塞浏览）。
  Widget _convertProgressBar() => Material(
    color: Theme.of(context).colorScheme.inverseSurface,
    elevation: 6,
    child: Padding(
      padding: const EdgeInsets.fromLTRB(16, 10, 8, 10),
      child: Row(
        children: [
          Expanded(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  '正在转 CBZ：$_convertDone/$_convertTotal（$_convertCurrent）',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 13,
                    color: Theme.of(context).colorScheme.onInverseSurface,
                  ),
                ),
                const SizedBox(height: 6),
                LinearProgressIndicator(
                  value: _convertTotal == 0
                      ? null
                      : _convertDone / _convertTotal,
                ),
              ],
            ),
          ),
          IconButton(
            icon: Icon(
              Icons.close,
              size: 18,
              color: Theme.of(context).colorScheme.onInverseSurface,
            ),
            tooltip: '取消转换',
            onPressed: () => _safeSetState(() {
              _convertCancelled = true;
              _showConvertProgress = false;
            }),
          ),
        ],
      ),
    ),
  );

  /// 已被同名 .cbz 取代的源条目（文件夹 / zip）不再显示，避免书架重复。
  bool _isConvertedOriginal(DirEntry e) {
    if (e.isDir) {
      if (_folderKinds[e.path] != _FolderCoverKind.book) return false;
      return File('${e.path}.cbz').existsSync();
    }
    if (e.name.toLowerCase().endsWith('.zip')) {
      if (e.path.length < 4) return false; // 防御：路径过短/为空时不做判重
      return File('${e.path.substring(0, e.path.length - 4)}.cbz').existsSync();
    }
    return false;
  }

  /// 漫画文件夹（book / container）也作为漫画条目参与过滤。
  bool _isComicDir(String path) {
    final k = _folderKinds[path];
    return k == _FolderCoverKind.book || k == _FolderCoverKind.container;
  }

  /// 排序：目录保持在前；按字母用自然序（数字感知），按加入时间用 mtime 降序（最新在前，
  /// mtime=0 视为最旧排最后，同值按名称兜底）。
  int _compareEntries(DirEntry a, DirEntry b) {
    if (a.isDir != b.isDir) return a.isDir ? -1 : 1;
    if (_sort == 'added') {
      final ma = a.mtime > 0 ? a.mtime : -1;
      final mb = b.mtime > 0 ? b.mtime : -1;
      if (ma != mb) return mb.compareTo(ma);
    }
    return _naturalCompare(a.name, b.name);
  }

  List<DirEntry> get _filtered {
    Iterable<DirEntry> list = _entries;
    // 隐藏已被自动转换为同名 .cbz 的源条目
    list = list.where((e) => !_isConvertedOriginal(e));
    // 搜索
    if (widget.search.isNotEmpty) {
      final q = widget.search.toLowerCase();
      list = list.where((e) => e.name.toLowerCase().contains(q));
    }
    // 标签过滤(交集) — 仅对漫画条目生效（普通文件夹不受影响）
    if (widget.selectedTags.isNotEmpty) {
      final store = LibraryStore.instance;
      list = list.where((e) {
        // 普通文件夹（非漫画）不过滤
        if (e.isDir && !_isComicDir(e.path)) return true;
        final newKey = bookKeyOf(widget.source.type, widget.source.id, e.path);
        final legacyKey = '${widget.source.id}|${e.path}';
        final meta = store.metas[newKey] ?? store.metas[legacyKey];
        final assigned = <String>{
          ...?meta?.tags,
          ...?meta?.metaTags,
          ...store.tags.tagsForBook(newKey),
        };
        return widget.selectedTags.every(assigned.contains);
      });
    }
    return list.toList()..sort(_compareEntries);
  }

  /// 名称自然排序（数字感知）：file2 < file10。
  static int _naturalCompare(String a, String b) {
    final ra = _naturalSegments(a.toLowerCase());
    final rb = _naturalSegments(b.toLowerCase());
    final n = ra.length < rb.length ? ra.length : rb.length;
    for (var i = 0; i < n; i++) {
      final sa = ra[i], sb = rb[i];
      final na = int.tryParse(sa), nb = int.tryParse(sb);
      if (na != null && nb != null) {
        if (na != nb) return na.compareTo(nb);
      } else {
        final c = sa.compareTo(sb);
        if (c != 0) return c;
      }
    }
    return a.toLowerCase().compareTo(b.toLowerCase());
  }

  static List<String> _naturalSegments(String s) =>
      RegExp(r'\d+|\D+').allMatches(s).map((m) => m.group(0)!).toList();

  /// 已选中的漫画路径(用于批量标签)。
  final Set<String> _selectedPaths = {};
  bool _selectMode = false; // true=复选框出现,点击勾选而非进详情

  /// Lists a directory for batch tag expansion using the active source.
  Future<List<DirEntry>> _listForBatchTag(String path) async {
    return switch (widget.source.type) {
      'webdav' => await webdavList(session: _session!, path: path),
      'smb' => await smbList(session: _session!, path: path),
      'sftp' => await sftpList(session: _session!, path: path),
      'ftp' => await ftpList(session: _session!, path: path),
      's3' => await s3List(session: _session!, path: path),
      'baidu' => await baiduList(session: _session!, path: path),
      '115' => await cloud115ListFor(
        widget.source,
        session: _session!,
        path: path,
      ),
      'quark' => await quarkList(session: _session!, path: path),
      '139' => await mobile139List(session: _session!, path: path),
      _ => await listLocalDir(path: path),
    };
  }

  /// 批量标签操作:解析所有选中路径(含递归展开的文件夹),弹出标签对话框。
  Future<void> _batchTagFromSelection() async {
    if (_selectedPaths.isEmpty) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(const SnackBar(content: Text('请先勾选漫画或文件夹')));
      }
      return;
    }
    // 收集所有要打标签的漫画路径(文件夹递归展开)
    final store = LibraryStore.instance;
    final expanded = await ForegroundWorkCoordinator.instance.runForeground(
      () => collectBatchTagTargets(
        selectedPaths: _selectedPaths,
        currentEntries: _entries,
        effectiveRootPath: widget.source.effectiveRootPath,
        isLocalFs: widget.source.isLocalFs,
        listDirectory: _listForBatchTag,
        isComicFolder: _comicFolderChecker.call,
        isComicEntry: _isComicEntry,
      ),
    );
    if (expanded.isEmpty) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(const SnackBar(content: Text('所选路径下没有漫画文件')));
      }
      return;
    }
    final metaSet = store.metaTagNames();
    final all = store
        .allTags()
        .where((tag) => !TagRepository.isFavoriteTagName(tag))
        .toList();
    if (!mounted) return;
    final ctrl = TextEditingController();
    _BatchTagChoice? choice;
    try {
      choice = await showRchDialog<_BatchTagChoice>(
        context: context,
        builder: (c) => StatefulBuilder(
          builder: (c, setDialogState) {
            final typedTag = ctrl.text.trim();
            final exactTag = _findExactBatchTag(typedTag, all);
            return AlertDialog(
              title: const Text('批量打标签'),
              content: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Autocomplete<_BatchTagChoice>(
                    textEditingController: ctrl,
                    displayStringForOption: (option) => option.tag,
                    optionsBuilder: (value) {
                      final query = value.text.trim();
                      if (query.isEmpty) {
                        return const <_BatchTagChoice>[];
                      }
                      final matches = rankBatchTagSuggestions(
                        query,
                        all,
                      ).map(_BatchTagChoice.existing).toList();
                      if (_findExactBatchTag(query, all) == null) {
                        matches.add(_BatchTagChoice.createNew(query));
                      }
                      return matches;
                    },
                    fieldViewBuilder: (c, fieldCtrl, focusNode, onSubmitted) =>
                        TextField(
                          controller: fieldCtrl,
                          focusNode: focusNode,
                          autofocus: true,
                          decoration: const InputDecoration(
                            hintText: '输入标签名',
                            border: OutlineInputBorder(),
                          ),
                          onChanged: (_) => setDialogState(() {}),
                          onSubmitted: (value) {
                            final existing = _findExactBatchTag(value, all);
                            if (existing != null) {
                              Navigator.of(
                                c,
                              ).pop(_BatchTagChoice.existing(existing));
                            } else {
                              onSubmitted();
                            }
                          },
                        ),
                    optionsViewBuilder: (c, selectOption, options) => Align(
                      alignment: Alignment.topLeft,
                      child: Material(
                        child: ConstrainedBox(
                          constraints: const BoxConstraints(maxHeight: 200),
                          child: ListView(
                            padding: EdgeInsets.zero,
                            shrinkWrap: true,
                            children: options.map((option) {
                              final isCreateNew =
                                  option.kind == _BatchTagChoiceKind.createNew;
                              final isMetaTag = metaSet.contains(option.tag);
                              final colorScheme = Theme.of(context).colorScheme;
                              final color = isCreateNew
                                  ? colorScheme.primary
                                  : isMetaTag
                                  ? colorScheme.error
                                  : Colors.amber;
                              return ListTile(
                                dense: true,
                                leading: Icon(
                                  isCreateNew ? Icons.add : Icons.label,
                                  size: 16,
                                  color: color,
                                ),
                                title: Text(
                                  isCreateNew
                                      ? '创建新标签“${option.tag}”'
                                      : option.tag,
                                  style: TextStyle(
                                    fontSize: 14,
                                    color: isCreateNew || isMetaTag
                                        ? color
                                        : null,
                                  ),
                                ),
                                onTap: () => selectOption(option),
                              );
                            }).toList(),
                          ),
                        ),
                      ),
                    ),
                    onSelected: (value) => Navigator.of(c).pop(value),
                  ),
                ],
              ),
              actions: [
                TextButton(
                  onPressed: () => Navigator.of(c).pop(),
                  child: const Text('取消'),
                ),
                FilledButton(
                  onPressed: exactTag == null
                      ? null
                      : () => Navigator.of(
                          c,
                        ).pop(_BatchTagChoice.existing(exactTag)),
                  child: const Text('确认使用'),
                ),
              ],
            );
          },
        ),
      );
    } finally {
      ctrl.dispose();
    }

    final selectedChoice = choice;
    if (selectedChoice == null || !mounted) return;
    var created = false;
    if (selectedChoice.kind == _BatchTagChoiceKind.createNew) {
      final confirmed = await showRchDialog<bool>(
        context: context,
        builder: (c) => AlertDialog(
          title: const Text('创建新标签'),
          content: Text(
            '没有找到名称完全相同的已有标签。是否创建并应用“${selectedChoice.tag}”到 ${expanded.length} 项？',
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.of(c).pop(false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: () => Navigator.of(c).pop(true),
              child: const Text('创建并应用'),
            ),
          ],
        ),
      );
      if (confirmed != true || !mounted) return;
      created = true;
    }

    final tag = selectedChoice.tag;
    final progress = ValueNotifier<BatchTagProgress?>(null);
    final progressDialog = showRchDialog<void>(
      context: context,
      barrierDismissible: false,
      builder: (dialogContext) => ValueListenableBuilder<BatchTagProgress?>(
        valueListenable: progress,
        builder: (context, current, _) {
          final phaseLabel = switch (current?.phase) {
            BatchTagPhase.indexing => '正在建立离线索引',
            BatchTagPhase.persisting => '正在写入标签和元数据',
            BatchTagPhase.complete => '批量标签处理完成',
            null => '正在准备批量操作',
          };
          final progressText = current == null
              ? ''
              : '${current.processed}/${current.total}';
          return PopScope(
            canPop: current?.phase == BatchTagPhase.complete,
            child: AlertDialog(
              title: const Text('批量打标签'),
              content: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  const SizedBox(
                    width: 22,
                    height: 22,
                    child: CircularProgressIndicator(strokeWidth: 2.5),
                  ),
                  const SizedBox(width: 14),
                  Flexible(
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(phaseLabel),
                        if (progressText.isNotEmpty) ...[
                          const SizedBox(height: 4),
                          Text(progressText),
                        ],
                        if (current != null) ...[
                          const SizedBox(height: 4),
                          Text(
                            '成功 ${current.succeeded} · 跳过 ${current.skipped} · 失败 ${current.failed}',
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                        ],
                      ],
                    ),
                  ),
                ],
              ),
            ),
          );
        },
      ),
    );

    BatchTagResult? result;
    try {
      result = await store.batchTag(
        widget.source,
        expanded,
        tag,
        onProgress: (value) => progress.value = value,
      );
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text('批量标签失败：${error.runtimeType}')));
      }
    } finally {
      if (mounted) Navigator.of(context, rootNavigator: true).pop();
      await progressDialog;
      progress.dispose();
    }

    if (result == null || !mounted) return;
    if (result.failed == 0) {
      _selectedPaths.clear();
      _selectMode = false;
    }
    _safeSetState(() {});
    final action = created ? '创建并应用新标签“$tag”' : '应用标签“$tag”';
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          result.failed == 0
              ? '$action：已处理 ${result.processed}/${result.total}，成功 ${result.succeeded}，跳过 ${result.skipped}'
              : '$action未完全完成：成功 ${result.succeeded}，跳过 ${result.skipped}，失败 ${result.failed}；可保留选择后重试',
        ),
      ),
    );
  }

  /// 批量加入/取消收藏：复用批量标签的目录展开、分块与进度，只写 tags/book_tags。
  Future<void> _batchFavoriteFromSelection({required bool favorite}) async {
    if (_selectedPaths.isEmpty) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(const SnackBar(content: Text('请先勾选漫画或文件夹')));
      }
      return;
    }
    final store = LibraryStore.instance;
    final expanded = await ForegroundWorkCoordinator.instance.runForeground(
      () => collectBatchTagTargets(
        selectedPaths: _selectedPaths,
        currentEntries: _entries,
        effectiveRootPath: widget.source.effectiveRootPath,
        isLocalFs: widget.source.isLocalFs,
        listDirectory: _listForBatchTag,
        isComicFolder: _comicFolderChecker.call,
        isComicEntry: _isComicEntry,
      ),
    );
    if (expanded.isEmpty) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(const SnackBar(content: Text('所选路径下没有漫画文件')));
      }
      return;
    }
    if (!mounted) return;
    final progress = ValueNotifier<BatchTagProgress?>(null);
    final progressTitle = favorite ? '批量加入收藏' : '批量取消收藏';
    final progressDialog = showRchDialog<void>(
      context: context,
      barrierDismissible: false,
      builder: (dialogContext) => ValueListenableBuilder<BatchTagProgress?>(
        valueListenable: progress,
        builder: (context, current, _) {
          final phaseLabel = switch (current?.phase) {
            BatchTagPhase.indexing => '正在建立离线索引',
            BatchTagPhase.persisting => favorite ? '正在写入收藏' : '正在移除收藏',
            BatchTagPhase.complete => '$progressTitle处理完成',
            null => '正在准备批量操作',
          };
          final progressText = current == null
              ? ''
              : '${current.processed}/${current.total}';
          return PopScope(
            canPop: current?.phase == BatchTagPhase.complete,
            child: AlertDialog(
              title: Text(progressTitle),
              content: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  const SizedBox(
                    width: 22,
                    height: 22,
                    child: CircularProgressIndicator(strokeWidth: 2.5),
                  ),
                  const SizedBox(width: 14),
                  Flexible(
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(phaseLabel),
                        if (progressText.isNotEmpty) ...[
                          const SizedBox(height: 4),
                          Text(progressText),
                        ],
                        if (current != null) ...[
                          const SizedBox(height: 4),
                          Text(
                            '成功 ${current.succeeded} · 跳过 ${current.skipped} · 失败 ${current.failed}',
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                        ],
                      ],
                    ),
                  ),
                ],
              ),
            ),
          );
        },
      ),
    );

    BatchTagResult? result;
    try {
      result = await store.batchFavorite(
        widget.source,
        expanded,
        favorite: favorite,
        onProgress: (value) => progress.value = value,
      );
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text(
              '${favorite ? '加入收藏' : '取消收藏'}失败：${error.runtimeType}',
            ),
          ),
        );
      }
    } finally {
      if (mounted) Navigator.of(context, rootNavigator: true).pop();
      await progressDialog;
      progress.dispose();
    }

    if (result == null || !mounted) return;
    if (result.failed == 0) {
      _selectedPaths.clear();
      _selectMode = false;
    }
    _safeSetState(() {});
    final action = favorite ? '加入收藏' : '取消收藏';
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          result.failed == 0
              ? '$action：已处理 ${result.processed}/${result.total}，成功 ${result.succeeded}，跳过 ${result.skipped}'
              : '$action未完全完成：成功 ${result.succeeded}，跳过 ${result.skipped}，失败 ${result.failed}；可保留选择后重试',
        ),
      ),
    );
  }

  void _onCompactToolbarAction(String action) {
    switch (action) {
      case 'sort_alpha':
        _safeSetState(() => _sort = 'alpha');
        return;
      case 'sort_added':
        _safeSetState(() => _sort = 'added');
        return;
      case 'rebuild_full':
        _rebuildIndexFull();
        return;
      case 'refresh_index':
        _refreshIndex();
        return;
      case 'refresh_baidu_token':
        if (!_refreshingToken) _refreshBaiduToken();
        return;
      case 'toggle_view':
        _safeSetState(() => _posterMode = !_posterMode);
        return;
      case 'refresh':
        _refresh();
        return;
      case 'exit_offline':
        _exitOffline();
        return;
      case 'selection_clear':
        _safeSetState(_selectedPaths.clear);
        return;
      case 'selection_all':
        _safeSetState(() {
          for (final entry in _filtered) {
            _selectedPaths.add(entry.path);
          }
        });
        return;
      case 'selection_tag':
        _batchTagFromSelection();
        return;
      case 'selection_favorite_add':
        _batchFavoriteFromSelection(favorite: true);
        return;
      case 'selection_favorite_remove':
        _batchFavoriteFromSelection(favorite: false);
        return;
      case 'selection_exit':
        _safeSetState(() {
          _selectedPaths.clear();
          _selectMode = false;
        });
        return;
    }
  }

  List<PopupMenuEntry<String>> _compactToolbarMenuItems(
    _MarkToolbarMenuItem mark,
  ) {
    if (_selectMode) {
      return [
        PopupMenuItem(value: 'selection_all', child: mark(const Text('全选'))),
        PopupMenuItem(
          value: 'selection_clear',
          enabled: _selectedPaths.isNotEmpty,
          child: const Text('取消全选'),
        ),
        PopupMenuItem(
          value: 'selection_tag',
          enabled: _selectedPaths.isNotEmpty,
          child: const Text('批量打标签'),
        ),
        PopupMenuItem(
          value: 'selection_favorite_add',
          enabled: _selectedPaths.isNotEmpty,
          child: const Text('加入收藏'),
        ),
        PopupMenuItem(
          value: 'selection_favorite_remove',
          enabled: _selectedPaths.isNotEmpty,
          child: const Text('取消收藏'),
        ),
        const PopupMenuDivider(),
        const PopupMenuItem(value: 'selection_exit', child: Text('退出选择')),
      ];
    }

    return [
      if (_offlineMode)
        const PopupMenuItem(value: 'exit_offline', child: Text('退出离线浏览')),
      PopupMenuItem(value: 'refresh', child: mark(const Text('刷新'))),
      PopupMenuItem(
        value: 'toggle_view',
        child: Text(_posterMode ? '切换为简略列表' : '切换为海报墙'),
      ),
      CheckedPopupMenuItem(
        value: 'sort_alpha',
        checked: _sort == 'alpha',
        child: const Text('按字母排序'),
      ),
      CheckedPopupMenuItem(
        value: 'sort_added',
        checked: _sort == 'added',
        child: const Text('按加入时间排序'),
      ),
      if (!widget.source.isLocalFs && !_usesOpaqueProviderPaths) ...[
        const PopupMenuDivider(),
        const PopupMenuItem(value: 'refresh_index', child: Text('生成离线索引')),
        const PopupMenuItem(value: 'rebuild_full', child: Text('全量重建索引（联网）')),
      ],
      if (widget.source.isBaidu)
        PopupMenuItem(
          value: 'refresh_baidu_token',
          enabled: !_refreshingToken,
          child: Text(_refreshingToken ? '正在刷新令牌…' : '重新连接百度网盘'),
        ),
    ];
  }

  Widget _buildCompactToolbarActions(BuildContext context) => Row(
    mainAxisSize: MainAxisSize.min,
    children: [
      if (!_selectMode)
        IconButton(
          icon: const Icon(Icons.checklist),
          tooltip: '进入选择模式',
          onPressed: () => _safeSetState(() => _selectMode = true),
        ),
      _sourceToolbarMenu(
        context,
        icon: const Icon(Icons.more_vert),
        role: _selectMode ? 'selection' : 'compact',
        tooltip: _selectMode ? '选择操作' : '其他操作',
        onSelected: _onCompactToolbarAction,
        items: _compactToolbarMenuItems,
      ),
    ],
  );

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      // 本页用自定义顶栏(Material+ListTile)替代 AppBar：无 AppBar 时 body 不自动
      // 避让状态栏，≥600dp 宿主(home 无 AppBar)下顶栏会与状态栏重叠 → 整体包 SafeArea。
      body: SafeArea(
        child: ListenableBuilder(
          listenable: _browserStoreListenable,
          builder: (context, _) => Stack(
            children: [
              Column(
                children: [
                  Material(
                    color: Theme.of(
                      context,
                    ).colorScheme.surfaceContainerHighest,
                    child: ListTile(
                      dense: true,
                      leading: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          if (widget.showBack)
                            IconButton(
                              icon: const Icon(Icons.arrow_back),
                              tooltip: '返回书源列表',
                              onPressed: () => Navigator.of(context).maybePop(),
                            ),
                          // 上级目录按钮始终存在：避免用户误把"返回书源"当成"上一级"
                          IconButton(
                            icon: const Icon(Icons.arrow_upward),
                            tooltip: '上级目录',
                            onPressed: _stack.isEmpty ? null : _goUp,
                          ),
                        ],
                      ),
                      title: _selectMode
                          ? Text('已选 ${_selectedPaths.length} 项', maxLines: 1)
                          : Text(
                              _path,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                            ),
                      trailing: isCompact(context)
                          ? _buildCompactToolbarActions(context)
                          : Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                // 离线索引浏览 → 切回在线浏览（本地源同样适用）
                                if (_offlineMode)
                                  IconButton(
                                    icon: const Icon(Icons.cloud_outlined),
                                    tooltip: '退出离线浏览（切换在线）',
                                    onPressed: _exitOffline,
                                  ),
                                if (_selectMode) ...[
                                  TextButton(
                                    onPressed: () => _safeSetState(() {
                                      _selectedPaths.clear();
                                    }),
                                    child: const Text('取消全选'),
                                  ),
                                  TextButton(
                                    onPressed: () => _safeSetState(() {
                                      for (var e in _filtered) {
                                        _selectedPaths.add(e.path);
                                      }
                                    }),
                                    child: const Text('全选'),
                                  ),
                                  IconButton(
                                    icon: const Icon(Icons.label),
                                    tooltip: '批量打标签',
                                    onPressed: _batchTagFromSelection,
                                  ),
                                  IconButton(
                                    icon: const Icon(
                                      Icons.bookmark_add_outlined,
                                    ),
                                    tooltip: '加入收藏',
                                    onPressed: _selectedPaths.isEmpty
                                        ? null
                                        : () => _batchFavoriteFromSelection(
                                            favorite: true,
                                          ),
                                  ),
                                  IconButton(
                                    icon: const Icon(
                                      Icons.bookmark_remove_outlined,
                                    ),
                                    tooltip: '取消收藏',
                                    onPressed: _selectedPaths.isEmpty
                                        ? null
                                        : () => _batchFavoriteFromSelection(
                                            favorite: false,
                                          ),
                                  ),
                                  IconButton(
                                    icon: const Icon(Icons.close),
                                    tooltip: '退出选择',
                                    onPressed: () => _safeSetState(() {
                                      _selectedPaths.clear();
                                      _selectMode = false;
                                    }),
                                  ),
                                ] else ...[
                                  IconButton(
                                    icon: const Icon(Icons.checklist),
                                    tooltip: '进入选择模式',
                                    onPressed: () =>
                                        _safeSetState(() => _selectMode = true),
                                  ),
                                ],
                                _sourceToolbarMenu(
                                  context,
                                  icon: const Icon(Icons.sort),
                                  role: 'wide',
                                  tooltip: '更多',
                                  initialValue: _sort,
                                  onSelected: (v) {
                                    if (v == 'rebuild_full') {
                                      _rebuildIndexFull();
                                      return;
                                    }
                                    _safeSetState(() => _sort = v);
                                  },
                                  items: (mark) => [
                                    PopupMenuItem(
                                      value: 'alpha',
                                      child: mark(const Text('按字母')),
                                    ),
                                    const PopupMenuItem(
                                      value: 'added',
                                      child: Text('按加入时间'),
                                    ),
                                    if (!widget.source.isLocalFs &&
                                        !_usesOpaqueProviderPaths)
                                      const PopupMenuItem(
                                        value: 'rebuild_full',
                                        child: Text('全量重建索引（联网）'),
                                      ),
                                  ],
                                ),
                                if (!widget.source.isLocalFs &&
                                    !_usesOpaqueProviderPaths)
                                  IconButton(
                                    icon: const Icon(Icons.auto_fix_high),
                                    tooltip: '生成离线索引（本地快照，不联网）',
                                    onPressed: _refreshIndex,
                                  ),
                                if (widget.source.isBaidu)
                                  IconButton(
                                    icon: const Icon(Icons.vpn_key),
                                    tooltip: '重新连接并刷新 refresh_token',
                                    onPressed: _refreshingToken
                                        ? null
                                        : _refreshBaiduToken,
                                  ),
                                IconButton(
                                  icon: Icon(
                                    _posterMode
                                        ? Icons.view_list
                                        : Icons.grid_view,
                                  ),
                                  tooltip: _posterMode ? '切换为简略列表' : '切换为海报墙',
                                  onPressed: () => _safeSetState(
                                    () => _posterMode = !_posterMode,
                                  ),
                                ),
                                IconButton(
                                  icon: const Icon(Icons.refresh),
                                  tooltip: '刷新',
                                  onPressed: _refresh,
                                ),
                              ],
                            ),
                    ),
                  ),
                  if (_error != null)
                    Padding(
                      padding: const EdgeInsets.all(8),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            _error!,
                            style: TextStyle(
                              color: Theme.of(context).colorScheme.error,
                            ),
                          ),
                          if (_needsAndroidStoragePermission)
                            Align(
                              alignment: Alignment.centerRight,
                              child: TextButton.icon(
                                onPressed: () async {
                                  final granted = await ensureAllFilesAccess(
                                    context,
                                    explanation:
                                        '打开当前本地书源需要读取手机共享存储中的漫画文件和子文件夹。',
                                  );
                                  if (granted && mounted) await _init();
                                },
                                icon: const Icon(Icons.security),
                                label: const Text('打开权限设置'),
                              ),
                            ),
                        ],
                      ),
                    ),
                  if (_error != null &&
                      widget.source.needsSession &&
                      !_offlineMode &&
                      !_loading)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(8, 0, 8, 8),
                      child: Wrap(
                        spacing: 8,
                        children: [
                          TextButton.icon(
                            onPressed: _retryRemoteConnection,
                            icon: const Icon(Icons.refresh),
                            label: Text(
                              widget.source.is115 &&
                                      (widget.source.cookie ?? '')
                                          .trim()
                                          .isNotEmpty
                                  ? '重新扫码连接'
                                  : '重试连接',
                            ),
                          ),
                          if (_hasOfflineIndex)
                            TextButton.icon(
                              onPressed: _enterOffline,
                              icon: const Icon(Icons.offline_bolt),
                              label: const Text('进入离线浏览'),
                            ),
                        ],
                      ),
                    ),
                  if (_detectingLocalFolders)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
                      child: Row(
                        children: [
                          const SizedBox(
                            width: 16,
                            height: 16,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          ),
                          const SizedBox(width: 8),
                          Expanded(
                            child: Text(
                              '正在识别漫画文件夹 '
                              '($_localFolderDetectionDone/$_localFolderDetectionTotal)',
                              style: TextStyle(
                                fontSize: 12,
                                color: Theme.of(
                                  context,
                                ).colorScheme.onSurfaceVariant,
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                  if (!_detectingLocalFolders &&
                      _localFolderDetectionFailures > 0)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
                      child: Text(
                        '$_localFolderDetectionFailures 个文件夹无法读取，'
                        '请检查存储权限或目录状态。',
                        style: TextStyle(
                          fontSize: 12,
                          color: Theme.of(context).colorScheme.error,
                        ),
                      ),
                    ),
                  if (_offlineMode && !_loading && _error == null)
                    Padding(
                      padding: EdgeInsets.fromLTRB(12, 2, 12, 2),
                      child: Align(
                        alignment: Alignment.centerLeft,
                        child: Text(
                          '离线索引浏览（不连服务器）· 阅读时按本机资源/凭据判断',
                          style: TextStyle(
                            fontSize: 11,
                            color: Theme.of(
                              context,
                            ).colorScheme.onSurfaceVariant,
                          ),
                        ),
                      ),
                    ),
                  if (!widget.source.isLocalFs)
                    RemoteScanStatusPanel(
                      sourceName: widget.source.name,
                      compact: true,
                      idleMessage: widget.source.remoteOnly
                          ? '仅离线索引，不执行在线扫描'
                          : !LibraryStore
                                .instance
                                .settings
                                .remoteBackgroundScanEnabled
                          ? '后台扫描已关闭'
                          : _offlineMode
                          ? '当前为离线浏览，连接后开始扫描'
                          : '等待扫描',
                      stateListenable: RemoteScanCoordinator.instance
                          .viewStateFor(widget.source.id),
                      // Offline browsers have no live provider session. Keep
                      // the status visible, but don't expose no-op controls.
                      // 2026-09-21（用户要求）：扫描自动运行 ⇒ 状态栏不再提供
                      // "暂停/继续 / 增量重扫 / 全量重扫"三个按钮（只保留"重试远程扫描"）。
                      onRetry: _session == null
                          ? null
                          : () => RemoteScanCoordinator.instance.retry(
                              widget.source,
                              _session!,
                            ),
                    ),
                  Expanded(
                    child: _loading
                        ? const Center(child: CircularProgressIndicator())
                        : _posterMode
                        ? _gridView()
                        : _listView(),
                  ),
                ],
              ),
              if (_showConvertProgress)
                Positioned(
                  left: 0,
                  right: 0,
                  bottom: 0,
                  child: _convertProgressBar(),
                ),
            ],
          ),
        ),
      ),
    );
  }

  /// 本地:海报墙(目录为文件夹卡片)。
  Widget _gridView() {
    final entries = _filtered;
    if (entries.isEmpty) return const Center(child: Text('(此目录无漫画)'));
    return GridView.builder(
      padding: const EdgeInsets.all(12),
      gridDelegate: comicPosterGridDelegate(
        context,
        maxCrossAxisExtent: 180,
        childAspectRatio: 0.66,
        mobileCoverAspectRatio: 0.66,
        crossAxisSpacing: 12,
        mainAxisSpacing: 12,
        mobileHorizontalPadding: 24,
      ),
      itemCount: entries.length,
      itemBuilder: (context, i) {
        final e = entries[i];
        final remoteEntry = _remoteEntryFor(e);
        // 目录：按封面形态区分卡片
        if (e.isDir) {
          if (!widget.source.isLocalFs &&
              remoteEntry != null &&
              (remoteEntry.assetKind == 'ImageFolder' ||
                  remoteEntry.representativeAssetId != null)) {
            final remoteKind = remoteEntry.assetKind == 'ImageFolder'
                ? _FolderCoverKind.book
                : _FolderCoverKind.container;
            return _folderCoverCard(e, remoteKind, remoteEntry: remoteEntry);
          }
          final kind =
              _folderKinds[e.path] ??
              (widget.source.isLocalFs
                  ? _FolderCoverKind.plain
                  : _FolderCoverKind.uncached);
          if (kind != _FolderCoverKind.plain) {
            return _folderCoverCard(e, kind);
          }
          // 普通文件夹 → 现有文件夹卡片
          final sel = _selectMode && _selectedPaths.contains(e.path);
          Widget folderCard = _FolderCard(
            name: e.name,
            onTap: _selectMode ? null : () => _openDir(e.path, e.name),
          );
          if (!_selectMode) return folderCard;
          return Stack(
            children: [
              folderCard,
              Positioned(
                right: 6,
                top: 6,
                child: IgnorePointer(
                  child: Container(
                    width: 22,
                    height: 22,
                    decoration: BoxDecoration(
                      color: sel
                          ? Theme.of(context).colorScheme.primary
                          : Theme.of(
                              context,
                            ).colorScheme.surfaceContainerHighest,
                      shape: BoxShape.circle,
                      border: Border.all(
                        color: Theme.of(context).colorScheme.onSurfaceVariant,
                      ),
                    ),
                    child: sel
                        ? Icon(
                            Icons.check,
                            size: 16,
                            color: Theme.of(context).colorScheme.onPrimary,
                          )
                        : null,
                  ),
                ),
              ),
              Positioned.fill(
                child: Material(
                  color: Colors.transparent,
                  child: InkWell(
                    onTap: () => _safeSetState(
                      () => sel
                          ? _selectedPaths.remove(e.path)
                          : _selectedPaths.add(e.path),
                    ),
                    onDoubleTap: () => _openDir(e.path, e.name),
                  ),
                ),
              ),
            ],
          );
        }
        // 普通漫画文件
        final sel = _selectedPaths.contains(e.path);
        void details() {
          Navigator.of(context).push(
            MaterialPageRoute(
              builder: (_) => BookDetailPage(
                source: widget.source,
                path: e.path,
                title: e.name,
              ),
            ),
          );
        }

        final card = ComicCard(
          key: ValueKey(
            '${widget.source.id}|${remoteEntry?.assetId ?? _logicalPathOf(e)}',
          ),
          source: widget.source,
          path: e.path,
          title: e.name,
          subtitle: fmtSize(e.size),
          remoteAssetId: remoteEntry?.assetId,
          remoteSession: _session,
          preferUnifiedRemote: !widget.source.isLocalFs,
          isFavorite: TagRepository.instance.isFavoriteBook(
            bookKeyOf(widget.source.type, widget.source.id, e.path),
          ),
          onTap: _selectMode
              ? () {}
              : comicTapHandler(
                  context,
                  canRead: !widget.source.remoteOnly,
                  onRead: () =>
                      openBook(context, widget.source, e.path, e.name),
                  onDetails: details,
                  onDesktopTap: details,
                ),
          onLongPress: !_selectMode && isCompact(context)
              ? () => showComicDetailPrompt(context, onDetails: details)
              : null,
        );
        if (!_selectMode) {
          return comicDetailContextMenu(
            context,
            onDetails: details,
            child: card,
          );
        }
        return Stack(
          children: [
            card,
            Positioned(
              right: 6,
              top: 6,
              child: IgnorePointer(
                child: Container(
                  width: 22,
                  height: 22,
                  decoration: BoxDecoration(
                    color: sel
                        ? Theme.of(context).colorScheme.primary
                        : Theme.of(context).colorScheme.surfaceContainerHighest,
                    shape: BoxShape.circle,
                    border: Border.all(
                      color: Theme.of(context).colorScheme.onSurfaceVariant,
                    ),
                  ),
                  child: sel
                      ? Icon(
                          Icons.check,
                          size: 16,
                          color: Theme.of(context).colorScheme.onPrimary,
                        )
                      : null,
                ),
              ),
            ),
            Positioned.fill(
              child: Material(
                color: Colors.transparent,
                child: InkWell(
                  onTap: () => _safeSetState(
                    () => sel
                        ? _selectedPaths.remove(e.path)
                        : _selectedPaths.add(e.path),
                  ),
                ),
              ),
            ),
          ],
        );
      },
    );
  }

  /// 带封面的文件夹卡片：book 进详情；container / uncached 下钻。
  Widget _folderCoverCard(
    DirEntry e,
    _FolderCoverKind kind, {
    remote_cover.RemoteDirectoryEntryDto? remoteEntry,
  }) {
    final sel = _selectMode && _selectedPaths.contains(e.path);
    final bookPath = kind == _FolderCoverKind.book ? _logicalPathOf(e) : e.path;
    void details() {
      Navigator.of(context).push(
        MaterialPageRoute(
          builder: (_) => BookDetailPage(
            source: widget.source,
            path: bookPath,
            title: e.name,
          ),
        ),
      );
    }

    final card = _ComicFolderCoverCard(
      key: ValueKey(
        '${widget.source.id}|${remoteEntry?.assetId ?? _logicalPathOf(e)}',
      ),
      source: widget.source,
      dirPath: bookPath,
      name: e.name,
      kind: kind,
      firstComicFile: _folderFirstFile[e.path],
      // Image folders are represented by their directory asset because the
      // Rust worker resolves the first ordered image from that asset.  A
      // container/descendant card still uses its selected comic asset.
      remoteAssetId: remoteEntry?.assetKind == 'ImageFolder'
          ? remoteEntry?.assetId
          : remoteEntry?.representativeAssetId,
      remoteSession: _session,
      isFavorite: TagRepository.instance.isFavoriteBook(
        bookKeyOf(widget.source.type, widget.source.id, bookPath),
      ),
      onLongPress:
          !_selectMode && kind == _FolderCoverKind.book && isCompact(context)
          ? () => showComicDetailPrompt(context, onDetails: details)
          : null,
      onTap: _selectMode
          ? () {}
          : kind == _FolderCoverKind.book
          ? comicTapHandler(
              context,
              canRead: !widget.source.remoteOnly,
              onRead: () => openBook(context, widget.source, bookPath, e.name),
              onDetails: details,
              onDesktopTap: details,
            )
          : () => _openDir(e.path, e.name),
    );
    if (!_selectMode) {
      if (kind != _FolderCoverKind.book) return card;
      return comicDetailContextMenu(context, onDetails: details, child: card);
    }
    return Stack(
      children: [
        card,
        Positioned(
          right: 6,
          top: 6,
          child: IgnorePointer(
            child: Container(
              width: 22,
              height: 22,
              decoration: BoxDecoration(
                color: sel
                    ? Theme.of(context).colorScheme.primary
                    : Theme.of(context).colorScheme.surfaceContainerHighest,
                shape: BoxShape.circle,
                border: Border.all(
                  color: Theme.of(context).colorScheme.onSurfaceVariant,
                ),
              ),
              child: sel
                  ? Icon(
                      Icons.check,
                      size: 16,
                      color: Theme.of(context).colorScheme.onPrimary,
                    )
                  : null,
            ),
          ),
        ),
        Positioned.fill(
          child: Material(
            color: Colors.transparent,
            child: InkWell(
              onTap: () => _safeSetState(
                () => sel
                    ? _selectedPaths.remove(e.path)
                    : _selectedPaths.add(e.path),
              ),
            ),
          ),
        ),
      ],
    );
  }

  /// WebDAV:列表(选择模式下有复选框)。
  Widget _listView() {
    final entries = _filtered;
    if (entries.isEmpty) return const Center(child: Text('(此目录无漫画)'));
    return ListView.builder(
      itemCount: entries.length,
      itemBuilder: (context, i) {
        final e = entries[i];
        final sel = _selectedPaths.contains(e.path);
        if (e.isDir) {
          if (!_selectMode) {
            return ListTile(
              leading: const Icon(Icons.folder, color: Colors.amber),
              title: Text(e.name),
              onTap: () => _openDir(e.path, e.name),
            );
          }
          return ListTile(
            leading: Checkbox(
              value: sel,
              onChanged: (v) => _safeSetState(
                () => v == true
                    ? _selectedPaths.add(e.path)
                    : _selectedPaths.remove(e.path),
              ),
            ),
            title: Text(e.name, maxLines: 1, overflow: TextOverflow.ellipsis),
            trailing: IconButton(
              icon: const Icon(Icons.arrow_forward_ios, size: 16),
              onPressed: () => _openDir(e.path, e.name),
            ),
            onTap: () => _safeSetState(
              () => sel
                  ? _selectedPaths.remove(e.path)
                  : _selectedPaths.add(e.path),
            ),
          );
        }
        void details() {
          Navigator.of(context).push(
            MaterialPageRoute(
              builder: (_) => BookDetailPage(
                source: widget.source,
                path: e.path,
                title: e.name,
              ),
            ),
          );
        }

        final tile = ListTile(
          leading: _selectMode
              ? Checkbox(
                  value: sel,
                  onChanged: (v) => _safeSetState(
                    () => v == true
                        ? _selectedPaths.add(e.path)
                        : _selectedPaths.remove(e.path),
                  ),
                )
              : Icon(Icons.menu_book),
          title: Row(
            children: [
              if (TagRepository.instance.isFavoriteBook(
                bookKeyOf(widget.source.type, widget.source.id, e.path),
              )) ...[
                const Icon(
                  Icons.bookmark,
                  size: 15,
                  color: kFavoriteAccentColor,
                ),
                const SizedBox(width: 4),
              ],
              Expanded(
                child: Text(
                  e.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            ],
          ),
          subtitle: Text(fmtSize(e.size)),
          onTap: _selectMode
              ? () => _safeSetState(
                  () => sel
                      ? _selectedPaths.remove(e.path)
                      : _selectedPaths.add(e.path),
                )
              : comicTapHandler(
                  context,
                  canRead: !widget.source.remoteOnly,
                  onRead: () =>
                      openBook(context, widget.source, e.path, e.name),
                  onDetails: details,
                  onDesktopTap: details,
                ),
          onLongPress: !_selectMode && isCompact(context)
              ? () => showComicDetailPrompt(context, onDetails: details)
              : null,
        );
        return _selectMode
            ? tile
            : comicDetailContextMenu(context, onDetails: details, child: tile);
      },
    );
  }
}

/// 文件夹卡片(海报墙内)。
class _FolderCard extends StatelessWidget {
  final String name;
  final VoidCallback? onTap;

  const _FolderCard({required this.name, this.onTap});

  @override
  Widget build(BuildContext context) {
    return Card(
      clipBehavior: Clip.antiAlias,
      elevation: 3,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      child: InkWell(
        onTap: onTap,
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            const Icon(Icons.folder, size: 56, color: Colors.amber),
            const SizedBox(height: 8),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 6),
              child: Text(
                name,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                textAlign: TextAlign.center,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// 漫画文件夹封面卡片。
/// book：cover.jpg 优先，无封面用首页；container：第一个漫画文件封面；
/// uncached：与漫画文件一致统一显示「等待扫描」。
class _ComicFolderCoverCard extends StatefulWidget {
  final BookSource source;
  final String dirPath;
  final String name;
  final _FolderCoverKind kind;
  final String? firstComicFile;
  final String? remoteAssetId;
  final BigInt? remoteSession;
  final bool isFavorite;
  final VoidCallback onTap;
  final VoidCallback? onLongPress;

  const _ComicFolderCoverCard({
    super.key,
    required this.source,
    required this.dirPath,
    required this.name,
    required this.kind,
    this.firstComicFile,
    this.remoteAssetId,
    this.remoteSession,
    this.isFavorite = false,
    required this.onTap,
    this.onLongPress,
  });

  @override
  State<_ComicFolderCoverCard> createState() => _ComicFolderCoverCardState();
}

class _ComicFolderCoverCardState extends State<_ComicFolderCoverCard> {
  /// 安全 setState：widget 已从树上移除（页面被 pop / 切换）时静默忽略。
  ///
  /// 背景：本页有多条"异步拉取 → 更新界面"的路径（目录列表、封面、远端探测…），
  /// 用户提前返回时会触发 `setState() called after dispose()`（2026-09-19 16:31:56 实测日志）。
  /// 统一走这里，等于给所有调用点补上 `mounted` 守卫。
  void _safeSetState(VoidCallback fn) {
    if (!mounted) return;
    setState(fn);
  }

  /// null = 未加载；"" = 无显式封面（用首页）；非空 = 封面路径。
  String? _coverPath;
  bool _loadingCover = false;

  @override
  void initState() {
    super.initState();
    // book 模式需要本地检测 cover.jpg；container / uncached 直接渲染
    if (widget.kind == _FolderCoverKind.book) _detectCover();
  }

  Future<void> _detectCover() async {
    if (_loadingCover) return;
    _loadingCover = true;
    try {
      final cp = await folderCoverPath(dirPath: widget.dirPath);
      if (!mounted) return;
      _safeSetState(() => _coverPath = cp);
    } catch (_) {
      if (mounted) _safeSetState(() => _coverPath = '');
    }
  }

  @override
  Widget build(BuildContext context) {
    final colorScheme = Theme.of(context).colorScheme;
    final compact = isCompact(context);
    return Card(
      clipBehavior: Clip.antiAlias,
      elevation: 3,
      margin: compact ? EdgeInsets.zero : null,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      child: InkWell(
        onTap: widget.onTap,
        onLongPress: widget.onLongPress,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Expanded(
              child: Stack(
                fit: StackFit.expand,
                children: [
                  _buildCover(),
                  if (widget.isFavorite)
                    const Positioned(
                      left: 8,
                      top: 8,
                      child: FavoriteBookmarkBadge(),
                    ),
                ],
              ),
            ),
            Container(
              color: compact
                  ? colorScheme.surfaceContainerHighest
                  : Colors.black.withValues(alpha: 0.72),
              padding: const EdgeInsets.fromLTRB(6, 5, 6, 6),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      const Icon(Icons.folder, size: 14, color: Colors.amber),
                      const SizedBox(width: 4),
                      Expanded(
                        child: Text(
                          widget.name,
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: 12,
                            height: 1.2,
                            color: compact
                                ? colorScheme.onSurface
                                : Colors.white,
                          ),
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildCover() {
    if (widget.remoteAssetId != null) {
      return _loadCover(widget.dirPath, widget.remoteAssetId);
    }
    // 网盘无本地数据 → 与漫画文件一致统一显示「等待扫描」（2026-09-21 用户决定，
    // 删除原「未缓存」文案）
    if (widget.kind == _FolderCoverKind.uncached) {
      return ComicCover.waitingScanPlaceholder(context);
    }
    // 容器文件夹 → 第一个漫画文件封面（未就绪时由 ComicCover 显示「等待扫描」）
    if (widget.kind == _FolderCoverKind.container) {
      final f = widget.firstComicFile;
      return f == null
          ? ComicCover.waitingScanPlaceholder(context)
          : _loadCover(f);
    }
    // 有显式封面 → 优先用封面路径解码（第 0 页）
    if (_coverPath != null && _coverPath!.isNotEmpty) {
      return _loadCover(_coverPath!);
    }
    // 无显式封面 → 用漫画目录首页
    if (_coverPath == '') {
      return _loadCover(widget.dirPath);
    }
    // 还在检测中 → 占位
    return Container(
      color: Theme.of(context).colorScheme.surfaceContainerHighest,
      child: const Center(
        child: SizedBox(
          width: 22,
          height: 22,
          child: CircularProgressIndicator(strokeWidth: 2),
        ),
      ),
    );
  }

  Widget _loadCover(String path, [String? remoteAssetId]) {
    // 下载/阅读记录变化后强制重建 ComicCover，让 等待扫描 → 封面 自动生效
    final key = bookKeyOf(widget.source.type, widget.source.id, path);
    final cached = LibraryStore.instance.records.containsKey(key);
    return ComicCover(
      key: ValueKey('$key|${cached ? 'cached' : 'pending'}'),
      source: widget.source,
      path: path,
      force: true,
      remoteAssetId: remoteAssetId,
      remoteSession: widget.remoteSession,
      preferUnifiedRemote: !widget.source.isLocalFs,
    );
  }
}
