import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/eh_torrent_summary.dart';
import 'package:flutter/material.dart';

/// 种子目录汇总卡：磁盘几个、占多少、校验过几个、多少无对应记录。
///
/// 这些数字以前只存在于 EH 面板里，得先进面板、再等一次刷新才看得到；
/// 而"我这台机器上种子到底占了多少"是个不该需要导航才能回答的问题。
class EhTorrentSummaryCard extends StatelessWidget {
  const EhTorrentSummaryCard({super.key, required this.store, this.onRefresh});

  final EhSubscriptionStore store;
  final VoidCallback? onRefresh;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final summary = EhTorrentSummary.from(
          disk: store.torrentDirectoryReport,
          manifest: EhManifestReport.fromItems(store.manifest),
        );
        if (!summary.available) {
          return const SizedBox.shrink();
        }
        return Container(
          key: const ValueKey('eh_torrent_summary_card'),
          width: double.infinity,
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(
            color: theme.colorScheme.surfaceContainerHighest,
            borderRadius: BorderRadius.circular(10),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Icon(
                    Icons.folder_outlined,
                    size: 16,
                    color: theme.colorScheme.onSurfaceVariant,
                  ),
                  const SizedBox(width: 6),
                  Text(
                    summary.headline,
                    style: const TextStyle(fontWeight: FontWeight.w600),
                  ),
                  const Spacer(),
                  if (onRefresh != null)
                    IconButton(
                      key: const ValueKey('eh_torrent_summary_refresh'),
                      visualDensity: VisualDensity.compact,
                      tooltip: '重新统计',
                      onPressed: onRefresh,
                      icon: const Icon(Icons.refresh, size: 16),
                    ),
                ],
              ),
              const SizedBox(height: 8),
              Wrap(
                spacing: 16,
                runSpacing: 6,
                children: [
                  for (final part in summary.parts)
                    Text(
                      '${part.label} ${part.value}',
                      key: ValueKey('eh_torrent_summary_${part.label}'),
                      style: theme.textTheme.bodySmall,
                    ),
                ],
              ),
              if (summary.needsAttention) ...[
                const SizedBox(height: 8),
                Text(
                  summary.orphansKnown &&
                          summary.orphanCount >
                              EhTorrentSummary.orphanWarningThreshold
                      ? '磁盘上有 ${summary.orphanCount} 个种子在记录里找不到对应项，'
                            '可在批次里核对后再处理。'
                      : '种子目录占用已超过 '
                            '${EhTorrentSummary.formatBytes(EhTorrentSummary.bytesWarningThreshold)}，'
                            '可以清理一些旧的。',
                  key: const ValueKey('eh_torrent_summary_hint'),
                  style: TextStyle(
                    color: theme.colorScheme.tertiary,
                    fontSize: 12,
                  ),
                ),
              ],
            ],
          ),
        );
      },
    );
  }
}
