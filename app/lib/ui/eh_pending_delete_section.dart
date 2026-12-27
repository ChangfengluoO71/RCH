import 'package:app/store/cloud115_bt_pending_delete.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:flutter/material.dart';

/// 「待清理」区块：列出可以搬走的种子，支持全选，搬之前先看清楚要搬什么。
///
/// 这个组件只负责**选择与确认**，不动文件。真正的搬移在调用方那里，
/// 因为只有那一层手里有 115 会话、目标目录和那条已经存在的证明链。
class EhPendingDeleteSection extends StatefulWidget {
  const EhPendingDeleteSection({
    super.key,
    required this.entries,
    required this.inventory,
    required this.onMoveSelected,
    required this.onPurge,
    this.busy = false,
  });

  /// 候选：磁盘上在场、校验通过、有文件名的种子。
  final List<EhCheckedManifestEntry> entries;

  /// 待删除目录里已经有多少。
  final PendingDeleteInventory inventory;

  /// 把选中的这些搬进待删除目录（调用方负责逐个走证明）。
  final Future<void> Function(List<EhCheckedManifestEntry> selected)
  onMoveSelected;

  /// 清空待删除目录。
  final Future<void> Function() onPurge;

  final bool busy;

  @override
  State<EhPendingDeleteSection> createState() => _EhPendingDeleteSectionState();
}

class _EhPendingDeleteSectionState extends State<EhPendingDeleteSection> {
  /// 选中项的 `file`。用文件名而不是索引：列表会刷新，索引会串位。
  final Set<String> _selected = <String>{};

  bool get _allSelected =>
      widget.entries.isNotEmpty &&
      widget.entries.every((e) => _selected.contains(e.item.file));

  List<EhCheckedManifestEntry> get _selectedEntries => widget.entries
      .where((e) => _selected.contains(e.item.file))
      .toList(growable: false);

  int get _selectedBytes => _selectedEntries.fold(
    0,
    (sum, e) => sum + e.item.bytes,
  );

  void _toggleAll() {
    setState(() {
      if (_allSelected) {
        _selected.clear();
      } else {
        _selected
          ..clear()
          ..addAll(widget.entries.map((e) => e.item.file));
      }
    });
  }

  Future<void> _confirmMove() async {
    final chosen = _selectedEntries;
    if (chosen.isEmpty) return;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        key: const ValueKey('eh_pending_confirm'),
        title: Text('移入待删除（${chosen.length} 个）'),
        content: SizedBox(
          width: 420,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                '共 ${Cloud115BtPendingDelete.describeBytes(_selectedBytes)}。'
                '这些种子会先移到待删除目录，原件按原有的远端核对结果删除，'
                '之后可随时清空或还原。',
              ),
              const SizedBox(height: 12),
              // 列清单而不是只说数量：删东西之前得能看清删的是什么。
              Flexible(
                child: SizedBox(
                  height: 180,
                  child: ListView(
                    shrinkWrap: true,
                    children: [
                      for (final entry in chosen)
                        Padding(
                          padding: const EdgeInsets.symmetric(vertical: 2),
                          child: Text(
                            entry.item.file,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(fontSize: 12),
                          ),
                        ),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: const Text('取消'),
          ),
          FilledButton(
            key: const ValueKey('eh_pending_confirm_yes'),
            onPressed: () => Navigator.of(context).pop(true),
            child: const Text('确认移入'),
          ),
        ],
      ),
    );
    if (confirmed != true) return;
    await widget.onMoveSelected(chosen);
    if (!mounted) return;
    setState(_selected.clear);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final inventory = widget.inventory;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            const Text(
              '待清理',
              style: TextStyle(fontWeight: FontWeight.w600, fontSize: 13),
            ),
            const SizedBox(width: 8),
            Text(
              widget.entries.isEmpty
                  ? '没有可直接清理的种子'
                  : '${widget.entries.length} 个可清理',
              style: theme.textTheme.bodySmall,
            ),
            const Spacer(),
            if (inventory.count > 0)
              TextButton.icon(
                key: const ValueKey('eh_pending_purge'),
                onPressed: widget.busy ? null : () => widget.onPurge(),
                icon: const Icon(Icons.delete_sweep_outlined, size: 16),
                label: Text(
                  '清空待删除 ${inventory.count} 个 · '
                  '${Cloud115BtPendingDelete.describeBytes(inventory.bytes)}',
                ),
              ),
          ],
        ),
        if (widget.entries.isNotEmpty) ...[
          Row(
            children: [
              Checkbox(
                key: const ValueKey('eh_pending_select_all'),
                value: _allSelected,
                tristate: false,
                onChanged: widget.busy ? null : (_) => _toggleAll(),
              ),
              const Text('全选', style: TextStyle(fontSize: 12)),
              const SizedBox(width: 12),
              Text(
                _selected.isEmpty
                    ? '未选择'
                    : '已选 ${_selected.length} 个 · '
                          '${Cloud115BtPendingDelete.describeBytes(_selectedBytes)}',
                key: const ValueKey('eh_pending_selection'),
                style: theme.textTheme.bodySmall,
              ),
              const Spacer(),
              FilledButton.tonal(
                key: const ValueKey('eh_pending_move'),
                onPressed: widget.busy || _selected.isEmpty
                    ? null
                    : _confirmMove,
                child: const Text('移入待删除'),
              ),
            ],
          ),
          // 条目多时不铺满整页：给一个有上限的滚动区。
          ConstrainedBox(
            constraints: const BoxConstraints(maxHeight: 160),
            child: ListView.builder(
              key: const PageStorageKey<String>('eh-pending-delete-list'),
              shrinkWrap: true,
              itemCount: widget.entries.length,
              itemBuilder: (context, index) {
                final entry = widget.entries[index];
                final file = entry.item.file;
                return CheckboxListTile(
                  key: ValueKey('eh_pending_item_$file'),
                  dense: true,
                  value: _selected.contains(file),
                  onChanged: widget.busy
                      ? null
                      : (checked) => setState(() {
                          if (checked == true) {
                            _selected.add(file);
                          } else {
                            _selected.remove(file);
                          }
                        }),
                  title: Text(
                    file,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontSize: 12),
                  ),
                  subtitle: Text(
                    Cloud115BtPendingDelete.describeBytes(entry.item.bytes),
                    style: const TextStyle(fontSize: 11),
                  ),
                  controlAffinity: ListTileControlAffinity.leading,
                );
              },
            ),
          ),
        ],
      ],
    );
  }
}
