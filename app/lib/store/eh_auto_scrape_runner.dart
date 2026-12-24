import 'dart:convert';

import 'package:app/repository/tag_repository.dart';
import 'package:app/src/rust/api/db.dart' as dbapi;
import 'package:app/src/rust/api/scraper.dart' as scraperapi;
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:app/store/models.dart';
import 'package:flutter/foundation.dart';

/// E 站自动刮削的持久配置与无界面执行器。
///
/// 配置仍在设置页修改；运行按钮在任务进度浮层的详情条里。这样设置页只保留
/// 书源/文件夹/上限，不再放一份运行状态和结果列表。
class EhAutoScrapeRunner extends ChangeNotifier {
  EhAutoScrapeRunner._();
  static final instance = EhAutoScrapeRunner._();

  static const _sourceKey = 'eh_auto_scrape_source_id';
  static const _folderKey = 'eh_auto_scrape_folder';
  static const _limitKey = 'eh_auto_scrape_limit';

  bool _loaded = false;
  String? _sourceId;
  String _folder = '';
  int _limit = 50;
  bool _running = false;
  bool _cancelRequested = false;
  int _done = 0;
  int _total = 0;
  int _autoWritten = 0;
  String lastStatus = '尚未运行';

  bool get loaded => _loaded;
  String? get sourceId => _sourceId;
  String get folder => _folder;
  int get limit => _limit;
  bool get running => _running;
  int get done => _done;
  int get total => _total;
  int get autoWritten => _autoWritten;
  double? get progress => _total > 0 ? _done / _total : null;

  Future<void> ensureLoaded() async {
    if (_loaded) return;
    try {
      final entries = await dbapi.dbLoadAllSettings();
      String? read(String key) {
        for (final e in entries) {
          if (e.key == key) return e.value;
        }
        return null;
      }

      final source = read(_sourceKey)?.trim();
      _sourceId = source == null || source.isEmpty ? null : source;
      _folder = read(_folderKey)?.trim() ?? '';
      _limit = (int.tryParse(read(_limitKey)?.trim() ?? '') ?? 50).clamp(
        1,
        5000,
      );
    } catch (_) {}
    _loaded = true;
    notifyListeners();
  }

  bool get isConfigured {
    final id = _sourceId;
    return id != null && LibraryStore.instance.sourceById(id) != null;
  }

  Future<void> setSourceId(String? value) async {
    _sourceId = value;
    notifyListeners();
    await dbapi.dbSaveSetting(key: _sourceKey, value: value ?? '');
  }

  Future<void> setFolder(String value) async {
    _folder = value.trim();
    notifyListeners();
    await dbapi.dbSaveSetting(key: _folderKey, value: _folder);
  }

  Future<void> setLimit(int value) async {
    _limit = value.clamp(1, 5000);
    notifyListeners();
    await dbapi.dbSaveSetting(key: _limitKey, value: '$_limit');
  }

  void cancel() {
    if (_running) {
      _cancelRequested = true;
      notifyListeners();
    }
  }

