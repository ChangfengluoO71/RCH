// 跨书源搜索（原跨设备资料库搜索，Phase 6.4 演进）。
//
// 结果直接来自 Rust 分页 SQL（dbSearchBooksPage），展示真实总数 / 已加载进度，
// 使用封面卡片、来源徽标、标签与文字化可读状态。仅可见卡片懒加载封面。

import 'package:app/src/rust/api/library.dart' as frb;
import 'package:app/repository/tag_repository.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/ui/book_detail_page.dart';
import 'package:app/ui/book_navigation.dart';
import 'package:app/ui/comic_cover.dart';
import 'package:app/ui/common.dart';
import 'package:app/ui/opener.dart';
import 'package:flutter/material.dart';

typedef GlobalBookSearch =
    Future<List<frb.BookSearchDto>> Function({
      required String query,
      required List<String> tags,
      required bool includeRemote,
      required int limit,
      required int offset,
    });

/// 分页结果 + 真实总数。
class GlobalSearchPageData {
  final List<frb.BookSearchDto> items;
  final int total;

  const GlobalSearchPageData({required this.items, required this.total});
}

typedef GlobalBookSearchPage =
    Future<GlobalSearchPageData> Function({
      required String query,
      required List<String> tags,
      required bool includeRemote,
      required int limit,
      required int offset,
    });

const Color _searchGold = Color(0xFFF4C86A);
const Color _searchLavender = Color(0xFFB7A6FF);
const Color _searchGreen = Color(0xFF78D9A7);
const Color _searchAmber = Color(0xFFFFC66D);
const Color _searchPink = Color(0xFFE6A6D4);
const Color _searchGoldBadge = Color(0xFFFFD56E);

class GlobalSearchResults extends StatefulWidget {
  final String query;
  final Set<String> tags;
  final bool includeRemote;

  /// 兼容旧调用：收到当前真实总数（用于需要外部计数展示的场景）。
  final ValueNotifier<int>? countNotifier;

  /// 兼容测试/旧调用：返回单页 items 的注入搜索。
  final GlobalBookSearch? search;

  /// 新分页注入搜索（返回 items + total）；为空时走 LibraryCatalogStore。
  final GlobalBookSearchPage? searchPage;

  /// 点击结果时触发（首页用于记录搜索历史）。
  final VoidCallback? onResultOpened;

  /// 空结果时移除非空标签。
  final ValueChanged<String>? onRemoveTag;

  /// 空结果时清空搜索。
  final VoidCallback? onClearSearch;

  final int pageSize;

  const GlobalSearchResults({
    super.key,
    required this.query,
    required this.tags,
    required this.includeRemote,
    this.countNotifier,
    this.search,
    this.searchPage,
    this.onResultOpened,
    this.onRemoveTag,
    this.onClearSearch,
    this.pageSize = 100,
  });

  @override
  State<GlobalSearchResults> createState() => _GlobalSearchResultsState();
}

class _GlobalSearchResultsState extends State<GlobalSearchResults> {
  final List<frb.BookSearchDto> _results = [];
  int _total = 0;
  bool _loading = false;
  Object? _error;
  int _requestGeneration = 0;

  String get _pageStorageKey {
    final tags = widget.tags.toList()..sort();
    return 'compact-global-search:${widget.query}:${tags.join(',')}:'
        '${widget.includeRemote}';
  }

  @override
  void initState() {
    super.initState();
    TagRepository.instance.addListener(_onFavoritesChanged);
    _load(clear: true);
  }

  void _onFavoritesChanged() {
    if (mounted) setState(() {});
  }

  @override
  void dispose() {
    TagRepository.instance.removeListener(_onFavoritesChanged);
    super.dispose();
  }

  @override
  void didUpdateWidget(covariant GlobalSearchResults old) {
    super.didUpdateWidget(old);
    if (old.query != widget.query ||
        old.tags.length != widget.tags.length ||
        !old.tags.containsAll(widget.tags) ||
        old.includeRemote != widget.includeRemote) {
      _load(clear: true);
    }
  }

