import 'dart:convert';

import 'package:app/store/cloud115_bt_batch.dart';
import 'package:app/store/eh_subscription_store.dart';
import 'package:app/ui/eh_subscription_panel.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'live E-tag planning does not require the EH Torrent output directory',
    () async {
      var calls = 0;
      final store = EhSubscriptionStore.forTest(
        rules: const {'out_dir': '', 'host': 'e-hentai.org'},
        liveImportPlanner:
            ({
              required rulesJson,
              required workTitle,
              required creatorsJson,
              required snapshotJson,
              required number,
            }) async {
              calls++;
              expect(workTitle, '测试作品');
              expect(jsonDecode(creatorsJson), ['作者']);
              expect(jsonDecode(snapshotJson), {'tags': <String>[]});
              return jsonEncode({
                'status': 'unmatched',
                'tags': [],
                'fields': [],
              });
            },
      );
      expect(store.hasOutDir, isFalse);

      final plan = await store.planImportLive(
        workTitle: '测试作品',
        creators: const ['作者'],
        snapshot: const {'tags': <String>[]},
      );

      expect(calls, 1);
      expect(plan?['status'], 'unmatched');
      store.dispose();
    },
  );

  testWidgets(
    'resident EH directory and download mode are available without expanding advanced options',
    (tester) async {
      var savedPreferences = const Cloud115BtBatchSelectionPreferences();
      final store = EhSubscriptionStore.forTest(
        rules: const {'out_dir': '', 'pages': 2},
      );

      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SingleChildScrollView(
              child: EhSubscriptionPanel(
                storeOverride: store,
                btBatchPreferencesLoader: () async => savedPreferences,
                btBatchPreferencesSaver: (sourceId, target, mode) async {
                  savedPreferences = Cloud115BtBatchSelectionPreferences(
                    sourceId: sourceId,
                    target: target,
                    mode: mode,
                  );
                },
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('eh-resident-options')), findsOneWidget);
      expect(
        find.byKey(const ValueKey('eh-output-directory-picker')),
        findsOneWidget,
      );
      expect(find.byKey(const ValueKey('eh-download-mode')), findsOneWidget);
      expect(find.text('115 保存目录'), findsOneWidget);
      expect(
        find.byKey(const ValueKey('eh115-resident-target-picker')),
        findsOneWidget,
      );
      expect(find.text('搜索语法'), findsNothing);
      expect(
        tester
            .widget<DropdownButtonFormField<Cloud115BtDeliveryMode>>(
              find.byKey(const ValueKey('eh-download-mode')),
            )
            .onChanged,
        isNotNull,
      );

      await tester.tap(find.byKey(const ValueKey('eh-download-mode')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('非 115 云下载（只保存 Torrent）').last);
      await tester.pumpAndSettle();
      expect(savedPreferences.mode, Cloud115BtDeliveryMode.localTorrentOnly);

      await tester.pumpWidget(const SizedBox.shrink());
      store.dispose();
    },
  );

  testWidgets('scan-page field survives responsive layout changes', (
    tester,
  ) async {
    final store = EhSubscriptionStore.forTest(
      rules: const {'out_dir': '', 'pages': 2},
      rulesWriter: (_) async {},
    );
    tester.view.physicalSize = const Size(420, 1200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(
            child: EhSubscriptionPanel(storeOverride: store),
          ),
        ),
      ),
    );
    await tester.pump();
    final pageCount = find.byKey(const ValueKey('eh-scan-pages'));
    expect(pageCount, findsOneWidget);
    await tester.enterText(pageCount, '8');
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 600));
    expect(store.pages, 8);

    tester.view.physicalSize = const Size(1200, 1200);
    await tester.pump();
    expect(
      tester.takeException(),
      isNull,
      reason:
          'Responsive reflow must not remove an inactive GlobalKey Element twice.',
    );
    expect(
      tester.widget<TextField>(pageCount).controller?.text,
      '8',
      reason: 'The page-count edit must survive the responsive reflow.',
    );
    await tester.pumpWidget(const SizedBox.shrink());
    store.dispose();
  });
}