  Future<bool> run() async {
    if (_running) return false;
    await ensureLoaded();
    final sourceId = _sourceId;
    final source = sourceId == null
        ? null
        : LibraryStore.instance.sourceById(sourceId);
    if (source == null) {
      lastStatus = '请先在设置 → 书源与采集 → E 站自动刮削中选择书源';
      notifyListeners();
      return false;
    }
    final lease = LongTaskRegistry.instance.tryRegister(
      kind: 'eh_auto_scrape',
      label: 'E站自动刮削',
      phase: '读取刮削提案',
    );
    if (lease == null) return false;
    _running = true;
    _cancelRequested = false;
    _done = 0;
    _total = 0;
    _autoWritten = 0;
    lastStatus = '准备识别';
    notifyListeners();
    try {
      final store = EhSubscriptionStore.instance;
      if (!store.rulesLoaded) await store.init();
      final props = await scraperapi.dbLoadScrapeProposals(
        limit: 100000,
        state: 'ready',
      );
      final prefix = _folder.trim();
      final rows = <({String bookKey, String title, String number, Map<String, dynamic>? plan, String? error})>[];
      for (final p in props) {
        if (p.sourceId != source.id) continue;
        if (prefix.isNotEmpty && !p.path.startsWith(prefix)) continue;
        final sem = (jsonDecode(p.semanticJson) as Map?) ?? const {};
        final rawTitle = (sem['work_title'] as String?)?.trim() ?? '';
        final fallback = p.title?.trim() ?? p.filename;
        final title = rawTitle.isNotEmpty ? rawTitle : fallback;
        final semChapter = (sem['chapter'] as String?)?.trim() ?? '';
        final semVolume = (sem['volume'] as String?)?.trim() ?? '';
        final number = sequenceNumberOf(
          chapter: semChapter.isNotEmpty
              ? semChapter
              : (p.chapter ?? ''),
          volume: semVolume.isNotEmpty ? semVolume : (p.volume ?? ''),
        );
        rows.add((
          bookKey: p.bookKey,
          title: title,
          number: number,
          plan: null,
          error: null,
        ));
      }
      if (rows.isEmpty) {
        lastStatus = '该范围内没有可识别的刮削结果（先在智能刮削里跑一轮）';
        return false;
      }
      final todo = rows.take(_limit).toList();
      _total = todo.length;
      final byKey = {for (final p in props) p.bookKey: p};
      lease.update(phase: '识别 0/$_total', progress: 0);
      notifyListeners();
      for (var i = 0; i < todo.length; i++) {
        if (_cancelRequested) break;
        final row = todo[i];
        String? error;
        Map<String, dynamic>? plan;
        try {
          final p = byKey[row.bookKey];
          final creators = <String>[];
          if (p != null) {
            try {
              final sem = (jsonDecode(p.semanticJson) as Map?) ?? const {};
              for (final c in (sem['creators'] as List?) ?? const []) {
                final n = ((c as Map)['name'] as String?)?.trim() ?? '';
                if (n.isNotEmpty && !creators.contains(n)) creators.add(n);
              }
            } catch (_) {}
          }
          final meta = LibraryStore.instance.metas[row.bookKey];
          final snapshot = <String, dynamic>{
            'author': meta?.author ?? '',
            'series': meta?.series ?? '',
            'summary': meta?.summary ?? '',
            'tags': TagRepository.instance.tagsForBook(row.bookKey),
          };
          final number = row.number.isNotEmpty
              ? row.number
              : sequenceNumberOf(
                  chapter: meta?.chapter ?? '',
                  volume: meta?.volume ?? '',
                );
          plan = await store.planImportLive(
            workTitle: row.title,
            creators: creators,
            snapshot: snapshot,
            number: number,
          );
          final matchedUnique =
              plan?['status'] == 'matched' && plan?['matched_by'] == 'title';
          if (matchedUnique) {
            await _applyPlan(row.bookKey, plan!);
            _autoWritten++;
          }
        } catch (e) {
          error = '$e';
        }
        _done++;
        lease.update(phase: '识别 $_done/$_total', progress: _done / _total);
        notifyListeners();
        if (error != null) {
          debugPrint('[EhAutoScrapeRunner] ${row.title}: $error');
        }
      }
      lastStatus = _cancelRequested
          ? '已停止：识别 $_done/$_total，自动写入 $_autoWritten 本'
          : '本轮完成：识别 $_done/$_total 本，自动写入 $_autoWritten 本（其余待确认）';
      return true;
    } catch (error) {
      lastStatus = '识别失败：$error';
      return false;
    } finally {
      lease.dispose();
      _running = false;
      notifyListeners();
    }
  }

  Future<void> _applyPlan(String bookKey, Map<String, dynamic> plan) async {
    for (final t in (plan['tags'] as List?) ?? const []) {
      final name = (t as Map)['name'] as String?;
      if (name == null || name.isEmpty) continue;
      TagRepository.instance.link(bookKey, name);
    }
    await TagRepository.instance.persistBookLinks(bookKey);
    final meta = LibraryStore.instance.metas[bookKey];
    if (meta != null) {
      var changed = false;
      for (final f in (plan['fields'] as List?) ?? const []) {
        final field = (f as Map)['field'] as String?;
        final value = (f['value'] as String?)?.trim() ?? '';
        if (value.isEmpty) continue;
        switch (field) {
          case 'author':
            if (meta.author.trim().isEmpty) {
              meta.author = value;
              changed = true;
            }
          case 'series':
            if (meta.series.trim().isEmpty) {
              meta.series = value;
              changed = true;
            }
        }
      }
      if (changed) LibraryStore.instance.updateMeta(meta);
    }
    await LibraryStore.instance.saveToDisk();
  }
}
