import 'dart:async';

import 'package:app/src/rust/api/library.dart' as frb;
import 'package:app/src/rust/api/source.dart';
import 'package:app/src/rust/api/remote_cover.dart' as rust_cover;
import 'package:app/repository/tag_repository.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/scan_diag_log.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/store/remote_scan_coordinator.dart';
import 'package:app/store/models.dart';
import 'package:app/store/profile_timing.dart';
import 'package:app/store/random_read_selector.dart';
import 'package:app/store/remote_listing.dart';
import 'package:app/store/smb_session.dart';
import 'package:app/store/smb_source_config.dart';
import 'package:app/store/sftp_session.dart';
import 'package:app/store/storage_access.dart';
import 'package:app/store/search_history_store.dart';
import 'package:app/store/sync_manager.dart';
import 'package:app/store/update_manager.dart';
import 'package:app/theme/app_theme.dart';
import 'package:app/theme/system_dynamic_color_scope.dart';
import 'package:app/theme/window_material_scope.dart';
import 'package:app/ui/book_detail_page.dart';
import 'package:app/ui/book_navigation.dart';
import 'package:app/ui/wide_continue_reading.dart';
import 'package:app/ui/adaptive_library_shell.dart';
import 'package:app/ui/windows_workspace_rail.dart';
import 'package:app/ui/backup_panel.dart';
import 'package:app/ui/cache_manager.dart';
import 'package:app/ui/cloud115_folder_picker.dart';
import 'package:app/ui/cloud115_qr_scan.dart';
import 'package:app/ui/mobile139_qr_scan.dart';
import 'package:app/ui/quark_qr_scan.dart';
import 'package:app/ui/comic_cover.dart';
import 'package:app/ui/common.dart';
import 'package:app/ui/desktop_home_task_lane.dart';
import 'package:app/ui/eh_auto_scrape_panel.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/eh_torrent_summary.dart';
import 'package:app/ui/eh_torrent_summary_card.dart';
import 'package:app/ui/eh_subscription_panel.dart';
import 'package:app/ui/global_search.dart';
import 'package:app/ui/opener.dart';
import 'package:app/ui/settings_navigation.dart';
import 'package:app/ui/poster_grid.dart';
import 'package:app/ui/remote_scan_status.dart';
import 'package:app/ui/source_browser.dart';
import 'package:app/ui/source_tree.dart';
import 'package:app/ui/sync_panel.dart';
import 'package:app/ui/tablet_home_viewport.dart';
import 'package:app/ui/tablet_sidebar_presentation.dart';
import 'package:app/ui/sftp_host_key_dialog.dart';
import 'package:app/ui/update_panel.dart';
import 'package:file_selector/file_selector.dart';
import 'package:app/ui/rch_overlay.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart' show HitTestResult;
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart' show RenderBox, RendererBinding;
import 'package:flutter/services.dart';
import 'package:qr_flutter/qr_flutter.dart';
import 'package:url_launcher/url_launcher.dart';

/// 清洗导入文件名：去路径分隔符与 Windows 非法字符；空名回退占位。
String safeImportedFileName(String raw) {
  final name = raw.replaceAll(RegExp(r'[\\/:*?"<>|]+'), '_').trim();
  if (name.isEmpty || name == '.' || name == '..') return 'imported_comic.cbz';
  return name;
}

class _SettingsCategorySpec {
  const _SettingsCategorySpec({
    required this.title,
    required this.icon,
    required this.buildChildren,
    this.buildSubtitle,
  });

  final String title;
  final IconData icon;
  final List<Widget> Function(AppSettings settings) buildChildren;
  final Widget? Function()? buildSubtitle;
}

class _SettingsGroup extends StatelessWidget {
  const _SettingsGroup({
    required this.title,
    this.subtitle,
    this.icon,
    required this.children,
    this.childPadding = const EdgeInsets.only(top: 6),
  });

  final String title;
  final String? subtitle;
  final IconData? icon;
  final List<Widget> children;
  final EdgeInsetsGeometry childPadding;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Material(
      color: theme.colorScheme.surfaceContainerLow,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: BorderSide(
          color: theme.colorScheme.outlineVariant.withValues(alpha: 0.45),
        ),
      ),
      clipBehavior: Clip.antiAlias,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 14, 16, 12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                if (icon != null) ...[
                  Padding(
                    padding: const EdgeInsets.only(top: 2),
                    child: Icon(
                      icon,
                      size: 18,
                      color: theme.colorScheme.primary,
                    ),
                  ),
                  const SizedBox(width: 8),
                ],
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        title,
                        style: theme.textTheme.titleSmall?.copyWith(
                          fontWeight: FontWeight.w700,
                          letterSpacing: 0.1,
                        ),
                      ),
                      if (subtitle != null)
                        Padding(
                          padding: const EdgeInsets.only(top: 2),
                          child: Text(
                            subtitle!,
                            style: theme.textTheme.bodySmall?.copyWith(
                              color: theme.colorScheme.onSurfaceVariant,
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
              ],
            ),
            Padding(
              padding: childPadding,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: children,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _SettingsSurface extends StatelessWidget {
  const _SettingsSurface({required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Material(
      color: theme.colorScheme.surfaceContainerLow,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: BorderSide(
          color: theme.colorScheme.outlineVariant.withValues(alpha: 0.45),
        ),
      ),
      clipBehavior: Clip.antiAlias,
      child: Padding(padding: const EdgeInsets.all(16), child: child),
    );
  }
}

class _SettingsField extends StatelessWidget {
  const _SettingsField({
    required this.label,
    required this.child,
    this.padding = const EdgeInsets.only(top: 12),
  });

  final String label;
  final Widget child;
  final EdgeInsetsGeometry padding;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: padding,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            label,
            style: theme.textTheme.bodyMedium?.copyWith(
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 8),
          child,
        ],
      ),
    );
  }
}

class HomePage extends StatefulWidget {
  const HomePage({super.key, this.searchHistoryStore})
    : _layoutFixtureTags = null;

  /// Exercise the real Home layout with only in-memory completion names.
  @visibleForTesting
  const HomePage.forLayoutTesting({
    super.key,
    required List<String> tagNames,
    this.searchHistoryStore,
  }) : _layoutFixtureTags = tagNames;

  final List<String>? _layoutFixtureTags;
  final SearchHistoryStore? searchHistoryStore;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  String _section = 'recent';
  BookSource? _source;
  // ---- 统一搜索状态（筛选模式和全局模式共用） ----
  String _textSearch = ''; // 纯文字部分
  final Set<String> _tags = {}; // 已完成的标签
  String _tagDraft = ''; // 正在输入的标签片段（#后文字）
  final TextEditingController _searchCtrl = TextEditingController();
  final _scrollingSearchKey = GlobalKey();
  final _tabletSearchKey = GlobalKey(debugLabel: 'tablet sidebar search');
  final _scrollingSearchFocus = FocusNode(
    debugLabel: 'scrolling sidebar search',
  );
  final _stationaryHomeSearchFocus = FocusNode(
    debugLabel: 'Windows Home search',
  );
  final _wideSidebarSearchFocus = FocusNode(debugLabel: 'wide sidebar search');
  final OverlayPortalController _wideHistoryOverlayController =
      OverlayPortalController();
  final LayerLink _wideHistoryLink = LayerLink();
  FocusNode? _wideSearchFocusNode;
  final _stationaryHomeSearchKey = GlobalKey(debugLabel: 'Windows Home search');
  final _windowsHeaderMenu = MenuController();
  FocusManager? _homeSearchShortcutManager;
  ModalRoute<dynamic>? _homeSearchShortcutRoute;
  final PageStorageBucket _compactPageStorageBucket = PageStorageBucket();
  final FocusNode _crossSearchFocus = FocusNode(debugLabel: '跨书源搜索');
  SearchHistoryStore get _historyStore =>
      widget.searchHistoryStore ?? SearchHistoryStore.instance;
  bool _compactSearchOpen = false;
  bool _compactTagSearchOpen = false;
  String _compactTagQuery = '';
  String _compactTagSort = 'count';
  String? _windowsTagSort;
  final TextEditingController _compactTagSearchCtrl = TextEditingController();
  String? _detailTag;
  String? _tagManagerProjectionKey;
  List<(String, int, int)> _cachedTagStats = const [];
  Set<String> _cachedMetaTagNames = const {};
  Map<String, String> _cachedMetaTagCategories = const {};
  String? _tagDetailFutureKey;
  Future<List<ReadRecord>>? _tagDetailFuture;
  late final Listenable _tagManagerListenable;
  bool _randomPicking = false;
  bool _refreshingSources = false;
  bool _openingFreshLocalSource = false;

  /// 阅读统计当前维度（漫画/系列/标签/作者/类别）。
  String _statsDim = '漫画';

  /// 元数据标签各组的展开状态（会话内保持，按类别名索引）。
  final Map<String, bool> _metaExpandedGroups = {};
  bool _updatePromptShown = false;

  @override
  void initState() {
    super.initState();
    // Keep one merged listenable for the lifetime of the page. Recreating
    // Listenable.merge on every parent rebuild causes needless detach/attach
    // work in the tag manager, especially while the search field is active.
    SettingsNavigation.register(_openSettingsCategoryByTitle);
    _tagManagerListenable = Listenable.merge([
      LibraryStore.instance,
      TagRepository.instance,
    ]);
    _stationaryHomeSearchFocus.addListener(_onWideSearchFocusChanged);
    _scrollingSearchFocus.addListener(_onWideSearchFocusChanged);
    _wideSidebarSearchFocus.addListener(_onWideSearchFocusChanged);
    LibraryStore.instance.addListener(_onLayoutSettingsChanged);
    if (_supportsHomeSearchShortcut) {
      _homeSearchShortcutManager = FocusManager.instance;
      _homeSearchShortcutManager!.addLateKeyEventHandler(
        _handleHomeSearchShortcut,
      );
    }
    if (widget._layoutFixtureTags == null) {
      LibraryStore.instance.load();
      _scheduleUpdateCheck();
    }
  }

  /// 启动后静默检查一次更新；发现新版本时用 SnackBar 提示。
  Future<void> _scheduleUpdateCheck() async {
    final m = UpdateManager.instance;
    try {
      await m.init();
    } catch (_) {}
    if (!mounted) return;
    m.status.addListener(_onUpdateStatus);
    unawaited(m.check(silent: true));
  }