  Future<void> _load({required bool clear}) async {
    if (_loading && !clear) return;
    final generation = ++_requestGeneration;
    final query = widget.query;
    final tags = widget.tags.toList()..sort();
    final includeRemote = widget.includeRemote;
    final offset = clear ? 0 : _results.length;
    setState(() {
      _loading = true;
      _error = null;
      if (clear) {
        _results.clear();
        _total = 0;
      }
    });
    try {
      GlobalSearchPageData pageData;
      final injectedPage = widget.searchPage;
      final injected = widget.search;
      if (injectedPage != null) {
        pageData = await injectedPage(
          query: query,
          tags: tags,
          includeRemote: includeRemote,
          limit: widget.pageSize,
          offset: offset,
        );
      } else if (injected != null) {
        final items = await injected(
          query: query,
          tags: tags,
          includeRemote: includeRemote,
          limit: widget.pageSize,
          offset: offset,
        );
        pageData = GlobalSearchPageData(
          items: items,
          total: clear ? items.length : _total,
        );
      } else {
        final dto = await LibraryCatalogStore.instance.searchBooksPage(
          query: query,
          tags: tags,
          includeRemote: includeRemote,
          limit: widget.pageSize,
          offset: offset,
        );
        pageData = GlobalSearchPageData(
          items: dto.items,
          total: dto.total.toInt(),
        );
      }
      if (!mounted || generation != _requestGeneration) return;
      setState(() {
        _results.addAll(pageData.items);
        _total = pageData.total < _results.length
            ? _results.length
            : pageData.total;
        _error = null;
      });
      widget.countNotifier?.value = _total;
    } catch (error) {
      if (mounted && generation == _requestGeneration) {
        setState(() => _error = error);
      }
    } finally {
      if (mounted && generation == _requestGeneration) {
        setState(() => _loading = false);
      }
    }
  }

  void _maybeLoadMore() {
    if (_loading || _results.isEmpty || _results.length >= _total) return;
    _load(clear: false);
  }

  bool _onScroll(ScrollNotification notification) {
    if (notification.metrics.axis != Axis.vertical) return false;
    if (notification.metrics.pixels >=
        notification.metrics.maxScrollExtent - 300) {
      _maybeLoadMore();
    }
    return false;
  }

  void _recordOpened() {
    widget.onResultOpened?.call();
  }

  void _open(BuildContext context, frb.BookSearchDto b) {
    _recordOpened();
    final local = LibraryStore.instance.sourceById(b.sourceId);
    final canRead =
        b.status != 'index_only' && local != null && !local.remoteOnly;
    void details() => _openDetails(context, b);
    comicTapHandler(
      context,
      canRead: canRead,
      onRead: canRead
          ? () => openBook(context, local, b.path, b.title)
          : details,
      onDetails: details,
      onDesktopTap: () => _openAsBefore(context, b, local),
    )();
  }

  void _openAsBefore(
    BuildContext context,
    frb.BookSearchDto b,
    BookSource? local,
  ) {
    if (b.status == 'index_only' || local == null) {
      _openDetails(context, b);
      return;
    }
    openBook(context, local, b.path, b.title);
  }

