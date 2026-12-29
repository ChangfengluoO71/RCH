import 'dart:convert';

import 'package:app/src/rust/api/db.dart' as frb;
import 'package:flutter/foundation.dart';

typedef SearchHistoryReader = Future<String?> Function();
typedef SearchHistoryWriter = Future<void> Function(String value);

/// 跨书源搜索历史：仅本地保存、不参与跨设备同步。
///
/// 存储复用现有 app_settings 表（key = [storageKey]），不触碰阅读记录/标签。
/// 规则：trim 后大小写不敏感去重、最新置顶、默认最多保留 12 条。
class SearchHistoryStore extends ChangeNotifier {
  SearchHistoryStore({
    SearchHistoryReader? reader,
    SearchHistoryWriter? writer,
    this.maxEntries = 12,
  }) : _reader = reader ?? _defaultReader,
       _writer = writer ?? _defaultWriter;

  static const String storageKey = 'crossSourceSearchHistory';
  static final SearchHistoryStore instance = SearchHistoryStore();

  final SearchHistoryReader _reader;
  final SearchHistoryWriter _writer;
  final int maxEntries;

  final List<String> _entries = <String>[];
  bool _loaded = false;
  Future<void>? _loading;
  Future<void> _writeQueue = Future<void>.value();

  bool get loaded => _loaded;
  List<String> get entries => List<String>.unmodifiable(_entries);

  Future<void> ensureLoaded() {
    if (_loaded) return Future<void>.value();
    return _loading ??= _load();
  }

  Future<void> _load() async {
    try {
      final raw = await _reader();
      if (raw != null && raw.trim().isNotEmpty) {
        final decoded = jsonDecode(raw);
        if (decoded is List) {
          final seen = <String>{};
          for (final item in decoded) {
            if (item is! String) continue;
            final value = item.trim();
            if (value.isEmpty) continue;
            final key = value.toLowerCase();
            if (!seen.add(key)) continue;
            _entries.add(value);
            if (_entries.length >= maxEntries) break;
          }
        }
      }
    } catch (_) {
      // 存储损坏或尚未初始化时按空历史处理，不影响搜索本身。
    } finally {
      _loaded = true;
      notifyListeners();
    }
  }

  Future<void> record(String raw) async {
    await ensureLoaded();
    final value = raw.trim();
    if (value.isEmpty) return;
    _entries.removeWhere((e) => e.toLowerCase() == value.toLowerCase());
    _entries.insert(0, value);
    if (_entries.length > maxEntries) {
      _entries.removeRange(maxEntries, _entries.length);
    }
    notifyListeners();
    await _persist();
  }

  Future<void> remove(String value) async {
    await ensureLoaded();
    final before = _entries.length;
    _entries.removeWhere((e) => e == value);
    if (_entries.length == before) return;
    notifyListeners();
    await _persist();
  }

  Future<void> clear() async {
    await ensureLoaded();
    if (_entries.isEmpty) return;
    _entries.clear();
    notifyListeners();
    await _persist();
  }

  Future<void> _persist() {
    final snapshot = jsonEncode(_entries);
    _writeQueue = _writeQueue.then((_) async {
      try {
        await _writer(snapshot);
      } catch (_) {
        // 写失败保留内存态；后续操作会再次尝试保存完整列表。
      }
    });
    return _writeQueue;
  }

  static Future<String?> _defaultReader() async {
    final rows = await frb.dbLoadAllSettings();
    for (final row in rows) {
      if (row.key == storageKey) return row.value;
    }
    return null;
  }

  static Future<void> _defaultWriter(String value) =>
      frb.dbSaveSetting(key: storageKey, value: value);
}
