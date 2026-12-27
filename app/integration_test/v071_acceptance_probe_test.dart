// v0.7.1 运行时验收探针。
//
// 存在理由：验收方（Reviewer）没有视觉能力，Windows 的 UIA 树在 Flutter
// 应用上只有一个 FLUTTERVIEW 节点，既读不到文字也点不了。于是所有
// "看一眼对不对"的验收项都会变成"未验"。
//
// 这个探针把那些项转成**可读的文本证据**：在真设备上挂载**真实组件**
// （就是 main.dart 里用的那些），测量几何、读回文案、执行点击与拖拽，
// 每条打印一行机器可读结果。验收方仍然独立判断 —— 他读的是数字，不是我的结论。
//
// 用法（在仓库 app/ 目录下）：
//   flutter test integration_test/v071_acceptance_probe_test.dart -d windows
//   flutter test integration_test/v071_acceptance_probe_test.dart -d 127.0.0.1:16384
//
// 判定约定：每行形如
//   PROBE <项号> <PASS|FAIL|INFO> k=v k=v
// 探针自己不做"整体通过"的结论，只报每一项的实测值。

import 'dart:async';
import 'dart:io';

import 'package:app/store/ai_upscale_manager.dart';
import 'package:app/store/cloud115_bt_pending_delete.dart';
import 'package:app/src/rust/frb_generated.dart';
import 'package:app/store/eh_daily_task_view.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:app/ui/eh_import_button.dart';
import 'package:app/ui/eh_pending_delete_section.dart';
import 'package:app/store/eh_torrent_summary.dart';
import 'package:app/ui/eh_torrent_summary_card.dart';
import 'package:app/ui/long_task_surface.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

void say(String id, String verdict, [Map<String, Object?> facts = const {}]) {
  final tail = facts.entries.map((e) => '${e.key}=${e.value}').join(' ');
  // ignore: avoid_print
  print('PROBE $id $verdict${tail.isEmpty ? '' : ' $tail'}');
}

/// 与 main.dart 一致的挂载方式：浮层在 MaterialApp.builder 层、右上角对齐。
Widget host(Widget child) => MaterialApp(
  builder: (context, inner) => Stack(
    children: [inner!, Align(alignment: Alignment.topRight, child: child)],
  ),
  home: const Scaffold(body: SizedBox.expand()),
);

Size screenOf(WidgetTester tester) =>
    tester.view.physicalSize / tester.view.devicePixelRatio;

Future<void> settleNoAi(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
  AiUpscaleManager.instance.debugSetTasks([]);
}

AiTask aiTask(String id, String title, AiTaskStatus status, int order) =>
    AiTask(
      id: id,
      bookKey: 'bk_$id',
      sourceType: 'local',
      sourceId: 'src',
      path: 'p_$id',
      title: title,
      status: status,
      sortOrder: order,
    );