  void _openDetails(BuildContext context, frb.BookSearchDto b) {
    final local = LibraryStore.instance.sourceById(b.sourceId);
    final source = b.status != 'index_only' && local != null
        ? local
        : BookSource(
            id: b.sourceId,
            type: b.sourceType,
            name: b.sourceName,
            path: b.path,
            remoteOnly: b.isRemote,
            originDeviceId: b.deviceId,
          );
    Navigator.of(context).push(
      MaterialPageRoute(
        builder: (_) =>
            BookDetailPage(source: source, path: b.path, title: b.title),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final compact = isCompact(context);
        final available = constraints.maxWidth;
        // 宽屏：结果区限制最大可读宽度并改为双列（每列约 540dp）；
        // 中等宽度单列上限 720dp；手机紧凑布局保持原有全宽单列。
        final twoColumns = !compact && available >= 880;
        final maxWidth = twoColumns ? 1120.0 : 720.0;
        final targetWidth = compact
            ? available
            : (available < maxWidth ? available : maxWidth);
        final columns = twoColumns ? 2 : 1;
        final rowCount = (_results.length + columns - 1) ~/ columns;
        return Center(
          child: SizedBox(
            width: targetWidth,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _buildSummary(context),
                Expanded(
                  child: _results.isEmpty
                      ? _buildEmptyOrError(context)
                      : NotificationListener<ScrollNotification>(
                          onNotification: _onScroll,
                          child: ListView.builder(
                            key: compact
                                ? PageStorageKey<String>(_pageStorageKey)
                                : null,
                            padding: const EdgeInsets.fromLTRB(16, 2, 16, 8),
                            itemCount: rowCount + 1,
                            itemBuilder: (c, i) {
                              if (i >= rowCount) return _buildFooter(context);
                              if (columns == 1) {
                                return Padding(
                                  padding: const EdgeInsets.only(bottom: 10),
                                  child: _buildCard(c, _results[i]),
                                );
                              }
                              return Padding(
                                padding: const EdgeInsets.only(bottom: 10),
                                child: IntrinsicHeight(
                                  child: Row(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.stretch,
                                    children: [
                                      Expanded(
                                        child: _buildCard(
                                          c,
                                          _results[i * 2],
                                        ),
                                      ),
                                      const SizedBox(width: 12),
                                      Expanded(
                                        child: i * 2 + 1 < _results.length
                                            ? _buildCard(
                                                c,
                                                _results[i * 2 + 1],
                                              )
                                            : const SizedBox.shrink(),
                                      ),
                                    ],
                                  ),
                                ),
                              );
                            },
                          ),
                        ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  Widget _buildSummary(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final initialLoading = _loading && _results.isEmpty && _error == null;
    final Widget left;
    if (initialLoading) {
      left = Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          const SizedBox(
            width: 14,
            height: 14,
            child: CircularProgressIndicator(strokeWidth: 2, color: _searchGold),
          ),
          const SizedBox(width: 8),
          Text(
            '搜索中…',
            style: TextStyle(fontSize: 12.2, color: scheme.onSurfaceVariant),
          ),
        ],
      );
    } else {
      left = Text.rich(
        key: const ValueKey<String>('search-count-text'),
        TextSpan(
          children: [
            const TextSpan(text: '共 '),
            TextSpan(
              text: '$_total',
              style: const TextStyle(
                color: _searchGold,
                fontSize: 17,
                fontWeight: FontWeight.w800,
              ),
            ),
            const TextSpan(text: ' 本'),
          ],
        ),
        style: TextStyle(
          fontSize: 12.2,
          color: scheme.onSurfaceVariant,
          fontWeight: FontWeight.w500,
        ),
      );
    }
    String? trailing;
    if (_loading && _results.isNotEmpty) {
      trailing = '加载中…';
    } else if (_error != null && _results.isNotEmpty) {
      trailing = '加载失败';
    } else if (_results.isNotEmpty && _results.length < _total) {
      trailing = '已显示 ${_results.length} / 共 $_total 本';
    } else if (_results.isNotEmpty && _total > 0) {
      trailing = '已显示全部';
    }
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 16, 16, 10),
      child: Row(
        children: [
          left,
          const Spacer(),
          if (trailing != null)
            Text(
              trailing,
              key: const ValueKey<String>('search-progress-text'),
              style: TextStyle(
                fontSize: 11.2,
                color: scheme.onSurfaceVariant,
                fontWeight: FontWeight.w500,
              ),
            ),
        ],
      ),
    );
  }

  Widget _buildEmptyOrError(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    if (_loading) {
      return const Center(child: CircularProgressIndicator(color: _searchGold));
    }
    if (_error != null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(28),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(
                Icons.wifi_off_rounded,
                size: 40,
                color: scheme.onSurfaceVariant,
              ),
              const SizedBox(height: 12),
              Text(
                '搜索失败，请稍后重试',
                style: TextStyle(
                  fontSize: 15,
                  fontWeight: FontWeight.w600,
                  color: scheme.onSurface,
                ),
              ),
              const SizedBox(height: 10),
              TextButton.icon(
                onPressed: () => _load(clear: true),
                icon: const Icon(Icons.refresh_rounded, size: 18),
                label: const Text('重试'),
              ),
            ],
          ),
        ),
      );
    }
    final firstTag = widget.tags.isEmpty ? null : widget.tags.first;
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(32, 24, 32, 32),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Container(
              width: 78,
              height: 78,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                gradient: LinearGradient(
                  begin: Alignment.topLeft,
                  end: Alignment.bottomRight,
                  colors: [
                    _searchLavender.withAlpha(46),
                    scheme.surfaceContainerHighest.withAlpha(90),
                  ],
                ),
                border: Border.all(color: _searchLavender.withAlpha(55)),
              ),
              child: Stack(
                alignment: Alignment.center,
                children: [
                  const Icon(
                    Icons.search_rounded,
                    size: 36,
                    color: _searchLavender,
                  ),
                  Positioned(
                    right: 17,
                    top: 16,
                    child: Container(
                      width: 7,
                      height: 7,
                      decoration: const BoxDecoration(
                        color: _searchGold,
                        shape: BoxShape.circle,
                      ),
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(height: 18),
            Text(
              '没有找到匹配的漫画',
              style: TextStyle(
                fontSize: 16,
                fontWeight: FontWeight.w600,
                color: scheme.onSurface,
              ),
            ),
            const SizedBox(height: 8),
            Text(
              firstTag != null
                  ? '标签 #$firstTag 与当前关键词需要同时匹配。\n试试减少关键词，或移除这个标签。'
                  : '试试更换关键词或缩短文件名片段。',
              textAlign: TextAlign.center,
              style: TextStyle(
                fontSize: 12.3,
                height: 1.7,
                color: scheme.onSurfaceVariant,
              ),
            ),
            const SizedBox(height: 20),
            if (firstTag != null && widget.onRemoveTag != null) ...[
              TextButton.icon(
                key: ValueKey('search-empty-remove-tag'),
                onPressed: () => widget.onRemoveTag!(firstTag),
                icon: const Icon(Icons.close_rounded, size: 17),
                label: Text('移除 #$firstTag'),
                style: TextButton.styleFrom(
                  foregroundColor: _searchLavender,
                  backgroundColor: _searchLavender.withAlpha(28),
                  padding: const EdgeInsets.symmetric(
                    horizontal: 16,
                    vertical: 10,
                  ),
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(12),
                  ),
                ),
              ),
              const SizedBox(height: 4),
              if (widget.onClearSearch != null)
                TextButton(
                  key: const ValueKey('search-empty-clear'),
                  onPressed: widget.onClearSearch,
                  style: TextButton.styleFrom(
                    foregroundColor: scheme.onSurfaceVariant,
                  ),
                  child: const Text('清空搜索'),
                ),
            ] else if (widget.onClearSearch != null)
              TextButton(
                key: const ValueKey('search-empty-clear'),
                onPressed: widget.onClearSearch,
                child: const Text('清空搜索'),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildFooter(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    if (_loading) {
      return const Padding(
        padding: EdgeInsets.symmetric(vertical: 16),
        child: Center(
          child: SizedBox(
            width: 18,
            height: 18,
            child: CircularProgressIndicator(
              strokeWidth: 2,
              color: _searchGold,
            ),
          ),
        ),
      );
    }
    if (_error != null) {
      return Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Center(
          child: TextButton.icon(
            onPressed: () => _load(clear: false),
            icon: const Icon(Icons.refresh_rounded, size: 16),
            label: const Text('加载失败，点击重试'),
          ),
        ),
      );
    }
    if (_results.length < _total) {
      return Padding(
        padding: const EdgeInsets.symmetric(vertical: 6),
        child: Center(
          child: TextButton(
            onPressed: _maybeLoadMore,
            child: const Text('加载更多', style: TextStyle(fontSize: 12)),
          ),
        ),
      );
    }
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 8, 4, 16),
      child: Row(
        children: [
          Expanded(
            child: Divider(color: scheme.outlineVariant.withAlpha(70)),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 10),
            child: Text(
              '已显示全部 $_total 本',
              style: TextStyle(
                fontSize: 10.6,
                color: scheme.onSurfaceVariant,
              ),
            ),
          ),
          Expanded(
            child: Divider(color: scheme.outlineVariant.withAlpha(70)),
          ),
        ],
      ),
    );
  }

