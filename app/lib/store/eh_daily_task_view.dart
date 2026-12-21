import 'package:app/store/eh_subscription_store.dart';

/// EH 每日/手动扫描在长任务浮层里那一条的显示内容。
///
/// 抽成纯映射而不是塞进 store 的轮询回调里，是因为 `EhSubscriptionStore`
/// 直连 FFI，在无设备环境跑不起来；而这里做的是纯算术
/// （第几页 / 共几页、处理了几项），恰恰最值得单独盯。
class EhDailyTaskView {
  const EhDailyTaskView({required this.phase, this.progress});

  /// 阶段文案，直接进浮层卡片。
  final String phase;

  /// 0..1；null 表示这一步无法量化（浮层显示成不确定态）。
  final double? progress;

  static double? _ratio(int done, int total) =>
      total > 0 ? (done / total).clamp(0.0, 1.0) : null;

  /// 把一轮 EH 进度快照映射成浮层要的东西。
  ///
  /// 取舍：计数用**当前阶段自己的**计数器。`EhProgress` 里同时有
  /// `page/pages` 和 `processed/workTotal`，但它们是不同阶段的量，
  /// 混着用会得到"搜索到第 3 页 / 共 12 项"这种自相矛盾的进度。
  static EhDailyTaskView from(EhProgress p) {
    // 有 error 但阶段还没翻到 failed/cancelled：按失败呈现，
    // 不要让人以为还在跑。'failed' 自己下面有专门的分支。
    if (p.error != null &&
        p.error!.isNotEmpty &&
        p.stage != 'cancelled' &&
        p.stage != 'failed') {
      return EhDailyTaskView(phase: '${p.stageLabel}失败：${p.error}');
    }

    switch (p.stage) {
      case 'preparing':
        return const EhDailyTaskView(phase: '准备扫描');

      case 'searching':
        final ratio = _ratio(p.page, p.pages);
        return EhDailyTaskView(
          phase: ratio == null ? '搜索候选' : '搜索中 ${p.page}/${p.pages} 页',
          progress: ratio,
        );

      case 'metadata':
        final ratio = _ratio(p.processed, p.workTotal);
        return EhDailyTaskView(
          phase: ratio == null
              ? '拉取元数据'
              : '拉取元数据 ${p.processed}/${p.workTotal}',
          progress: ratio,
        );

      case 'filtering':
        final ratio = _ratio(p.processed, p.workTotal);
        return EhDailyTaskView(
          phase: ratio == null
              ? '筛选与保存'
              : '筛选与保存 ${p.processed}/${p.workTotal}',
          progress: ratio,
        );

      case 'probing':
        final ratio = _ratio(p.processed, p.workTotal);
        return EhDailyTaskView(
          phase: ratio == null
              ? '查询下载数'
              : '查询下载数 ${p.processed}/${p.workTotal}',
          progress: ratio,
        );

      case 'downloading_torrent':
        return const EhDailyTaskView(phase: '下载 Torrent');

      case 'done':
        // 跑完了就是 1：留个 0.9 之类的数字只会让人以为还差一点。
        return EhDailyTaskView(
          phase: p.saved > 0 ? '已保存 ${p.saved} 个种子' : '完成，本轮无新增',
          progress: 1,
        );

      case 'cancelled':
        return const EhDailyTaskView(phase: '已取消');

      case 'failed':
        return EhDailyTaskView(phase: p.error ?? '已失败');

      default:
        return EhDailyTaskView(phase: p.stageLabel);
    }
  }
}
