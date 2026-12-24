import 'package:app/store/eh_auto_scrape_runner.dart';
import 'package:app/store/library_store.dart';
import 'package:flutter/material.dart';

/// 设置页「E 站自动刮削」配置：只保存书源、文件夹前缀和每轮上限。
/// 运行按钮已移到全局任务进度浮层的详细条目里。
class EhAutoScrapePanel extends StatefulWidget {
  const EhAutoScrapePanel({super.key});

  @override
  State<EhAutoScrapePanel> createState() => _EhAutoScrapePanelState();
}

class _EhAutoScrapePanelState extends State<EhAutoScrapePanel> {
  final _folderCtrl = TextEditingController();
  final _limitCtrl = TextEditingController();
  bool _syncedFromRunner = false;
  bool _folderInitialized = false;
  bool _limitInitialized = false;

  @override
  void initState() {
    super.initState();
    EhAutoScrapeRunner.instance.ensureLoaded();
    EhAutoScrapeRunner.instance.addListener(_onRunner);
  }

  @override
  void dispose() {
    EhAutoScrapeRunner.instance.removeListener(_onRunner);
    _folderCtrl.dispose();
    _limitCtrl.dispose();
    super.dispose();
  }

  void _onRunner() {
    if (!mounted) return;
    final runner = EhAutoScrapeRunner.instance;
    if (runner.loaded && !_syncedFromRunner) {
      _syncedFromRunner = true;
      if (!_folderInitialized) _folderCtrl.text = runner.folder;
      if (!_limitInitialized) _limitCtrl.text = '${runner.limit}';
    }
    setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final runner = EhAutoScrapeRunner.instance;
    final sources = LibraryStore.instance.sources;
    final selectedId = sources.any((s) => s.id == runner.sourceId)
        ? runner.sourceId
        : null;
    return ListenableBuilder(
      listenable: LibraryStore.instance,
      builder: (context, _) {
        if (!runner.loaded) {
          return const SizedBox(
            height: 60,
            child: Center(child: CircularProgressIndicator()),
          );
        }
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text(
              'E 站自动刮削',
              style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
            ),
            const SizedBox(height: 4),
            Text(
              '选择书源目录和每轮上限；运行请点右上角任务进度条，在任务条目里点运行。',
              style: theme.textTheme.bodySmall,
            ),
            const SizedBox(height: 12),
            Row(
              children: [
                Expanded(
                  flex: 3,
                  child: DropdownButtonFormField<String>(
                    initialValue: selectedId,
                    decoration: const InputDecoration(
                      labelText: '书源',
                      isDense: true,
                      border: OutlineInputBorder(),
                    ),
                    items: [
                      for (final s in sources)
                        DropdownMenuItem(value: s.id, child: Text(s.name)),
                    ],
                    onChanged: (v) => runner.setSourceId(v),
                  ),
                ),
                const SizedBox(width: 12),
                Expanded(
                  flex: 4,
                  child: TextField(
                    controller: _folderCtrl,
                    decoration: const InputDecoration(
                      labelText: '文件夹前缀（留空 = 该书源全部）',
                      hintText: '如 日漫 或 日漫/合订',
                      isDense: true,
                      border: OutlineInputBorder(),
                    ),
                    onChanged: (v) {
                      _folderInitialized = true;
                      runner.setFolder(v);
                    },
                  ),
                ),
                const SizedBox(width: 12),
                SizedBox(
                  width: 110,
                  child: TextField(
                    keyboardType: TextInputType.number,
                    decoration: const InputDecoration(
                      labelText: '每轮上限',
                      isDense: true,
                      border: OutlineInputBorder(),
                    ),
                    controller: _limitCtrl,
                    onChanged: (v) {
                      _limitInitialized = true;
                      runner.setLimit(int.tryParse(v.trim()) ?? 50);
                    },
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            Text(
              '最近状态：${runner.lastStatus}',
              style: theme.textTheme.bodySmall,
            ),
          ],
        );
      },
    );
  }
}
