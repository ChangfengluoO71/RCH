import 'dart:convert';

import 'package:flutter/material.dart';

typedef PreviewVersion = ({String entity, String revision});

const _names = {
  'sources': '书源',
  'metas': '书籍信息',
  'records': '阅读记录',
  'tags': '标签',
  'book_tags': '书籍标签',
  'library_index': '书库索引',
  'settings': '设置',
};

class SyncPreview extends StatefulWidget {
  const SyncPreview({super.key, required this.load});

  /// A null selection requests the version list only.
  final Future<String> Function(PreviewVersion?) load;

  @override
  State<SyncPreview> createState() => _SyncPreviewState();
}

typedef _Cell = ({String label, String detail});
typedef _Row = ({String key, List<_Cell> cells});

_Cell _cell(Map<String, dynamic> data) {
  final label = switch (data['kind']) {
    'missing' => '缺失',
    'live' => '存在',
    'deleted' => '已删除',
    _ => throw const FormatException(),
  };
  final ms = data['updatedAt'] as int;
  final hash = data['hash'] as String;
  final time = ms == 0
      ? ''
      : DateTime.fromMillisecondsSinceEpoch(ms).toString().split('.').first;
  final shortHash = hash.length > 10 ? hash.substring(0, 10) : hash;
  return (
    label: label,
    detail: [
      if (time.isNotEmpty) time,
      if (hash.isNotEmpty) shortHash,
    ].join(' · '),
  );
}

class _SyncPreviewState extends State<SyncPreview> {
  List<PreviewVersion> _versions = [];
  PreviewVersion? _selected;
  List<_Row> _rows = [];
  String? _summary;
  bool _loading = false;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    _request(null);
  }

  Future<void> _request(PreviewVersion? version) async {
    if (_loading) return;
    setState(() {
      _loading = true;
      _failed = false;
      _selected = version;
      _summary = null;
      _rows = [];
    });
    try {
      final raw = await widget.load(version);
      if (!mounted) return;
      if (version == null) {
        final items = jsonDecode(raw) as List;
        _versions = {
          for (final item in items.cast<Map<String, dynamic>>())
            (
              entity: item['entity'] as String,
              revision: item['revision'] as String,
            ),
        }.toList();
      } else {
        final result = jsonDecode(raw) as Map<String, dynamic>;
        final revision = result['manifestRevision'] as String;
        final total = result['total'] as int;
        final items = result['differences'] as List;
        _rows = [
          for (final item in items.cast<Map<String, dynamic>>())
            (
              key: item['key'] as String,
              cells: [
                for (final side in ['local', 'remote', 'base', 'history'])
                  _cell(item[side] as Map<String, dynamic>),
              ],
            ),
        ];
        final limit = total > _rows.length ? ' · 显示前 ${_rows.length} 项' : '';
        _summary = '云端当前 v$revision · 共 $total 项差异$limit';
      }
    } catch (_) {
      if (mounted) _failed = true;
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Scaffold(
      appBar: AppBar(title: const Text('历史预览')),
      body: SafeArea(
        child: Align(
          alignment: Alignment.topCenter,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 960),
            child: ListView.builder(
              padding: const EdgeInsets.all(16),
              itemCount: _rows.length + 1,
              itemBuilder: (context, index) {
                if (index > 0) return _DifferenceCard(_rows[index - 1]);
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Text('只读比对', style: theme.textTheme.titleLarge),
                    const SizedBox(height: 6),
                    Text(
                      '每个版本仅包含一类数据。预览不会恢复版本或写入同步数据。',
                      style: theme.textTheme.bodyMedium?.copyWith(
                        color: theme.colorScheme.onSurfaceVariant,
                      ),
                    ),
                    const SizedBox(height: 20),
                    if (_versions.isNotEmpty)
                      InputDecorator(
                        decoration: const InputDecoration(
                          border: OutlineInputBorder(),
                          labelText: '历史版本',
                        ),
                        child: DropdownButtonHideUnderline(
                          child: DropdownButton<PreviewVersion>(
                            isExpanded: true,
                            isDense: true,
                            value: _selected,
                            hint: const Text('选择类别和版本'),
                            onChanged: _loading ? null : _request,
                            items: [
                              for (final v in _versions)
                                DropdownMenuItem(
                                  value: v,
                                  child: Text(
                                    '${_names[v.entity] ?? v.entity} · v${v.revision}',
                                    overflow: TextOverflow.ellipsis,
                                  ),
                                ),
                            ],
                          ),
                        ),
                      ),
                    const SizedBox(height: 16),
                    if (_loading)
                      const LinearProgressIndicator()
                    else if (_failed) ...[
                      const Text('暂时无法读取历史，请检查连接或重新选择版本。'),
                      TextButton(
                        onPressed: () => _request(_selected),
                        child: const Text('重试'),
                      ),
                      if (_selected != null)
                        TextButton(
                          onPressed: () => _request(null),
                          child: const Text('刷新列表'),
                        ),
                    ] else if (_versions.isEmpty)
                      const Text('云端暂无可预览的历史版本')
                    else if (_summary != null) ...[
                      Text(_summary!, style: theme.textTheme.titleSmall),
                      if (_rows.isEmpty) const Text('四方状态一致'),
                    ],
                  ],
                );
              },
            ),
          ),
        ),
      ),
    );
  }
}

class _DifferenceCard extends StatelessWidget {
  const _DifferenceCard(this.row);

  final _Row row;
  static const _titles = ['本机', '云端', '同步基线', '历史版本'];

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return Card.outlined(
      margin: const EdgeInsets.only(top: 12),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(row.key, style: theme.textTheme.titleSmall),
            const SizedBox(height: 10),
            LayoutBuilder(
              builder: (context, constraints) {
                final width = constraints.maxWidth;
                final count = width >= 720 ? 4 : (width >= 240 ? 2 : 1);
                return Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    for (var i = 0; i < row.cells.length; i++)
                      Container(
                        width: (width - 8 * (count - 1)) / count,
                        padding: const EdgeInsets.all(10),
                        decoration: BoxDecoration(
                          color: i == 3
                              ? colors.secondaryContainer
                              : colors.surfaceContainerLow,
                          borderRadius: BorderRadius.circular(10),
                        ),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              _titles[i],
                              style: theme.textTheme.labelMedium,
                            ),
                            Text(
                              row.cells[i].label,
                              style: theme.textTheme.titleMedium,
                            ),
                            if (row.cells[i].detail.isNotEmpty)
                              Text(
                                row.cells[i].detail,
                                style: theme.textTheme.bodySmall,
                              ),
                          ],
                        ),
                      ),
                  ],
                );
              },
            ),
          ],
        ),
      ),
    );
  }
}