  Widget _buildCard(BuildContext context, frb.BookSearchDto b) {
    final scheme = Theme.of(context).colorScheme;
    final local = LibraryStore.instance.sourceById(b.sourceId);
    final coverSource = b.status != 'index_only' && local != null
        ? local
        : BookSource(
            id: b.sourceId,
            type: b.sourceType,
            name: b.sourceName,
            path: b.path,
            remoteOnly: b.isRemote,
            originDeviceId: b.deviceId,
          );
    final isFavorite = TagRepository.instance.isFavoriteBook(
      bookKeyOf(b.sourceType, b.sourceId, b.path),
    );
    final accent = _sourceAccent(b.sourceType, scheme);
    final usesUnifiedRemote = b.sourceType != 'local';
    final tags = b.tags
        .split(',')
        .map((e) => e.trim())
        .where((e) => e.isNotEmpty)
        .toList();
    final folder = _breadcrumb(b);
    return comicDetailContextMenu(
      context,
      onDetails: () => _openDetails(context, b),
      child: Material(
        color: scheme.surfaceContainerHigh,
        clipBehavior: Clip.antiAlias,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(17),
          side: BorderSide(color: scheme.outlineVariant.withAlpha(55)),
        ),
        child: InkWell(
          key: ValueKey<String>('search-result-${b.bookId}'),
          borderRadius: BorderRadius.circular(17),
          onTap: () => _open(context, b),
          onLongPress: isCompact(context)
              ? () => showComicDetailPrompt(
                  context,
                  onDetails: () => _openDetails(context, b),
                )
              : null,
          child: Padding(
            padding: const EdgeInsets.all(11),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                SizedBox(
                  width: 64,
                  height: 88,
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(10),
                    child: Stack(
                      fit: StackFit.expand,
                      children: [
                        ComicCover(
                          source: coverSource,
                          path: b.path,
                          fit: BoxFit.cover,
                          preferUnifiedRemote: usesUnifiedRemote,
                          remoteAssetId: usesUnifiedRemote ? b.bookId : null,
                          placeholder: _SearchCoverPlaceholder(
                            title: b.title,
                            accent: accent,
                          ),
                        ),
                        if (isFavorite)
                          Positioned(
                            left: 4,
                            top: 4,
                            child: Container(
                              width: 19,
                              height: 19,
                              decoration: BoxDecoration(
                                color: Colors.black.withAlpha(140),
                                borderRadius: BorderRadius.circular(6),
                              ),
                              child: const Icon(
                                Icons.bookmark_rounded,
                                size: 13,
                                color: _searchGoldBadge,
                              ),
                            ),
                          ),
                      ],
                    ),
                  ),
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text.rich(
                        _titleSpan(b.title),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                      const SizedBox(height: 5),
                      Row(
                        children: [
                          Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 6,
                              vertical: 3,
                            ),
                            decoration: BoxDecoration(
                              color: accent.withAlpha(28),
                              borderRadius: BorderRadius.circular(6),
                            ),
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                Container(
                                  width: 5,
                                  height: 5,
                                  decoration: BoxDecoration(
                                    color: accent,
                                    shape: BoxShape.circle,
                                  ),
                                ),
                                const SizedBox(width: 4),
                                ConstrainedBox(
                                  constraints: const BoxConstraints(
                                    maxWidth: 142,
                                  ),
                                  child: Text(
                                    _sourceBadgeLabel(b),
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      fontSize: 10.2,
                                      fontWeight: FontWeight.w700,
                                      color: accent,
                                    ),
                                  ),
                                ),
                              ],
                            ),
                          ),
                          if (folder.isNotEmpty) ...[
                            const SizedBox(width: 6),
                            Icon(
                              Icons.folder_rounded,
                              size: 12,
                              color: scheme.onSurfaceVariant,
                            ),
                            const SizedBox(width: 2),
                            Expanded(
                              child: Text(
                                folder,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  fontSize: 11.2,
                                  color: scheme.onSurfaceVariant,
                                ),
                              ),
                            ),
                          ],
                        ],
                      ),
                      const SizedBox(height: 8),
                      Row(
                        children: [
                          Expanded(
                            child: tags.isEmpty
                                ? const SizedBox.shrink()
                                : Wrap(
                                    spacing: 4,
                                    runSpacing: 4,
                                    children: [
                                      for (final tag in tags.take(3))
                                        Container(
                                          padding: const EdgeInsets.symmetric(
                                            horizontal: 6,
                                            vertical: 3,
                                          ),
                                          decoration: BoxDecoration(
                                            color: _searchLavender.withAlpha(26),
                                            borderRadius: BorderRadius.circular(
                                              7,
                                            ),
                                          ),
                                          child: Text(
                                            '#$tag',
                                            style: const TextStyle(
                                              fontSize: 10.2,
                                              fontWeight: FontWeight.w600,
                                              color: _searchLavender,
                                            ),
                                          ),
                                        ),
                                      if (tags.length > 3)
                                        Text(
                                          '+${tags.length - 3}',
                                          style: TextStyle(
                                            fontSize: 10.2,
                                            color: scheme.onSurfaceVariant,
                                          ),
                                        ),
                                    ],
                                  ),
                          ),
                          const SizedBox(width: 6),
                          _StatusPill(status: b.status),
                        ],
                      ),
                    ],
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.only(left: 4, top: 32),
                  child: Icon(
                    Icons.chevron_right_rounded,
                    size: 18,
                    color: scheme.onSurfaceVariant.withAlpha(150),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  TextSpan _titleSpan(String title) {
    final scheme = _schemeFromContext;
    final match = RegExp(r'^(.*?)(\.[A-Za-z0-9]{1,5})$').firstMatch(title);
    if (match == null) {
      return TextSpan(
        text: title,
        style: TextStyle(
          fontSize: 15.2,
          fontWeight: FontWeight.w600,
          color: scheme?.onSurface,
        ),
      );
    }
    return TextSpan(
      children: [
        TextSpan(
          text: match.group(1),
          style: TextStyle(
            fontSize: 15.2,
            fontWeight: FontWeight.w600,
            color: scheme?.onSurface,
          ),
        ),
        TextSpan(
          text: match.group(2),
          style: TextStyle(
            fontSize: 13.5,
            fontWeight: FontWeight.w500,
            color: scheme?.onSurfaceVariant,
          ),
        ),
      ],
    );
  }

  ColorScheme? get _schemeFromContext {
    final ctx = context;
    return Theme.of(ctx).colorScheme;
  }

  String _breadcrumb(frb.BookSearchDto b) {
    var path = b.path.replaceAll('\\', '/');
    final title = b.title.trim();
    var parts = path.split('/').where((s) => s.isNotEmpty).toList();
    const opaque = {'115', 'quark', 'baidu', '139'};
    if (opaque.contains(b.sourceType) && parts.isNotEmpty) {
      if (RegExp(r'^(\d{8,}|[0-9a-fA-F]{16,})$').hasMatch(parts.first)) {
        parts.removeAt(0);
      }
    }
    if (parts.isNotEmpty && RegExp(r'^[A-Za-z]:$').hasMatch(parts.first)) {
      parts.removeAt(0);
    }
    if (title.isNotEmpty) {
      while (parts.isNotEmpty && _sameBreadcrumbStem(parts.last, title)) {
        parts.removeAt(parts.length - 1);
      }
    }
    if (parts.isEmpty) return '';
    if (parts.length <= 2) return parts.join(' / ');
    return parts.sublist(parts.length - 2).join(' / ');
  }

  /// 标题可能来自不带扩展名的元数据，而路径末段带 .pdf/.zip；
  /// 比较时同时比较去扩展名的 stem，避免把文件名重复显示在目录面包屑里。
  bool _sameBreadcrumbStem(String a, String b) {
    final la = a.toLowerCase();
    final lb = b.toLowerCase();
    if (la == lb) return true;
    final ext = RegExp(r'\.[a-z0-9]{1,5}$');
    final sa = la.replaceFirst(ext, '');
    final sb = lb.replaceFirst(ext, '');
    return sa.isNotEmpty && sa == sb;
  }

  String _sourceTypeLabel(String type) => switch (type) {
    'quark' => '夸克',
    '115' => '115',
    'baidu' => '百度网盘',
    '139' => '移动云盘',
    'local' => '本地',
    'webdav' => 'WebDAV',
    'smb' => 'SMB',
    'sftp' => 'SFTP',
    'ftp' => 'FTP',
    's3' => 'S3',
    _ => type.isEmpty ? '书源' : type,
  };

  String _sourceBadgeLabel(frb.BookSearchDto b) {
    final typeLabel = _sourceTypeLabel(b.sourceType);
    final name = b.sourceName.trim();
    final base = (name.isEmpty || name == b.sourceType || name == typeLabel)
        ? typeLabel
        : '$typeLabel · $name';
    if (b.isRemote &&
        b.deviceName.trim().isNotEmpty &&
        b.deviceName.trim() != '本机') {
      return '$base · ${b.deviceName.trim()}';
    }
    return base;
  }

  Color _sourceAccent(String type, ColorScheme scheme) => switch (type) {
    'quark' => _searchGold,
    '115' => _searchLavender,
    _ => scheme.onSurfaceVariant,
  };

}