  void _onUpdateStatus() {
    final m = UpdateManager.instance;
    if (m.status.value != UpdateStatus.updateAvailable || _updatePromptShown) {
      return;
    }
    _updatePromptShown = true;
    if (!mounted) return;
    final v = m.info?.version ?? '';
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text('发现新版本 v$v'),
        action: SnackBarAction(
          label: '查看',
          onPressed: () => showUpdateDialog(context),
        ),
      ),
    );
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_homeSearchShortcutManager != null) {
      _homeSearchShortcutRoute = ModalRoute.of(context);
    }
    _syncOrientation();
  }

  bool get _supportsHomeSearchShortcut =>
      !kIsWeb && defaultTargetPlatform == TargetPlatform.windows;

  bool get _usesWindowsWorkspace =>
      _supportsHomeSearchShortcut &&
      LibraryStore.instance.settings.tabletLayout != 'mobile';

  bool get _usesCompactHomeSearch =>
      !_usesWindowsWorkspace && isCompact(context);

  /// 只有真正有关键词或已完成的 #标签才展示结果；空输入显示搜索历史。
  bool get _hasEffectiveSearch =>
      _textSearch.trim().isNotEmpty || _tags.isNotEmpty;

  KeyEventResult _handleHomeSearchShortcut(KeyEvent event) {
    final keyboard = HardwareKeyboard.instance;
    if (!mounted ||
        !_supportsHomeSearchShortcut ||
        _homeSearchShortcutRoute?.isCurrent != true ||
        _windowsHeaderMenu.isOpen ||
        event is! KeyDownEvent ||
        event.logicalKey != LogicalKeyboardKey.keyF ||
        !keyboard.isControlPressed ||
        keyboard.isAltPressed ||
        keyboard.isMetaPressed ||
        keyboard.isShiftPressed) {
      return KeyEventResult.ignored;
    }
    final stationary = _stationaryHomeSearchKey.currentContext;
    final scrolling = stationary == null;
    final field = stationary ?? _scrollingSearchKey.currentContext;
    final node = scrolling ? _scrollingSearchFocus : _stationaryHomeSearchFocus;
    if (field == null ||
        !field.mounted ||
        !node.canRequestFocus ||
        !identical(ModalRoute.of(field), _homeSearchShortcutRoute)) {
      return KeyEventResult.ignored;
    }

    // Never take focus from another active text editor in the Home route.
    final focused = FocusManager.instance.primaryFocus;
    final focusedContext = focused?.context;
    if (!identical(focused, node) &&
        focusedContext != null &&
        focusedContext.mounted &&
        (focusedContext.widget is EditableText ||
            focusedContext.findAncestorWidgetOfExactType<EditableText>() !=
                null ||
            focusedContext.findAncestorWidgetOfExactType<TextField>() !=
                null)) {
      return KeyEventResult.ignored;
    }

    final box = field.findRenderObject();
    final view = View.maybeOf(field);
    if (box is! RenderBox ||
        !box.attached ||
        !box.hasSize ||
        box.size.isEmpty ||
        view == null) {
      return KeyEventResult.ignored;
    }
    final center = box.localToGlobal(box.size.center(Offset.zero));
    if (!center.isFinite) return KeyEventResult.ignored;
    final result = HitTestResult();
    RendererBinding.instance.hitTestInView(result, center, view.viewId);
    if (!result.path.any((entry) => identical(entry.target, box))) {
      return KeyEventResult.ignored;
    }

    node.requestFocus();
    return KeyEventResult.handled;
  }

  void _onLayoutSettingsChanged() {
    if (mounted) _syncOrientation();
  }

  /// Rotation follows the selected device experience, not split-screen width.
  void _syncOrientation() {
    if (defaultTargetPlatform != TargetPlatform.android) return;
    appOrientationCoordinator.updateHome(resolveLayoutProfile(context));
  }

  @override
  void dispose() {
    SettingsNavigation.unregister(_openSettingsCategoryByTitle);
    LibraryStore.instance.removeListener(_onLayoutSettingsChanged);
    _homeSearchShortcutManager?.removeLateKeyEventHandler(
      _handleHomeSearchShortcut,
    );
    _stationaryHomeSearchFocus.dispose();
    _scrollingSearchFocus.dispose();
    _wideSidebarSearchFocus.dispose();
    _crossSearchFocus.dispose();
    _searchCtrl.dispose();
    _compactTagSearchCtrl.dispose();
    super.dispose();
  }

  void _resetSearchFields() {
    _searchCtrl.clear();
    _textSearch = '';
    _tags.clear();
    _tagDraft = '';
  }

  void _select(String s, [BookSource? src]) => setState(() {
    _section = s;
    _source = src;
    _crossSearchFocus.unfocus();
    _compactSearchOpen = false;
    _resetSearchFields();
    _compactTagSearchOpen = false;
    _compactTagQuery = '';
    _compactTagSearchCtrl.clear();
  });

  Future<void> _add115SourceFromEhWorkflow() async {
    _select('source');
    if (!mounted) return;
    await showRchDialog<void>(
      context: context,
      builder: (context) => const AddSourceDialog(initialType: '115'),
    );
  }

  // ============================================================
  // 统一搜索解析（筛选模式和全局模式共用）
  // ============================================================
  void _onSearch(String raw) {
    // 1. 已完成的 #标签（后面跟空格）
    _tags.clear();
    final re = RegExp(r'#(\S+)\s');
    int consumeEnd = 0;
    for (final m in re.allMatches(raw)) {
      _tags.add(m.group(1)!);
      consumeEnd = m.end;
    }
    // 2. 纯文字
    _textSearch = raw.substring(consumeEnd).replaceAll('#', '').trim();
    // 3. 正在输入的标签草稿
    final lastHash = raw.lastIndexOf('#');
    if (lastHash >= 0 && lastHash >= consumeEnd) {
      final afterHash = raw.substring(lastHash + 1);
      if (!afterHash.contains(' ') && afterHash.isNotEmpty) {
        _tagDraft = afterHash;
      } else {
        _tagDraft = '';
      }
    } else {
      _tagDraft = '';
    }
    setState(() {});
    _syncWideSearchHistoryOverlay();
  }

  void _onTapCompletion(String tag, {bool revealSidebarSearch = false}) {
    final text = _searchCtrl.text;
    final lastHash = text.lastIndexOf('#');
    final before = text.substring(0, lastHash);
    _searchCtrl.text = '$before#$tag ';
    _searchCtrl.selection = TextSelection.collapsed(
      offset: _searchCtrl.text.length,
    );
    _onSearch(_searchCtrl.text);
    if (revealSidebarSearch) _restoreScrolledSearchAfterCompletion();
  }

  void _restoreScrolledSearchAfterCompletion() {
    final field = _scrollingSearchKey.currentContext;
    if (!mounted ||
        field == null ||
        !field.mounted ||
        ModalRoute.of(field)?.isCurrent != true ||
        !_scrollingSearchFocus.canRequestFocus) {
      return;
    }

    // A mouse click on a completion can move focus away from the input.
    // Restore it only for this action, not when an overlay closes or navigates.
    _scrollingSearchFocus.requestFocus();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted ||
          !field.mounted ||
          !identical(_scrollingSearchKey.currentContext, field) ||
          !_scrollingSearchFocus.hasFocus ||
          ModalRoute.of(field)?.isCurrent != true) {
        return;
      }
      unawaited(Scrollable.ensureVisible(field, duration: Duration.zero));
    });
  }

  void _revealTabletSearchAfterCompletion() {
    final field = _tabletSearchKey.currentContext;
    if (!mounted || field == null || !field.mounted) return;
    final route = ModalRoute.of(field);
    if (route == null || !route.isCurrent) return;
    final viewportSize = MediaQuery.sizeOf(field);
    final selectedText = _searchCtrl.text;

    // Touch and pointer focus remain under the existing client policy. Only
    // reveal the live field if the same Home and viewport still own the pick.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted ||
          !field.mounted ||
          !identical(_tabletSearchKey.currentContext, field) ||
          !route.isCurrent ||
          !identical(ModalRoute.of(field), route) ||
          MediaQuery.sizeOf(field) != viewportSize ||
          _searchCtrl.text != selectedText) {
        return;
      }
      unawaited(Scrollable.ensureVisible(field, duration: Duration.zero));
    });
  }

  void _onRemoveTag(String tag) {
    final pattern = RegExp('#${RegExp.escape(tag)}(?:\\s+|\$)');
    _searchCtrl.text = _searchCtrl.text.replaceFirst(pattern, '').trimRight();
    _searchCtrl.selection = TextSelection.collapsed(
      offset: _searchCtrl.text.length,
    );
    _onSearch(_searchCtrl.text);
  }

  @override
  Widget build(BuildContext context) => AnimatedBuilder(
    animation: LibraryStore.instance,
    builder: (c, _) {
      final profile = resolveLayoutProfile(c);
      if (_usesWindowsWorkspace) {
        final media = MediaQuery.of(c);
        final usable = Size(
          media.size.width - media.padding.horizontal,
          media.size.height - media.padding.vertical,
        );
        final shell = resolveAdaptiveLibraryShell(
          platform: TargetPlatform.windows,
          tabletProfile: false,
          web: false,
          usableWindow: usable,
          displayFeaturesKnownSafe: media.displayFeatures.isEmpty,
        );
        if (shell != AdaptiveLibraryShell.legacy) {
          return _buildWindowsWorkspace(c, usable, shell);
        }
      }
      if (profile.compact) return _buildCompactShell();
      return Scaffold(
        body: TabletHomeViewport(
          profile: profile,
          child: Row(
            children: [
              _buildWideNavigation(c),
              const VerticalDivider(width: 1),
              Expanded(
                child: DesktopHomeTaskLane(
                  windows:
                      !kIsWeb &&
                      defaultTargetPlatform == TargetPlatform.windows,
                  child: _buildContent(),
                ),
              ),
            ],
          ),
        ),
      );
    },
  );

  Widget _buildWindowsWorkspace(
    BuildContext context,
    Size usable,
    AdaptiveLibraryShell shell,
  ) {
    final header = shell == AdaptiveLibraryShell.windowsHeader;
    // Only navigation moves when a Windows window docks or resizes. Keep the
    // workspace at the same element slot across all three presentations.
    return Scaffold(
      body: Column(
        children: [
          header
              ? _buildWindowsHeader(context, usable)
              : const SizedBox.shrink(),
          Expanded(
            child: Row(
              children: [
                header
                    ? const SizedBox.shrink()
                    : _buildWideNavigation(context),
                header
                    ? const SizedBox.shrink()
                    : const VerticalDivider(width: 1),
                Expanded(
                  child: DesktopHomeTaskLane(
                    windows: true,
                    child: _buildContent(windowsHeader: header),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildWindowsHeader(BuildContext context, Size usable) {
    final panelHeight = (usable.height - 48).clamp(0.0, 600.0).toDouble();
    final searchHeight = (usable.height * 0.32).clamp(0.0, 190.0).toDouble();
    return Material(
      key: const ValueKey<String>('windows-home-navigation-header'),
      color: Theme.of(context).colorScheme.surfaceContainerLow,
      child: SafeArea(
        bottom: false,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Row(
              children: [
                WindowsWorkspaceRail(
                  inHeader: true,
                  menuController: _windowsHeaderMenu,
                  panelHeight: panelHeight,
                  sidebarBuilder: (close) => _buildSidebar(
                    beforeBrowse: close,
                    scrollHeader: true,
                    showSearch: false,
                  ),
                ),
                Expanded(
                  child: Text(
                    _source?.name ?? _compactTitle(),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: Theme.of(context).textTheme.titleMedium,
                  ),
                ),
                if (_section == 'tags')
                  _buildTagSortButton(
                    (sort) => setState(() => _windowsTagSort = sort),
                  ),
                if (_section == 'source' && _source != null)
                  IconButton(
                    tooltip: '返回书源列表',
                    icon: const Icon(Icons.arrow_back),
                    onPressed: () => _select('source'),
                  ),
              ],
            ),
            ConstrainedBox(
              constraints: BoxConstraints(maxHeight: searchHeight),
              child: SingleChildScrollView(
                primary: false,
                child: _buildSearchHeader(
                  scrollWithSidebar: true,
                  stationaryWindowsSearchShortcut: true,
                  windowsHeaderSearch: true,
                ),
              ),
            ),
            const Divider(height: 1),
          ],
        ),
      ),
    );
  }

  Widget _buildWideNavigation(BuildContext context) {
    if (isAndroidPlatform && resolveLayoutProfile(context).tablet) {
      return _buildWideTabletSidebar(context);
    }
    if (kIsWeb || defaultTargetPlatform != TargetPlatform.windows) {
      return _buildSidebar();
    }
    final media = MediaQuery.of(context);
    final usable = Size(
      media.size.width - media.padding.horizontal,
      media.size.height - media.padding.vertical,
    );
    final shell = resolveAdaptiveLibraryShell(
      platform: defaultTargetPlatform,
      tabletProfile: false,
      web: kIsWeb,
      usableWindow: usable,
      displayFeaturesKnownSafe: media.displayFeatures.isEmpty,
    );
    // Leave other layouts exactly where they are. This replaces only the
    // existing sidebar slot, never the workspace sibling or its route.
    if (shell != AdaptiveLibraryShell.windowsRail) return _buildSidebar();
    final panelHeight = (usable.height - 48).clamp(0.0, 600.0).toDouble();
    // The 230dp flyout reserves space for search, up to 150dp of tag
    // completions, navigation, and a usable source list. Keep a scrollable
    // inline sidebar if that budget or the nominal text size is exceeded.
    if (panelHeight < 560 ||
        !(media.textScaler.scale(14) <= 17.5) ||
        !(media.textScaler.scale(16) <= 20)) {
      return _buildSidebar(scrollHeader: true);
    }
    return WindowsWorkspaceRail(
      panelHeight: panelHeight,
      sidebarBuilder: (close) =>
          _buildSidebar(beforeBrowse: close, scrollHeader: true),
    );
  }

  Widget _buildWideTabletSidebar(BuildContext context) {
    final media = MediaQuery.of(context);
    final usable = Size(
      media.size.width - media.padding.horizontal,
      media.size.height - media.padding.vertical,
    );
    final shell = resolveAdaptiveLibraryShell(
      platform: TargetPlatform.android,
      tabletProfile: true,
      web: false,
      usableWindow: usable,
      displayFeaturesKnownSafe: media.displayFeatures.isEmpty,
    );
    if (shell == AdaptiveLibraryShell.tabletSinglePane) {
      // 平板横屏/不适用双栏时仍使用电脑模板：常驻侧栏，不再退成窄栏浮层。
      return _buildSidebar(
        width: 230,
        touchTargets: true,
        scrollHeader: true,
        restoreSearchFocus: false,
      );
    }
    final layout = tabletSidebarPresentation(
      shell: shell,
      usableHeight: usable.height,
    );
    // Keep the same in-flow subtree when a wide tablet rotates or narrows.
    // This is not a flyout: selection and browse keep their old callbacks.
    return _buildSidebar(
      width: layout.width,
      touchTargets: layout.touchTargets,
      scrollHeader: true,
      restoreSearchFocus: false,
    );
  }

  Widget _buildTagSortButton(ValueChanged<String> onSelected) =>
      PopupMenuButton<String>(
        tooltip: '标签排序',
        padding: EdgeInsets.zero,
        onSelected: onSelected,
        itemBuilder: (context) => [
          const PopupMenuItem(value: 'name', child: Text('按名称升序')),
          const PopupMenuItem(value: 'count', child: Text('按漫画数降序')),
        ],
        child: const SizedBox(
          width: 48,
          height: 48,
          child: Center(child: Icon(Icons.sort)),
        ),
      );

  Widget _buildCompactShell() {
    final showRecentSearch = _section == 'recent' && _compactSearchOpen;
    final showTagSearch = _section == 'tags' && _compactTagSearchOpen;
    const gold = Color(0xFFF4C86A);
    return Scaffold(
      appBar: AppBar(
        title: Text(
          _section == 'recent' && _compactSearchOpen
              ? '跨书源搜索'
              : _compactTitle(),
        ),
        leading: _section == 'source' && _source != null
            ? BackButton(onPressed: () => _select('source'))
            : null,
        actions: [
          if (_section == 'recent' && !_compactSearchOpen) ...[
            IconButton(
              key: const ValueKey<String>('compact-search-open'),
              tooltip: '跨书源搜索',
              constraints: const BoxConstraints(minWidth: 48, minHeight: 48),
              visualDensity: VisualDensity.standard,
              onPressed: _openCrossSourceSearch,
              icon: Container(
                width: 36,
                height: 36,
                decoration: BoxDecoration(
                  color: gold.withAlpha(26),
                  shape: BoxShape.circle,
                  border: Border.all(color: gold.withAlpha(72)),
                ),
                child: const Icon(Icons.search_rounded, color: gold, size: 21),
              ),
            ),
            IconButton(
              tooltip: '随机一本',
              constraints: const BoxConstraints(minWidth: 48, minHeight: 48),
              visualDensity: VisualDensity.standard,
              onPressed: _randomPicking ? null : _randomPickFrom,
              icon: _randomPicking
                  ? const SizedBox(
                      width: 20,
                      height: 20,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    )
                  : const Icon(Icons.casino_outlined),
            ),
          ] else if (_section == 'recent' && _compactSearchOpen)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: Center(
                child: Tooltip(
                  message: '退出搜索',
                  child: TextButton.icon(
                    key: const ValueKey<String>('cross-search-exit'),
                    onPressed: _exitCrossSourceSearch,
                    icon: const Icon(Icons.logout_rounded, size: 18),
                    label: const Text('退出'),
                    style: TextButton.styleFrom(
                      foregroundColor: Theme.of(context).colorScheme.onSurface,
                      backgroundColor: Theme.of(
                        context,
                      ).colorScheme.surfaceContainerHighest,
                      minimumSize: const Size(78, 44),
                      padding: const EdgeInsets.symmetric(horizontal: 12),
                      shape: const StadiumBorder(),
                      textStyle: const TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          if (_section == 'tags')
            IconButton(
              tooltip: _compactTagSearchOpen ? '关闭标签搜索' : '搜索标签',
              constraints: const BoxConstraints(minWidth: 48, minHeight: 48),
              visualDensity: VisualDensity.standard,
              icon: Icon(_compactTagSearchOpen ? Icons.close : Icons.search),
              onPressed: _toggleCompactTagSearch,
            ),
          if (_section == 'tags')
            _buildTagSortButton(
              (sort) => setState(() => _compactTagSort = sort),
            ),
        ],
      ),
      body: Column(
        children: [
          if (showRecentSearch) _buildCrossSourceSearchHeader(),
          if (showTagSearch) _buildCompactTagSearchHeader(),
          if (showRecentSearch || showTagSearch) const Divider(height: 1),
          Expanded(
            child: PageStorage(
              bucket: _compactPageStorageBucket,
              child: showRecentSearch
                  ? (_hasEffectiveSearch
                        ? _buildGlobalResults()
                        : _buildSearchHistoryPanel())
                  : _buildContent(),
            ),
          ),
        ],
      ),
      bottomNavigationBar: NavigationBar(
        selectedIndex: _compactNavIndex,
        onDestinationSelected: _onCompactNav,
        destinations: const [
          NavigationDestination(icon: Icon(Icons.history), label: '最近'),
          NavigationDestination(
            icon: Icon(Icons.analytics_outlined),
            selectedIcon: Icon(Icons.analytics),
            label: '统计',
          ),
          NavigationDestination(
            icon: Icon(Icons.label_outline),
            selectedIcon: Icon(Icons.label),
            label: '标签',
          ),
          NavigationDestination(
            icon: Icon(Icons.cloud_outlined),
            selectedIcon: Icon(Icons.cloud),
            label: '书源',
          ),
          NavigationDestination(
            icon: Icon(Icons.settings_outlined),
            selectedIcon: Icon(Icons.settings),
            label: '设置',
          ),
        ],
      ),
    );
  }

  int get _compactNavIndex => switch (_section) {
    'recent' => 0,
    'stats' => 1,
    'tags' => 2,
    'source' => 3,
    'settings' => 4,
    _ => 0,
  };

  void _onCompactNav(int i) {
    final target = switch (i) {
      0 => 'recent',
      1 => 'stats',
      2 => 'tags',
      3 => 'source',
      4 => 'settings',
      _ => 'recent',
    };
    if (target == _section && _source == null) return;
    _crossSearchFocus.unfocus();
    setState(() {
      _section = target;
      _source = null;
      _compactSearchOpen = false;
      _compactTagSearchOpen = false;
      _compactTagQuery = '';
      _compactTagSearchCtrl.clear();
      _resetSearchFields();
    });
  }

  void _openCrossSourceSearch() {
    _resetSearchFields();
    if (_wideHistoryOverlayController.isShowing) {
      _wideHistoryOverlayController.hide();
    }
    setState(() {
      _section = 'recent';
      _compactSearchOpen = true;
    });
    unawaited(_historyStore.ensureLoaded());
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _compactSearchOpen) _crossSearchFocus.requestFocus();
    });
  }

  void _exitCrossSourceSearch() {
    _crossSearchFocus.unfocus();
    setState(() {
      _compactSearchOpen = false;
      _resetSearchFields();
    });
  }

  void _clearCrossSourceSearch() {
    _searchCtrl.clear();
    _onSearch('');
    if (_compactSearchOpen) {
      _crossSearchFocus.requestFocus();
    } else if (!_usesCompactHomeSearch) {
      _wideSearchFocusNode?.requestFocus();
      unawaited(_historyStore.ensureLoaded());
    }
    _syncWideSearchHistoryOverlay();
  }

  void _onCrossSourceSubmitted(String raw) {
    var text = _searchCtrl.text;
    if (_tagDraft.isNotEmpty) {
      text = '$text ';
      _searchCtrl.text = text;
      _searchCtrl.selection = TextSelection.collapsed(offset: text.length);
      _onSearch(text);
    }
    final trimmed = text.trim();
    if (trimmed.isNotEmpty) unawaited(_historyStore.record(trimmed));
  }

  void _recordCurrentSearchForHistory() {
    final trimmed = _searchCtrl.text.trim();
    if (trimmed.isNotEmpty) unawaited(_historyStore.record(trimmed));
  }

  void _applySearchHistory(String raw) {
    _searchCtrl.text = raw;
    _searchCtrl.selection = TextSelection.collapsed(offset: raw.length);
    _onSearch(raw);
    if (_compactSearchOpen) {
      _crossSearchFocus.requestFocus();
    } else if (!_usesCompactHomeSearch && _wideSearchHasFocus) {
      _wideSearchFocusNode?.requestFocus();
    }
    _syncWideSearchHistoryOverlay();
  }

  bool get _wideSearchHasFocus =>
      _stationaryHomeSearchFocus.hasFocus ||
      _scrollingSearchFocus.hasFocus ||
      _wideSidebarSearchFocus.hasFocus;

  bool get _shouldShowWideSearchHistoryOverlay =>
      !_usesCompactHomeSearch &&
      _wideSearchHasFocus &&
      _searchCtrl.text.isEmpty &&
      _tags.isEmpty;

  void _onWideSearchFocusChanged() {
    if (_wideSearchHasFocus) {
      unawaited(_historyStore.ensureLoaded());
    }
    _syncWideSearchHistoryOverlay();
  }

  /// 宽屏侧栏/页头搜索框的搜索历史浮层：仅聚焦且输入为空时显示。
  void _syncWideSearchHistoryOverlay() {
    if (!mounted) return;
    final shouldShow = _shouldShowWideSearchHistoryOverlay;
    if (shouldShow) {
      if (!_wideHistoryOverlayController.isShowing) {
        _wideHistoryOverlayController.show();
      }
    } else if (_wideHistoryOverlayController.isShowing) {
      _wideHistoryOverlayController.hide();
    }
  }

  void _toggleCompactTagSearch() {
    setState(() {
      _compactTagSearchOpen = !_compactTagSearchOpen;
      if (!_compactTagSearchOpen) {
        _compactTagQuery = '';
        _compactTagSearchCtrl.clear();
      }
    });
  }

  String _compactTitle() => switch (_section) {
    'recent' => '最近阅读',
    'stats' => '阅读统计',
    'tags' => '标签管理',
    'source' => '书源',
    'settings' => '设置',
    _ => 'RCH',
  };

  // ============================================================
  // 侧栏
  // ============================================================
  Widget _buildSidebar({
    VoidCallback? beforeBrowse,
    bool scrollHeader = false,
    bool restoreSearchFocus = true,
    bool showSearch = true,
    double width = 230,
    bool touchTargets = false,
  }) {
    Widget sidebarNav(IconData icon, String title, String destination) => _nav(
      icon,
      title,
      destination,
      beforeNavigate: beforeBrowse,
      touchTargets: touchTargets,
    );

    final header = [
      if (showSearch)
        _buildSearchHeader(
          scrollWithSidebar: scrollHeader,
          restoreScrolledSearchFocus: scrollHeader && restoreSearchFocus,
          stationaryWindowsSearchShortcut:
              _supportsHomeSearchShortcut &&
              !scrollHeader &&
              beforeBrowse == null,
        ),
      sidebarNav(Icons.history, '最近阅读', 'recent'),
      sidebarNav(Icons.analytics, '阅读统计', 'stats'),
      sidebarNav(Icons.label, '标签管理', 'tags'),
      const Divider(height: 18),
    ];
    Widget sidebarColumn([double? headerLimit]) => Column(
      children: [
        if (headerLimit != null)
          ConstrainedBox(
            constraints: BoxConstraints(maxHeight: headerLimit),
            child: SingleChildScrollView(
              key: const ValueKey('home-sidebar-header-scroll'),
              primary: false,
              child: Column(mainAxisSize: MainAxisSize.min, children: header),
            ),
          )
        else
          ...header,
        Expanded(
          child: _buildSourceList(
            beforeBrowse: beforeBrowse,
            touchTargets: touchTargets,
          ),
        ),
        const Divider(height: 8),
        sidebarNav(Icons.settings, '设置', 'settings'),
      ],
    );
    return Material(
      color: Theme.of(context).colorScheme.surfaceContainerLow,
      child: SizedBox(
        width: width,
        child: scrollHeader
            ? LayoutBuilder(
                builder: (context, limits) {
                  final height = limits.hasBoundedHeight
                      ? limits.maxHeight
                      : MediaQuery.sizeOf(context).height;
                  // The header uses its actual height up to 45% of the
                  // available panel; the source tree gets all unused space.
                  return sidebarColumn(height * 0.45);
                },
              )
            : sidebarColumn(),
      ),
    );
  }

  Widget _completionInkSurface(Widget list) {
    final wideTablet =
        isAndroidPlatform &&
        resolveLayoutProfile(context).tablet &&
        !isCompact(context);
    if (!_usesWindowsWorkspace && !wideTablet) return list;
    return Material(type: MaterialType.transparency, child: list);
  }

  List<String> get _searchCompletions {
    if (_tagDraft.isEmpty) return const <String>[];
    return (widget._layoutFixtureTags ?? LibraryStore.instance.allTags())
        .where((t) => t.toLowerCase().contains(_tagDraft.toLowerCase()))
        .take(8)
        .toList();
  }

  Widget _buildSearchTagToken(String tag) {
    const lavender = Color(0xFFB7A6FF);
    return Container(
      key: ValueKey<String>('search-tag-token-$tag'),
      padding: const EdgeInsets.only(left: 8, right: 2, top: 2, bottom: 2),
      decoration: BoxDecoration(
        color: lavender.withAlpha(28),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            '#$tag',
            style: const TextStyle(
              fontSize: 11.5,
              fontWeight: FontWeight.w600,
              color: lavender,
            ),
          ),
          Tooltip(
            message: '移除标签 #$tag',
            child: InkWell(
              borderRadius: BorderRadius.circular(14),
              onTap: () => _onRemoveTag(tag),
              child: const Padding(
                padding: EdgeInsets.all(5),
                child: Icon(Icons.close_rounded, size: 14, color: lavender),
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 宽屏/平板常驻搜索框：只保留跨书源搜索，与紧凑端使用同一搜索语义。
  Widget _buildSearchHeader({
    bool scrollWithSidebar = false,
    bool restoreScrolledSearchFocus = false,
    bool stationaryWindowsSearchShortcut = false,
    bool windowsHeaderSearch = false,
  }) {
    final compact = !windowsHeaderSearch && isCompact(context);
    final revealTabletSearch =
        isAndroidPlatform && scrollWithSidebar && !restoreScrolledSearchFocus;
    final completions = _searchCompletions;
    final scheme = Theme.of(context).colorScheme;
    const gold = Color(0xFFF4C86A);
    final fieldFocus = restoreScrolledSearchFocus
        ? _scrollingSearchFocus
        : stationaryWindowsSearchShortcut
        ? _stationaryHomeSearchFocus
        : _wideSidebarSearchFocus;
    _wideSearchFocusNode = fieldFocus;
    final field = CompositedTransformTarget(
      link: _wideHistoryLink,
      child: TextField(
        key: restoreScrolledSearchFocus
            ? _scrollingSearchKey
            : revealTabletSearch
            ? _tabletSearchKey
            : stationaryWindowsSearchShortcut
            ? _stationaryHomeSearchKey
            : null,
        focusNode: fieldFocus,
        controller: _searchCtrl,
        textInputAction: TextInputAction.search,
        onSubmitted: _onCrossSourceSubmitted,
        onTapOutside: (_) => fieldFocus.unfocus(),
        decoration: InputDecoration(
          hintText: compact ? '搜索标题、文件名或 #标签' : '搜索漫画或 #标签',
          prefixIcon: const Icon(Icons.search_rounded, size: 20, color: gold),
          suffixIcon: _searchCtrl.text.isNotEmpty
              ? IconButton(
                  tooltip: '清空搜索',
                  icon: const Icon(Icons.close_rounded, size: 18),
                  onPressed: _clearCrossSourceSearch,
                )
              : null,
          isDense: true,
          filled: true,
          fillColor: scheme.surfaceContainerHighest,
          border: OutlineInputBorder(
            borderRadius: BorderRadius.circular(14),
            borderSide: BorderSide.none,
          ),
          focusedBorder: OutlineInputBorder(
            borderRadius: BorderRadius.circular(14),
            borderSide: BorderSide(color: gold.withAlpha(90)),
          ),
        ),
        onChanged: _onSearch,
      ),
    );
    final content = Padding(
      padding: EdgeInsets.fromLTRB(compact ? 16 : 10, 10, compact ? 16 : 10, 0),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          field,
          if (completions.isNotEmpty)
            Container(
              margin: const EdgeInsets.only(top: 4),
              decoration: BoxDecoration(
                color: scheme.surfaceContainerHighest,
                borderRadius: BorderRadius.circular(8),
              ),
              constraints: scrollWithSidebar
                  ? null
                  : const BoxConstraints(maxHeight: 150),
              child: _completionInkSurface(
                ListView(
                  padding: EdgeInsets.zero,
                  shrinkWrap: true,
                  primary: scrollWithSidebar ? false : null,
                  physics: scrollWithSidebar
                      ? const NeverScrollableScrollPhysics()
                      : null,
                  children: completions
                      .map(
                        (t) => ListTile(
                          dense: true,
                          visualDensity: VisualDensity.compact,
                          contentPadding: const EdgeInsets.symmetric(
                            horizontal: 10,
                          ),
                          title: Text(
                            '#$t',
                            style: const TextStyle(
                              fontSize: 12,
                              color: gold,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                          onTap: () {
                            _onTapCompletion(
                              t,
                              revealSidebarSearch: restoreScrolledSearchFocus,
                            );
                            if (revealTabletSearch) {
                              _revealTabletSearchAfterCompletion();
                            }
                          },
                        ),
                      )
                      .toList(),
                ),
              ),
            ),
          if (_tags.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Wrap(
                spacing: 6,
                runSpacing: 6,
                children: _tags.map(_buildSearchTagToken).toList(),
              ),
            ),
        ],
      ),
    );
    if (compact) return content;
    return OverlayPortal(
      controller: _wideHistoryOverlayController,
      overlayChildBuilder: (overlayContext) =>
          _buildWideSearchHistoryOverlay(overlayContext),
      child: content,
    );
  }

  /// 宽屏搜索历史浮层：锚定在侧栏/页头搜索框下方，覆盖在主内容之上。
  Widget _buildWideSearchHistoryOverlay(BuildContext overlayContext) {
    final scheme = Theme.of(overlayContext).colorScheme;
    const gold = Color(0xFFF4C86A);
    const lavender = Color(0xFFB7A6FF);
    return CompositedTransformFollower(
      link: _wideHistoryLink,
      showWhenUnlinked: false,
      targetAnchor: Alignment.bottomLeft,
      followerAnchor: Alignment.topLeft,
      offset: const Offset(0, 8),
      child: Align(
        alignment: Alignment.topLeft,
        child: TextFieldTapRegion(
          child: Material(
            color: Colors.transparent,
            child: ListenableBuilder(
              listenable: _historyStore,
              builder: (context, _) {
                final entries = _historyStore.entries;
                return Container(
                  key: const ValueKey<String>('wide-search-history-overlay'),
                  width: 360,
                  constraints: const BoxConstraints(maxHeight: 390),
                  decoration: BoxDecoration(
                    color: scheme.surfaceContainerHigh,
                    borderRadius: BorderRadius.circular(16),
                    border: Border.all(
                      color: scheme.outlineVariant.withAlpha(80),
                    ),
                    boxShadow: [
                      BoxShadow(
                        color: Colors.black.withAlpha(110),
                        blurRadius: 24,
                        offset: const Offset(0, 10),
                      ),
                      BoxShadow(
                        color: gold.withAlpha(10),
                        blurRadius: 16,
                        offset: const Offset(0, 2),
                      ),
                    ],
                  ),
                  clipBehavior: Clip.antiAlias,
                  child: entries.isEmpty
                      ? Padding(
                          key: const ValueKey<String>(
                            'wide-search-history-empty',
                          ),
                          padding: const EdgeInsets.fromLTRB(16, 16, 16, 16),
                          child: Row(
                            children: [
                              Container(
                                width: 36,
                                height: 36,
                                decoration: BoxDecoration(
                                  color: lavender.withAlpha(26),
                                  shape: BoxShape.circle,
                                ),
                                child: const Icon(
                                  Icons.history_rounded,
                                  color: lavender,
                                  size: 19,
                                ),
                              ),
                              const SizedBox(width: 11),
                              Expanded(
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.start,
                                  children: [
                                    Text(
                                      '暂无搜索历史',
                                      style: TextStyle(
                                        fontSize: 13.2,
                                        fontWeight: FontWeight.w600,
                                        color: scheme.onSurface,
                                      ),
                                    ),
                                    const SizedBox(height: 3),
                                    Text(
                                      '提交搜索或打开结果后会记录在这里',
                                      style: TextStyle(
                                        fontSize: 11.2,
                                        color: scheme.onSurfaceVariant,
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ],
                          ),
                        )
                      : Column(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Padding(
                              padding: const EdgeInsets.fromLTRB(14, 8, 8, 6),
                              child: Row(
                                children: [
                                  const Icon(
                                    Icons.history_rounded,
                                    size: 17,
                                    color: lavender,
                                  ),
                                  const SizedBox(width: 7),
                                  Text(
                                    '搜索历史',
                                    style: TextStyle(
                                      fontSize: 13.5,
                                      fontWeight: FontWeight.w600,
                                      color: scheme.onSurface,
                                    ),
                                  ),
                                  const Spacer(),
                                  TextButton(
                                    key: const ValueKey<String>(
                                      'wide-search-history-clear-all',
                                    ),
                                    onPressed: () =>
                                        unawaited(_historyStore.clear()),
                                    style: TextButton.styleFrom(
                                      foregroundColor: scheme.onSurfaceVariant,
                                      padding: const EdgeInsets.symmetric(
                                        horizontal: 8,
                                      ),
                                      minimumSize: const Size(44, 34),
                                      tapTargetSize:
                                          MaterialTapTargetSize.shrinkWrap,
                                      textStyle: const TextStyle(
                                        fontSize: 12,
                                        fontWeight: FontWeight.w600,
                                      ),
                                    ),
                                    child: const Text('清空'),
                                  ),
                                ],
                              ),
                            ),
                            Divider(
                              height: 1,
                              color: scheme.outlineVariant.withAlpha(45),
                            ),
                            Flexible(
                              child: ListView.builder(
                                shrinkWrap: true,
                                padding: const EdgeInsets.symmetric(
                                  vertical: 4,
                                ),
                                itemCount: entries.length,
                                itemBuilder: (c, i) =>
                                    _buildWideHistoryRow(entries[i], i, scheme),
                              ),
                            ),
                            Divider(
                              height: 1,
                              color: scheme.outlineVariant.withAlpha(45),
                            ),
                            Padding(
                              padding: const EdgeInsets.fromLTRB(14, 7, 14, 8),
                              child: Align(
                                alignment: Alignment.centerLeft,
                                child: Text(
                                  '仅保存在本机 · 最多保留 12 条',
                                  style: TextStyle(
                                    fontSize: 10.6,
                                    color: scheme.onSurfaceVariant.withAlpha(
                                      180,
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ],
                        ),
                );
              },
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildWideHistoryRow(String raw, int index, ColorScheme scheme) {
    return InkWell(
      key: ValueKey<String>('wide-search-history-item-$index'),
      onTap: () => _applySearchHistory(raw),
      child: SizedBox(
        height: 44,
        child: Padding(
          padding: const EdgeInsets.only(left: 14, right: 6),
          child: Row(
            children: [
              Icon(
                Icons.history_rounded,
                size: 16,
                color: scheme.onSurfaceVariant.withAlpha(150),
              ),
              const SizedBox(width: 8),
              Expanded(child: _buildHistoryText(raw, scheme)),
              Tooltip(
                message: '删除这条搜索历史',
                child: InkWell(
                  key: ValueKey<String>('wide-search-history-delete-$index'),
                  borderRadius: BorderRadius.circular(16),
                  onTap: () => unawaited(_historyStore.remove(raw)),
                  child: SizedBox(
                    width: 32,
                    height: 32,
                    child: Icon(
                      Icons.close_rounded,
                      size: 15,
                      color: scheme.onSurfaceVariant,
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildCrossSourceSearchHeader() {
    final scheme = Theme.of(context).colorScheme;
    const gold = Color(0xFFF4C86A);
    const lavender = Color(0xFFB7A6FF);
    final completions = _searchCompletions;
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 10, 16, 0),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            decoration: BoxDecoration(
              color: scheme.surfaceContainerHigh,
              borderRadius: BorderRadius.circular(16),
              border: Border.all(color: gold.withAlpha(74)),
              boxShadow: [
                BoxShadow(
                  color: gold.withAlpha(12),
                  blurRadius: 18,
                  offset: const Offset(0, 4),
                ),
              ],
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                Row(
                  children: [
                    const SizedBox(width: 14),
                    const Icon(Icons.search_rounded, size: 21, color: gold),
                    const SizedBox(width: 10),
                    Expanded(
                      child: TextField(
                        key: const ValueKey<String>('cross-search-field'),
                        controller: _searchCtrl,
                        focusNode: _crossSearchFocus,
                        textInputAction: TextInputAction.search,
                        onChanged: _onSearch,
                        onSubmitted: _onCrossSourceSubmitted,
                        style: TextStyle(
                          fontSize: 16,
                          fontWeight: FontWeight.w500,
                          color: scheme.onSurface,
                        ),
                        cursorColor: gold,
                        decoration: InputDecoration(
                          hintText: '搜索标题、文件名或 #标签',
                          hintStyle: TextStyle(
                            fontSize: 14.5,
                            fontWeight: FontWeight.w400,
                            color: scheme.onSurfaceVariant.withAlpha(190),
                          ),
                          isDense: true,
                          border: InputBorder.none,
                          contentPadding: const EdgeInsets.symmetric(
                            vertical: 16,
                          ),
                        ),
                      ),
                    ),
                    if (_searchCtrl.text.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.only(right: 10, left: 4),
                        child: Tooltip(
                          message: '清空搜索',
                          child: InkWell(
                            key: const ValueKey<String>('cross-search-clear'),
                            borderRadius: BorderRadius.circular(14),
                            onTap: _clearCrossSourceSearch,
                            child: Container(
                              width: 24,
                              height: 24,
                              decoration: BoxDecoration(
                                color: scheme.onSurfaceVariant.withAlpha(42),
                                shape: BoxShape.circle,
                              ),
                              child: Icon(
                                Icons.close_rounded,
                                size: 16,
                                color: scheme.onSurfaceVariant,
                              ),
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
                if (_tags.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(12, 0, 8, 9),
                    child: Align(
                      alignment: Alignment.centerLeft,
                      child: Wrap(
                        spacing: 6,
                        runSpacing: 6,
                        children: _tags.map(_buildSearchTagToken).toList(),
                      ),
                    ),
                  ),
              ],
            ),
          ),
          if (completions.isNotEmpty)
            Container(
              margin: const EdgeInsets.only(top: 4),
              decoration: BoxDecoration(
                color: scheme.surfaceContainerHighest,
                borderRadius: BorderRadius.circular(12),
              ),
              constraints: const BoxConstraints(maxHeight: 150),
              child: ListView(
                padding: EdgeInsets.zero,
                shrinkWrap: true,
                children: completions
                    .map(
                      (t) => ListTile(
                        dense: true,
                        visualDensity: VisualDensity.compact,
                        contentPadding: const EdgeInsets.symmetric(
                          horizontal: 12,
                        ),
                        title: Text(
                          '#$t',
                          style: const TextStyle(
                            fontSize: 12.5,
                            color: lavender,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                        onTap: () => _onTapCompletion(t),
                      ),
                    )
                    .toList(),
              ),
            ),
        ],
      ),
    );
  }

  Widget _buildHistoryText(String raw, ColorScheme scheme) {
    const lavender = Color(0xFFB7A6FF);
    final spans = <InlineSpan>[];
    var last = 0;
    for (final match in RegExp(r'(#\S+)').allMatches(raw)) {
      if (match.start > last) {
        spans.add(TextSpan(text: raw.substring(last, match.start)));
      }
      spans.add(
        TextSpan(
          text: match.group(0),
          style: const TextStyle(color: lavender, fontWeight: FontWeight.w600),
        ),
      );
      last = match.end;
    }
    if (last < raw.length) spans.add(TextSpan(text: raw.substring(last)));
    return Text.rich(
      TextSpan(children: spans),
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: TextStyle(
        fontSize: 14.2,
        fontWeight: FontWeight.w500,
        color: scheme.onSurface,
      ),
    );
  }

  Widget _buildSearchHistoryPanel() {
    final scheme = Theme.of(context).colorScheme;
    const gold = Color(0xFFF4C86A);
    const lavender = Color(0xFFB7A6FF);
    return ListenableBuilder(
      listenable: _historyStore,
      builder: (context, _) {
        final entries = _historyStore.entries;
        return ListView(
          padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(2, 0, 2, 14),
              child: Text(
                '一次搜索全部书源 · 支持标题、文件名与 #标签',
                style: TextStyle(
                  fontSize: 11.5,
                  color: scheme.onSurfaceVariant,
                ),
              ),
            ),
            if (entries.isNotEmpty) ...[
              Row(
                children: [
                  const Icon(Icons.history_rounded, size: 18, color: lavender),
                  const SizedBox(width: 7),
                  Text(
                    '搜索历史',
                    style: TextStyle(
                      fontSize: 14.5,
                      fontWeight: FontWeight.w600,
                      color: scheme.onSurface,
                    ),
                  ),
                  const Spacer(),
                  TextButton(
                    key: const ValueKey<String>('search-history-clear-all'),
                    onPressed: () => unawaited(_historyStore.clear()),
                    style: TextButton.styleFrom(
                      foregroundColor: scheme.onSurfaceVariant,
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      minimumSize: const Size(44, 36),
                      tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                      textStyle: const TextStyle(
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    child: const Text('清空'),
                  ),
                ],
              ),
              const SizedBox(height: 8),
              Container(
                decoration: BoxDecoration(
                  color: scheme.surfaceContainerHigh,
                  borderRadius: BorderRadius.circular(17),
                  border: Border.all(
                    color: scheme.outlineVariant.withAlpha(55),
                  ),
                ),
                clipBehavior: Clip.antiAlias,
                child: Column(
                  children: [
                    for (var i = 0; i < entries.length; i++) ...[
                      if (i > 0)
                        Divider(
                          height: 1,
                          indent: 38,
                          color: scheme.outlineVariant.withAlpha(45),
                        ),
                      InkWell(
                        key: ValueKey<String>('search-history-item-$i'),
                        onTap: () => _applySearchHistory(entries[i]),
                        child: SizedBox(
                          height: 49,
                          child: Padding(
                            padding: const EdgeInsets.only(left: 12, right: 4),
                            child: Row(
                              children: [
                                Icon(
                                  Icons.history_rounded,
                                  size: 17,
                                  color: scheme.onSurfaceVariant.withAlpha(165),
                                ),
                                const SizedBox(width: 9),
                                Expanded(
                                  child: _buildHistoryText(entries[i], scheme),
                                ),
                                Tooltip(
                                  message: '删除这条搜索历史',
                                  child: InkWell(
                                    key: ValueKey<String>(
                                      'search-history-delete-$i',
                                    ),
                                    borderRadius: BorderRadius.circular(16),
                                    onTap: () => unawaited(
                                      _historyStore.remove(entries[i]),
                                    ),
                                    child: SizedBox(
                                      width: 34,
                                      height: 34,
                                      child: Icon(
                                        Icons.close_rounded,
                                        size: 16,
                                        color: scheme.onSurfaceVariant,
                                      ),
                                    ),
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ),
                      ),
                    ],
                  ],
                ),
              ),
              const SizedBox(height: 12),
              Center(
                child: Text(
                  '搜索历史仅保存在本机，最多保留 12 条',
                  style: TextStyle(
                    fontSize: 10.8,
                    color: scheme.onSurfaceVariant.withAlpha(180),
                  ),
                ),
              ),
            ] else ...[
              const SizedBox(height: 46),
              Center(
                child: Container(
                  width: 82,
                  height: 82,
                  decoration: BoxDecoration(
                    shape: BoxShape.circle,
                    gradient: LinearGradient(
                      begin: Alignment.topLeft,
                      end: Alignment.bottomRight,
                      colors: [lavender.withAlpha(52), gold.withAlpha(16)],
                    ),
                    border: Border.all(color: lavender.withAlpha(55)),
                  ),
                  child: Stack(
                    alignment: Alignment.center,
                    children: [
                      const Icon(
                        Icons.manage_search_rounded,
                        size: 38,
                        color: lavender,
                      ),
                      Positioned(
                        right: 17,
                        top: 15,
                        child: Container(
                          width: 7,
                          height: 7,
                          decoration: const BoxDecoration(
                            color: gold,
                            shape: BoxShape.circle,
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 18),
              Center(
                child: Text(
                  '搜索你的漫画库',
                  style: TextStyle(
                    fontSize: 16,
                    fontWeight: FontWeight.w600,
                    color: scheme.onSurface,
                  ),
                ),
              ),
              const SizedBox(height: 8),
              Center(
                child: Text(
                  '支持标题、文件名与 #标签\n一次搜索全部书源',
                  textAlign: TextAlign.center,
                  style: TextStyle(
                    fontSize: 12.3,
                    height: 1.75,
                    color: scheme.onSurfaceVariant,
                  ),
                ),
              ),
              const SizedBox(height: 18),
              Center(
                child: Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    _buildHistoryHintChip('标题'),
                    _buildHistoryHintChip('文件名'),
                    _buildHistoryHintChip('#标签'),
                  ],
                ),
              ),
            ],
          ],
        );
      },
    );
  }

  Widget _buildHistoryHintChip(String label) {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
      decoration: BoxDecoration(
        color: scheme.surfaceContainerHighest.withAlpha(120),
        borderRadius: BorderRadius.circular(999),
        border: Border.all(color: scheme.outlineVariant.withAlpha(55)),
      ),
      child: Text(
        label,
        style: TextStyle(
          fontSize: 11.2,
          color: scheme.onSurfaceVariant,
          fontWeight: FontWeight.w500,
        ),
      ),
    );
  }

  Widget _buildCompactTagSearchHeader() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
      child: TextField(
        controller: _compactTagSearchCtrl,
        decoration: InputDecoration(
          hintText: '搜索标签',
          prefixIcon: const Icon(Icons.label_outline),
          suffixIcon: _compactTagQuery.isEmpty
              ? null
              : IconButton(
                  tooltip: '清除标签搜索',
                  icon: const Icon(Icons.close),
                  onPressed: () {
                    _compactTagSearchCtrl.clear();
                    setState(() => _compactTagQuery = '');
                  },
                ),
          isDense: true,
          filled: true,
          fillColor: Theme.of(context).colorScheme.surfaceContainerHighest,
          border: OutlineInputBorder(
            borderRadius: BorderRadius.circular(8),
            borderSide: BorderSide.none,
          ),
        ),
        onChanged: (value) => setState(() => _compactTagQuery = value),
      ),
    );
  }

  Widget _buildSourceList({
    VoidCallback? beforeBrowse,
    bool touchTargets = false,
  }) {
    return Column(
      children: [
        Builder(
          builder: (context) {
            final compact = isCompact(context);
            final useTouchActions = compact || touchTargets;
            final refreshAction = useTouchActions
                ? IconButton(
                    tooltip: '刷新书源',
                    constraints: const BoxConstraints(
                      minWidth: 48,
                      minHeight: 48,
                    ),
                    visualDensity: VisualDensity.standard,
                    onPressed: _refreshingSources
                        ? null
                        : () => _refreshSources(showFeedback: true),
                    icon: _refreshingSources
                        ? const SizedBox(
                            width: 18,
                            height: 18,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : const Icon(Icons.refresh),
                  )
                : Tooltip(
                    message: '重载书源列表与本机索引视图',
                    child: InkWell(
                      onTap: _refreshingSources
                          ? null
                          : () => _refreshSources(showFeedback: true),
                      borderRadius: BorderRadius.circular(4),
                      child: Padding(
                        padding: const EdgeInsets.all(2),
                        child: _refreshingSources
                            ? const SizedBox(
                                width: 14,
                                height: 14,
                                child: CircularProgressIndicator(
                                  strokeWidth: 2,
                                ),
                              )
                            : Icon(
                                Icons.refresh,
                                size: 18,
                                color: Theme.of(
                                  context,
                                ).colorScheme.onSurfaceVariant,
                              ),
                      ),
                    ),
                  );
            void openAdd() {
              final owner = beforeBrowse == null ? context : this.context;
              if (!owner.mounted) return;
              beforeBrowse?.call();
              showRchDialog(
                context: owner,
                builder: (c) => const AddSourceDialog(),
              );
            }

            final addAction = useTouchActions
                ? IconButton(
                    tooltip: '添加书源',
                    constraints: const BoxConstraints(
                      minWidth: 48,
                      minHeight: 48,
                    ),
                    visualDensity: VisualDensity.standard,
                    onPressed: openAdd,
                    icon: const Icon(Icons.add),
                  )
                : InkWell(
                    onTap: openAdd,
                    borderRadius: BorderRadius.circular(4),
                    child: Padding(
                      padding: const EdgeInsets.all(2),
                      child: Icon(
                        Icons.add,
                        size: 18,
                        color: Theme.of(context).colorScheme.onSurfaceVariant,
                      ),
                    ),
                  );
            Widget sourceButton(Widget child) => touchTargets
                ? SizedBox.square(dimension: 48, child: child)
                : child;

            return Padding(
              padding: EdgeInsets.symmetric(horizontal: compact ? 16 : 14),
              child: Row(
                children: [
                  if (!compact)
                    Text(
                      '书源',
                      style: TextStyle(
                        color: Theme.of(context).colorScheme.onSurfaceVariant,
                        fontSize: 12,
                      ),
                    ),
                  const Spacer(),
                  sourceButton(refreshAction),
                  sourceButton(addAction),
                ],
              ),
            );
          },
        ),
        const SizedBox(height: 4),
        Expanded(
          child: SourceTreePanel(
            beforeBrowse: beforeBrowse,
            onEditSource: (s) {
              final src = LibraryStore.instance.sourceById(s.sourceId);
              if (src != null && mounted) {
                beforeBrowse?.call();
                _showEditSource(src);
              }
            },
            onShowDetail: (s) {
              final src = LibraryStore.instance.sourceById(s.sourceId);
              if (src != null && mounted) {
                beforeBrowse?.call();
                _showSourceDetail(src, availability: s);
              }
            },
            onDeleteSource: (s) {
              final src = LibraryStore.instance.sourceById(s.sourceId);
              if (src != null && mounted) {
                beforeBrowse?.call();
                _deleteSource(src);
              }
            },
          ),
        ),
      ],
    );
  }

  /// 手动刷新书源视图（书源头部的 ⟳ 按钮）。
  ///
  /// 为什么需要：删除/新增书源后，只要**任何一个**投影没跟着更新（或者数据是被后台、
  /// 另一个窗口改动的），用户就只能重启应用才能看到正确结果——"删了没反应"。
  /// 这里给一个不重启的兜底：重载设备/书源树 → 从 SQLite 重载资料库 → 再按当前
  /// 书源列表恢复远程扫描状态。全部只读/重载，不写业务数据。
  Future<void> _refreshSources({bool showFeedback = false}) async {
    if (_refreshingSources) return;
    if (mounted) setState(() => _refreshingSources = true);
    final store = LibraryStore.instance;
    var failure = '';
    try {
      await store.load(force: true, persist: false);
      final catalog = LibraryCatalogStore.instance;
      await catalog.loadTree();
      // loadTree() catches its own errors and returns with loaded=false.
      // Do not report the refresh as successful when that projection failed.
      if (!catalog.loaded) {
        failure = '书源树加载失败';
      }
      await RemoteScanCoordinator.instance.restoreStatuses(store.sources);
    } catch (error) {
      // 不能再静默：刷新失败必须让用户**看见**，否则就是"点了没反应"。
      failure = '$error';
      debugPrint('[HomePage] refresh sources failed: $error');
    }
    final devices = LibraryCatalogStore.instance.devices.length;
    try {
      await appendScanDiag(
        failure.isEmpty
            ? 'sources_refreshed sources=${store.sources.length} devices=$devices'
            : 'sources_refresh_failed error=$failure',
      );
    } catch (_) {
      // Diagnostics must not hide the refresh result from the user.
    }
    if (!mounted) return;
    setState(() => _refreshingSources = false);
    if (failure.isNotEmpty) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text('刷新失败：$failure')));
    } else if (showFeedback) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(const SnackBar(content: Text('书源列表与本机索引视图已重载')));
    }
  }

  Widget _nav(
    IconData icon,
    String label,
    String s, {
    VoidCallback? beforeNavigate,
    bool touchTargets = false,
  }) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 1),
    child: ListTile(
      dense: !touchTargets,
      minTileHeight: touchTargets ? 48 : null,
      leading: Icon(icon, size: 20),
      title: Text(label, style: const TextStyle(fontSize: 14)),
      selected: _section == s,
      selectedTileColor: Theme.of(context).colorScheme.surfaceContainerHighest,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
      onTap: () {
        beforeNavigate?.call();
        _select(s);
      },
    ),
  );

  // ============================================================
  // 右侧内容区 —— 跨书源搜索（紧凑端独立搜索态；宽屏常驻搜索框）
  // ============================================================
  Widget _buildContent({bool windowsHeader = false}) {
    // 宽屏/平板常驻搜索：有关键词或标签时直接展示跨书源结果；空输入保留当前页。
    if (!_usesCompactHomeSearch && _hasEffectiveSearch) {
      return _buildGlobalResults();
    }
    return switch (_section) {
      'recent' => _buildLocalResults(LibraryStore.instance.recent, '最近阅读'),
      'stats' => _buildStats(),
      'source' =>
        _source == null
            ? (windowsHeader
                  ? const Center(child: Text('请打开页头导航选择一个书源'))
                  : isCompact(context)
                  ? _buildSourceList()
                  : const Center(child: Text('请从左侧选择一个书源')))
            : SourceBrowser(
                key: ValueKey(_source!.id),
                source: _source!,
                search: _textSearch,
                selectedTags: _tags,
              ),
      'tags' => _buildTagManager(windowsHeader: windowsHeader),
      'settings' => _buildSettings(),
      _ => const SizedBox(),
    };
  }

  // ---- 跨书源搜索结果 ----
  Widget _buildGlobalResults() {
    return GlobalSearchResults(
      query: _textSearch,
      tags: _tags,
      includeRemote: SyncManager.instance.crossDeviceSearch,
      onResultOpened: _recordCurrentSearchForHistory,
      onRemoveTag: _onRemoveTag,
      onClearSearch: _clearCrossSourceSearch,
    );
  }

  // ---- 本地视图结果（最近/最多） ----
  void _openComicDetails(BookSource source, String path, String title) {
    Navigator.of(context).push(
      MaterialPageRoute(
        builder: (_) =>
            BookDetailPage(source: source, path: path, title: title),
      ),
    );
  }

  /// 从完整的已索引书库中随机挑一本并打开。
  bool _hasReadableIndexedComics() {
    final catalog = LibraryCatalogStore.instance;
    if (!catalog.loaded) return false;
    return catalog.devices
        .expand((device) => device.sources)
        .any(
          (source) =>
              source.comicCount.toInt() > 0 &&
              source.hasLocalSource &&
              (source.status == 'read' || source.status == 'needs_network'),
        );
  }

  Future<void> _randomPickFrom() async {
    if (_randomPicking) return;
    setState(() => _randomPicking = true);
    try {
      final store = LibraryStore.instance;
      final pick = await RandomReadSelector.instance.pick(
        loadCandidates: LibraryCatalogStore.instance.randomCandidates,
        sourceById: store.sourceById,
        recentBookKeys: store.settings.recentRandomBookKeys,
        recordSelection: store.recordRandomSelection,
      );
      if (!mounted) return;
      if (pick == null) {
        var scanning = false;
        var discovered = 0;
        for (final source in store.sources) {
          final status = RemoteScanCoordinator.instance
              .statusFor(source.id)
              .value;
          if (status == null) continue;
          final active = status.status.trim().toLowerCase();
          if (active == 'running' || active == 'queued') {
            scanning = true;
            discovered = status.discoveredBooks > discovered
                ? status.discoveredBooks
                : discovered;
          }
        }
        final message = scanning
            ? (discovered > 0
                  ? '书源首次扫描进行中：已发现 $discovered 本，请稍后再点随机一本'
                  : '书源正在扫描目录，首次扫描完成前暂无可随机阅读的漫画，请稍后再试')
            : '索引中没有可随机阅读的漫画，请先添加书源并等待扫描完成';
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text(message)));
        return;
      }
      await openBook(context, pick.source, pick.path, pick.title);
    } finally {
      if (mounted) setState(() => _randomPicking = false);
    }
  }

  Widget _buildCompactEmptyState({
    required IconData icon,
    required String title,
    required String message,
    required String actionLabel,
    required VoidCallback onAction,
  }) {
    final theme = Theme.of(context);
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(24),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 360),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(icon, size: 40, color: theme.colorScheme.primary),
              const SizedBox(height: 12),
              Text(
                title,
                textAlign: TextAlign.center,
                style: theme.textTheme.titleMedium,
              ),
              const SizedBox(height: 8),
              Text(
                message,
                textAlign: TextAlign.center,
                style: theme.textTheme.bodyMedium?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
              const SizedBox(height: 16),
              FilledButton.icon(
                style: FilledButton.styleFrom(minimumSize: const Size(0, 48)),
                onPressed: onAction,
                icon: const Icon(Icons.arrow_forward),
                label: Text(actionLabel),
              ),
            ],
          ),
        ),
      ),
    );
  }

  bool _canPresentFreshLocalSource(BuildContext context) =>
      !kIsWeb &&
      (defaultTargetPlatform == TargetPlatform.windows ||
          (defaultTargetPlatform == TargetPlatform.android &&
              resolveLayoutProfile(context).tablet)) &&
      _section == 'recent' &&
      !_hasEffectiveSearch &&
      !(_usesCompactHomeSearch && _compactSearchOpen) &&
      !_refreshingSources &&
      _textSearch.trim().isEmpty &&
      _tagDraft.trim().isEmpty &&
      _tags.isEmpty &&
      LibraryStore.instance.loaded &&
      LibraryStore.instance.sources.isEmpty &&
      LibraryStore.instance.recent.isEmpty &&
      LibraryCatalogStore.instance.loaded &&
      LibraryCatalogStore.instance.loadError == null &&
      LibraryCatalogStore.instance.devices.isEmpty;

  Widget _withFreshLocalSourceOffer(Widget Function() fallback) {
    if (!_canPresentFreshLocalSource(context)) return fallback();
    return ListenableBuilder(
      listenable: LibraryCatalogStore.instance,
      builder: (context, _) {
        if (!_canPresentFreshLocalSource(context)) return fallback();
        return _buildCompactEmptyState(
          icon: Icons.create_new_folder_outlined,
          title: '还没有书源',
          message: '添加本地漫画文件夹，开始建立书库。',
          actionLabel: '添加本地书源',
          onAction: () => unawaited(_openFreshLocalSource()),
        );
      },
    );
  }

  Future<void> _openFreshLocalSource() async {
    if (!mounted ||
        _openingFreshLocalSource ||
        ModalRoute.of(context)?.isCurrent != true ||
        !_canPresentFreshLocalSource(context)) {
      return;
    }
    _openingFreshLocalSource = true;
    try {
      await showRchDialog<void>(
        context: context,
        builder: (_) => const AddSourceDialog(initialType: 'local'),
      );
    } finally {
      _openingFreshLocalSource = false;
    }
  }

  Widget _buildCompactRecentResults(List<ReadRecord> records) {
    if (records.isEmpty) {
      return _buildUnfilteredCompactRecentEmpty();
    }

    final ordered = List<ReadRecord>.of(records)
      ..sort((a, b) {
        final byReadTime = b.lastReadAt.compareTo(a.lastReadAt);
        return byReadTime != 0 ? byReadTime : a.title.compareTo(b.title);
      });
    final latest = ordered.first;
    final history = ordered.skip(1).toList();

    return CustomScrollView(
      key: const PageStorageKey<String>('compact-recent'),
      slivers: [
        SliverPadding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
          sliver: SliverToBoxAdapter(
            child: _buildCompactContinueReadingCard(latest),
          ),
        ),
        if (history.isNotEmpty)
          SliverToBoxAdapter(
            child: Padding(
              padding: const EdgeInsets.fromLTRB(16, 8, 8, 0),
              child: Row(
                children: [
                  Text('阅读历史', style: Theme.of(context).textTheme.titleSmall),
                  const Spacer(),
                  TextButton.icon(
                    key: const ValueKey('compact-random-book-button'),
                    onPressed: _randomPicking ? null : _randomPickFrom,
                    icon: _randomPicking
                        ? const SizedBox(
                            width: 18,
                            height: 18,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : const Icon(Icons.casino_outlined, size: 18),
                    label: Text(_randomPicking ? '正在挑选…' : '随机一本'),
                  ),
                ],
              ),
            ),
          ),
        if (history.isNotEmpty)
          SliverPadding(
            padding: const EdgeInsets.all(16),
            sliver: SliverGrid(
              gridDelegate: comicPosterGridDelegate(
                context,
                maxCrossAxisExtent: 180,
                childAspectRatio: 0.66,
                mobileCoverAspectRatio: 0.66,
                crossAxisSpacing: 12,
                mainAxisSpacing: 12,
                mobileHorizontalPadding: 32,
              ),
              delegate: SliverChildBuilderDelegate(
                (context, index) =>
                    _buildCompactRecentHistoryCard(history[index]),
                childCount: history.length,
              ),
            ),
          ),
      ],
    );
  }

  Widget _buildCompactContinueReadingCard(ReadRecord record) {
    final theme = Theme.of(context);
    final source = LibraryStore.instance.sourceById(record.sourceId);
    final canRead = source != null && !source.remoteOnly;
    void details() {
      if (source != null) {
        _openComicDetails(source, record.path, record.title);
      }
    }

    final coverWidth = (MediaQuery.sizeOf(context).width * 0.24)
        .clamp(72.0, 96.0)
        .toDouble();
    final cover = source == null
        ? DecoratedBox(
            decoration: BoxDecoration(
              color: theme.colorScheme.surfaceContainerHighest,
            ),
            child: Icon(
              Icons.menu_book_outlined,
              color: theme.colorScheme.onSurfaceVariant,
            ),
          )
        : ComicCover(source: source, path: record.path);
    final favoriteCover = TagRepository.instance.isFavoriteBook(record.key)
        ? Stack(
            fit: StackFit.expand,
            children: [
              cover,
              const Positioned(
                left: 6,
                top: 6,
                child: FavoriteBookmarkBadge(size: 22),
              ),
            ],
          )
        : cover;

    return comicDetailContextMenu(
      context,
      onDetails: details,
      child: GestureDetector(
        behavior: HitTestBehavior.translucent,
        onLongPress: () => showComicDetailPrompt(context, onDetails: details),
        child: Card(
          clipBehavior: Clip.antiAlias,
          child: Padding(
            padding: const EdgeInsets.all(12),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.center,
              children: [
                ClipRRect(
                  borderRadius: BorderRadius.circular(8),
                  child: SizedBox(
                    width: coverWidth,
                    child: AspectRatio(aspectRatio: 0.66, child: favoriteCover),
                  ),
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '上次阅读',
                        style: theme.textTheme.labelLarge?.copyWith(
                          color: theme.colorScheme.primary,
                        ),
                      ),
                      const SizedBox(height: 4),
                      Text(
                        record.title,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: theme.textTheme.titleMedium,
                      ),
                      const SizedBox(height: 4),
                      Text(
                        '读到第 ${record.lastPage + 1} 页 · 看过 ${record.readCount} 次',
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: theme.textTheme.bodySmall?.copyWith(
                          color: theme.colorScheme.onSurfaceVariant,
                        ),
                      ),
                      const SizedBox(height: 10),
                      SizedBox(
                        width: double.infinity,
                        height: 48,
                        child: FilledButton.icon(
                          onPressed: canRead
                              ? () => openBook(
                                  context,
                                  source,
                                  record.path,
                                  record.title,
                                )
                              : null,
                          icon: const Icon(Icons.menu_book_outlined),
                          label: Text(canRead ? '继续阅读' : '书源不可用'),
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildCompactRecentHistoryCard(ReadRecord record) {
    final source = LibraryStore.instance.sourceById(record.sourceId);
    if (source == null) {
      final theme = Theme.of(context);
      return Card(
        child: Column(
          children: [
            Expanded(
              child: Center(
                child: Icon(
                  Icons.menu_book_outlined,
                  color: theme.colorScheme.onSurfaceVariant,
                  size: 36,
                ),
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(6, 5, 6, 6),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    record.title,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.labelSmall,
                  ),
                  Text(
                    '读到 ${record.lastPage + 1} 页 · 看过 ${record.readCount} 次',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.bodySmall,
                  ),
                ],
              ),
            ),
          ],
        ),
      );
    }

    void details() {
      Navigator.of(context).push(
        MaterialPageRoute(
          builder: (_) => BookDetailPage(
            source: source,
            path: record.path,
            title: record.title,
          ),
        ),
      );
    }

    return comicDetailContextMenu(
      context,
      onDetails: details,
      child: ComicCard(
        source: source,
        path: record.path,
        title: record.title,
        subtitle: '读到 ${record.lastPage + 1} 页 · 看过 ${record.readCount} 次',
        isFavorite: TagRepository.instance.isFavoriteBook(record.key),
        onTap: comicTapHandler(
          context,
          canRead: !source.remoteOnly,
          onRead: () => openBook(context, source, record.path, record.title),
          onDetails: details,
          onDesktopTap: details,
        ),
        onLongPress: () => showComicDetailPrompt(context, onDetails: details),
      ),
    );
  }

  Widget _buildUnfilteredCompactRecentEmpty() {
    if (!LibraryCatalogStore.instance.loaded) {
      return _buildCompactEmptyState(
        icon: Icons.help_outline,
        title: '暂无法确认书库状态',
        message: '查看书源状态后，再选择下一步。',
        actionLabel: '查看书源',
        onAction: () => _onCompactNav(3),
      );
    }
    if (_hasReadableIndexedComics()) {
      return _buildCompactEmptyState(
        icon: Icons.menu_book_outlined,
        title: '还没有阅读记录',
        message: '从已索引的可读漫画中随机挑一本开始。',
        actionLabel: '随机一本',
        onAction: _randomPickFrom,
      );
    }
    return _buildCompactEmptyState(
      icon: Icons.add_to_photos_outlined,
      title: '还没有可读漫画',
      message: '添加书源并完成索引后，就能从这里开始阅读。',
      actionLabel: '添加书源',
      onAction: () => _onCompactNav(3),
    );
  }

  Widget _buildLocalResults(List<ReadRecord> records, String title) {
    var list = records;
    final store = LibraryStore.instance;
    final searchActive = !_usesCompactHomeSearch && _hasEffectiveSearch;
    if (searchActive && _textSearch.isNotEmpty) {
      final q = _textSearch.toLowerCase();
      list = list.where((r) => r.title.toLowerCase().contains(q)).toList();
    }
    if (searchActive && _tags.isNotEmpty) {
      list = list.where((r) {
        final key = bookKeyOf(r.sourceType, r.sourceId, r.path);
        final m = store.metas[key] ?? store.metas['${r.sourceId}|${r.path}'];
        final assigned = <String>{
          ...?m?.tags,
          ...?m?.metaTags,
          ...store.tags.tagsForBook(key),
        };
        return _tags.every(assigned.contains);
      }).toList();
    }
    if (_usesCompactHomeSearch && _section == 'recent') {
      return _buildCompactRecentResults(list);
    }
    final showContinue =
        !kIsWeb &&
        _section == 'recent' &&
        showWideContinueReading(
          defaultTargetPlatform,
          tablet: resolveLayoutProfile(context).tablet,
          unfiltered:
              _textSearch.trim().isEmpty &&
              _tags.isEmpty &&
              _tagDraft.trim().isEmpty,
        );
    final latest = showContinue
        ? latestReadable(
            list,
            compareFreshness: (a, b) => a.lastReadAt.compareTo(b.lastReadAt),
            canRead: (r) => store.sourceById(r.sourceId)?.remoteOnly == false,
          )
        : null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 14, 16, 4),
          child: Row(
            children: [
              if (!_usesCompactHomeSearch)
                Text(
                  title,
                  style: const TextStyle(
                    fontSize: 18,
                    fontWeight: FontWeight.bold,
                  ),
                ),
              const Spacer(),
              TextButton.icon(
                onPressed: _randomPicking ? null : _randomPickFrom,
                icon: _randomPicking
                    ? const SizedBox(
                        width: 18,
                        height: 18,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.casino_outlined, size: 18),
                label: Text(_randomPicking ? '正在挑选…' : '随机一本'),
              ),
            ],
          ),
        ),
        if (latest != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 4),
            child: Builder(
              builder: (cardContext) {
                final latestSource = store.sourceById(latest.sourceId);
                void details() {
                  if (latestSource != null) {
                    _openComicDetails(latestSource, latest.path, latest.title);
                  }
                }

                return comicDetailContextMenu(
                  cardContext,
                  onDetails: details,
                  child: GestureDetector(
                    behavior: HitTestBehavior.translucent,
                    onLongPress: () =>
                        showComicDetailPrompt(cardContext, onDetails: details),
                    child: WideContinueReading(
                      title: latest.title,
                      page: latest.lastPage + 1,
                      onOpen: () {
                        if (latestSource == null || latestSource.remoteOnly) {
                          return;
                        }
                        openBook(
                          context,
                          latestSource,
                          latest.path,
                          latest.title,
                        );
                      },
                    ),
                  ),
                );
              },
            ),
          ),
        Expanded(
          child: list.isEmpty
              ? _withFreshLocalSourceOffer(
                  () => Center(
                    child: Text(
                      '当前列表暂无记录\n可点“随机一本”从已索引书库阅读',
                      textAlign: TextAlign.center,
                      style: TextStyle(
                        color: Theme.of(context).colorScheme.onSurfaceVariant,
                      ),
                    ),
                  ),
                )
              : GridView.builder(
                  key: _usesCompactHomeSearch
                      ? const PageStorageKey<String>('compact-recent')
                      : null,
                  padding: const EdgeInsets.all(16),
                  gridDelegate: comicPosterGridDelegate(
                    context,
                    maxCrossAxisExtent: 180,
                    childAspectRatio: 0.66,
                    mobileCoverAspectRatio: 0.66,
                    crossAxisSpacing: 12,
                    mainAxisSpacing: 12,
                    mobileHorizontalPadding: 32,
                  ),
                  itemCount: list.length,
                  itemBuilder: (c, i) {
                    final r = list[i];
                    final s = store.sourceById(r.sourceId);
                    if (s == null) return const SizedBox();
                    void details() {
                      Navigator.of(c).push(
                        MaterialPageRoute(
                          builder: (_) => BookDetailPage(
                            source: s,
                            path: r.path,
                            title: r.title,
                          ),
                        ),
                      );
                    }

                    return comicDetailContextMenu(
                      c,
                      onDetails: details,
                      child: ComicCard(
                        source: s,
                        path: r.path,
                        title: r.title,
                        subtitle:
                            '读到 ${r.lastPage + 1} 页 · 看过 ${r.readCount} 次',
                        isFavorite: TagRepository.instance.isFavoriteBook(
                          r.key,
                        ),
                        onTap: comicTapHandler(
                          c,
                          canRead: !s.remoteOnly,
                          onRead: () => openBook(c, s, r.path, r.title),
                          onDetails: details,
                          onDesktopTap: details,
                        ),
                        onLongPress: isCompact(c)
                            ? () => showComicDetailPrompt(c, onDetails: details)
                            : null,
                      ),
                    );
                  },
                ),
        ),
      ],
    );
  }

  // ============================================================
  // 阅读统计（最多阅读的漫画/系列/标签/作者/类别，各 Top10）
  // ============================================================
  /// 聚合某个元数据字段的阅读次数：{字段值: 总阅读次数}。
  Map<String, int> _aggMetaStats(String Function(BookMeta) pick) {
    final store = LibraryStore.instance;
    final m = <String, int>{};
    for (final r in store.records.values) {
      if (r.readCount <= 0) continue;
      final meta = store.metas[r.key];
      if (meta == null) continue;
      final v = pick(meta).trim();
      if (v.isEmpty) continue;
      m[v] = (m[v] ?? 0) + r.readCount;
    }
    return m;
  }

  /// 跳转到标签管理，并直接打开对应标签的详情。
  void _gotoTag(String tag) => setState(() {
    _section = 'tags';
    _detailTag = tag;
    _tagDetailFutureKey = null;
    _tagDetailFuture = null;
    _textSearch = '';
    _tags.clear();
    _tagDraft = '';
    _searchCtrl.clear();
  });

  Widget _buildStats() {
    final store = LibraryStore.instance;
    // (名称, 阅读次数, 关联记录[漫画维度，用于跳书详情页])
    List<(String, int, ReadRecord?)> rows = [];
    switch (_statsDim) {
      case '漫画':
        rows = store.mostRead
            .take(10)
            .map((r) => (r.title, r.readCount, r))
            .toList();
      case '系列':
        final series = _aggMetaStats((m) => m.series).entries.toList()
          ..sort((a, b) => b.value.compareTo(a.value));
        rows = series.take(10).map((e) => (e.key, e.value, null)).toList();
      case '标签':
        rows = store
            .tagStats()
            .where((s) => s.$3 > 0)
            .take(10)
            .map((s) => (s.$1, s.$3, null))
            .toList();
      case '作者':
        final authors = _aggMetaStats((m) => m.author).entries.toList()
          ..sort((a, b) => b.value.compareTo(a.value));
        rows = authors.take(10).map((e) => (e.key, e.value, null)).toList();
      case '类别':
        final genres = _aggMetaStats((m) => m.genre).entries.toList()
          ..sort((a, b) => b.value.compareTo(a.value));
        rows = genres.take(10).map((e) => (e.key, e.value, null)).toList();
    }

    final dimensions = const ['漫画', '系列', '标签', '作者', '类别'];
    final compactDimSwitch = SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: Row(
        children: [
          for (final dimension in dimensions)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: ChoiceChip(
                key: ValueKey<String>('compact-stats-dimension-$dimension'),
                label: Text(dimension),
                selected: _statsDim == dimension,
                onSelected: (selected) {
                  if (selected) setState(() => _statsDim = dimension);
                },
              ),
            ),
        ],
      ),
    );
    final dimSwitch = SegmentedButton<String>(
      style: const ButtonStyle(visualDensity: VisualDensity.compact),
      showSelectedIcon: false,
      segments: const [
        ButtonSegment(value: '漫画', label: Text('漫画')),
        ButtonSegment(value: '系列', label: Text('系列')),
        ButtonSegment(value: '标签', label: Text('标签')),
        ButtonSegment(value: '作者', label: Text('作者')),
        ButtonSegment(value: '类别', label: Text('类别')),
      ],
      selected: {_statsDim},
      onSelectionChanged: (v) => setState(() => _statsDim = v.first),
    );
    // 窄屏（手机）：标题独占一行，维度切换横滑，避免 5 段 SegmentedButton 溢出；
    // 宽屏（桌面/平板）：标题与切换条同行。
    final header = isCompact(context)
        ? compactDimSwitch
        : Row(
            children: [
              const Text(
                '阅读统计',
                style: TextStyle(fontSize: 18, fontWeight: FontWeight.bold),
              ),
              const Spacer(),
              dimSwitch,
            ],
          );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 14, 16, 4),
          child: header,
        ),
        Expanded(
          child: rows.isEmpty && isCompact(context)
              ? _buildCompactEmptyState(
                  icon: Icons.analytics_outlined,
                  title: '暂无统计',
                  message: '开始阅读后，这里会显示现有阅读次数和标签统计。',
                  actionLabel: '去书源',
                  onAction: () => _onCompactNav(3),
                )
              : rows.isEmpty
              ? Center(
                  child: Text(
                    '暂无统计\n去书源里打开一些漫画吧',
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.onSurfaceVariant,
                    ),
                  ),
                )
              : ListView.separated(
                  key: isCompact(context)
                      ? PageStorageKey<String>('compact-stats-$_statsDim')
                      : null,
                  padding: const EdgeInsets.fromLTRB(16, 8, 16, 16),
                  itemCount: rows.length,
                  separatorBuilder: (_, _) => const Divider(height: 1),
                  itemBuilder: (c, i) {
                    final (name, count, rec) = rows[i];
                    final medal = i < 3 ? ['🥇', '🥈', '🥉'][i] : '${i + 1}.';
                    final comicRecord = _statsDim == '漫画' ? rec : null;
                    final isComic = comicRecord != null;
                    final source = comicRecord == null
                        ? null
                        : store.sourceById(comicRecord.sourceId);
                    void details() {
                      final record = comicRecord;
                      final bookSource = source;
                      if (record == null || bookSource == null) return;
                      Navigator.of(c).push(
                        MaterialPageRoute(
                          builder: (_) => BookDetailPage(
                            source: bookSource,
                            path: record.path,
                            title: record.title,
                          ),
                        ),
                      );
                    }

                    void readComic() {
                      final record = comicRecord;
                      final bookSource = source;
                      if (record == null || bookSource == null) {
                        details();
                        return;
                      }
                      openBook(c, bookSource, record.path, record.title);
                    }

                    final tile = ListTile(
                      dense: true,
                      leading: SizedBox(
                        width: 34,
                        child: Text(
                          medal,
                          style: const TextStyle(fontSize: 15),
                        ),
                      ),
                      title: Text(
                        name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                      subtitle: Text(
                        '共阅读 $count 次',
                        style: const TextStyle(fontSize: 12),
                      ),
                      trailing: const Icon(Icons.chevron_right, size: 18),
                      onTap: isComic
                          ? comicTapHandler(
                              c,
                              canRead: source != null && !source.remoteOnly,
                              onRead: readComic,
                              onDetails: details,
                              onDesktopTap: details,
                            )
                          : () => _gotoTag(name),
                      onLongPress: isComic && isCompact(c)
                          ? () => showComicDetailPrompt(c, onDetails: details)
                          : null,
                    );
                    return isComic
                        ? comicDetailContextMenu(
                            c,
                            onDetails: details,
                            child: tile,
                          )
                        : tile;
                  },
                ),
        ),
      ],
    );
  }

  // 筛选条件条

  // ============================================================
  // 书源编辑/详情/删除
  // ============================================================
  void _showEditSource(BookSource src) {
    final nameCtrl = TextEditingController(text: src.name),
        urlCtrl = TextEditingController(text: src.url ?? ''),
        userCtrl = TextEditingController(text: src.username ?? ''),
        passCtrl = TextEditingController(text: src.password ?? ''),
        portCtrl = TextEditingController(text: src.port?.toString() ?? ''),
        pathCtrl = TextEditingController(text: src.path),
        noteCtrl = TextEditingController(text: src.note),
        tokenCtrl = TextEditingController(text: src.refreshToken ?? ''),
        appKeyCtrl = TextEditingController(text: src.clientId ?? ''),
        secretCtrl = TextEditingController(text: src.clientSecret ?? ''),
        rootIdCtrl = TextEditingController(text: src.rootId ?? ''),
        cookieCtrl = TextEditingController(text: src.cookie ?? '');
    final privateKeyCtrl = TextEditingController(text: src.privateKey ?? '');
    final keyPassphraseCtrl = TextEditingController(
      text: src.privateKeyPassphrase ?? '',
    );
    final hasPrivateKey = ValueNotifier<bool>(privateKeyCtrl.text.isNotEmpty);
    final sftpAuthMethod = ValueNotifier<String>(src.effectiveSftpAuthMethod);
    showRchDialog(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('编辑书源: ${src.name}'),
        content: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              _fd('名称', nameCtrl),
              if (src.isWebDav) ...[
                _fd('服务器地址', urlCtrl),
                _fd('用户名', userCtrl),
                _fdPw('密码', passCtrl),
                _fd('初始路径', pathCtrl),
              ] else if (src.isSftp) ...[
                _fd('Server address', urlCtrl),
                _fd('Port (default 22)', portCtrl),
                _fd('Username', userCtrl),
                ValueListenableBuilder<String>(
                  valueListenable: sftpAuthMethod,
                  builder: (context, method, _) =>
                      DropdownButtonFormField<String>(
                        initialValue: method,
                        decoration: const InputDecoration(
                          labelText: 'Authentication method',
                          border: OutlineInputBorder(),
                          isDense: true,
                        ),
                        items: const [
                          DropdownMenuItem(
                            value: 'password',
                            child: Text('Password'),
                          ),
                          DropdownMenuItem(
                            value: 'privateKey',
                            child: Text('Private key'),
                          ),
                        ],
                        onChanged: (value) {
                          if (value == null) return;
                          if (value == 'password') {
                            privateKeyCtrl.clear();
                            keyPassphraseCtrl.clear();
                            hasPrivateKey.value = false;
                          } else {
                            passCtrl.clear();
                          }
                          sftpAuthMethod.value = value;
                        },
                      ),
                ),
                ValueListenableBuilder<String>(
                  valueListenable: sftpAuthMethod,
                  builder: (context, method, _) {
                    if (method == 'password') {
                      return _fdPw('Password', passCtrl);
                    }
                    return Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        ValueListenableBuilder<bool>(
                          valueListenable: hasPrivateKey,
                          builder: (context, hasKey, _) => OutlinedButton.icon(
                            onPressed: () async {
                              try {
                                final file = await openFile(
                                  acceptedTypeGroups: const [
                                    XTypeGroup(
                                      label: 'OpenSSH private key',
                                      extensions: ['key', 'pem'],
                                    ),
                                  ],
                                );
                                if (file == null || !ctx.mounted) return;
                                final value = await file.readAsString();
                                if (!ctx.mounted) return;
                                if (value.trim().isEmpty) {
                                  ScaffoldMessenger.of(ctx).showSnackBar(
                                    const SnackBar(
                                      content: Text(
                                        'Private key file is empty',
                                      ),
                                    ),
                                  );
                                  return;
                                }
                                privateKeyCtrl.text = value;
                                hasPrivateKey.value = true;
                              } catch (error) {
                                if (ctx.mounted) {
                                  ScaffoldMessenger.of(ctx).showSnackBar(
                                    SnackBar(
                                      content: Text(
                                        'Could not read private key: $error',
                                      ),
                                    ),
                                  );
                                }
                              }
                            },
                            icon: const Icon(Icons.key),
                            label: Text(
                              hasKey
                                  ? 'Private key imported'
                                  : 'Import OpenSSH private key',
                            ),
                          ),
                        ),
                        ValueListenableBuilder<bool>(
                          valueListenable: hasPrivateKey,
                          builder: (context, hasKey, _) => hasKey
                              ? TextButton.icon(
                                  onPressed: () {
                                    privateKeyCtrl.clear();
                                    hasPrivateKey.value = false;
                                  },
                                  icon: const Icon(Icons.delete_outline),
                                  label: const Text('Remove private key'),
                                )
                              : const SizedBox.shrink(),
                        ),
                        _fdPw(
                          'Private key passphrase (optional)',
                          keyPassphraseCtrl,
                        ),
                      ],
                    );
                  },
                ),
                _fd('Initial path (default /)', pathCtrl),
              ] else if (src.isBaidu) ...[
                _fd('根目录(默认/)', pathCtrl),
                _fdPw('refresh_token', tokenCtrl),
                _fd('AppKey(必填)', appKeyCtrl),
                _fdPw('SecretKey(必填)', secretCtrl),
              ] else if (src.is115) ...[
                _fd('根文件夹 ID(留空=网盘根目录)', rootIdCtrl),
                OutlinedButton.icon(
                  onPressed: () async {
                    // 与「添加书源」同一入口：浏览网盘目录树，选中的 cid 自动填回。
                    try {
                      final choice = await _pick115RootFolder(
                        context: ctx,
                        cookie: cookieCtrl.text,
                        currentRootId: rootIdCtrl.text,
                      );
                      if (choice != null && ctx.mounted) {
                        rootIdCtrl.text = choice.id;
                      }
                    } catch (error) {
                      if (ctx.mounted) {
                        ScaffoldMessenger.of(ctx).showSnackBar(
                          SnackBar(content: Text('浏览 115 文件夹失败：$error')),
                        );
                      }
                    }
                  },
                  icon: const Icon(Icons.folder_open, size: 18),
                  label: const Text('选择文件夹（自动填根文件夹 ID）'),
                ),
                const SizedBox(height: 6),
                OutlinedButton.icon(
                  onPressed: () async {
                    final cookie = await scanCloud115Cookie(ctx);
                    if (cookie != null && ctx.mounted) cookieCtrl.text = cookie;
                  },
                  icon: const Icon(Icons.qr_code_2, size: 18),
                  label: const Text('重新扫码获取 Cookie'),
                ),
                const SizedBox(height: 8),
                _fdPw('Cookie（115 网页扫码或 F12 复制）', cookieCtrl),
                _fdPw('refresh_token（官方模式，可选）', tokenCtrl),
                _fd('APP ID（官方模式必填）', appKeyCtrl),
              ] else if (src.isQuark) ...[
                _fd('根文件夹 ID', rootIdCtrl),
                OutlinedButton.icon(
                  onPressed: () async {
                    try {
                      final cookie = await scanQuarkCookie(
                        ctx,
                        onError: (message) {
                          if (ctx.mounted) {
                            ScaffoldMessenger.of(
                              ctx,
                            ).showSnackBar(SnackBar(content: Text(message)));
                          }
                        },
                      );
                      if (cookie != null && ctx.mounted) {
                        cookieCtrl.text = cookie;
                      }
                    } catch (error) {
                      if (ctx.mounted) {
                        ScaffoldMessenger.of(ctx).showSnackBar(
                          SnackBar(content: Text('夸克扫码失败：$error')),
                        );
                      }
                    }
                  },
                  icon: const Icon(Icons.qr_code_2, size: 18),
                  label: const Text('扫码获取 Cookie（无需 F12）'),
                ),
                _fdPw('Cookie（可扫码自动填入）', cookieCtrl),
                OutlinedButton.icon(
                  onPressed: () async {
                    try {
                      final choice = await _pickQuarkRootFolder(
                        context: ctx,
                        cookie: cookieCtrl.text,
                        currentRootId: rootIdCtrl.text,
                      );
                      if (choice != null && ctx.mounted) {
                        rootIdCtrl.text = choice.id;
                      }
                    } catch (error) {
                      if (ctx.mounted) {
                        ScaffoldMessenger.of(ctx).showSnackBar(
                          SnackBar(content: Text('浏览夸克文件夹失败：$error')),
                        );
                      }
                    }
                  },
                  icon: const Icon(Icons.folder_open, size: 18),
                  label: const Text('选择文件夹（自动填根文件夹 ID）'),
                ),
              ] else if (src.isMobile139) ...[
                _fd('根文件夹 ID（默认 /）', rootIdCtrl),
                OutlinedButton.icon(
                  onPressed: () async {
                    try {
                      final auth = await scanMobile139Login(
                        ctx,
                        onError: (message) {
                          if (ctx.mounted) {
                            ScaffoldMessenger.of(
                              ctx,
                            ).showSnackBar(SnackBar(content: Text(message)));
                          }
                        },
                      );
                      if (auth != null && ctx.mounted) {
                        cookieCtrl.text = auth;
                        ScaffoldMessenger.of(ctx).showSnackBar(
                          const SnackBar(content: Text('移动云盘登录成功')),
                        );
                      }
                    } catch (error) {
                      if (ctx.mounted) {
                        ScaffoldMessenger.of(ctx).showSnackBar(
                          SnackBar(content: Text('移动云盘扫码失败：$error')),
                        );
                      }
                    }
                  },
                  icon: const Icon(Icons.qr_code_2, size: 18),
                  label: const Text('重新扫码登录（中国移动云盘 App）'),
                ),
                const SizedBox(height: 6),
                OutlinedButton.icon(
                  onPressed: () async {
                    try {
                      final choice = await _pickMobile139RootFolder(
                        context: ctx,
                        authorization: cookieCtrl.text,
                        currentRootId: rootIdCtrl.text,
                      );
                      if (choice != null && ctx.mounted) {
                        rootIdCtrl.text = choice.id;
                      }
                    } catch (error) {
                      if (ctx.mounted) {
                        ScaffoldMessenger.of(ctx).showSnackBar(
                          SnackBar(content: Text('浏览移动云盘文件夹失败：$error')),
                        );
                      }
                    }
                  },
                  icon: const Icon(Icons.folder_open, size: 18),
                  label: const Text('选择文件夹（自动填根文件夹 ID）'),
                ),
              ] else if (src.isSmb) ...[
                _fd('服务器地址', urlCtrl),
                _fd('SMB端口(默认445)', portCtrl),
                _fd('共享名/初始目录', pathCtrl),
                _fd('用户名（可选）', userCtrl),
                _fdPw('密码（可选）', passCtrl),
              ] else
                _fd('目录路径', pathCtrl),
              _fd('备注', noteCtrl),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () async {
              var port = src.isSftp || src.isSmb
                  ? int.tryParse(portCtrl.text.trim())
                  : null;
              var updatedUrl = urlCtrl.text.trim();
              var updatedPath = pathCtrl.text.trim();
              if (src.isSmb) {
                final smbPort = portCtrl.text.trim().isEmpty ? 445 : port;
                if (smbPort == null || smbPort < 1 || smbPort > 65535) {
                  ScaffoldMessenger.of(ctx).showSnackBar(
                    const SnackBar(content: Text('SMB 端口必须是 1 到 65535 之间的数字')),
                  );
                  return;
                }
                late final SmbSourceConfig config;
                if (updatedPath.startsWith(r'\\')) {
                  final legacy = SmbSourceConfig.parseLegacyUnc(updatedPath);
                  if (updatedUrl.isNotEmpty &&
                      updatedUrl.toLowerCase() != legacy.server.toLowerCase()) {
                    ScaffoldMessenger.of(ctx).showSnackBar(
                      const SnackBar(content: Text('服务器地址与 UNC 路径中的服务器不一致')),
                    );
                    return;
                  }
                  config = SmbSourceConfig(
                    server: legacy.server,
                    port: smbPort,
                    share: legacy.share,
                    rootPath: legacy.rootPath,
                  );
                } else {
                  config = SmbSourceConfig.fromSource(
                    BookSource(
                      id: src.id,
                      type: 'smb',
                      name: nameCtrl.text.trim(),
                      url: updatedUrl,
                      port: smbPort,
                      path: updatedPath,
                    ),
                  );
                }
                updatedUrl = config.server;
                updatedPath = config.canonicalPath;
                port = config.port;
                await verifySmbSource(
                  BookSource(
                    id: src.id,
                    type: 'smb',
                    name: nameCtrl.text.trim(),
                    url: updatedUrl,
                    port: port,
                    path: updatedPath,
                    username: userCtrl.text.trim().isEmpty
                        ? null
                        : userCtrl.text.trim(),
                    password: passCtrl.text.isEmpty ? null : passCtrl.text,
                  ),
                );
              }
              String? verifiedSftpFingerprint;
              String? verifiedSftpEndpoint;
              if (src.isSftp) {
                final method = sftpAuthMethod.value;
                if (userCtrl.text.trim().isEmpty ||
                    (method == 'password' && passCtrl.text.isEmpty) ||
                    (method == 'privateKey' && privateKeyCtrl.text.isEmpty)) {
                  if (!ctx.mounted) return;
                  ScaffoldMessenger.of(ctx).showSnackBar(
                    const SnackBar(
                      content: Text(
                        'Enter a username and credentials for the selected SFTP method',
                      ),
                    ),
                  );
                  return;
                }
                try {
                  final draft = BookSource(
                    id: src.id,
                    type: 'sftp',
                    name: nameCtrl.text.trim(),
                    url: updatedUrl,
                    port: port ?? 22,
                  );
                  final (host, sftpPort) = sftpHostPortOf(draft);
                  final actualEndpoint = sftpEndpointKey(host, sftpPort);
                  final actualFingerprint = await sftpProbeHostKey(
                    host: host,
                    port: sftpPort,
                  );
                  final expectedFingerprint = src.hostKeyFingerprint ?? '';
                  final expectedEndpoint = src.hostKeyEndpoint ?? '';
                  if (actualFingerprint != expectedFingerprint.trim() ||
                      actualEndpoint != expectedEndpoint.trim()) {
                    if (!ctx.mounted) return;
                    final trusted = await confirmSftpHostKeyTrust(
                      ctx,
                      host: host,
                      port: sftpPort,
                      expectedFingerprint: expectedFingerprint,
                      actualFingerprint: actualFingerprint,
                      expectedEndpoint: expectedEndpoint,
                      actualEndpoint: actualEndpoint,
                    );
                    if (!trusted || !ctx.mounted) return;
                  }
                  final session = await sftpConnect(
                    host: host,
                    port: sftpPort,
                    username: userCtrl.text.trim(),
                    authMethod: method,
                    password: method == 'password' ? passCtrl.text : '',
                    privateKey: method == 'privateKey'
                        ? privateKeyCtrl.text
                        : '',
                    keyPassphrase: method == 'privateKey'
                        ? keyPassphraseCtrl.text
                        : '',
                    expectedFingerprint: actualFingerprint,
                  );
                  verifiedSftpFingerprint = session.hostFingerprint;
                  verifiedSftpEndpoint = actualEndpoint;
                  port = sftpPort;
                  try {
                    await sftpDisconnect(id: session.id);
                  } catch (_) {}
                } catch (error) {
                  if (ctx.mounted) {
                    ScaffoldMessenger.of(ctx).showSnackBar(
                      SnackBar(
                        content: Text('SFTP verification failed: $error'),
                      ),
                    );
                  }
                  return;
                }
              }
              final isRootIdSource =
                  src.is115 || src.isQuark || src.isMobile139;
              final root = rootIdCtrl.text.trim();
              final normalizedRoot = root.isEmpty
                  ? (src.isMobile139 ? '/' : '0')
                  : root;
              await LibraryStore.instance.updateSource(
                src.id,
                name: nameCtrl.text.trim(),
                url: updatedUrl,
                username: userCtrl.text.trim(),
                password: src.isSftp && sftpAuthMethod.value == 'privateKey'
                    ? ''
                    : passCtrl.text,
                port: port,
                path: isRootIdSource ? normalizedRoot : updatedPath,
                refreshToken: tokenCtrl.text.trim().isEmpty
                    ? null
                    : tokenCtrl.text.trim(),
                clientId: appKeyCtrl.text.trim().isEmpty
                    ? null
                    : appKeyCtrl.text.trim(),
                clientSecret: secretCtrl.text.trim().isEmpty
                    ? null
                    : secretCtrl.text.trim(),
                rootId: isRootIdSource
                    ? normalizedRoot
                    : (root.isEmpty ? null : root),
                cookie: cookieCtrl.text.trim().isEmpty
                    ? null
                    : cookieCtrl.text.trim(),
                hostKeyFingerprint: verifiedSftpFingerprint,
                hostKeyEndpoint: verifiedSftpEndpoint,
                sftpAuthMethod: src.isSftp ? sftpAuthMethod.value : null,
                privateKey: src.isSftp && sftpAuthMethod.value == 'privateKey'
                    ? privateKeyCtrl.text
                    : '',
                privateKeyPassphrase:
                    src.isSftp && sftpAuthMethod.value == 'privateKey'
                    ? keyPassphraseCtrl.text
                    : '',
                note: noteCtrl.text.trim(),
              );
              if (!ctx.mounted) return;
              clearRemoteSessionCache(src);
              Navigator.of(ctx).pop();
            },
            child: const Text('保存'),
          ),
        ],
      ),
    ).whenComplete(() {
      nameCtrl.dispose();
      urlCtrl.dispose();
      userCtrl.dispose();
      passCtrl.dispose();
      portCtrl.dispose();
      pathCtrl.dispose();
      noteCtrl.dispose();
      tokenCtrl.dispose();
      appKeyCtrl.dispose();
      secretCtrl.dispose();
      rootIdCtrl.dispose();
      cookieCtrl.dispose();
      privateKeyCtrl.dispose();
      keyPassphraseCtrl.dispose();
      hasPrivateKey.dispose();
      sftpAuthMethod.dispose();
    });
  }

  Widget _fd(String label, TextEditingController c) => Padding(
    padding: const EdgeInsets.only(bottom: 8),
    child: TextField(
      controller: c,
      decoration: InputDecoration(
        labelText: label,
        border: const OutlineInputBorder(),
        isDense: true,
      ),
    ),
  );
  Widget _fdPw(String label, TextEditingController c) => Padding(
    padding: const EdgeInsets.only(bottom: 8),
    child: TextField(
      controller: c,
      obscureText: true,
      decoration: InputDecoration(
        labelText: label,
        border: const OutlineInputBorder(),
        isDense: true,
      ),
    ),
  );

  void _showSourceDetail(
    BookSource src, {
    required frb.SourceAvailabilityDto availability,
  }) {
    final ctrl = TextEditingController(text: src.note);
    showRchDialog(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('书源详情: ${src.name}'),
        content: SizedBox(
          width: dialogMaxWidth(ctx),
          child: ConstrainedBox(
            constraints: BoxConstraints(
              maxHeight: MediaQuery.sizeOf(ctx).height * 0.68,
            ),
            child: SingleChildScrollView(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    _sourceTypeLabel(src),
                    style: Theme.of(ctx).textTheme.bodySmall,
                  ),
                  const SizedBox(height: 3),
                  Text(
                    src.needsSession
                        ? (src.isBaidu ||
                                  src.is115 ||
                                  src.isQuark ||
                                  src.isMobile139
                              ? src.path
                              : (src.url ?? ''))
                        : src.path,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: Theme.of(ctx).textTheme.bodySmall,
                  ),
                  const SizedBox(height: 16),
                  Wrap(
                    spacing: 10,
                    runSpacing: 10,
                    children: [
                      _sourceMetricCard(
                        ctx,
                        label: '可阅读漫画',
                        value: '${availability.comicCount}',
                        icon: Icons.menu_book_outlined,
                      ),
                      _sourceMetricCard(
                        ctx,
                        label: '离线索引条目',
                        value: '${availability.offlineIndexCount}',
                        icon: Icons.storage_outlined,
                      ),
                    ],
                  ),
                  const SizedBox(height: 8),
                  Text(
                    '漫画数基于现有有效索引，按可阅读格式和图片漫画文件夹去重；云端仅统计完整确认的目录索引，此处不会触发扫描。',
                    style: Theme.of(ctx).textTheme.bodySmall?.copyWith(
                      color: Theme.of(ctx).colorScheme.onSurfaceVariant,
                    ),
                  ),
                  if (needsRemoteScanStatusFor(availability)) ...[
                    const SizedBox(height: 12),
                    RemoteScanStatusPanel(
                      sourceName: src.name,
                      idleMessage: remoteScanIdleMessageFor(
                        availability,
                        backgroundScanEnabled: LibraryStore
                            .instance
                            .settings
                            .remoteBackgroundScanEnabled,
                      ),
                      stateListenable: RemoteScanCoordinator.instance
                          .viewStateFor(availability.sourceId),
                    ),
                  ],
                  const SizedBox(height: 16),
                  const Text(
                    '备注',
                    style: TextStyle(fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 8),
                  TextField(
                    controller: ctrl,
                    maxLines: 3,
                    decoration: const InputDecoration(
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () async {
              src.note = ctrl.text.trim();
              await LibraryStore.instance.updateSource(src.id, note: src.note);
              if (!ctx.mounted) return;
              Navigator.of(ctx).pop();
            },
            child: const Text('保存'),
          ),
        ],
      ),
    );
  }

  Widget _sourceMetricCard(
    BuildContext context, {
    required String label,
    required String value,
    required IconData icon,
  }) {
    final colors = Theme.of(context).colorScheme;
    return Container(
      width: 170,
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      decoration: BoxDecoration(
        color: colors.surfaceContainerHighest.withAlpha(120),
        borderRadius: BorderRadius.circular(12),
      ),
      child: Row(
        children: [
          Icon(icon, size: 19, color: colors.primary),
          const SizedBox(width: 9),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: Theme.of(context).textTheme.bodySmall?.copyWith(
                    color: colors.onSurfaceVariant,
                  ),
                ),
                Text(
                  value,
                  style: Theme.of(
                    context,
                  ).textTheme.titleLarge?.copyWith(fontWeight: FontWeight.w700),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  String _sourceTypeLabel(BookSource src) => switch (src.type) {
    'webdav' => 'WebDAV',
    'sftp' => 'SFTP',
    'ftp' => 'FTP',
    's3' => 'S3 对象存储',
    'smb' => 'SMB 共享',
    'baidu' => '百度网盘',
    '115' => '115 网盘',
    'quark' => '夸克网盘',
    '139' => '移动云盘',
    _ => '本地目录',
  };

  void _deleteSource(BookSource src) {
    showRchDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('删除书源"${src.name}"?'),
        content: const Text('将同时删除该书源下的所有阅读记录和元数据'),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(ctx).pop(true),
            child: const Text('删除'),
          ),
        ],
      ),
    ).then((ok) async {
      if (ok != true) return;
      try {
        await LibraryStore.instance.removeSourceWithCleanup(src.id);
      } catch (error) {
        // 删除链里的任何一步失败（例如数据库瞬时被占用）都不该让界面停在旧状态：
        // 记下来、**提示用户**，然后照样重载一次视图，让用户看到真实结果，
        // 而不是"删了没反应"。
        debugPrint('[HomePage] delete source failed: $error');
        await appendScanDiag('source_delete_failed id=${src.id} error=$error');
        if (mounted) {
          ScaffoldMessenger.of(
            context,
          ).showSnackBar(SnackBar(content: Text('删除失败：$error（书源可能未被删除）')));
        }
      }
      await _refreshSources();
    });
  }

  // ============================================================
  // 标签管理
  // ============================================================
  int _compareCompactTagRows(
    (String, int, int) left,
    (String, int, int) right, {
    String? sort,
  }) {
    final leftName = left.$1.toLowerCase();
    final rightName = right.$1.toLowerCase();
    if ((sort ?? _compactTagSort) == 'name') {
      final byName = leftName.compareTo(rightName);
      return byName != 0 ? byName : left.$1.compareTo(right.$1);
    }
    final byCount = right.$2.compareTo(left.$2);
    if (byCount != 0) return byCount;
    final byName = leftName.compareTo(rightName);
    return byName != 0 ? byName : left.$1.compareTo(right.$1);
  }

  Widget _buildTagManager({required bool windowsHeader}) => ListenableBuilder(
    // Metadata/resource tags live in TagRepository, while BookMeta fields
    // live in LibraryStore. Listen to both so returning from a detail page
    // cannot leave the tag list showing a stale projection.
    listenable: _tagManagerListenable,
    builder: (c, _) {
      final store = LibraryStore.instance;
      final projectionKey =
          '${store.revision}:${TagRepository.instance.revision}';
      if (_tagManagerProjectionKey != projectionKey) {
        _tagManagerProjectionKey = projectionKey;
        _cachedTagStats = store.tagStats();
        _cachedMetaTagNames = store.metaTagNames();
        _cachedMetaTagCategories = store.metaTagCategories();
      }
      final metaSet = _cachedMetaTagNames;
      // Filter before building the first frame so generated resource tags do
      // not flash while startup normalization is still in progress.
      final stats = _cachedTagStats
          .where(
            (s) => TagRepository.isVisibleInTagManager(
              s.$1,
              metadataNames: metaSet,
            ),
          )
          .toList(growable: false);
      final compactTagEditor = !_usesWindowsWorkspace && isCompact(c);
      final q = (compactTagEditor ? _compactTagQuery : _textSearch)
          .toLowerCase();
      final desktopSort = _usesWindowsWorkspace
          ? (_windowsTagSort ?? (windowsHeader ? 'count' : null))
          : null;
      final favoriteStat = stats
          .where((s) => TagRepository.isFavoriteTagName(s.$1))
          .toList();
      final favoriteRow = (
        TagRepository.favoriteTagName,
        TagRepository.instance.favoriteBookKeys.length,
        favoriteStat.isEmpty ? 0 : favoriteStat.first.$3,
      );
      final filtered =
          (q.isEmpty
                  ? stats
                  : stats.where((s) => s.$1.toLowerCase().contains(q)))
              .where((s) => !TagRepository.isFavoriteTagName(s.$1))
              .toList();
      if (compactTagEditor) {
        filtered.sort(_compareCompactTagRows);
      } else if (desktopSort != null) {
        filtered.sort(
          (a, b) => _compareCompactTagRows(a, b, sort: desktopSort),
        );
      }
      final metaTags = filtered.where((s) => metaSet.contains(s.$1)).toList();
      final normalTags = filtered
          .where((s) => !metaSet.contains(s.$1))
          .toList();

      // 元数据标签按一级类别分组（显示层，不改模型）：作者/类别/系列/状态。
      final metaGroups = <String, List<(String, int, int)>>{};
      for (final t in metaTags) {
        metaGroups
            .putIfAbsent(_cachedMetaTagCategories[t.$1] ?? '类别', () => [])
            .add(t);
      }
      final orderedGroups = <(String, List<(String, int, int)>)>[];
      for (final cat in const ['作者', '类别', '系列', 'AI超分', '状态']) {
        final g = metaGroups[cat];
        if (g != null && g.isNotEmpty) orderedGroups.add((cat, g));
      }

      Widget tile(t, bool isMeta) => ListTile(
        leading: Icon(
          Icons.label,
          size: 20,
          color: isMeta ? Theme.of(context).colorScheme.error : Colors.amber,
        ),
        title: Text('${t.$1} (${t.$2} 本 · ${t.$3} 次阅读)'),
        subtitle: isMeta
            ? Text(
                '元数据标签',
                style: TextStyle(
                  fontSize: 11,
                  color: Theme.of(context).colorScheme.error,
                ),
              )
            : null,
        onTap: () => setState(() {
          _detailTag = t.$1;
          _tagDetailFutureKey = null;
          _tagDetailFuture = null;
        }),
        trailing: PopupMenuButton<String>(
          itemBuilder: (c) => const [
            PopupMenuItem(value: 'rename', child: Text('重命名')),
            PopupMenuItem(value: 'delete', child: Text('删除标签')),
          ],
          onSelected: (act) async {
            if (act == 'rename') {
              final ctrl = TextEditingController(text: t.$1);
              final n = await showRchDialog<String>(
                context: context,
                builder: (c) => AlertDialog(
                  title: const Text('重命名标签'),
                  content: TextField(
                    controller: ctrl,
                    autofocus: true,
                    decoration: const InputDecoration(
                      border: OutlineInputBorder(),
                    ),
                  ),
                  actions: [
                    TextButton(
                      onPressed: () => Navigator.of(c).pop(),
                      child: const Text('取消'),
                    ),
                    FilledButton(
                      onPressed: () => Navigator.of(c).pop(ctrl.text.trim()),
                      child: const Text('确认'),
                    ),
                  ],
                ),
              );
              if (n != null && n.isNotEmpty) {
                LibraryStore.instance.renameTag(t.$1, n);
              }
            } else if (act == 'delete') {
              final ok = await showRchDialog<bool>(
                context: context,
                builder: (c) => AlertDialog(
                  title: Text('删除标签"${t.$1}"?'),
                  content: const Text('将从所有漫画中移除此标签'),
                  actions: [
                    TextButton(
                      onPressed: () => Navigator.of(c).pop(false),
                      child: const Text('取消'),
                    ),
                    FilledButton(
                      onPressed: () => Navigator.of(c).pop(true),
                      child: const Text('删除'),
                    ),
                  ],
                ),
              );
              if (ok == true) LibraryStore.instance.deleteTag(t.$1);
            }
          },
        ),
      );

      if (isCompact(c) && _detailTag != null) {
        return Column(
          children: [
            Align(
              alignment: Alignment.centerLeft,
              child: TextButton.icon(
                onPressed: () => setState(() {
                  _detailTag = null;
                  _tagDetailFutureKey = null;
                  _tagDetailFuture = null;
                }),
                icon: const Icon(Icons.arrow_back, size: 18),
                label: const Text('返回标签列表'),
              ),
            ),
            Expanded(child: _buildTagDetail(_detailTag!)),
          ],
        );
      }
      return Row(
        children: [
          Expanded(
            flex: 3,
            child: filtered.isEmpty
                ? _buildTagManagerEmptyState(
                    c,
                    showNoResults:
                        (compactTagEditor || windowsHeader) &&
                        q.isNotEmpty &&
                        stats.isNotEmpty,
                    onClear: () {
                      if (compactTagEditor) {
                        _compactTagSearchCtrl.clear();
                        setState(() => _compactTagQuery = '');
                      } else {
                        _searchCtrl.clear();
                        _onSearch('');
                      }
                    },
                  )
                : ListView(
                    key: isCompact(c)
                        ? const PageStorageKey<String>('compact-tags-v2')
                        : null,
                    padding: EdgeInsets.symmetric(
                      horizontal: isCompact(c) ? 16 : 0,
                    ),
                    children: [
                      if (q.isEmpty || favoriteRow.$1.toLowerCase().contains(q))
                        ListTile(
                          key: const ValueKey('tag-favorite-pinned'),
                          leading: const Icon(
                            Icons.bookmark,
                            size: 20,
                            color: kFavoriteAccentColor,
                          ),
                          title: Text(
                            '收藏 (${favoriteRow.$2} 本 · ${favoriteRow.$3} 次阅读)',
                            style: const TextStyle(
                              color: kFavoriteAccentColor,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                          onTap: () => setState(() {
                            _detailTag = TagRepository.favoriteTagName;
                            _tagDetailFutureKey = null;
                            _tagDetailFuture = null;
                          }),
                        ),
                      ...orderedGroups.map(
                        (g) => PageStorage(
                          // Expansion state is owned by _metaExpandedGroups;
                          // do not share its storage with the scroll offset.
                          bucket: PageStorageBucket(),
                          child: ExpansionTile(
                            key: ValueKey('meta-${g.$1}-$q'),
                            initiallyExpanded: q.isNotEmpty
                                ? true
                                : (_metaExpandedGroups[g.$1] ?? false),
                            onExpansionChanged: (v) =>
                                setState(() => _metaExpandedGroups[g.$1] = v),
                            leading: Icon(
                              Icons.label,
                              color: Theme.of(context).colorScheme.error,
                            ),
                            title: Text(
                              '${g.$1} (${g.$2.length})',
                              style: TextStyle(
                                color: Theme.of(context).colorScheme.error,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                            children: g.$2.map((t) => tile(t, true)).toList(),
                          ),
                        ),
                      ),
                      ...normalTags.map((t) => tile(t, false)),
                    ],
                  ),
          ),
          if (_detailTag != null) ...[
            const VerticalDivider(width: 1),
            Expanded(flex: 5, child: _buildTagDetail(_detailTag!)),
          ],
        ],
      );
    },
  );

  Widget _buildTagManagerEmptyState(
    BuildContext context, {
    required bool showNoResults,
    required VoidCallback onClear,
  }) {
    final theme = Theme.of(context);
    if (!showNoResults) {
      return Center(
        child: Text(
          '暂无标签',
          style: TextStyle(color: theme.colorScheme.onSurfaceVariant),
        ),
      );
    }
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            '没有匹配的标签',
            style: theme.textTheme.bodyMedium?.copyWith(
              color: theme.colorScheme.onSurfaceVariant,
            ),
          ),
          const SizedBox(height: 8),
          TextButton.icon(
            onPressed: onClear,
            icon: const Icon(Icons.clear),
            label: const Text('清除搜索'),
          ),
        ],
      ),
    );
  }

  Widget _buildTagDetail(String tag) {
    final cacheKey =
        '$tag:${LibraryStore.instance.revision}:${TagRepository.instance.revision}';
    if (_tagDetailFutureKey != cacheKey || _tagDetailFuture == null) {
      _tagDetailFutureKey = cacheKey;
      _tagDetailFuture = LibraryStore.instance.recordsByTag(tag);
    }
    final listF = _tagDetailFuture!;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 14, 16, 4),
          child: Row(
            children: [
              if (TagRepository.isFavoriteTagName(tag)) ...[
                const Icon(
                  Icons.bookmark,
                  size: 18,
                  color: kFavoriteAccentColor,
                ),
                const SizedBox(width: 4),
              ],
              Text(
                TagRepository.isFavoriteTagName(tag) ? '收藏' : '标签: $tag',
                style: TextStyle(
                  fontSize: 16,
                  fontWeight: FontWeight.w600,
                  color: TagRepository.isFavoriteTagName(tag)
                      ? kFavoriteAccentColor
                      : null,
                ),
              ),
              const Spacer(),
              IconButton(
                icon: const Icon(Icons.close),
                onPressed: () => setState(() {
                  _detailTag = null;
                  _tagDetailFutureKey = null;
                  _tagDetailFuture = null;
                }),
              ),
            ],
          ),
        ),
        Expanded(
          child: FutureBuilder<List<ReadRecord>>(
            future: listF,
            builder: (c, snap) {
              if (!snap.hasData) {
                return const Center(child: CircularProgressIndicator());
              }
              final list = snap.data!;
              return list.isEmpty
                  ? Center(
                      child: Text(
                        '没有匹配的漫画',
                        style: TextStyle(
                          color: Theme.of(context).colorScheme.onSurfaceVariant,
                        ),
                      ),
                    )
                  : GridView.builder(
                      key: isCompact(context)
                          ? PageStorageKey<String>('compact-tag-detail:$tag')
                          : null,
                      padding: const EdgeInsets.all(16),
                      gridDelegate: comicPosterGridDelegate(
                        context,
                        maxCrossAxisExtent: 180,
                        childAspectRatio: 0.66,
                        mobileCoverAspectRatio: 0.66,
                        crossAxisSpacing: 12,
                        mainAxisSpacing: 12,
                        mobileHorizontalPadding: 32,
                      ),
                      itemCount: list.length,
                      itemBuilder: (c, i) {
                        final r = list[i];
                        final s = LibraryStore.instance.sourceById(r.sourceId);
                        if (s == null) return const SizedBox();
                        void details() {
                          Navigator.of(c).push(
                            MaterialPageRoute(
                              builder: (_) => BookDetailPage(
                                source: s,
                                path: r.path,
                                title: r.title,
                              ),
                            ),
                          );
                        }

                        return comicDetailContextMenu(
                          c,
                          onDetails: details,
                          child: ComicCard(
                            source: s,
                            path: r.path,
                            title: r.title,
                            subtitle:
                                '读到 ${r.lastPage + 1} 页 · 看过 ${r.readCount} 次',
                            isFavorite: TagRepository.instance.isFavoriteBook(
                              r.key,
                            ),
                            onTap: comicTapHandler(
                              c,
                              canRead: !s.remoteOnly,
                              onRead: () => openBook(c, s, r.path, r.title),
                              onDetails: details,
                              onDesktopTap: details,
                            ),
                            onLongPress: isCompact(c)
                                ? () => showComicDetailPrompt(
                                    c,
                                    onDetails: details,
                                  )
                                : null,
                          ),
                        );
                      },
                    );
            },
          ),
        ),
      ],
    );
  }

  // ============================================================
  // 设置
  // ============================================================
  /// 设置分类容器：把若干既有分组折叠在一个标题下。
  ///
  /// 为什么：设置项越来越多（阅读/书源/缓存/同步/外观），平铺列表让用户找不到东西。
  /// 这里只做**折叠与归类**，不改动任何设置项的字段、默认值与实现。
  Widget _settingsCategory({
    required String title,
    required IconData icon,
    required List<Widget> children,
    bool initiallyExpanded = false,
    Widget? subtitle,
  }) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: ExpansionTile(
        initiallyExpanded: initiallyExpanded,
        leading: Icon(icon, size: 20, color: theme.colorScheme.primary),
        title: Text(title, style: const TextStyle(fontWeight: FontWeight.w600)),
        subtitle: subtitle,
        iconColor: theme.colorScheme.onSurfaceVariant,
        collapsedIconColor: theme.colorScheme.onSurfaceVariant,
        tilePadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 2),
        childrenPadding: const EdgeInsets.fromLTRB(12, 0, 12, 12),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(14)),
        collapsedShape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(14),
        ),
        children: [
          for (final child in children)
            Padding(
              padding: const EdgeInsets.only(bottom: 10),
              child: SizedBox(width: double.infinity, child: child),
            ),
        ],
      ),
    );
  }

  /// 设置页 EH 分类标题下那行读数。折叠时也看得见。
  Widget _ehTorrentSubtitle() => ListenableBuilder(
    listenable: EhSubscriptionStore.instance,
    builder: (context, _) {
      final store = EhSubscriptionStore.instance;
      final summary = EhTorrentSummary.from(
        disk: store.torrentDirectoryReport,
        manifest: EhManifestReport.fromItems(store.manifest),
      );
      if (!summary.available) return const SizedBox.shrink();
      return Text(
        summary.headline,
        key: const ValueKey('eh_torrent_subtitle'),
        style: Theme.of(context).textTheme.bodySmall,
      );
    },
  );

  List<_SettingsCategorySpec> _settingsCategories() => [
    _SettingsCategorySpec(
      title: '阅读',
      icon: Icons.menu_book_outlined,
      buildChildren: (s) => [
        _readingDefaults(s),
        _keybinds(s),
        _renderWidth(s),
        _coverQuality(s),
      ],
    ),
    _SettingsCategorySpec(
      title: '书源与采集',
      icon: Icons.cloud_outlined,
      buildChildren: (s) => [
        _remoteSources(s),
        _localComics(s),
        const SizedBox(height: 20),
        const _SettingsSurface(child: EhAutoScrapePanel()),
      ],
    ),
    _SettingsCategorySpec(
      title: 'EH 订阅与自动化',
      icon: Icons.rss_feed_outlined,
      buildSubtitle: _ehTorrentSubtitle,
      buildChildren: (_) => [
        EhTorrentSummaryCard(
          store: EhSubscriptionStore.instance,
          onRefresh: () =>
              EhSubscriptionStore.instance.refreshTorrentDirectory(),
        ),
        const SizedBox(height: 12),
        EhSubscriptionPanel(onAdd115Source: _add115SourceFromEhWorkflow),
      ],
    ),
    _SettingsCategorySpec(
      title: '网络',
      icon: Icons.wifi_tethering_outlined,
      buildChildren: (_) => [const EhNetworkSettingsPanel()],
    ),
    _SettingsCategorySpec(
      title: '缓存与存储',
      icon: Icons.storage_outlined,
      buildChildren: (_) => [
        const _SettingsSurface(child: CacheManagerPanel()),
        const _SettingsSurface(child: _StoragePermissionTile()),
      ],
    ),
    _SettingsCategorySpec(
      title: '同步与备份',
      icon: Icons.sync_outlined,
      buildChildren: (_) => [
        const _SettingsSurface(child: SyncPanel()),
        const _SettingsSurface(child: BackupPanel()),
      ],
    ),
    _SettingsCategorySpec(
      title: '外观与布局',
      icon: Icons.palette_outlined,
      buildChildren: (s) => [
        _theme(s),
        _mobilePosterColumns(s),
        _tabletLayout(s),
      ],
    ),
    _SettingsCategorySpec(
      title: '关于与更新',
      icon: Icons.system_update_alt_outlined,
      buildChildren: (_) => [const _SettingsSurface(child: UpdatePanel())],
    ),
  ];

  void _openSettingsCategoryByTitle(String title) {
    final categories = _settingsCategories();
    for (final category in categories) {
      if (category.title == title) {
        _openSettingsCategory(category);
        return;
      }
    }
  }

  void _openSettingsCategory(_SettingsCategorySpec category) {
    final theme = Theme.of(context);
    Navigator.of(context).push<void>(
      MaterialPageRoute<void>(
        builder: (_) => Scaffold(
          backgroundColor: theme.colorScheme.surface,
          appBar: AppBar(
            title: Text(category.title),
            backgroundColor: theme.colorScheme.surface,
            surfaceTintColor: Colors.transparent,
            scrolledUnderElevation: 0,
          ),
          body: SafeArea(
            child: ListenableBuilder(
              listenable: LibraryStore.instance,
              builder: (context, _) => ListView(
                key: PageStorageKey<String>(
                  'compact-settings-category-${category.title}',
                ),
                padding: const EdgeInsets.fromLTRB(12, 8, 12, 28),
                children: [
                  for (final child in category.buildChildren(
                    LibraryStore.instance.settings,
                  ))
                    Padding(
                      padding: const EdgeInsets.only(bottom: 12),
                      child: SizedBox(width: double.infinity, child: child),
                    ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildSettings() {
    return ListenableBuilder(
      listenable: LibraryStore.instance,
      builder: (c, _) {
        final compact = isCompact(c);
        final s = LibraryStore.instance.settings;
        final categories = _settingsCategories();
        final theme = Theme.of(c);
        if (compact) {
          return ListView(
            key: const PageStorageKey<String>('compact-settings'),
            padding: const EdgeInsets.fromLTRB(16, 12, 16, 28),
            children: [
              for (final category in categories)
                Padding(
                  padding: const EdgeInsets.only(bottom: 10),
                  child: Card(
                    margin: EdgeInsets.zero,
                    elevation: 0,
                    shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(16),
                      side: BorderSide(
                        color: theme.colorScheme.outlineVariant.withValues(
                          alpha: 0.45,
                        ),
                      ),
                    ),
                    clipBehavior: Clip.antiAlias,
                    child: ListTile(
                      key: ValueKey(
                        'mobile-settings-category-${category.title}',
                      ),
                      minTileHeight: 64,
                      leading: Icon(
                        category.icon,
                        color: theme.colorScheme.primary,
                      ),
                      title: Text(
                        category.title,
                        style: const TextStyle(fontWeight: FontWeight.w600),
                      ),
                      subtitle: category.buildSubtitle?.call(),
                      trailing: const Icon(Icons.chevron_right),
                      onTap: () => _openSettingsCategory(category),
                    ),
                  ),
                ),
            ],
          );
        }
        return ListView(
          padding: const EdgeInsets.fromLTRB(24, 20, 24, 32),
          children: [
            Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 960),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    const Text(
                      '设置',
                      style: TextStyle(
                        fontSize: 22,
                        fontWeight: FontWeight.bold,
                      ),
                    ),
                    const SizedBox(height: 14),
                    for (final category in categories)
                      _settingsCategory(
                        title: category.title,
                        icon: category.icon,
                        subtitle: category.buildSubtitle?.call(),
                        children: category.buildChildren(s),
                      ),
                  ],
                ),
              ),
            ),
          ],
        );
      },
    );
  }

  Widget _tabletLayout(AppSettings s) => _SettingsGroup(
    title: '平板布局',
    subtitle: '自动按设备选择；平板风格可旋转。',
    icon: Icons.tablet_android_outlined,
    children: [
      SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: SegmentedButton<String>(
          segments: const [
            ButtonSegment(value: 'auto', label: Text('自动')),
            ButtonSegment(value: 'desktop', label: Text('桌面风格')),
            ButtonSegment(value: 'tablet', label: Text('平板风格')),
            ButtonSegment(value: 'mobile', label: Text('手机风格')),
          ],
          selected: {s.tabletLayout},
          onSelectionChanged: (vs) {
            s.tabletLayout = vs.first;
            LibraryStore.instance.updateSettings(s);
            setState(() {});
          },
        ),
      ),
    ],
  );

  Widget _mobilePosterColumns(AppSettings s) => _SettingsGroup(
    title: '手机海报墙列数',
    subtitle: '仅手机布局生效。',
    icon: Icons.grid_view_outlined,
    children: [
      Align(
        alignment: AlignmentDirectional.centerStart,
        child: SegmentedButton<int>(
          segments: const [
            ButtonSegment(value: 2, label: Text('2 栏')),
            ButtonSegment(value: 3, label: Text('3 栏')),
            ButtonSegment(value: 4, label: Text('4 栏')),
          ],
          selected: {s.mobilePosterColumns.clamp(2, 4).toInt()},
          onSelectionChanged: (columns) {
            s.mobilePosterColumns = columns.first;
            LibraryStore.instance.updateSettings(s);
            setState(() {});
          },
        ),
      ),
    ],
  );

  Widget _localComics(AppSettings s) => _SettingsGroup(
    title: '本地漫画',
    icon: Icons.folder_outlined,
    children: [
      SwitchListTile(
        title: const Text('自动转 CBZ'),
        subtitle: const Text('刷新时自动转为 CBZ（需可写，进度保留）。'),
        dense: true,
        contentPadding: EdgeInsets.zero,
        value: s.autoConvertCbz,
        onChanged: (v) {
          s.autoConvertCbz = v;
          LibraryStore.instance.updateSettings(s);
          setState(() {});
        },
      ),
    ],
  );

  Widget _remoteSources(AppSettings s) => _SettingsGroup(
    title: '远程书源',
    subtitle: 'WebDAV / SFTP 打开方式',
    icon: Icons.cloud_outlined,
    children: [
      LayoutBuilder(
        builder: (context, constraints) {
          void select(BookOpenStrategy strategy) {
            s.bookOpenStrategy = strategy;
            LibraryStore.instance.updateSettings(s);
            setState(() {});
          }

          if (constraints.maxWidth < 420) {
            return Column(
              children: [
                for (final st in BookOpenStrategy.values)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 8),
                    child: Material(
                      color: s.bookOpenStrategy == st
                          ? Theme.of(context).colorScheme.primaryContainer
                          : Theme.of(context)
                                .colorScheme
                                .surfaceContainerHighest
                                .withValues(alpha: 0.45),
                      borderRadius: BorderRadius.circular(12),
                      clipBehavior: Clip.antiAlias,
                      child: InkWell(
                        onTap: () => select(st),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 10,
                          ),
                          child: Row(
                            children: [
                              Icon(
                                s.bookOpenStrategy == st
                                    ? Icons.radio_button_checked
                                    : Icons.radio_button_unchecked,
                                size: 20,
                                color: s.bookOpenStrategy == st
                                    ? Theme.of(context).colorScheme.primary
                                    : Theme.of(
                                        context,
                                      ).colorScheme.onSurfaceVariant,
                              ),
                              const SizedBox(width: 10),
                              Expanded(
                                child: Text(
                                  st.label,
                                  style: Theme.of(context).textTheme.bodyMedium
                                      ?.copyWith(
                                        fontWeight: s.bookOpenStrategy == st
                                            ? FontWeight.w600
                                            : FontWeight.w400,
                                        color: s.bookOpenStrategy == st
                                            ? Theme.of(
                                                context,
                                              ).colorScheme.onPrimaryContainer
                                            : null,
                                      ),
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                  ),
              ],
            );
          }
          return SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: SegmentedButton<BookOpenStrategy>(
              segments: BookOpenStrategy.values
                  .map((st) => ButtonSegment(value: st, label: Text(st.label)))
                  .toList(),
              selected: {s.bookOpenStrategy},
              onSelectionChanged: (vs) => select(vs.first),
            ),
          );
        },
      ),
      Padding(
        padding: const EdgeInsets.only(top: 8, bottom: 2),
        child: Text(
          '自动失败会转整本；直接流式即点即读、不占缓存。',
          style: Theme.of(context).textTheme.bodySmall?.copyWith(
            color: Theme.of(context).colorScheme.onSurfaceVariant,
          ),
        ),
      ),
      const SizedBox(height: 4),
      SwitchListTile(
        dense: true,
        contentPadding: EdgeInsets.zero,
        value: s.deletePackageAfterReading,
        onChanged: (v) {
          s.deletePackageAfterReading = v;
          LibraryStore.instance.updateSettings(s);
          setState(() {});
        },
        title: const Text('阅读完成后删除整包（封面缓存保留）'),
        subtitle: const Text('只删除下载包，封面缓存保留。'),
      ),
      const SizedBox(height: 4),
      SwitchListTile(
        title: const Text('后台扫描远程书源'),
        subtitle: const Text('打开云端根目录后自动扫描。'),
        dense: true,
        contentPadding: EdgeInsets.zero,
        value: s.remoteBackgroundScanEnabled,
        onChanged: (v) {
          s.remoteBackgroundScanEnabled = v;
          LibraryStore.instance.updateSettings(s);
          setState(() {});
        },
      ),
      SwitchListTile(
        title: const Text('联网获取远程封面'),
        subtitle: const Text('关闭后不再获取新封面。'),
        dense: true,
        contentPadding: EdgeInsets.zero,
        value: s.remoteCoverFetchEnabled,
        onChanged: (v) {
          s.remoteCoverFetchEnabled = v;
          LibraryStore.instance.updateSettings(s);
          setState(() {});
        },
      ),
    ],
  );

  Widget _readingDefaults(AppSettings s) => _SettingsGroup(
    title: '阅读默认',
    subtitle: '新打开漫画的默认值',
    icon: Icons.menu_book_outlined,
    children: [
      SwitchListTile(
        dense: true,
        contentPadding: EdgeInsets.zero,
        value: s.tapComicFileWithoutDetails,
        onChanged: (enabled) {
          s.tapComicFileWithoutDetails = enabled;
          LibraryStore.instance.updateSettings(s);
          setState(() {});
        },
        title: const Text('点击漫画文件不进入详细页'),
        subtitle: const Text('开启后点击直接阅读；长按或右键可进详情。'),
      ),
      const Divider(height: 18),
      _SettingsField(
        label: '默认模式',
        padding: const EdgeInsets.only(top: 2),
        child: Align(
          alignment: AlignmentDirectional.centerStart,
          child: DropdownButton<ReadMode>(
            value: s.readMode,
            items: ReadMode.values
                .map((r) => DropdownMenuItem(value: r, child: Text(r.label)))
                .toList(),
            onChanged: (v) {
              if (v != null) {
                s.readMode = v;
                LibraryStore.instance.updateSettings(s);
                setState(() {});
              }
            },
          ),
        ),
      ),
      _SettingsField(
        label: '宽页处理默认',
        child: SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: SegmentedButton<WidePageMode>(
            segments: WidePageMode.values
                .map(
                  (mode) => ButtonSegment(value: mode, label: Text(mode.label)),
                )
                .toList(),
            selected: {s.widePageMode},
            onSelectionChanged: (modes) {
              s.widePageMode = modes.first;
              LibraryStore.instance.updateSettings(s);
              setState(() {});
            },
          ),
        ),
      ),
      _SettingsField(
        label: '双页拼接默认',
        child: SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: SegmentedButton<DualPageMode>(
            segments: DualPageMode.values
                .map((d) => ButtonSegment(value: d, label: Text(d.label)))
                .toList(),
            selected: {s.dualPageMode},
            onSelectionChanged: (vs) {
              s.dualPageMode = vs.first;
              LibraryStore.instance.updateSettings(s);
              setState(() {});
            },
          ),
        ),
      ),
      _SettingsField(
        label: '拼接间隙',
        child: Row(
          children: [
            Expanded(
              child: Slider(
                value: s.dualPageGap.toDouble(),
                min: 0,
                max: 20,
                divisions: 20,
                label: '${s.dualPageGap}px',
                onChanged: (v) {
                  s.dualPageGap = v.toInt();
                  LibraryStore.instance.updateSettings(s);
                  setState(() {});
                },
              ),
            ),
            SizedBox(
              width: 46,
              child: Text(
                '${s.dualPageGap}px',
                textAlign: TextAlign.end,
                style: Theme.of(context).textTheme.bodySmall,
              ),
            ),
          ],
        ),
      ),
      Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Row(
          children: [
            const Expanded(child: Text('首页单独显示')),
            Switch(
              value: s.skipFrontCover,
              onChanged: (v) {
                s.skipFrontCover = v;
                LibraryStore.instance.updateSettings(s);
                setState(() {});
              },
            ),
          ],
        ),
      ),
    ],
  );

  Widget _keybinds(AppSettings s) => _SettingsGroup(
    title: '自定义按键',
    subtitle: '点击按键后按新键更改',
    icon: Icons.keyboard_outlined,
    childPadding: const EdgeInsets.only(top: 2),
    children: [
      _keyRow('前进', s.keys.forwardKey, (k) {
        s.keys.forward = k.keyId;
        LibraryStore.instance.updateSettings(s);
        setState(() {});
      }),
      _keyRow('后退', s.keys.backKey, (k) {
        s.keys.back = k.keyId;
        LibraryStore.instance.updateSettings(s);
        setState(() {});
      }),
      _keyRow('放大', s.keys.zoomInKey, (k) {
        s.keys.zoomIn = k.keyId;
        LibraryStore.instance.updateSettings(s);
        setState(() {});
      }),
      _keyRow('缩小', s.keys.zoomOutKey, (k) {
        s.keys.zoomOut = k.keyId;
        LibraryStore.instance.updateSettings(s);
        setState(() {});
      }),
      _keyRow('缩放还原', s.keys.zoomResetKey, (k) {
        s.keys.zoomReset = k.keyId;
        LibraryStore.instance.updateSettings(s);
        setState(() {});
      }),
    ],
  );

  Widget _keyRow(
    String label,
    LogicalKeyboardKey current,
    ValueChanged<LogicalKeyboardKey> fn,
  ) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 4),
    child: Row(
      children: [
        Text(label),
        const Spacer(),
        GestureDetector(
          onTap: () async {
            final k = await showRchDialog<LogicalKeyboardKey>(
              context: context,
              builder: (c) => _KeyCaptureDialog(current: current),
            );
            if (k != null) fn(k);
          },
          child: Container(
            constraints: const BoxConstraints(minWidth: 64, minHeight: 36),
            alignment: Alignment.center,
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
            decoration: BoxDecoration(
              color: Theme.of(context).colorScheme.surfaceContainerHighest,
              border: Border.all(
                color: Theme.of(context).colorScheme.outlineVariant,
              ),
              borderRadius: BorderRadius.circular(9),
            ),
            child: Text(
              current.debugName ?? '?',
              style: const TextStyle(fontSize: 13),
            ),
          ),
        ),
      ],
    ),
  );

  /// D7（2026-09-21）：阅读页渲染宽度。一页 1600 宽的渲染结果约 1.9 MB 要经 FRB
  /// 交给 Dart（外加解码/上传），是"翻页重"的主要来源；宽度越小结省越多、清晰度越低。
  Widget _renderWidth(AppSettings s) => _SettingsGroup(
    title: '阅读渲染宽度',
    subtitle: '越小越省流量，清晰度略降；重开漫画生效。',
    icon: Icons.photo_size_select_large_outlined,
    children: [
      SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: SegmentedButton<RenderWidth>(
          segments: RenderWidth.values
              .map((m) => ButtonSegment(value: m, label: Text(m.label)))
              .toList(),
          selected: {s.renderWidth},
          onSelectionChanged: (ms) {
            s.renderWidth = ms.first;
            LibraryStore.instance.updateSettings(s);
            if (mounted) setState(() {});
          },
        ),
      ),
    ],
  );

  Widget _coverQuality(AppSettings s) => _SettingsGroup(
    title: '封面质量',
    subtitle: '影响封面清晰度和加载速度。',
    icon: Icons.high_quality_outlined,
    children: [
      SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: SegmentedButton<CoverQuality>(
          segments: CoverQuality.values
              .map((q) => ButtonSegment(value: q, label: Text(q.label)))
              .toList(),
          selected: {s.coverQuality},
          onSelectionChanged: (qs) async {
            final previous = s.coverQuality;
            s.coverQuality = qs.first;
            LibraryStore.instance.updateSettings(s);
            ComicCover.clear();
            if (previous == qs.first) return;
            // 第 80 轮（用户要求）：换档后**删掉旧档封面并让终态失败重新排队**。
            // 理由：封面档位由这条设置决定（low=170x240 / medium=340x480 / high=510x720），
            // 而历史抓取可能留在别的档位（实测：扫描按 340 抓、卡片按设置要 170 ⇒ 抓回来的
            // 图一张都用不上）；更糟的是 `attempt>=3` 的**终态失败**（`next_attempt_at=0`、
            // 无 6h 补偿）永远不自愈 ——「金牌得主」目录里 `1-7.pdf` 与 8 个 MOBI 就卡死在这种
            // 状态，只有清掉重排队才有机会。重置幂等、只动封面数据（不碰书架索引）；
            // 重新入队的任务由既有封面 worker / 卡片请求唤醒继续抓取。
            try {
              final result = await rust_cover
                  .remoteCoverResetToCurrentProfile();
              if (!mounted) return;
              ScaffoldMessenger.maybeOf(context)?.showSnackBar(
                SnackBar(
                  content: Text(
                    '封面档位已切到 ${result.profile}：'
                    '清理其它档 ${result.purgedVariants} 条、'
                    '重新排队 ${result.requeuedJobs} 条',
                  ),
                ),
              );
            } catch (error) {
              if (!mounted) return;
              ScaffoldMessenger.maybeOf(
                context,
              )?.showSnackBar(SnackBar(content: Text('封面缓存重置失败：$error')));
            }
          },
        ),
      ),
    ],
  );

  Widget _theme(AppSettings s) {
    final theme = Theme.of(context);
    final micaSupported =
        WindowMaterialScope.maybeOf(context)?.micaSupported ?? false;
    final dynamicColorsAvailable =
        defaultTargetPlatform == TargetPlatform.android &&
        SystemDynamicColorScope.maybeOf(context)?.dynamicColorsAvailable ==
            true;
    final showRchPalettes =
        !dynamicColorsAvailable || !s.useSystemDynamicColors;
    final paletteOptions = <(String, String)>[
      (AppTheme.classic, '经典'),
      (AppTheme.seaGlass, '海雾'),
      (AppTheme.warmPaper, '暖纸'),
      (AppTheme.inkNight, '墨夜'),
    ];
    final fontOptions = <(String, String)>[
      (AppTheme.systemDefault, '系统默认'),
      (AppTheme.systemSerif, '系统衬线'),
      (AppTheme.wenKaiGbLite, '霞鹜文楷 GB 轻便版'),
      (AppTheme.zhiMangXing, '钟齐志莽行书'),
    ];

    Widget section(String title, List<Widget> children, {IconData? icon}) =>
        Padding(
          padding: const EdgeInsets.only(bottom: 12),
          child: _SettingsGroup(title: title, icon: icon, children: children),
        );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        section('外观', [
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final option in const [
                ('dark', '深色', Icons.dark_mode_outlined),
                ('light', '浅色', Icons.light_mode_outlined),
                ('system', '跟随系统', Icons.brightness_auto_outlined),
              ])
                ChoiceChip(
                  avatar: Icon(option.$3, size: 18),
                  label: Text(option.$2),
                  selected: s.themeMode == option.$1,
                  onSelected: (_) {
                    s.themeMode = option.$1;
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
            ],
          ),
        ], icon: Icons.palette_outlined),
        section('显示', [
          if (dynamicColorsAvailable) ...[
            Text(
              '配色来源',
              style: theme.textTheme.bodyMedium?.copyWith(
                fontWeight: FontWeight.w600,
              ),
            ),
            const SizedBox(height: 8),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                ChoiceChip(
                  label: const Text('RCH 配色'),
                  selected: !s.useSystemDynamicColors,
                  onSelected: (_) {
                    s.useSystemDynamicColors = false;
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
                ChoiceChip(
                  avatar: const Icon(Icons.wallpaper_outlined, size: 18),
                  label: const Text('系统动态'),
                  selected: s.useSystemDynamicColors,
                  onSelected: (_) {
                    s.useSystemDynamicColors = true;
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
              ],
            ),
            const SizedBox(height: 12),
          ],
          if (defaultTargetPlatform == TargetPlatform.android) ...[
            Text(
              '仅 Android 12+ 可用。',
              style: theme.textTheme.bodySmall?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
            const SizedBox(height: 12),
          ],
          if (showRchPalettes) ...[
            Text(
              '配色方案',
              style: theme.textTheme.bodyMedium?.copyWith(
                fontWeight: FontWeight.w600,
              ),
            ),
            const SizedBox(height: 8),
            LayoutBuilder(
              builder: (context, constraints) {
                final availableWidth = constraints.maxWidth.isFinite
                    ? constraints.maxWidth
                    : 720.0;
                final columns = availableWidth >= 720
                    ? 4
                    : availableWidth >= 320
                    ? 2
                    : 1;
                const gap = 12.0;
                final cardWidth =
                    (availableWidth - gap * (columns - 1)) / columns;
                return Wrap(
                  spacing: gap,
                  runSpacing: gap,
                  children: [
                    for (final option in paletteOptions)
                      SizedBox(
                        width: cardWidth,
                        child: _PalettePreviewCard(
                          label: option.$2,
                          scheme: AppTheme.build(
                            brightness: theme.brightness,
                            palette: option.$1,
                            font: s.appFont,
                          ).colorScheme,
                          selected: s.themePalette == option.$1,
                          onTap: () {
                            s.themePalette = option.$1;
                            LibraryStore.instance.updateSettings(s);
                          },
                        ),
                      ),
                  ],
                );
              },
            ),
          ],
          const SizedBox(height: 18),
          Text(
            '应用字体',
            style: theme.textTheme.bodyMedium?.copyWith(
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 8),
          DropdownButtonFormField<String>(
            initialValue: s.appFont,
            isExpanded: true,
            decoration: const InputDecoration(
              border: OutlineInputBorder(),
              contentPadding: EdgeInsets.symmetric(horizontal: 12, vertical: 8),
            ),
            items: [
              for (final option in fontOptions)
                DropdownMenuItem<String>(
                  value: option.$1,
                  child: Text(
                    option.$2,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontFamily: AppTheme.fontFamilyFor(option.$1),
                    ),
                  ),
                ),
            ],
            onChanged: (font) {
              if (font == null) return;
              s.appFont = font;
              LibraryStore.instance.updateSettings(s);
            },
          ),
          const SizedBox(height: 10),
          Container(
            width: double.infinity,
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
            decoration: BoxDecoration(
              color: theme.colorScheme.surfaceContainerLow,
              borderRadius: BorderRadius.circular(14),
              border: Border.all(color: theme.colorScheme.outlineVariant),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('字体预览', style: theme.textTheme.labelMedium),
                const SizedBox(height: 5),
                Text(
                  '最近阅读 · 漫画统计 123',
                  style: theme.textTheme.titleMedium?.copyWith(
                    fontFamily: AppTheme.fontFamilyFor(s.appFont),
                  ),
                ),
                const SizedBox(height: 4),
                Text(
                  s.appFont == AppTheme.zhiMangXing
                      ? '行书小字较难辨认。仅影响界面文字。'
                      : '仅影响界面文字。',
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: theme.colorScheme.onSurfaceVariant,
                    fontFamily: AppTheme.fontFamilyFor(s.appFont),
                  ),
                ),
              ],
            ),
          ),
        ], icon: Icons.display_settings_outlined),
        section('任务进度浮窗', [
          Wrap(
            spacing: 8,
            children: [
              for (final option in const [('bar', '长条'), ('circle', '圆形')])
                ChoiceChip(
                  label: Text(option.$2),
                  selected: s.taskIndicatorStyle == option.$1,
                  onSelected: (_) {
                    s.taskIndicatorStyle = option.$1;
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
            ],
          ),
        ], icon: Icons.picture_in_picture_alt_outlined),
        if (defaultTargetPlatform == TargetPlatform.windows)
          section('窗口', [
            Text('窗口材质', style: theme.textTheme.bodyMedium),
            const SizedBox(height: 8),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                ChoiceChip(
                  avatar: const Icon(Icons.window_outlined, size: 18),
                  label: const Text('标准'),
                  selected: !micaSupported || s.windowMaterial == 'standard',
                  onSelected: (_) {
                    s.windowMaterial = 'standard';
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
                ChoiceChip(
                  avatar: const Icon(Icons.blur_on_outlined, size: 18),
                  label: const Text('云母'),
                  selected: micaSupported && s.windowMaterial == 'mica',
                  onSelected: micaSupported
                      ? (_) {
                          s.windowMaterial = 'mica';
                          LibraryStore.instance.updateSettings(s);
                        }
                      : null,
                ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              micaSupported ? '主窗口使用云母背景。' : '需要 Windows 11 22H2 或更高版本。',
              style: theme.textTheme.bodySmall?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
            if (micaSupported) ...[
              const SizedBox(height: 16),
              Text('弹窗材质', style: theme.textTheme.bodyMedium),
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  ChoiceChip(
                    label: const Text('标准'),
                    selected: s.overlayMaterial == 'standard',
                    onSelected: (_) {
                      s.overlayMaterial = 'standard';
                      LibraryStore.instance.updateSettings(s);
                    },
                  ),
                  ChoiceChip(
                    avatar: const Icon(Icons.blur_on_outlined, size: 18),
                    label: const Text('亚克力'),
                    selected: s.overlayMaterial == 'acrylic',
                    onSelected: (_) {
                      s.overlayMaterial = 'acrylic';
                      LibraryStore.instance.updateSettings(s);
                    },
                  ),
                ],
              ),
              const SizedBox(height: 6),
              Text(
                '仅影响弹窗。',
                style: theme.textTheme.bodySmall?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
            ],
          ], icon: Icons.window_outlined),
        if (defaultTargetPlatform == TargetPlatform.windows)
          section('退出行为', [
            Text('关闭主窗口时', style: theme.textTheme.bodyMedium),
            const SizedBox(height: 8),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                ChoiceChip(
                  key: const ValueKey('settings-desktop-exit-tray'),
                  avatar: const Icon(Icons.minimize_outlined, size: 18),
                  label: const Text('退出到托盘'),
                  selected: s.desktopExitBehavior == 'tray',
                  onSelected: (_) {
                    s.desktopExitBehavior = 'tray';
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
                ChoiceChip(
                  key: const ValueKey('settings-desktop-exit-exit'),
                  avatar: const Icon(Icons.power_settings_new, size: 18),
                  label: const Text('直接退出'),
                  selected: s.desktopExitBehavior == 'exit',
                  onSelected: (_) {
                    s.desktopExitBehavior = 'exit';
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              s.desktopExitBehavior == 'tray'
                  ? '关闭主窗口后隐藏到系统托盘，扫描、封面与监控等后台任务继续低占用运行；可在托盘菜单显示窗口或退出 RCH。'
                  : s.desktopExitBehavior == 'exit'
                  ? '关闭主窗口即退出 RCH；如果仍有运行中的本地任务，会先提示确认并暂停可暂停的任务。'
                  : '尚未选择：首次退出 RCH 时会提示选择退出到托盘或直接退出。',
              key: const ValueKey('settings-desktop-exit-hint'),
              style: theme.textTheme.bodySmall?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
          ], icon: Icons.logout_outlined),
        if (isAndroidPlatform && resolveLayoutProfile(context).tablet)
          section('平板弹窗材质', [
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                ChoiceChip(
                  label: const Text('标准'),
                  selected: s.tabletOverlayMaterial == 'standard',
                  onSelected: (_) {
                    s.tabletOverlayMaterial = 'standard';
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
                ChoiceChip(
                  avatar: const Icon(Icons.blur_on_outlined, size: 18),
                  label: const Text('磨砂'),
                  selected: s.tabletOverlayMaterial == 'frosted',
                  onSelected: (_) {
                    s.tabletOverlayMaterial = 'frosted';
                    LibraryStore.instance.updateSettings(s);
                  },
                ),
                OutlinedButton(
                  onPressed: () => showRchDialog<void>(
                    context: context,
                    builder: (dialogContext) => AlertDialog(
                      title: const Text('弹窗材质预览'),
                      content: const Text('预览应用弹窗的背景和文字。'),
                      actions: [
                        TextButton(
                          onPressed: () => Navigator.of(dialogContext).pop(),
                          child: const Text('关闭'),
                        ),
                      ],
                    ),
                  ),
                  child: const Text('预览效果'),
                ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              '仅影响弹窗；卡顿时改回标准。',
              style: theme.textTheme.bodySmall?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
          ], icon: Icons.layers_outlined),
      ],
    );
  }
}

class _PalettePreviewCard extends StatelessWidget {
  const _PalettePreviewCard({
    required this.label,
    required this.scheme,
    required this.selected,
    required this.onTap,
  });

  final String label;
  final ColorScheme scheme;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final borderColor = selected ? scheme.primary : scheme.outlineVariant;
    return Semantics(
      button: true,
      selected: selected,
      label: '$label 配色',
      child: Material(
        color: scheme.surfaceContainerLow,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(16),
          side: BorderSide(color: borderColor, width: selected ? 2 : 1),
        ),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.all(12),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        label,
                        style: Theme.of(context).textTheme.titleSmall,
                      ),
                    ),
                    if (selected)
                      Icon(Icons.check_circle, size: 18, color: scheme.primary),
                  ],
                ),
                const SizedBox(height: 10),
                Container(
                  height: 68,
                  width: double.infinity,
                  padding: const EdgeInsets.all(9),
                  decoration: BoxDecoration(
                    color: scheme.surface,
                    borderRadius: BorderRadius.circular(10),
                    border: Border.all(color: scheme.outlineVariant),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Row(
                        children: [
                          Container(
                            width: 26,
                            height: 22,
                            alignment: Alignment.center,
                            decoration: BoxDecoration(
                              color: scheme.primary,
                              borderRadius: BorderRadius.circular(6),
                            ),
                            child: Text(
                              'Aa',
                              style: TextStyle(
                                color: scheme.onPrimary,
                                fontSize: 11,
                                fontWeight: FontWeight.w700,
                              ),
                            ),
                          ),
                          const SizedBox(width: 7),
                          Expanded(
                            child: Text(
                              '阅读示例',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                color: scheme.onSurface,
                                fontSize: 12,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ],
                      ),
                      Container(
                        height: 7,
                        width: 54,
                        decoration: BoxDecoration(
                          color: scheme.primaryContainer,
                          borderRadius: BorderRadius.circular(4),
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _KeyCaptureDialog extends StatefulWidget {
  final LogicalKeyboardKey current;
  const _KeyCaptureDialog({required this.current});
  @override
  State<_KeyCaptureDialog> createState() => _KeyCaptureDialogState();
}

class _KeyCaptureDialogState extends State<_KeyCaptureDialog> {
  LogicalKeyboardKey? _k;
  @override
  void initState() {
    super.initState();
    _k = widget.current;
  }

  @override
  Widget build(BuildContext c) => AlertDialog(
    title: const Text('按下新按键'),
    content: Focus(
      autofocus: true,
      onKeyEvent: (n, e) {
        if (e is KeyDownEvent) {
          setState(() => _k = e.logicalKey);
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text('当前: ${_k?.debugName ?? '?'}', textAlign: TextAlign.center),
          const SizedBox(height: 8),
          Text(
            '按下任意键绑定',
            style: TextStyle(
              fontSize: 12,
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
        ],
      ),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.of(c).pop(),
        child: const Text('取消'),
      ),
      FilledButton(
        onPressed: () => Navigator.of(c).pop(_k ?? widget.current),
        child: const Text('确认'),
      ),
    ],
  );
}

/// 夸克根文件夹选择：与 115 同形——用给定 Cookie 建**临时会话** → 打开目录树 →
/// 返回选中的 `(fid, name)`；用后立即断开。
///
/// 复用 `Cloud115FolderPickerDialog`（它的文档明确写了"接收 listDirectory 回调、
/// 由调用方掌握会话生命周期，因此可同时服务新增与编辑流程"）——夸克与 115 的
/// 目录接口形状一致（`listDirectory(path)` → `List<DirEntry>`）。
Future<Cloud115FolderChoice?> _pickMobile139RootFolder({
  required BuildContext context,
  required String authorization,
  required String currentRootId,
}) async {
  final trimmed = authorization.trim();
  if (trimmed.isEmpty) {
    throw StateError('先扫码登录移动云盘才能浏览网盘文件夹');
  }
  final session = await mobile139Connect(
    authorization: trimmed,
    rootId: currentRootId.trim().isEmpty ? '/' : currentRootId.trim(),
  );
  try {
    if (!context.mounted) return null;
    return await showRchDialog<Cloud115FolderChoice>(
      context: context,
      builder: (c) => Cloud115FolderPickerDialog(
        title: '选择移动云盘漫画文件夹',
        listDirectory: (path) => mobile139List(session: session.id, path: path),
        initialPath: session.root,
      ),
    );
  } finally {
    try {
      await mobile139Disconnect(id: session.id);
    } catch (_) {}
  }
}

Future<Cloud115FolderChoice?> _pickQuarkRootFolder({
  required BuildContext context,
  required String cookie,
  required String currentRootId,
}) async {
  final trimmed = cookie.trim();
  if (trimmed.isEmpty) {
    throw StateError('先扫码获取 Cookie（或粘贴 Cookie）才能浏览网盘文件夹');
  }
  final session = await quarkConnect(
    cookie: trimmed,
    rootId: currentRootId.trim().isEmpty ? '0' : currentRootId.trim(),
  );
  try {
    if (!context.mounted) return null;
    return await showRchDialog<Cloud115FolderChoice>(
      context: context,
      builder: (c) => Cloud115FolderPickerDialog(
        title: '选择夸克漫画文件夹',
        listDirectory: (path) => quarkList(session: session.id, path: path),
        initialPath: session.root,
      ),
    );
  } finally {
    try {
      await quarkDisconnect(id: session.id);
    } catch (_) {
      // 断开失败不影响选择结果。
    }
  }
}

/// 115 根文件夹选择：用给定 Cookie 建一个**临时会话** → 打开网盘目录树 → 返回选中的
/// `(cid, name)`；会话用后立即断开。
///
/// 为什么需要：115 的根目录只能靠 `cid` 指定，手输要用户自己去网页端 URL 里翻。
/// 选择器 `Cloud115FolderPickerDialog`（`ui/cloud115_folder_picker.dart`）就是为此写的，
/// 但它在 `1bf2e37` 加入后**一直没有调用点** ——这里把入口接上：
/// 「选择文件夹」→ 自动把 `cid` 写进「根文件夹 ID」（名称留空时顺带填上）。
Future<Cloud115FolderChoice?> _pick115RootFolder({
  required BuildContext context,
  required String cookie,
  required String currentRootId,
}) async {
  final trimmed = cookie.trim();
  if (trimmed.isEmpty) {
    throw StateError('先扫码获取 Cookie（或粘贴 Cookie）才能浏览网盘文件夹');
  }
  final session = await cloud115CookieConnect(
    cookie: trimmed,
    rootId: currentRootId.trim().isEmpty ? '0' : currentRootId.trim(),
  );
  try {
    // 会话建立期间用户可能已关掉对话框：跨 await 使用 context 前必须确认仍挂载。
    if (!context.mounted) return null;
    return await showRchDialog<Cloud115FolderChoice>(
      context: context,
      builder: (c) => Cloud115FolderPickerDialog(
        listDirectory: (path) =>
            cloud115CookieList(session: session.id, path: path),
        initialPath: session.root,
      ),
    );
  } finally {
    try {
      await cloud115CookieDisconnect(id: session.id);
    } catch (_) {
      // 断开失败不影响选择结果。
    }
  }
}

class AddSourceDialog extends StatefulWidget {
  const AddSourceDialog({super.key, this.initialType = 'webdav'});

  final String initialType;

  @override
  State<AddSourceDialog> createState() => _AddDialogState();
}

class _AddDialogState extends State<AddSourceDialog> {
  String _type = 'webdav';
  String _sftpAuthMethod = 'password';
  bool _showAdv = false;
  final _scrollCtrl = ScrollController();
  final _a = TextEditingController(),
      _b = TextEditingController(),
      _u = TextEditingController(),
      _p = TextEditingController(),
      _s = TextEditingController(),
      _port = TextEditingController(),
      _token = TextEditingController(),
      _appKey = TextEditingController(),
      _secret = TextEditingController(),
      _rootId = TextEditingController(),
      _cookie = TextEditingController(),
      _cookie115 = TextEditingController(),
      _privateKey = TextEditingController(),
      _keyPassphrase = TextEditingController(),
      _s3Bucket = TextEditingController(),
      _s3Region = TextEditingController();

  @override
  void initState() {
    super.initState();
    _type = widget.initialType;
  }

  /// 115 扫码设备（默认 wechatmini 等冷门设备，避免挤掉网页端/App 旧登录）。
  String _qrApp = 'wechatmini';
  bool _t = false;
  String _busyLabel = '正在添加…';
  int _busyRequestId = 0;
  String? _e;

  @override
  void dispose() {
    _scrollCtrl.dispose();
    _cookie115.dispose();
    _privateKey.dispose();
    _keyPassphrase.dispose();
    _s3Bucket.dispose();
    _s3Region.dispose();
    super.dispose();
  }

  Future<void> _importSftpPrivateKey() async {
    try {
      final file = await openFile(
        acceptedTypeGroups: const [
          XTypeGroup(label: 'OpenSSH private key', extensions: ['key', 'pem']),
        ],
      );
      if (file == null || !mounted) return;
      final value = await file.readAsString();
      if (value.trim().isEmpty) {
        _setError('私钥文件为空');
        return;
      }
      setState(() {
        _privateKey.text = value;
        _e = null;
      });
    } catch (error) {
      if (mounted) _setError('读取私钥失败：$error');
    }
  }

  Future<void> _pickLocalDirectory() async {
    if (isAndroidPlatform && !await ensureAllFilesAccess(context)) return;
    if (!mounted) return;
    try {
      final selected = await getDirectoryPath(
        initialDirectory: _b.text.trim().isEmpty ? null : _b.text.trim(),
        confirmButtonText: '选择此目录',
      );
      if (selected == null || !mounted) return;
      setState(() {
        _b.text = selected.trim();
        _e = null;
      });
    } catch (error) {
      if (mounted) _setError('选择目录失败：$error');
    }
  }

  /// 设置表单错误并自动滚动到可见处：连接失败等反馈必须立即可见，
  /// 避免窄屏/横屏下错误被滚动区折叠（用户以为“点了没反应”）。
  void _setError(String msg) {
    setState(() => _e = msg);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scrollCtrl.hasClients) return;
      _scrollCtrl.animateTo(
        _scrollCtrl.position.maxScrollExtent,
        duration: const Duration(milliseconds: 200),
        curve: Curves.easeOut,
      );
    });
  }

  int? _startBusy(String label) {
    if (_t) return null;
    final requestId = ++_busyRequestId;
    setState(() {
      _t = true;
      _busyLabel = label;
      _e = null;
    });
    return requestId;
  }

  void _finishBusy(int requestId) {
    if (!mounted || requestId != _busyRequestId) return;
    setState(() => _t = false);
  }

  String get _baiduKey => _appKey.text.trim();
  String get _baiduSecret => _secret.text.trim();
  String get _appId => _appKey.text.trim();

  Future<void> _submit() async {
    final n = _a.text.trim();
    if (_type == 'webdav') {
      if (_u.text.trim().isEmpty) {
        _setError('请填写服务器地址');
        return;
      }
      setState(() {
        _t = true;
        _e = null;
      });
      try {
        final s = await webdavConnect(
          url: _u.text.trim(),
          username: _p.text.trim(),
          password: _s.text,
        );
        final source = BookSource(
          id: 'webdav_${DateTime.now().millisecondsSinceEpoch}',
          type: 'webdav',
          name: n.isEmpty ? _u.text.trim() : n,
          path: _b.text.trim().isEmpty ? s.root : _b.text.trim(),
          url: _u.text.trim(),
          username: _p.text.trim(),
          password: _s.text,
        );
        await LibraryStore.instance.addSource(source);
        rememberRemoteSession(source, s.id);
        unawaited(
          RemoteScanCoordinator.instance.startScanForAddedSource(source),
        );
        if (mounted) Navigator.of(context).pop();
      } catch (e) {
        _setError('连接失败:$e');
      } finally {
        if (mounted) setState(() => _t = false);
      }
    } else if (_type == 'sftp') {
      if (_u.text.trim().isEmpty) {
        _setError('请填写服务器地址');
        return;
      }
      if (_p.text.trim().isEmpty ||
          (_sftpAuthMethod == 'password' && _s.text.isEmpty) ||
          (_sftpAuthMethod == 'privateKey' && _privateKey.text.isEmpty)) {
        _setError(
          'Enter a username and credentials for the selected SFTP method',
        );
        return;
      }
      setState(() {
        _t = true;
        _e = null;
      });
      try {
        final (host, port) = _sftpHostPort();
        final actualFingerprint = await sftpProbeHostKey(
          host: host,
          port: port,
        );
        if (!mounted) return;
        final trusted = await confirmSftpHostKeyTrust(
          context,
          host: host,
          port: port,
          expectedFingerprint: '',
          actualFingerprint: actualFingerprint,
          expectedEndpoint: '',
          actualEndpoint: sftpEndpointKey(host, port),
        );
        if (!trusted || !mounted) return;
        final s = await sftpConnect(
          host: host,
          port: port,
          username: _p.text.trim(),
          authMethod: _sftpAuthMethod,
          password: _sftpAuthMethod == 'password' ? _s.text : '',
          privateKey: _sftpAuthMethod == 'privateKey' ? _privateKey.text : '',
          keyPassphrase: _sftpAuthMethod == 'privateKey'
              ? _keyPassphrase.text
              : '',
          expectedFingerprint: actualFingerprint,
        );
        final source = BookSource(
          id: 'sftp_${DateTime.now().millisecondsSinceEpoch}',
          type: 'sftp',
          name: n.isEmpty ? _u.text.trim() : n,
          path: _b.text.trim().isEmpty ? s.root : _b.text.trim(),
          url: _u.text.trim(),
          username: _p.text.trim(),
          password: _sftpAuthMethod == 'password' ? _s.text : null,
          port: port,
          hostKeyFingerprint: s.hostFingerprint,
          hostKeyEndpoint: sftpEndpointKey(host, port),
          sftpAuthMethod: _sftpAuthMethod,
          privateKey:
              _sftpAuthMethod != 'privateKey' || _privateKey.text.isEmpty
              ? null
              : _privateKey.text,
          privateKeyPassphrase:
              _sftpAuthMethod != 'privateKey' || _keyPassphrase.text.isEmpty
              ? null
              : _keyPassphrase.text,
        );
        try {
          await LibraryStore.instance.addSource(source);
        } finally {
          await sftpDisconnect(id: s.id);
        }
        unawaited(
          RemoteScanCoordinator.instance.startScanForAddedSource(source),
        );
        if (mounted) Navigator.of(context).pop();
      } catch (e) {
        _setError('连接失败:$e');
      } finally {
        if (mounted) setState(() => _t = false);
      }
    } else if (_type == 'ftp') {
      if (_u.text.trim().isEmpty) {
        _setError('请填写服务器地址');
        return;
      }
      if (_p.text.trim().isEmpty || _s.text.isEmpty) {
        _setError('请填写 FTP 用户名和密码');
        return;
      }
      setState(() {
        _t = true;
        _e = null;
      });
      try {
        final (host, port) = _ftpHostPort();
        final s = await ftpConnect(
          host: host,
          port: port,
          username: _p.text.trim(),
          password: _s.text,
          rootPath: _b.text.trim().isEmpty ? '/' : _b.text.trim(),
        );
        final source = BookSource(
          id: 'ftp_${DateTime.now().millisecondsSinceEpoch}',
          type: 'ftp',
          name: n.isEmpty ? _u.text.trim() : n,
          path: s.root,
          url: _u.text.trim(),
          username: _p.text.trim(),
          password: _s.text,
          port: port,
        );
        try {
          await LibraryStore.instance.addSource(source);
        } finally {
          await ftpDisconnect(id: s.id);
        }
        unawaited(
          RemoteScanCoordinator.instance.startScanForAddedSource(source),
        );
        if (mounted) Navigator.of(context).pop();
      } catch (e) {
        _setError('连接失败:$e');
      } finally {
        if (mounted) setState(() => _t = false);
      }
    } else if (_type == 's3') {
      if (_u.text.trim().isEmpty) {
        _setError('请填写 S3 Endpoint');
        return;
      }
      if (_s3Bucket.text.trim().isEmpty ||
          _p.text.trim().isEmpty ||
          _s.text.isEmpty) {
        _setError('请填写 S3 Bucket、Access Key ID 和 Secret Access Key');
        return;
      }
      setState(() {
        _t = true;
        _e = null;
      });
      try {
        final region = _s3Region.text.trim().isEmpty
            ? 'us-east-1'
            : _s3Region.text.trim();
        final s = await s3Connect(
          endpoint: _u.text.trim(),
          bucket: _s3Bucket.text.trim(),
          accessKey: _p.text.trim(),
          secretKey: _s.text,
          region: region,
          rootPath: _b.text.trim().isEmpty ? '/' : _b.text.trim(),
        );
        final source = BookSource(
          id: 's3_${DateTime.now().millisecondsSinceEpoch}',
          type: 's3',
          name: n.isEmpty ? _s3Bucket.text.trim() : n,
          path: s.root,
          url: _u.text.trim(),
          username: _p.text.trim(),
          password: _s.text,
          rootId: _s3Bucket.text.trim(),
          s3Region: region,
        );
        try {
          await LibraryStore.instance.addSource(source);
        } finally {
          await s3Disconnect(id: s.id);
        }
        unawaited(
          RemoteScanCoordinator.instance.startScanForAddedSource(source),
        );
        if (mounted) Navigator.of(context).pop();
      } catch (e) {
        _setError('连接失败:$e');
      } finally {
        if (mounted) setState(() => _t = false);
      }
    } else if (_type == 'smb') {
      setState(() {
        _t = true;
        _e = null;
      });
      try {
        final inputPath = _b.text.trim();
        final inputServer = _u.text.trim();
        final parsedPort = _port.text.trim().isEmpty
            ? 445
            : int.tryParse(_port.text.trim());
        if (parsedPort == null || parsedPort < 1 || parsedPort > 65535) {
          throw const FormatException('SMB 端口必须是 1 到 65535 之间的数字');
        }
        late final SmbSourceConfig config;
        if (inputPath.startsWith(r'\\')) {
          final legacy = SmbSourceConfig.parseLegacyUnc(inputPath);
          if (inputServer.isNotEmpty &&
              inputServer.toLowerCase() != legacy.server.toLowerCase()) {
            throw const FormatException('服务器地址与 UNC 路径中的服务器不一致');
          }
          config = SmbSourceConfig(
            server: legacy.server,
            port: parsedPort,
            share: legacy.share,
            rootPath: legacy.rootPath,
          );
        } else {
          config = SmbSourceConfig.fromSource(
            BookSource(
              id: 'smb_draft',
              type: 'smb',
              name: n,
              url: inputServer,
              port: parsedPort,
              path: inputPath,
            ),
          );
        }
        final source = BookSource(
          id: 'smb_${DateTime.now().millisecondsSinceEpoch}',
          type: 'smb',
          name: n.isEmpty ? config.canonicalPath : n,
          path: config.canonicalPath,
          url: config.server,
          port: config.port,
          username: _p.text.trim().isEmpty ? null : _p.text.trim(),
          password: _s.text.isEmpty ? null : _s.text,
        );
        await verifySmbSource(source);
        await LibraryStore.instance.addSource(source);
        unawaited(
          RemoteScanCoordinator.instance.startScanForAddedSource(source),
        );
        if (mounted) Navigator.of(context).pop();
      } catch (e) {
        _setError('SMB 连接失败:$e');
      } finally {
        if (mounted) setState(() => _t = false);
      }
    } else if (_type == 'baidu') {
      await _submitBaidu(n);
    } else if (_type == '115') {
      await _submit115(n);
    } else if (_type == 'quark') {
      await _submitQuark(n);
    } else if (_type == '139') {
      await _submitMobile139(n);
    } else {
      if (_b.text.trim().isEmpty) {
        _setError('请填写目录路径');
        return;
      }
      setState(() {
        _t = true;
        _e = null;
      });
      try {
        await LibraryStore.instance.addSource(
          BookSource(
            id: 'local_${DateTime.now().millisecondsSinceEpoch}',
            type: 'local',
            name: n.isEmpty ? _b.text.trim() : n,
            path: _b.text.trim(),
          ),
        );
        if (mounted) Navigator.of(context).pop();
      } catch (e) {
        _setError('添加书源失败:$e');
      } finally {
        if (mounted) setState(() => _t = false);
      }
    }
  }

  Future<void> _submitBaidu(String n) async {
    final rt = _token.text.trim();
    if (rt.isEmpty) {
      _setError('请先授权登录或粘贴 refresh_token');
      return;
    }
    setState(() {
      _t = true;
      _e = null;
    });
    try {
      final s = await baiduConnect(
        refreshToken: rt,
        appKey: _baiduKey,
        clientSecret: _baiduSecret,
        root: _b.text.trim().isEmpty ? '/' : _b.text.trim(),
      );
      final source = BookSource(
        id: 'baidu_${DateTime.now().millisecondsSinceEpoch}',
        type: 'baidu',
        name: n.isEmpty ? '百度网盘' : n,
        path: s.root,
        refreshToken: s.refreshToken,
        clientId: _baiduKey,
        clientSecret: _baiduSecret,
      );
      await LibraryStore.instance.addSource(source);
      rememberRemoteSession(source, s.id);
      unawaited(RemoteScanCoordinator.instance.startScanForAddedSource(source));
      if (mounted) Navigator.of(context).pop();
    } catch (e) {
      _setError('连接失败:$e');
    } finally {
      if (mounted) setState(() => _t = false);
    }
  }

  Future<void> _submit115(String n) async {
    final cookie = _cookie115.text.trim();
    final rt = _token.text.trim();
    if (cookie.isEmpty && rt.isEmpty) {
      _setError('请先「扫码获取 Cookie」（无需 APP ID），或展开高级选项走官方 APP ID 模式授权');
      return;
    }
    final busyRequestId = _startBusy(
      cookie.isNotEmpty ? '正在验证 115 Cookie 并添加书源…' : '正在连接 115 并添加书源…',
    );
    if (busyRequestId == null) return;
    try {
      if (cookie.isNotEmpty) {
        final s = await withProfileTiming(
          'cloud_115_cookie_connect',
          () => cloud115CookieConnect(
            cookie: cookie,
            rootId: _rootId.text.trim().isEmpty ? '0' : _rootId.text.trim(),
          ),
        );
        final source = BookSource(
          id: '115_${DateTime.now().millisecondsSinceEpoch}',
          type: '115',
          name: n.isEmpty ? '115 网盘' : n,
          path: s.root,
          rootId: s.root,
          cookie: s.cookie,
        );
        await LibraryStore.instance.addSource(source);
        rememberRemoteSession(source, s.id);
        unawaited(
          RemoteScanCoordinator.instance.startScanForAddedSource(source),
        );
      } else {
        final s = await withProfileTiming(
          'cloud_115_token_connect',
          () => cloud115Connect(
            refreshToken: rt,
            appId: _appId,
            rootId: _rootId.text.trim().isEmpty ? '0' : _rootId.text.trim(),
          ),
        );
        final source = BookSource(
          id: '115_${DateTime.now().millisecondsSinceEpoch}',
          type: '115',
          name: n.isEmpty ? '115 网盘' : n,
          path: s.root,
          refreshToken: s.refreshToken,
          clientId: _appId,
          rootId: s.root,
        );
        await LibraryStore.instance.addSource(source);
        rememberRemoteSession(source, s.id);
        unawaited(
          RemoteScanCoordinator.instance.startScanForAddedSource(source),
        );
      }
      if (mounted) Navigator.of(context).pop();
    } catch (e) {
      _setError('连接失败:$e');
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  Future<void> _submitQuark(String n) async {
    final cookie = _cookie.text.trim();
    if (cookie.isEmpty) {
      _setError('请粘贴夸克网盘 Cookie（pan.quark.cn 登录后 F12 复制）');
      return;
    }
    final busyRequestId = _startBusy('正在验证夸克 Cookie 并添加书源…');
    if (busyRequestId == null) return;
    try {
      final s = await withProfileTiming(
        'cloud_quark_cookie_connect',
        () => quarkConnect(
          cookie: cookie,
          rootId: _rootId.text.trim().isEmpty ? '0' : _rootId.text.trim(),
        ),
      );
      final source = BookSource(
        id: 'quark_${DateTime.now().millisecondsSinceEpoch}',
        type: 'quark',
        name: n.isEmpty ? '夸克网盘' : n,
        path: s.root,
        rootId: s.root,
        cookie: s.cookie,
      );
      await LibraryStore.instance.addSource(source);
      rememberRemoteSession(source, s.id);
      unawaited(RemoteScanCoordinator.instance.startScanForAddedSource(source));
      if (mounted) Navigator.of(context).pop();
    } catch (e) {
      _setError('连接失败:$e');
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  Future<void> _submitMobile139(String n) async {
    final auth = _cookie.text.trim();
    if (auth.isEmpty) {
      _setError('请先扫码登录移动云盘（中国移动云盘 App）');
      return;
    }
    final busyRequestId = _startBusy('正在验证移动云盘登录状态并添加书源…');
    if (busyRequestId == null) return;
    try {
      final root = _rootId.text.trim().isEmpty ? '/' : _rootId.text.trim();
      final s = await withProfileTiming(
        'cloud_139_connect',
        () => mobile139Connect(authorization: auth, rootId: root),
      );
      final source = BookSource(
        id: '139_${DateTime.now().millisecondsSinceEpoch}',
        type: '139',
        name: n.isEmpty ? '移动云盘' : n,
        path: s.root,
        rootId: s.root,
        cookie: s.authorization,
      );
      await LibraryStore.instance.addSource(source);
      rememberRemoteSession(source, s.id);
      unawaited(RemoteScanCoordinator.instance.startScanForAddedSource(source));
      if (mounted) Navigator.of(context).pop();
    } catch (e) {
      _setError('连接失败:$e');
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  /// 百度 OAuth：浏览器授权 → 粘贴授权码 → 换 token。
  Future<void> _baiduAuthorize() async {
    if (_baiduKey.isEmpty || _baiduSecret.isEmpty) {
      _setError('未配置百度 AppKey/SecretKey（必填：展开高级选项填写）');
      return;
    }
    try {
      final url = await baiduAuthUrl(appKey: _baiduKey);
      await launchUrl(Uri.parse(url), mode: LaunchMode.externalApplication);
    } catch (_) {}
    if (!mounted) return;
    final codeCtrl = TextEditingController();
    final ok = await showRchDialog<bool>(
      context: context,
      builder: (c) => AlertDialog(
        title: const Text('百度授权'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const Text(
              '浏览器已打开百度授权页，登录并同意后，把页面显示的授权码粘贴到这里。',
              style: TextStyle(fontSize: 12),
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
            child: const Text('换取 token'),
          ),
        ],
      ),
    );
    if (ok != true || codeCtrl.text.trim().isEmpty) return;
    try {
      final pair = await baiduExchangeCode(
        appKey: _baiduKey,
        clientSecret: _baiduSecret,
        code: codeCtrl.text.trim(),
      );
      if (mounted) {
        setState(() {
          _token.text = pair.refreshToken;
          _e = null;
        });
      }
    } catch (e) {
      if (mounted) _setError('授权失败:$e');
    }
  }

  /// 115 设备码授权：弹二维码 → 手机扫码 → 自动填 refresh_token。
  Future<void> _cloud115Authorize() async {
    if (_appId.isEmpty) {
      _setError('未配置 115 APP ID（必填：展开高级选项填写）');
      return;
    }
    final busyRequestId = _startBusy('正在获取 115 授权二维码…');
    if (busyRequestId == null) return;
    try {
      final qr = await withProfileTiming(
        'cloud_115_qr_start',
        () => cloud115QrStart(appId: _appId),
      ).timeout(const Duration(seconds: 20));
      if (!mounted) return;
      await showRchDialog<void>(
        context: context,
        builder: (c) => _QrScanDialog(
          payload: qr,
          onResult: (status, _, rt) {
            if (mounted) {
              if (status == 2 && rt != null) {
                setState(() {
                  _token.text = rt;
                  _e = null;
                });
              } else if (status == -1) {
                _setError('二维码已过期，请重新获取');
              } else if (status == -2) {
                _setError('已取消扫码');
              }
            }
          },
        ),
      );
    } on TimeoutException {
      if (mounted) _setError('获取 115 二维码超时（请检查网络/代理后重试）');
    } catch (e) {
      if (mounted) _setError('获取 115 二维码失败（请检查网络/代理后重试）:$e');
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  /// 115 网页扫码获取 Cookie：弹二维码 → 115 App 扫码 → 自动填 Cookie（无需 APP ID）。
  Future<void> _cloud115CookieAuthorize() async {
    final busyRequestId = _startBusy('正在获取 115 扫码登录二维码…');
    if (busyRequestId == null) return;
    try {
      final cookie = await scanCloud115Cookie(
        context,
        app: _qrApp,
        onError: (msg) {
          if (mounted) _setError(msg);
        },
      );
      if (cookie != null && mounted) {
        setState(() {
          _cookie115.text = cookie;
          _e = null;
        });
      }
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  /// 115：浏览网盘目录并选中根文件夹（选中的 `cid` 自动填进「根文件夹 ID」）。
  Future<void> _browse115RootFolder() async {
    final busyRequestId = _startBusy('正在连接 115 并读取网盘目录…');
    if (busyRequestId == null) return;
    try {
      final choice = await _pick115RootFolder(
        context: context,
        cookie: _cookie115.text,
        currentRootId: _rootId.text,
      );
      if (choice != null && mounted) {
        setState(() {
          _rootId.text = choice.id;
          if (_a.text.trim().isEmpty && choice.name.isNotEmpty) {
            _a.text = choice.name;
          }
        });
      }
    } catch (error) {
      if (mounted) _setError('浏览 115 文件夹失败：$error');
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  /// 移动云盘：扫码登录（手机「中国移动云盘」App），成功后保存 Authorization。
  Future<void> _scanMobile139() async {
    final busyRequestId = _startBusy('正在获取移动云盘扫码登录二维码…');
    if (busyRequestId == null) return;
    try {
      final auth = await scanMobile139Login(
        context,
        onError: (message) {
          if (mounted) _setError(message);
        },
      );
      if (auth != null && mounted) {
        setState(() {
          _cookie.text = auth;
          _e = null;
        });
      }
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  /// 移动云盘：浏览网盘目录并选中根文件夹（选中的 fileId 自动填进「根文件夹 ID」）。
  Future<void> _browseMobile139RootFolder() async {
    final busyRequestId = _startBusy('正在连接移动云盘并读取网盘目录…');
    if (busyRequestId == null) return;
    try {
      final choice = await _pickMobile139RootFolder(
        context: context,
        authorization: _cookie.text,
        currentRootId: _rootId.text,
      );
      if (choice != null && mounted) {
        setState(() {
          _rootId.text = choice.id;
          if (_a.text.trim().isEmpty && choice.name.isNotEmpty) {
            _a.text = choice.name;
          }
        });
      }
    } catch (error) {
      if (mounted) _setError('浏览移动云盘文件夹失败：$error');
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  /// 夸克：扫码获取 Cookie（手机夸克 App），成功后自动填入 Cookie 输入框。
  Future<void> _scanQuarkCookie() async {
    final busyRequestId = _startBusy('正在获取夸克扫码登录二维码…');
    if (busyRequestId == null) return;
    try {
      final cookie = await scanQuarkCookie(
        context,
        onError: (message) {
          if (mounted) _setError(message);
        },
      );
      if (cookie != null && mounted) {
        setState(() {
          _cookie.text = cookie;
          _e = null;
        });
      }
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  /// 夸克：浏览网盘目录并选中根文件夹（选中的 fid 自动填进「根文件夹 ID」）。
  Future<void> _browseQuarkRootFolder() async {
    final busyRequestId = _startBusy('正在连接夸克并读取网盘目录…');
    if (busyRequestId == null) return;
    try {
      final choice = await _pickQuarkRootFolder(
        context: context,
        cookie: _cookie.text,
        currentRootId: _rootId.text,
      );
      if (choice != null && mounted) {
        setState(() {
          _rootId.text = choice.id;
          if (_a.text.trim().isEmpty && choice.name.isNotEmpty) {
            _a.text = choice.name;
          }
        });
      }
    } catch (error) {
      if (mounted) _setError('浏览夸克文件夹失败：$error');
    } finally {
      _finishBusy(busyRequestId);
    }
  }

  /// 解析 SFTP 服务器地址：`host` / `host:port`，端口缺省取端口字段或 22。
  (String, int) _sftpHostPort() {
    final portText = _port.text.trim();
    final configuredPort = int.tryParse(portText);
    if (portText.isNotEmpty &&
        (configuredPort == null ||
            configuredPort < 1 ||
            configuredPort > 65535)) {
      throw const FormatException('SFTP port must be between 1 and 65535');
    }
    return sftpHostPortOf(
      BookSource(
        id: 'sftp_draft',
        type: 'sftp',
        name: 'SFTP',
        url: _u.text.trim(),
        port: configuredPort ?? 22,
      ),
    );
  }

  /// 解析 FTP 服务器地址：`host` / `host:port`，端口缺省取端口字段或 21。
  (String, int) _ftpHostPort() {
    final portText = _port.text.trim();
    final configuredPort = int.tryParse(portText);
    if (portText.isNotEmpty &&
        (configuredPort == null ||
            configuredPort < 1 ||
            configuredPort > 65535)) {
      throw const FormatException('FTP port must be between 1 and 65535');
    }
    return sftpHostPortOf(
      BookSource(
        id: 'ftp_draft',
        type: 'ftp',
        name: 'FTP',
        url: _u.text.trim(),
        port: configuredPort ?? 21,
      ),
    );
  }

  @override
  Widget build(BuildContext c) => AlertDialog(
    title: const Text('添加书源'),
    content: ConstrainedBox(
      constraints: BoxConstraints(maxWidth: dialogMaxWidth(c)),
      child: SingleChildScrollView(
        controller: _scrollCtrl,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            DropdownMenu<String>(
              initialSelection: _type,
              label: const Text('类型'),
              expandedInsets: EdgeInsets.zero,
              dropdownMenuEntries: const [
                DropdownMenuEntry(
                  value: 'local',
                  label: '本地目录',
                  leadingIcon: Icon(Icons.folder),
                ),
                DropdownMenuEntry(
                  value: 'webdav',
                  label: 'WebDAV',
                  leadingIcon: Icon(Icons.cloud),
                ),
                DropdownMenuEntry(
                  value: 'smb',
                  label: 'SMB',
                  leadingIcon: Icon(Icons.lan),
                ),
                DropdownMenuEntry(
                  value: 'sftp',
                  label: 'SFTP',
                  leadingIcon: Icon(Icons.dns),
                ),
                DropdownMenuEntry(
                  value: 'ftp',
                  label: 'FTP',
                  leadingIcon: Icon(Icons.storage),
                ),
                DropdownMenuEntry(
                  value: 's3',
                  label: 'S3',
                  leadingIcon: Icon(Icons.cloud_sync),
                ),
                DropdownMenuEntry(
                  value: 'baidu',
                  label: '百度网盘',
                  leadingIcon: Icon(Icons.cloud_queue),
                ),
                DropdownMenuEntry(
                  value: '115',
                  label: '115 网盘',
                  leadingIcon: Icon(Icons.cloud_upload),
                ),
                DropdownMenuEntry(
                  value: 'quark',
                  label: '夸克网盘',
                  leadingIcon: Icon(Icons.cloud_done),
                ),
                DropdownMenuEntry(
                  value: '139',
                  label: '移动云盘',
                  leadingIcon: Icon(Icons.cloud_queue),
                ),
              ],
              onSelected: (v) => setState(() {
                _type = v ?? 'webdav';
                _e = null;
                _showAdv = false;
              }),
            ),
            const SizedBox(height: 16),
            TextField(
              controller: _a,
              decoration: const InputDecoration(
                labelText: '名称(可选)',
                border: OutlineInputBorder(),
                isDense: true,
              ),
            ),
            const SizedBox(height: 10),
            if (_type == 'local')
              Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  TextField(
                    controller: _b,
                    decoration: const InputDecoration(
                      labelText: '目录路径',
                      hintText: r'F:\comic\漫畫',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                  ),
                  const SizedBox(height: 8),
                  OutlinedButton.icon(
                    onPressed: _t ? null : _pickLocalDirectory,
                    icon: const Icon(Icons.folder_open),
                    label: const Text('选择文件夹'),
                  ),
                ],
              )
            else if (_type == 'smb') ...[
              TextField(
                controller: _u,
                decoration: const InputDecoration(
                  labelText: '服务器地址',
                  hintText: '192.168.1.10 或 nas.local',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _port,
                keyboardType: TextInputType.number,
                decoration: const InputDecoration(
                  labelText: 'SMB端口(默认445)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _b,
                decoration: const InputDecoration(
                  labelText: '共享名/初始目录',
                  hintText: 'comic/漫画（也可粘贴旧 UNC 路径）',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _p,
                decoration: const InputDecoration(
                  labelText: '用户名（可选）',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _s,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: '密码（可选）',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const Padding(
                padding: EdgeInsets.only(top: 6),
                child: Text('用户名和密码均留空时会尝试 Guest 访问。'),
              ),
            ] else if (_type == 'webdav') ...[
              TextField(
                controller: _u,
                decoration: const InputDecoration(
                  labelText: '服务器地址',
                  hintText: 'https://nas:5006/dav',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _p,
                decoration: const InputDecoration(
                  labelText: '用户名',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _s,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: '密码',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _b,
                decoration: const InputDecoration(
                  labelText: '初始路径(可选,默认根目录)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
            ] else if (_type == 'sftp') ...[
              TextField(
                controller: _u,
                decoration: const InputDecoration(
                  labelText: '服务器地址',
                  hintText: '192.168.1.10 或 nas:2222',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _port,
                keyboardType: TextInputType.number,
                decoration: const InputDecoration(
                  labelText: '端口(默认22)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _p,
                decoration: const InputDecoration(
                  labelText: '用户名',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              DropdownButtonFormField<String>(
                initialValue: _sftpAuthMethod,
                decoration: const InputDecoration(
                  labelText: 'Authentication method',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
                items: const [
                  DropdownMenuItem(value: 'password', child: Text('Password')),
                  DropdownMenuItem(
                    value: 'privateKey',
                    child: Text('Private key'),
                  ),
                ],
                onChanged: _t
                    ? null
                    : (value) {
                        if (value == null) return;
                        setState(() {
                          _sftpAuthMethod = value;
                          if (value == 'password') {
                            _privateKey.clear();
                            _keyPassphrase.clear();
                          } else {
                            _s.clear();
                          }
                        });
                      },
              ),
              const SizedBox(height: 10),
              if (_sftpAuthMethod == 'password')
                TextField(
                  controller: _s,
                  obscureText: true,
                  decoration: const InputDecoration(
                    labelText: 'Password',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                )
              else ...[
                OutlinedButton.icon(
                  onPressed: _t ? null : _importSftpPrivateKey,
                  icon: const Icon(Icons.key),
                  label: Text(
                    _privateKey.text.isEmpty
                        ? 'Import OpenSSH private key'
                        : 'Private key imported',
                  ),
                ),
                if (_privateKey.text.isNotEmpty)
                  TextButton.icon(
                    onPressed: _t
                        ? null
                        : () => setState(() {
                            _privateKey.clear();
                            _keyPassphrase.clear();
                          }),
                    icon: const Icon(Icons.delete_outline),
                    label: const Text('Remove private key'),
                  ),
                TextField(
                  controller: _keyPassphrase,
                  obscureText: true,
                  decoration: const InputDecoration(
                    labelText: 'Private key passphrase (optional)',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
              ],
              const SizedBox(height: 10),
              TextField(
                controller: _b,
                decoration: const InputDecoration(
                  labelText: '初始路径(可选,默认/)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
            ] else if (_type == 'ftp') ...[
              TextField(
                controller: _u,
                decoration: const InputDecoration(
                  labelText: '服务器地址',
                  hintText: '192.168.1.10 或 nas:2121',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _port,
                keyboardType: TextInputType.number,
                decoration: const InputDecoration(
                  labelText: '端口(默认21)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _p,
                decoration: const InputDecoration(
                  labelText: '用户名',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _s,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: '密码',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _b,
                decoration: const InputDecoration(
                  labelText: '初始路径(可选,默认/)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
            ] else if (_type == 's3') ...[
              TextField(
                controller: _u,
                decoration: const InputDecoration(
                  labelText: 'Endpoint(含协议，如 http://127.0.0.1:5246)',
                  hintText: 'https://s3.example.com',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _s3Bucket,
                decoration: const InputDecoration(
                  labelText: 'Bucket',
                  hintText: '1',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _p,
                decoration: const InputDecoration(
                  labelText: 'Access Key ID',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _s,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: 'Secret Access Key',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _s3Region,
                decoration: const InputDecoration(
                  labelText: 'Region(可选,默认 us-east-1)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _b,
                decoration: const InputDecoration(
                  labelText: '初始路径(可选,默认/)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
            ] else if (_type == 'baidu') ...[
              TextField(
                controller: _b,
                decoration: const InputDecoration(
                  labelText: '根目录(默认/)',
                  hintText: '/漫画',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              OutlinedButton.icon(
                onPressed: _t ? null : _baiduAuthorize,
                icon: const Icon(Icons.login),
                label: const Text('授权登录'),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _token,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: 'refresh_token(授权后自动填入，也可直接粘贴)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 6),
              TextButton(
                onPressed: () => setState(() => _showAdv = !_showAdv),
                child: Text(_showAdv ? '收起高级选项' : '高级选项（必填 AppKey/SecretKey）'),
              ),
              if (_showAdv) ...[
                TextField(
                  controller: _appKey,
                  decoration: const InputDecoration(
                    labelText: 'AppKey(必填)',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: _secret,
                  obscureText: true,
                  decoration: const InputDecoration(
                    labelText: 'SecretKey(必填)',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
              ],
            ] else if (_type == 'quark') ...[
              TextField(
                controller: _rootId,
                decoration: const InputDecoration(
                  labelText: '根文件夹 ID(默认 0)',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _cookie,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: 'Cookie(可扫码自动填入，或 F12 复制)',
                  hintText: 'stoken=...; pds=...; __puus=...',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 6),
              OutlinedButton.icon(
                onPressed: _t ? null : _scanQuarkCookie,
                icon: const Icon(Icons.qr_code_2, size: 18),
                label: const Text('扫码获取 Cookie（无需 F12）'),
              ),
              const SizedBox(height: 6),
              OutlinedButton.icon(
                onPressed: _t ? null : _browseQuarkRootFolder,
                icon: const Icon(Icons.folder_open, size: 18),
                label: const Text('选择文件夹（自动填根文件夹 ID）'),
              ),
            ] else if (_type == '139') ...[
              TextField(
                controller: _rootId,
                decoration: const InputDecoration(
                  labelText: '根文件夹 ID（默认 /）',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 6),
              OutlinedButton.icon(
                onPressed: _t ? null : _scanMobile139,
                icon: const Icon(Icons.qr_code_2, size: 18),
                label: const Text('扫码登录（中国移动云盘 App）'),
              ),
              if (_cookie.text.trim().isNotEmpty)
                const Padding(
                  padding: EdgeInsets.only(top: 4),
                  child: Text(
                    '已登录，可以继续选择文件夹或直接添加',
                    style: TextStyle(fontSize: 12),
                  ),
                ),
              const SizedBox(height: 6),
              OutlinedButton.icon(
                onPressed: _t ? null : _browseMobile139RootFolder,
                icon: const Icon(Icons.folder_open, size: 18),
                label: const Text('选择文件夹（自动填根文件夹 ID）'),
              ),
            ] else ...[
              TextField(
                controller: _rootId,
                decoration: const InputDecoration(
                  labelText: '根文件夹 ID(留空=网盘根目录)',
                  hintText: '115 网页端进入目标文件夹，复制 URL 中 cid= 后的数字；也可用下方「选择文件夹」',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 6),
              OutlinedButton.icon(
                onPressed: _t ? null : _browse115RootFolder,
                icon: const Icon(Icons.folder_open, size: 18),
                label: const Text('选择文件夹（自动填根文件夹 ID）'),
              ),
              const SizedBox(height: 10),
              OutlinedButton.icon(
                onPressed: _t ? null : _cloud115CookieAuthorize,
                icon: const Icon(Icons.qr_code_2),
                label: const Text('扫码获取 Cookie（无需 APP ID）'),
              ),
              const SizedBox(height: 6),
              TextField(
                controller: _cookie115,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: 'Cookie（扫码后自动填入，也可浏览器 F12 复制）',
                  hintText: 'UID=...; CID=...; SEID=...; KID=...',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
              ),
              const SizedBox(height: 6),
              TextButton(
                onPressed: () => setState(() => _showAdv = !_showAdv),
                child: Text(_showAdv ? '收起高级选项' : '高级选项（扫码设备 / 官方 APP ID 模式）'),
              ),
              if (_showAdv) ...[
                DropdownButton<String>(
                  value: _qrApp,
                  isExpanded: true,
                  items: const [
                    DropdownMenuItem(
                      value: 'wechatmini',
                      child: Text('wechatmini（微信小程序，默认推荐）'),
                    ),
                    DropdownMenuItem(value: 'tv', child: Text('tv（电视端，冷门推荐）')),
                    DropdownMenuItem(value: 'android', child: Text('android')),
                    DropdownMenuItem(value: 'ios', child: Text('ios')),
                    DropdownMenuItem(
                      value: 'alipaymini',
                      child: Text('alipaymini（支付宝小程序）'),
                    ),
                    DropdownMenuItem(
                      value: 'qandroid',
                      child: Text('qandroid'),
                    ),
                    DropdownMenuItem(
                      value: 'web',
                      child: Text('web（会顶掉网页端登录）'),
                    ),
                  ],
                  onChanged: (v) => setState(() => _qrApp = v ?? 'wechatmini'),
                ),
                const SizedBox(height: 4),
                Text(
                  '提示：选不常用设备可避免挤掉网页端/App 旧登录；Windows/Mac/Linux 客户端已下架不可用。',
                  style: TextStyle(
                    fontSize: 11,
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                ),
                const Divider(height: 16),
                OutlinedButton.icon(
                  onPressed: _t ? null : _cloud115Authorize,
                  icon: const Icon(Icons.qr_code),
                  label: const Text('官方模式：APP ID 扫码授权'),
                ),
                const SizedBox(height: 6),
                TextField(
                  controller: _token,
                  obscureText: true,
                  decoration: const InputDecoration(
                    labelText: 'refresh_token（官方模式，授权后自动填入）',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: _appKey,
                  decoration: const InputDecoration(
                    labelText: 'APP ID（官方模式必填）',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
              ],
            ],
            if (_e != null)
              Padding(
                padding: const EdgeInsets.only(top: 10),
                child: Text(
                  _e!,
                  style: TextStyle(
                    color: Theme.of(context).colorScheme.error,
                    fontSize: 12,
                  ),
                ),
              ),
          ],
        ),
      ),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.of(c).pop(),
        child: const Text('取消'),
      ),
      FilledButton(
        onPressed: _t ? null : _submit,
        child: _t
            ? Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  SizedBox(
                    width: 16,
                    height: 16,
                    child: CircularProgressIndicator(
                      strokeWidth: 2,
                      color: Theme.of(context).colorScheme.onPrimary,
                    ),
                  ),
                  const SizedBox(width: 8),
                  Text(_busyLabel),
                ],
              )
            : const Text('添加'),
      ),
    ],
  );
}

/// 115 扫码授权对话框：渲染二维码并轮询状态。
class _QrScanDialog extends StatefulWidget {
  final Cloud115QrPayload payload;
  final void Function(int status, String? accessToken, String? refreshToken)
  onResult;
  const _QrScanDialog({required this.payload, required this.onResult});
  @override
  State<_QrScanDialog> createState() => _QrScanDialogState();
}

class _QrScanDialogState extends State<_QrScanDialog> {
  final ValueNotifier<String> _status = ValueNotifier('请用 115 APP 扫码');
  Timer? _timer;
  bool _polling = false;

  @override
  void initState() {
    super.initState();
    _timer = Timer.periodic(const Duration(seconds: 2), (_) => _pollOnce());
    _pollOnce();
  }

  @override
  void dispose() {
    _timer?.cancel();
    _status.dispose();
    super.dispose();
  }

  Future<void> _pollOnce() async {
    if (_polling) return; // 防止上次请求未返回时并发轮询
    _polling = true;
    try {
      final r = await cloud115QrPoll(
        uid: widget.payload.uid,
        time: widget.payload.time,
        sign: widget.payload.sign,
      );
      if (!mounted) return;
      if (r.status == 2) {
        _timer?.cancel();
        widget.onResult(2, r.accessToken, r.refreshToken);
        Navigator.of(context).pop();
        return;
      }
      if (r.status == 1) {
        _status.value = '已扫码，请在手机上确认';
      } else if (r.status == -1 || r.status == -2) {
        _timer?.cancel();
        widget.onResult(r.status, null, null);
        Navigator.of(context).pop();
      }
    } catch (_) {
      // 网络抖动继续下一轮
    } finally {
      _polling = false;
    }
  }

  @override
  Widget build(BuildContext c) => AlertDialog(
    scrollable: true,
    title: const Text('115 扫码授权'),
    content: Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        // 与 Cookie 对话框一致：避免 QrImageView 的 LayoutBuilder 与
        // AlertDialog IntrinsicWidth 冲突导致对话框无法渲染。
        SizedBox(
          width: 220,
          height: 220,
          child: CustomPaint(
            painter: QrPainter(
              data: widget.payload.qrcode,
              version: QrVersions.auto,
            ),
          ),
        ),
        const SizedBox(height: 10),
        ValueListenableBuilder<String>(
          valueListenable: _status,
          builder: (_, s, _) => Text(s, style: const TextStyle(fontSize: 12)),
        ),
      ],
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.of(c).pop(),
        child: const Text('关闭'),
      ),
    ],
  );
}

/// Android "所有文件访问"授权入口：显示授权状态，未授权时引导去系统授权页。
class _StoragePermissionTile extends StatefulWidget {
  const _StoragePermissionTile();
  @override
  State<_StoragePermissionTile> createState() => _StoragePermissionTileState();
}

class _StoragePermissionTileState extends State<_StoragePermissionTile>
    with WidgetsBindingObserver {
  bool? _granted;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _check();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) _check();
  }

  Future<void> _check() async {
    bool? g;
    try {
      g = await isAllFilesAccessGranted();
    } catch (_) {
      g = false;
    }
    if (mounted) setState(() => _granted = g);
  }

  @override
  Widget build(BuildContext c) {
    final granted = _granted;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text(
          '存储权限',
          style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
        ),
        const SizedBox(height: 4),
        if (granted == null)
          Text(
            '检查中…',
            style: TextStyle(
              fontSize: 12,
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          )
        else if (granted)
          Text(
            '已授权，可读取 /sdcard 等外部目录。',
            style: TextStyle(
              fontSize: 12,
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          )
        else ...[
          Text(
            '授权后可读取 /sdcard 等外部目录。',
            style: TextStyle(
              fontSize: 12,
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
          const SizedBox(height: 6),
          FilledButton.tonal(
            onPressed: () {
              openAllFilesAccessSettings();
            },
            child: const Text('去授权'),
          ),
        ],
      ],
    );
  }
}
