import 'dart:convert';
import 'dart:io';
import 'package:app/src/rust/frb_generated.dart';
import 'package:app/src/rust/api/db.dart';
import 'package:app/src/rust/api/sync.dart';
import 'package:app/store/sync_manager.dart';
import 'package:app/ui/sync_panel.dart';
import 'package:app/ui/sync_preview.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  testWidgets('只读历史经原生桥接显示墓碑，退出不推进基线', (tester) async {
    await RustLib.init();
    final root = await Directory.systemTemp.createTemp('preview-');
    await dbPrepareAndroidStorage(
      dataRoot: root.path,
      legacyPaths: [],
      headless: false,
    );
    final before = await syncStatus();
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() async {
      await server.close(force: true);
    });
    final requests = <String>[];
    server.listen((req) async {
      await req.drain<void>();
      final path = req.uri.path;
      requests.add('${req.method} $path');
      final res = req.response;
      if (req.method == 'PROPFIND') {
        res.statusCode = 207;
        res.write('<d:multistatus xmlns:d="DAV:"/>');
      } else if (req.method != 'GET') {
        res.statusCode = 403;
      } else if (path.endsWith('/manifest.json')) {
        res.write(
          jsonEncode({
            'schemaVersion': 3,
            'libraryId': 'lib',
            'revision': 2,
            'updatedAt': 20,
            'files': {'tags': 'state/tags-2.jsonl'},
            'history': ['state/tags-1.jsonl'],
          }),
        );
      } else if (path.contains('/state/tags-')) {
        final deleted = path.endsWith('2.jsonl');
        res.write(
          jsonEncode({
            'key': 'private-key',
            'updatedAt': deleted ? 20 : 10,
            'deleted': deleted,
            'data': {'name': 'private-value'},
          }),
        );
      } else {
        res.statusCode = 405;
      }
      await res.close();
    });
    final manager = SyncManager.instance;
    final saved = manager.webdavUrl;
    manager.webdavPassword = 'fixture';
    await tester.pumpWidget(
      const MaterialApp(
        home: Scaffold(body: SingleChildScrollView(child: SyncPanel())),
      ),
    );
    await tester.enterText(
      find.byType(TextField).first,
      'http://127.0.0.1:${server.port}',
    );
    expect(
      tester.widget<TextField>(find.byType(TextField).at(2)).controller!.text,
      isEmpty,
    );
    final button = find.text('历史预览');
    await tester.ensureVisible(button);
    await tester.pumpAndSettle();
    await tester.tap(button);
    Future<void> waitFor(Finder f) async {
      for (var i = 0; i < 100 && f.evaluate().isEmpty; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
      expect(f, findsWidgets, reason: requests.toString());
    }

    await waitFor(find.text('选择类别和版本'));
    await tester.pumpAndSettle();
    await tester.tap(find.byType(DropdownButton<PreviewVersion>));
    await tester.pumpAndSettle();
    await tester.tap(find.text('标签 · v1').last);
    await waitFor(find.text('已删除'));
    await tester.pumpAndSettle();
    expect(find.text('存在'), findsOneWidget);
    expect(find.text('缺失'), findsNWidgets(2));
    expect(find.textContaining('private-'), findsNothing);
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(manager.webdavUrl, saved);
    expect((await syncStatus()).revision, before.revision);
    expect(requests.map((r) => r.split(' ').first), [
      'PROPFIND',
      'GET',
      'HEAD',
      'GET',
      'PROPFIND',
      'GET',
      'HEAD',
      'GET',
      'GET',
      'GET',
    ], reason: requests.toString());
    expect(requests.where((r) => r.endsWith('.jsonl')), hasLength(2));
  });
}
