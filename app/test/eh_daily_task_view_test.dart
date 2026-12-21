import 'package:app/store/eh_daily_task_view.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:flutter_test/flutter_test.dart';

EhProgress _p({
  String stage = 'idle',
  int page = 0,
  int pages = 0,
  int processed = 0,
  int workTotal = 0,
  int saved = 0,
  String? error,
  String message = '',
}) => EhProgress(
  running: true,
  stage: stage,
  page: page,
  pages: pages,
  processed: processed,
  workTotal: workTotal,
  saved: saved,
  error: error,
  message: message,
);

void main() {
  group('按阶段给出对应计数器', () {
    test('搜索阶段用页码，不用条目数', () {
      // EhProgress 里 page/pages 和 processed/workTotal 同时存在；
      // 混用会得到"第 3 页 / 共 12 项"这种自相矛盾的进度。
      final view = EhDailyTaskView.from(
        _p(stage: 'searching', page: 3, pages: 12, processed: 7, workTotal: 40),
      );
      expect(view.phase, '搜索中 3/12 页');
      expect(view.progress, closeTo(3 / 12, 1e-9));
    });

    test('元数据阶段用条目数', () {
      final view = EhDailyTaskView.from(
        _p(stage: 'metadata', page: 3, pages: 12, processed: 4, workTotal: 8),
      );
      expect(view.phase, '拉取元数据 4/8');
      expect(view.progress, 0.5);
    });

    test('筛选与查询下载数各自带自己的计数', () {
      expect(
        EhDailyTaskView.from(_p(stage: 'filtering', processed: 1, workTotal: 2))
            .phase,
        '筛选与保存 1/2',
      );
      expect(
        EhDailyTaskView.from(_p(stage: 'probing', processed: 2, workTotal: 5))
            .phase,
        '查询下载数 2/5',
      );
    });

    test('页数为 0 时不显示 0/0，也不瞎报进度', () {
      final view = EhDailyTaskView.from(_p(stage: 'searching'));
      expect(view.phase, '搜索候选');
      expect(view.progress, isNull, reason: '无法量化就该是 null，让浮层走不确定态');
    });

    test('不知道的阶段回落到 stageLabel，不会变成空白', () {
      final view = EhDailyTaskView.from(_p(stage: 'preparing'));
      expect(view.phase, '准备扫描');
      expect(view.progress, isNull);
    });
  });

  group('终态', () {
    test('完成时进度是 1，文案说清保存了几个', () {
      final view = EhDailyTaskView.from(_p(stage: 'done', saved: 5));
      expect(view.phase, '已保存 5 个种子');
      expect(view.progress, 1, reason: '跑完就不该留小数点，否则像还差一点');
    });

    test('完成但一个都没存时也要有话说', () {
      expect(EhDailyTaskView.from(_p(stage: 'done', saved: 0)).phase, '完成，本轮无新增');
    });

    test('取消是取消，不是失败', () {
      final view = EhDailyTaskView.from(_p(stage: 'cancelled', saved: 2));
      expect(view.phase, '已取消');
    });

    test('失败带出原因', () {
      final view = EhDailyTaskView.from(
        _p(stage: 'failed', error: 'cookie 已过期'),
      );
      expect(view.phase, 'cookie 已过期');
    });

    test('阶段还没翻到 failed 但有 error，也要按失败呈现', () {
      // 否则会出现"搜索中 3/12 页"但其实早就断了的情况。
      final view = EhDailyTaskView.from(
        _p(stage: 'searching', page: 3, pages: 12, error: '网络中断'),
      );
      expect(view.phase, contains('失败'));
      expect(view.phase, contains('网络中断'));
    });
  });

  group('进度值本身是安全的', () {
    test('永不超过 1：条目数抖动不会让光条冲出轨道', () {
      final view = EhDailyTaskView.from(
        _p(stage: 'metadata', processed: 9, workTotal: 8),
      );
      expect(view.progress, 1.0);
    });

    test('永不低于 0', () {
      final view = EhDailyTaskView.from(
        _p(stage: 'metadata', processed: -3, workTotal: 8),
      );
      expect(view.progress, greaterThanOrEqualTo(0.0));
    });

    test('0 项时是 null 而不是 0：0 会被读成"刚开始"，null 才是"不知道"', () {
      expect(
        EhDailyTaskView.from(_p(stage: 'filtering', processed: 0, workTotal: 0))
            .progress,
        isNull,
      );
    });
  });
}
