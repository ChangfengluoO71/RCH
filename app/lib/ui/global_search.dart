// 跨设备资料库搜索（Phase 6.4）。
//
// 结果直接来自 Rust 分页 SQL（dbSearchBooks），展示 设备 / 书源 / path / 标签 / 状态，
// 不整载 library_index；滚动到底加载更多。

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

class GlobalSearchResults extends StatefulWidget {
  final String query;
  final Set<String> tags;
  final bool includeRemote;
  final ValueNotifier<int>? countNotifier;
  final GlobalBookSearch? search;

  const GlobalSearchResults({
    super.key,
    required this.query,
    required this.tags,
    required this.includeRemote,
    this.countNotifier,
    this.search,
  });

  @override
  State<GlobalSearchResults> createState() => _GlobalSearchResultsState();
}

class _GlobalSearchResultsState extends State<GlobalSearchResults> {
  final List<frb.BookSearchDto> _results = [];
  bool _loading = false;
  bool _hasMore = true;
  int _offset = 0;
  int _requestGeneration = 0;
  static const _page = 100;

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
    setState(() {
      _loading = true;
      if (clear) {
        _results.clear();
        _offset = 0;
        _hasMore = true;
      }
    });
    try {
      final search = widget.search;
      final page = search == null
          ? await LibraryCatalogStore.instance.searchBooks(
              query: query,
              tags: tags,
              includeRemote: includeRemote,
              limit: _page,
              offset: clear ? 0 : _offset,
            )
          : await search(
              query: query,
              tags: tags,
              includeRemote: includeRemote,
              limit: _page,
              offset: clear ? 0 : _offset,
            );
      if (!mounted || generation != _requestGeneration) return;
      setState(() {
        _results.addAll(page);
        _offset += page.length;
        _hasMore = page.length == _page;
      });
      widget.countNotifier?.value = _results.length;
    } catch (_) {
      if (mounted && generation == _requestGeneration) {
        setState(() => _hasMore = false);
      }
    } finally {
      if (mounted && generation == _requestGeneration) {
        setState(() => _loading = false);
      }
    }
  }

  void _open(BuildContext context, frb.BookSearchDto b) {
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
    if (_results.isEmpty) {
      return _loading
          ? const Center(child: CircularProgressIndicator())
          : Center(
              child: Text(
                '没有匹配的漫画',
                style: TextStyle(
                  color: Theme.of(context).colorScheme.onSurfaceVariant,
                ),
              ),
            );
    }
    return ListView.builder(
      key: isCompact(context) ? PageStorageKey<String>(_pageStorageKey) : null,
      padding: const EdgeInsets.all(12),
      itemCount: _results.length + (_hasMore ? 1 : 0),
      itemBuilder: (c, i) {
        if (i >= _results.length) {
          return Padding(
            padding: const EdgeInsets.all(8),
            child: _loading
                ? const Center(
                    child: SizedBox(
                      width: 18,
                      height: 18,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    ),
                  )
                : Center(
                    child: TextButton(
                      onPressed: () => _load(clear: false),
                      child: const Text('加载更多', style: TextStyle(fontSize: 12)),
                    ),
                  ),
          );
        }
        final b = _results[i];
        return comicDetailContextMenu(
          context,
          onDetails: () => _openDetails(context, b),
          child: ListTile(
            dense: true,
            leading: Text(
              LibraryCatalogStore.statusEmoji(b.status),
              style: const TextStyle(fontSize: 16),
            ),
            title: Row(
              children: [
                if (TagRepository.instance.isFavoriteBook(
                  bookKeyOf(b.sourceType, b.sourceId, b.path),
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
                    b.title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontSize: 14),
                  ),
                ),
              ],
            ),
            subtitle: Text(
              '${b.deviceName} / ${b.sourceName} / ${b.path}'
              '${b.tags.isNotEmpty ? ' · #${b.tags.replaceAll(',', ' #')}' : ''}',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 11,
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
            onTap: () => _open(context, b),
            onLongPress: isCompact(context)
                ? () => showComicDetailPrompt(
                    context,
                    onDetails: () => _openDetails(context, b),
                  )
                : null,
          ),
        );
      },
    );
  }
}