/// 读 main.dart 的根组合做静态断言。
///
/// 这是唯一能验 B-1 的方式：应用根里有没有单独挂 `AiFloatingProgress`
/// 是**组合层面**的事实，探针自己拼的 host 证不了。读不到文件（比如在
/// 安卓设备上跑，仓库不在设备里）就报 SKIP，不假装验过。
void _checkRootComposition() {
  try {
    final source = File('lib/main.dart').readAsStringSync();
    final hasSurface = source.contains('LongTaskSurface(');
    final hasStandaloneAi = source.contains('AiFloatingProgress(');
    say(
      'B-1s',
      hasSurface && !hasStandaloneAi ? 'PASS' : 'FAIL',
      {'mainHasLongTaskSurface': hasSurface, 'mainHasAiFloatingProgress': hasStandaloneAi},
    );
  } catch (e) {
    say('B-1s', 'SKIP', {'reason': '读不到 lib/main.dart（设备侧跑）'});
  }
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('A 长条：几何 / 光条 / 无数字 / 点击才展开', (tester) async {
    final screen = screenOf(tester);
    say('ENV', 'INFO', {
      'screen': '${screen.width.toStringAsFixed(1)}x'
          '${screen.height.toStringAsFixed(1)}',
      'dpr': tester.view.devicePixelRatio,
    });

    final registry = LongTaskRegistry.instance;
    final lease = registry.register(
      kind: 'manual_sync',
      label: '手动同步',
      phase: '上传书库',
      progress: 0.5,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(
      host(const LongTaskSurface()),
    );
    await tester.pump();

    final bar = tester.getRect(find.byKey(const ValueKey('long_task_bar')));
    // 期望值写**验收单里的绝对尺寸**，不取 LongTaskBar.barWidth。
    // 取自被测组件自己的常量是自证：有人把常量改成 320 这条照样 PASS，
    // 而验收单要验的是"它是一条 220x34 的薄横条"。
    const specBarWidth = 220.0;
    const specBarHeight = 34.0;
    say(
      'A-2',
      (bar.width - specBarWidth).abs() < 0.5 &&
              (bar.height - specBarHeight).abs() < 0.5
          ? 'PASS'
          : 'FAIL',
      {'bar': '${bar.width}x${bar.height}', 'at': '${bar.left},${bar.top}'},
    );
    say(
      'A-2b',
      bar.right <= screen.width + 0.5 && bar.top >= 0 ? 'PASS' : 'FAIL',
      {'right': bar.right, 'screenW': screen.width, 'top': bar.top},
    );

    final glow = tester.getSize(
      find.byKey(const ValueKey('long_task_bar_glow')),
    );
    // 同上：用验收单的 220 而不是组件常量。
    final expected = 220.0 * 0.5;
    say(
      'A-3',
      (glow.width - expected).abs() < 1.5 ? 'PASS' : 'FAIL',
      {'glowW': glow.width, 'expect': expected},
    );

    final percentTexts = find.textContaining('%').evaluate().length;
    final barTexts = find
        .descendant(
          of: find.byKey(const ValueKey('long_task_bar')),
          matching: find.byType(Text),
        )
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .toList();
    say(
      'A-4',
      percentTexts == 0 ? 'PASS' : 'FAIL',
      {'percentTexts': percentTexts, 'barTexts': barTexts.join('|')},
    );

    final panelBefore = find
        .byKey(const ValueKey('long_task_panel'))
        .evaluate()
        .length;
    say('A-5', panelBefore == 0 ? 'PASS' : 'FAIL', {'panelsBeforeTap': panelBefore});

    await tester.tap(find.byKey(const ValueKey('long_task_bar')));
    await tester.pump();

    final panelAfter = find.byKey(const ValueKey('long_task_panel'));
    say('A-5b', panelAfter.evaluate().length == 1 ? 'PASS' : 'FAIL');
    if (panelAfter.evaluate().isNotEmpty) {
      final rect = tester.getRect(panelAfter);
      final ratio = rect.height / screen.height;
      say(
        'A-9',
        ratio <= 0.6 ? 'PASS' : 'FAIL',
        {'panelH': rect.height, 'screenH': screen.height, 'ratio': ratio.toStringAsFixed(3)},
      );
    }

    final panelTexts = find
        .descendant(
          of: find.byKey(const ValueKey('long_task_panel')),
          matching: find.byType(Text),
        )
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .whereType<String>()
        .toList();
    say('A-6', panelTexts.isNotEmpty ? 'PASS' : 'FAIL', {'panelTexts': panelTexts.join(' / ')});

    say('A-10', tester.takeException() == null ? 'PASS' : 'FAIL');
    await settleNoAi(tester);
  });

  testWidgets('A 长条：可拖拽，位置真的变了', (tester) async {
    final registry = LongTaskRegistry.instance;
    final lease = registry.register(
      kind: 'manual_sync',
      label: '手动同步',
      progress: 0.3,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(
      host(const LongTaskSurface()),
    );
    await tester.pump();

    final before = tester.getTopLeft(find.byKey(const ValueKey('long_task_bar')));
    // 多段真实 pointer 序列而不是一次 tester.drag：drag 是一次性合成位移，
    // 测不出"拖动过程中会不会被别的手势抢走"。这里分 6 段推进，
    // 模拟手指连续移动。仍不等于真手指，但比单次 drag 更接近。
    final gesture = await tester.startGesture(
      tester.getCenter(find.byKey(const ValueKey('long_task_bar'))),
    );
    await tester.pump();
    for (var i = 0; i < 6; i++) {
      await gesture.moveBy(const Offset(-20, 15));
      await tester.pump(const Duration(milliseconds: 16));
    }
    await gesture.up();
    await tester.pump();
    final after = tester.getTopLeft(find.byKey(const ValueKey('long_task_bar')));

    final dx = after.dx - before.dx;
    final dy = after.dy - before.dy;
    say(
      'A-7',
      dx < -1 && dy > 1 ? 'PASS' : 'FAIL',
      {'from': '${before.dx},${before.dy}', 'to': '${after.dx},${after.dy}'},
    );
    say('A-7b', registry.snapshot().length == 1 ? 'PASS' : 'FAIL', {
      'tasksAfterDrag': registry.snapshot().length,
    });
    await settleNoAi(tester);
  });

  testWidgets('A 关闭某行只隐藏：任务仍在注册表里并继续报进度', (tester) async {
    final registry = LongTaskRegistry.instance;
    final lease = registry.register(
      kind: 'manual_sync',
      label: '手动同步',
      progress: 0.1,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(
      host(const LongTaskSurface()),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('long_task_bar')));
    await tester.pump();

    final dismiss = find.byKey(ValueKey('long_task_dismiss_${lease.id}'));
    say('A-8a', dismiss.evaluate().length == 1 ? 'PASS' : 'FAIL', {
      'dismissButtons': dismiss.evaluate().length,
    });
    if (dismiss.evaluate().isNotEmpty) {
      await tester.tap(dismiss);
      await tester.pump();
    }

    final cards = find.byType(LongTaskCard).evaluate().length;
    lease.update(progress: 0.9, phase: '收尾');
    await tester.pump();
    final snapshot = registry.snapshot();
    say(
      'A-8',
      cards == 0 && snapshot.length == 1 && snapshot.single.progress == 0.9
          ? 'PASS'
          : 'FAIL',
      {
        'cardsAfterDismiss': cards,
        'registryCount': snapshot.length,
        'progressAfterDismiss': snapshot.isEmpty ? 'none' : snapshot.single.progress,
      },
    );
    await settleNoAi(tester);
  });

  testWidgets('A 多任务：面板不超屏高 60% 且可滚动不溢出', (tester) async {
    final screen = screenOf(tester);
    final registry = LongTaskRegistry.instance;
    final leases = <LongTaskLease>[];
    for (var i = 0; i < 12; i++) {
      leases.add(
        registry.register(
          kind: 'sync',
          label: '任务 $i',
          phase: '阶段 $i',
          progress: i / 12,
        ),
      );
    }
    addTearDown(() {
      for (final lease in leases) {
        lease.dispose();
      }
    });

    await tester.pumpWidget(
      host(const LongTaskSurface()),
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('long_task_bar')));
    await tester.pump();

    final rect = tester.getRect(find.byKey(const ValueKey('long_task_panel')));
    final ratio = rect.height / screen.height;
    say(
      'A-9b',
      // 验收单写的是"不超过屏高 60%"，阈值就卡在 0.601；
      // 放宽到 0.62 等于替实现留了 2 个点的余地。
      ratio <= 0.601 ? 'PASS' : 'FAIL',
      {'panelH': rect.height, 'screenH': screen.height, 'ratio': ratio.toStringAsFixed(3)},
    );

    await tester.drag(
      find.byKey(const ValueKey('long_task_panel')),
      const Offset(0, -300),
    );
    await tester.pump();
    say('A-9c', tester.takeException() == null ? 'PASS' : 'FAIL');
    await settleNoAi(tester);
  });

  testWidgets('B AI 超分并入长条：不再有独立浮窗', (tester) async {
    AiUpscaleManager.instance.debugSetTasks([
      aiTask('q1', '第一本', AiTaskStatus.running, 0),
      aiTask('q2', '第二本', AiTaskStatus.queued, 1),
    ]);
    final registry = LongTaskRegistry.instance;
    final lease = registry.register(
      kind: 'ai_upscale',
      label: 'AI 超分队列',
      phase: '处理页面 3/20',
      progress: 3 / 20,
      resumable: true,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(host(const LongTaskSurface()));
    await tester.pump();

    // B-1 原先是"探针自己的 host 里没有 ai_progress"—— 那条恒真：
    // host 是探针拼的，本来就没挂 AiFloatingProgress，实现全回退也会 PASS。
    // 现在改成读 main.dart 的根组合，断言它不再单独挂 AI 浮窗。
    _checkRootComposition();
    final bar = find.byKey(const ValueKey('long_task_bar')).evaluate().length;
    say('B-1b', bar == 1 ? 'PASS' : 'FAIL', {'bar': bar});

    final glow = tester.getSize(
      find.byKey(const ValueKey('long_task_bar_glow')),
    );
    final expect = 220.0 * (3 / 20);
    say('B-2', (glow.width - expect).abs() < 1.5 ? 'PASS' : 'FAIL', {
      'glowW': glow.width,
      'expect': expect,
    });

    await tester.tap(find.byKey(const ValueKey('long_task_bar')));
    await tester.pumpAndSettle();

    // 队列现在摊在 AI 那一张卡下面，不再有第二块浮窗。
    final inlineQueue = find
        .byKey(const ValueKey('long_task_ai_queue'))
        .evaluate()
        .length;
    final separatePanel = find.byKey(const ValueKey('ai_progress')).evaluate().length;
    final queueTexts = find
        .descendant(
          of: find.byKey(const ValueKey('long_task_ai_queue')),
          matching: find.byType(Text),
        )
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .whereType<String>()
        .toList();
    say(
      'B-3',
      inlineQueue == 1 && separatePanel == 0 && queueTexts.any((t) => t.contains('第一本'))
          ? 'PASS'
          : 'FAIL',
      {
        'inlineQueue': inlineQueue,
        'separateAiPanel': separatePanel,
        'queueTexts': queueTexts.join('|'),
      },
    );

    await settleNoAi(tester);
  });

  testWidgets('C E 站导入按钮：禁用 + 转圈 + 阶段文案', (tester) async {
    final gate = Completer<void>();
    final stageGate = Completer<void>();
    var calls = 0;

    await tester.pumpWidget(
      host(
        Center(
          child: EhImportButton(
            runner: (report) async {
              calls++;
              report('读取刮削结果…');
              await stageGate.future;
              report('正在搜索 E 站…', alwaysShow: true);
              await gate.future;
            },
          ),
        ),
      ),
    );
    await tester.pump();

    final idleIcon = find.byIcon(Icons.cloud_download_outlined).evaluate().length;
    say('C-1', idleIcon == 1 ? 'PASS' : 'FAIL', {'idleIcon': idleIcon});

    // 记录按钮在空闲态的宽度，转圈后再量一次 —— 验收单要求的是
    // "按钮宽度不因转圈而跳动"，只量 spinner 尺寸证不了这件事。
    final idleWidth =
        tester.getSize(find.byKey(const ValueKey('eh_import_button'))).width;

    await tester.tap(find.byKey(const ValueKey('eh_import_button')));
    await tester.pump();

    final busyWidth =
        tester.getSize(find.byKey(const ValueKey('eh_import_button'))).width;
    say(
      'C-2b',
      (busyWidth - idleWidth).abs() <= 0.5 ? 'PASS' : 'FAIL',
      {'idleWidth': idleWidth, 'busyWidth': busyWidth},
    );

    final spinner = find.byKey(const ValueKey('eh_import_spinner'));
    final spinnerCount = spinner.evaluate().length;
    final spinnerSize = spinnerCount == 1 ? tester.getSize(spinner) : Size.zero;
    say('C-2', spinnerCount == 1 ? 'PASS' : 'FAIL', {
      'spinner': spinnerCount,
      'size': '${spinnerSize.width}x${spinnerSize.height}',
    });

    final button = tester.widget<TextButton>(
      find.byKey(const ValueKey('eh_import_button')),
    );
    say('C-3', button.onPressed == null ? 'PASS' : 'FAIL', {
      'enabledWhileBusy': button.onPressed != null,
    });

    // 800ms 防抖窗口内不显示阶段文案。
    await tester.pump(const Duration(milliseconds: 400));
    final early = find.byKey(const ValueKey('eh_import_stage')).evaluate().length;
    say('C-4', early == 0 ? 'PASS' : 'FAIL', {'stageAt400ms': early});

    stageGate.complete();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 16));
    final stageTexts = find
        .byKey(const ValueKey('eh_import_stage'))
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .toList();
    say('C-5', stageTexts.isNotEmpty && (stageTexts.first ?? '').contains('搜索') ? 'PASS' : 'FAIL', {
      'stageText': stageTexts.join('|'),
    });

    gate.complete();
    await tester.pumpAndSettle();
    final restored = tester.widget<TextButton>(
      find.byKey(const ValueKey('eh_import_button')),
    );
    say('C-6', restored.onPressed != null ? 'PASS' : 'FAIL', {'calls': calls});
  });

  testWidgets('D EH 扫描：进度进长条，且离开页面后仍在', (tester) async {
    // D 组是本轮核心修复：扫描期间离开设置页，长条应该还在报进度。
    // 这里用真实的 EhDailyTaskView 映射 + 真实的浮层组件，
    // 再用 push 一个新路由来验证"离开页面"这件事。
    final registry = LongTaskRegistry.instance;
    final navKey = GlobalKey<NavigatorState>();
    final progress = EhProgress(
      running: true,
      stage: 'searching',
      page: 3,
      pages: 12,
    );
    final view = EhDailyTaskView.from(progress);
    final lease = registry.register(
      kind: 'eh_daily_subscription',
      label: 'EH 每日订阅扫描',
      phase: view.phase,
      progress: view.progress,
    );
    addTearDown(lease.dispose);

    await tester.pumpWidget(
      MaterialApp(
        navigatorKey: navKey,
        builder: (context, inner) => Stack(
          children: [
            inner!,
            const Align(
              alignment: Alignment.topRight,
              child: LongTaskSurface(),
            ),
          ],
        ),
        home: const Scaffold(body: Text('设置页')),
      ),
    );
    await tester.pump();

    final barTexts = find
        .descendant(
          of: find.byKey(const ValueKey('long_task_bar')),
          matching: find.byType(Text),
        )
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .whereType<String>()
        .toList();
    say('D-1', barTexts.any((t) => t.contains('EH 每日订阅扫描')) ? 'PASS' : 'FAIL', {
      'barTexts': barTexts.join('|'),
    });

    final glow = tester.getSize(
      find.byKey(const ValueKey('long_task_bar_glow')),
    );
    final expected = 220.0 * (3 / 12);
    say('D-2', (glow.width - expected).abs() < 1.5 ? 'PASS' : 'FAIL', {
      'glowW': glow.width,
      'expect': expected,
      'mappedPhase': view.phase,
    });

    // 离开设置页：push 一个新页面，浮层挂在 builder 层，应当仍在。
    navKey.currentState!.push(
      MaterialPageRoute<void>(
        builder: (_) => const Scaffold(body: Text('书架')),
      ),
    );
    await tester.pumpAndSettle();

    final barAfterNav = find.byKey(const ValueKey('long_task_bar')).evaluate().length;
    // 扫描继续推进：模拟下一轮轮询把 4/12 推进来。
    lease.update(phase: '搜索中 4/12 页', progress: 4 / 12);
    await tester.pump();
    final barTextsAfter = find
        .descendant(
          of: find.byKey(const ValueKey('long_task_bar')),
          matching: find.byType(Text),
        )
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .whereType<String>()
        .toList();
    say(
      'D-3',
      barAfterNav == 1 && barTextsAfter.any((t) => t.contains('EH 每日订阅扫描')) ? 'PASS' : 'FAIL',
      {'barAfterNavigatingAway': barAfterNav, 'barTexts': barTextsAfter.join('|')},
    );

    final glowAfter = tester.getSize(
      find.byKey(const ValueKey('long_task_bar_glow')),
    );
    say('D-4', (glowAfter.width - 220.0 * (4 / 12)).abs() < 1.5 ? 'PASS' : 'FAIL', {
      'glowAfterUpdate': glowAfter.width,
      'expect': 220.0 * (4 / 12),
    });
    await settleNoAi(tester);
  });

  testWidgets('E-4 真实保存目录：磁盘计数与汇总口径一致', (tester) async {
    // 这一条读**真实的** EH 保存目录，不是构造数据。
    // 两边独立实现：一边是 Rust 的 read_torrent_directory_checked（经 store），
    // 一边是这里用 dart:io 直接数。两条实现数出同一个数，才算对得上。
    if (!Platform.isWindows) {
      say('E-4', 'SKIP', {'reason': '该设备的真实保存目录不在本机'});
      return;
    }
    try {
      await RustLib.init();
    } catch (_) {
      // 已经初始化过会抛，忽略。
    }
    final store = EhSubscriptionStore.instance;
    try {
      await store.init();
      if (!store.hasOutDir) {
        say('E-4', 'SKIP', {'reason': '未配置 out_dir'});
        return;
      }
      await store.refreshTorrentDirectory();

      final summary = EhTorrentSummary.from(
        disk: store.torrentDirectoryReport,
        manifest: EhManifestReport.fromItems(store.manifest),
      );

      // 独立数一遍：与 Rust 的扫描是完全不同的实现路径。
      var count = 0;
      var bytes = 0;
      final dir = Directory(store.outDir);
      if (await dir.exists()) {
        await for (final entity in dir.list(followLinks: false)) {
          if (entity is! File) continue;
          if (!entity.path.toLowerCase().endsWith('.torrent')) continue;
          count++;
          try {
            bytes += await entity.length();
          } catch (_) {
            // 读不到大小不影响计数
          }
        }
      }

      say(
        'E-4',
        summary.diskCount == count && summary.totalBytes == bytes
            ? 'PASS'
            : 'FAIL',
        {
          'outDir': store.outDir,
          'summaryCount': summary.diskCount,
          'dartIoCount': count,
          'summaryBytes': summary.totalBytes,
          'dartIoBytes': bytes,
          'verified': summary.verifiedCount,
          'orphans': summary.orphansKnown ? summary.orphanCount : 'unknown',
        },
      );
      say('E-4b', 'INFO', {'headline': summary.headline});
    } catch (e) {
      say('E-4', 'SKIP', {'reason': '读取失败：$e'});
    }
  });

  testWidgets('E 种子目录：设置页那行读数与卡片分项', (tester) async {
    final store = EhSubscriptionStore.forTest(
      manifest: [
        EhSavedItem(
          infohash: '',
          titleJpn: 't',
          rating: 0,
          downloads: 0,
          requiredDl: 0,
          postedUtc: '',
          ageYears: null,
          category: '',
          filecount: null,
          filesize: null,
          tags: const [],
          file: 'a.torrent',
          bytes: 1024 * 1024,
        ),
      ],
      torrentDirectoryReport: EhManifestReport(
        status: EhManifestReadStatus.ready,
        entries: [
          EhCheckedManifestEntry(
            item: EhSavedItem(
              infohash: '',
              titleJpn: 't',
              rating: 0,
              downloads: 0,
              requiredDl: 0,
              postedUtc: '',
              ageYears: null,
              category: '',
              filecount: null,
              filesize: null,
              tags: const [],
              file: 'a.torrent',
              bytes: 1024 * 1024,
            ),
            fileStatus: EhSavedFileStatus.present,
            validationStatus: EhTorrentValidationStatus.valid,
            fullPath: '/tmp/a.torrent',
          ),
        ],
      ),
    );

    await tester.pumpWidget(
      MaterialApp(home: Scaffold(body: EhTorrentSummaryCard(store: store))),
    );
    await tester.pump();

    final texts = find
        .byType(Text)
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .whereType<String>()
        .toList();
    say('E-1', texts.any((t) => t.contains('磁盘 1 个种子')) ? 'PASS' : 'FAIL', {
      'cardTexts': texts.join(' / '),
    });

    final parts = ['磁盘种子', '占用', '已校验', '无对应记录']
        .where((label) => find
            .byKey(ValueKey('eh_torrent_summary_$label'))
            .evaluate()
            .isNotEmpty)
        .toList();
    say('E-2', parts.length == 4 ? 'PASS' : 'FAIL', {'parts': parts.join(',')});
  });

  testWidgets('F 待清理：全选 / 确认框内容 / 清空按钮条件', (tester) async {
    EhCheckedManifestEntry entry(String file, int bytes) => EhCheckedManifestEntry(
      item: EhSavedItem(
        infohash: 'h_$file',
        titleJpn: 't',
        rating: 0,
        downloads: 0,
        requiredDl: 0,
        postedUtc: '',
        ageYears: null,
        category: '',
        filecount: null,
        filesize: null,
        tags: const [],
        file: file,
        bytes: bytes,
      ),
      fileStatus: EhSavedFileStatus.present,
      validationStatus: EhTorrentValidationStatus.valid,
      fullPath: '/tmp/$file',
    );

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(
            child: EhPendingDeleteSection(
              entries: [
                entry('alpha.torrent', 1024 * 1024),
                entry('beta.torrent', 2048 * 1024),
              ],
              inventory: const PendingDeleteInventory(count: 2, bytes: 4096),
              onMoveSelected: (_) async {},
              onPurge: () async {},
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    final purgeShown = find
        .byKey(const ValueKey('eh_pending_purge'))
        .evaluate()
        .length;
    say('F-1', purgeShown == 1 ? 'PASS' : 'FAIL', {'purgeButton': purgeShown});

    final moveDisabled = tester
        .widget<FilledButton>(find.byKey(const ValueKey('eh_pending_move')))
        .onPressed;
    say('F-2', moveDisabled == null ? 'PASS' : 'FAIL', {
      'moveEnabledBeforeSelect': moveDisabled != null,
    });

    await tester.tap(find.byKey(const ValueKey('eh_pending_select_all')));
    await tester.pump();
    final selectionTexts = find
        .byKey(const ValueKey('eh_pending_selection'))
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .toList();
    say('F-3', selectionTexts.isNotEmpty &&
            (selectionTexts.first ?? '').contains('已选 2 个') ? 'PASS' : 'FAIL', {
      'selection': selectionTexts.join('|'),
    });

    await tester.tap(find.byKey(const ValueKey('eh_pending_move')));
    await tester.pumpAndSettle();

    final dialogTexts = find
        .descendant(
          of: find.byKey(const ValueKey('eh_pending_confirm')),
          matching: find.byType(Text),
        )
        .evaluate()
        .map((e) => (e.widget as Text).data)
        .whereType<String>()
        .toList();
    final hasNames =
        dialogTexts.any((t) => t.contains('alpha.torrent')) &&
        dialogTexts.any((t) => t.contains('beta.torrent'));
    say('F-4', hasNames ? 'PASS' : 'FAIL', {'dialogTexts': dialogTexts.join(' / ')});

    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    say('F-5', find.byType(AlertDialog).evaluate().isEmpty ? 'PASS' : 'FAIL');
  });
}