class _StatusPill extends StatelessWidget {
  const _StatusPill({required this.status});

  final String status;

  @override
  Widget build(BuildContext context) {
    final color = switch (status) {
      'read' => _searchGreen,
      'needs_network' => _searchAmber,
      _ => _searchPink,
    };
    final label = switch (status) {
      'read' => '可读',
      'needs_network' => '需联网',
      _ => '仅索引',
    };
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 3),
      decoration: BoxDecoration(
        color: color.withAlpha(26),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Container(
            width: 5,
            height: 5,
            decoration: BoxDecoration(color: color, shape: BoxShape.circle),
          ),
          const SizedBox(width: 4),
          Text(
            label,
            style: TextStyle(
              fontSize: 10.2,
              fontWeight: FontWeight.w600,
              color: color,
            ),
          ),
        ],
      ),
    );
  }
}

class _SearchCoverPlaceholder extends StatelessWidget {
  const _SearchCoverPlaceholder({required this.title, required this.accent});

  final String title;
  final Color accent;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final trimmed = title.trim();
    final initial = trimmed.isEmpty
        ? '书'
        : String.fromCharCode(trimmed.runes.first);
    return DecoratedBox(
      decoration: BoxDecoration(
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: [
            Color.alphaBlend(accent.withAlpha(54), scheme.surfaceContainerHigh),
            Color.alphaBlend(accent.withAlpha(18), scheme.surfaceContainerHighest),
          ],
        ),
      ),
      child: Center(
        child: ExcludeSemantics(
          child: Text(
            initial,
            style: TextStyle(
              fontSize: 26,
              fontWeight: FontWeight.w700,
              color: accent.withAlpha(190),
            ),
          ),
        ),
      ),
    );
  }
}
