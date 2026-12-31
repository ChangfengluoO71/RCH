import 'dart:convert';

import 'package:app/ui/sync_preview.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

const _versions =
    '[{"entity":"records","revision":"9"},'
    '{"entity":"tags","revision":"8"}]';

String _result({bool empty = false}) {
  Map<String, Object> state(String kind) => {
    'kind': kind,
    'updatedAt': kind == 'missing' ? 0 : 1700000000000,
    'hash': kind == 'missing' ? '' : 'abc123456789',
  };

  return jsonEncode({
    'manifestRevision': '10',
    'total': empty ? 0 : 201,
    'differences': [
      if (!empty)
        {
          'key': '112233aabbcc',
          'local': state('live'),
          'remote': state('deleted'),
          'base': state('missing'),
          'history': state('live'),
        },
    ],
  });
}

Future<void> _select(WidgetTester tester, String title) async {
  await tester.tap(find.byType(DropdownButton<PreviewVersion>));
  await tester.pumpAndSettle();
  await tester.tap(find.text(title).last);
  await tester.pumpAndSettle();
}

void main() {
  for (final width in [320.0, 1024.0]) {
    testWidgets('只读选择与四方比对 $width', (tester) async {
      await tester.binding.setSurfaceSize(Size(width, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final requests = <PreviewVersion?>[];
      await tester.pumpWidget(
        MaterialApp(
          home: SyncPreview(
            load: (version) async {
              requests.add(version);
              if (version == null) return _versions;
              return _result(empty: version.entity == 'tags');
            },
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(requests, [null]);
      await _select(tester, '阅读记录 · v9');
      expect(requests.last, (entity: 'records', revision: '9'));
      expect(find.textContaining('共 201 项差异 · 显示前 1 项'), findsOneWidget);
      expect(find.text('存在'), findsNWidgets(2));
      expect(find.text('已删除'), findsOneWidget);
      expect(find.text('缺失'), findsOneWidget);
      final local = tester.getTopLeft(find.text('本机'));
      final base = tester.getTopLeft(find.text('同步基线'));
      expect(base.dy, width < 720 ? greaterThan(local.dy) : equals(local.dy));
      expect(tester.takeException(), isNull);
      await _select(tester, '标签 · v8');
      expect(requests.last, (entity: 'tags', revision: '8'));
      expect(find.text('四方状态一致'), findsOneWidget);
      expect(find.text('112233aabbcc'), findsNothing);
    });
  }

  testWidgets('已选版本失效后可刷新历史列表', (tester) async {
    var lists = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: SyncPreview(
          load: (version) async {
            if (version != null) throw StateError('expired');
            return ++lists == 1 ? _versions : '[]';
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
    await _select(tester, '标签 · v8');
    await tester.tap(find.text('刷新列表'));
    await tester.pumpAndSettle();
    expect(find.text('云端暂无可预览的历史版本'), findsOneWidget);
  });

  testWidgets('连接和解析错误不展示原文，重试后显示空历史', (tester) async {
    var attempts = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: SyncPreview(
          load: (_) async {
            if (++attempts == 1) throw StateError('https://secret@host');
            if (attempts == 2) return 'secret';
            return '[]';
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
    for (var i = 0; i < 2; i++) {
      expect(find.textContaining('secret'), findsNothing);
      await tester.tap(find.text('重试'));
      await tester.pumpAndSettle();
    }
    expect(find.text('云端暂无可预览的历史版本'), findsOneWidget);
  });
}
