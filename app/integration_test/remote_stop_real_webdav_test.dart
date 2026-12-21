import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'package:app/main.dart' as app;
import 'package:app/src/rust/api/db.dart';
import 'package:app/src/rust/api/remote_scan.dart' as native;
import 'package:app/store/cache_root_marker.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:app/store/models.dart';
import 'package:app/store/remote_scan_coordinator.dart';
import 'package:app/store/webdav_session.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:path_provider/path_provider.dart';
// ignore: depend_on_referenced_packages
import 'package:path_provider_platform_interface/path_provider_platform_interface.dart';

class _IsolatedPaths extends PathProviderPlatform {
  _IsolatedPaths(this.path);
  final String path;
  @override
  Future<String?> getTemporaryPath() async => path;
  @override
  Future<String?> getApplicationSupportPath() async => path;
  @override
  Future<String?> getApplicationDocumentsPath() async => path;
  @override
  Future<String?> getApplicationCachePath() async => path;
  @override
  Future<String?> getLibraryPath() async => path;
  @override
  Future<String?> getDownloadsPath() async => path;
}

final Uint8List _tinyPng = Uint8List.fromList(<int>[
  0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, //
  0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
  0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
  0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
  0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41,
  0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
  0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
  0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
  0x42, 0x60, 0x82,
]);

/// 极简 WebDAV 源：`/Series/{001,002}.png` ⇒ 生产扫描判定为 `ImageFolder`（漫画文件夹）。
///
/// 只实现生产路径真正需要的四件事：PROPFIND（含 `getcontentlength`，`file_size()` 依赖）、
/// HEAD（RTT 探测）、Range GET（206，且对 `bytes=0-0` **忠实回显**——分类器要求
/// `start==0 && end==0`，否则判 MalformedResponse）、普通 GET（200 全量）。
class _WebDavFixture {
  _WebDavFixture._(this._server) {
    _server.listen(_handle);
  }

  final HttpServer _server;
  final List<String> requestLog = <String>[];
  final Completer<void> blocked = Completer<void>();
  final Completer<void> release = Completer<void>();

  static Future<_WebDavFixture> start() async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    return _WebDavFixture._(server);
  }

  int get port => _server.port;
  String get baseUrl => 'http://127.0.0.1:$port';
  Uri get seriesUrl => Uri.parse('$baseUrl/Series/001.png');

  Future<void> close() => _server.close(force: true);

  /// 形如 `001.png` 的条目（供 multistatus 与 GET 共用）。
  static const _files = <String>['001.png', '002.png'];

  Future<void> _handle(HttpRequest request) async {
    final path = request.uri.path;
    final range = request.headers.value(HttpHeaders.rangeHeader);
    requestLog.add('${request.method} $path range=${range ?? '-'}');

    try {
      if (request.method == 'PROPFIND') {
        await _propfind(request, path);
      } else if (request.method == 'HEAD') {
        await _head(request, path);
      } else if (request.method == 'GET') {
        await _get(request, path, range);
      } else {
        request.response.statusCode = HttpStatus.methodNotAllowed;
        await request.response.close();
      }
    } catch (_) {
      // 夹具自身的异常不应污染被测断言。
      try {
        await request.response.close();
      } catch (_) {}
    }
  }

  Future<void> _propfind(HttpRequest request, String path) async {
    final normalized = path.endsWith('/') ? path : '$path/';
    if (normalized == '/Series/') {
      if (!blocked.isCompleted) blocked.complete();
      await release.future;
    }
    final buffer = StringBuffer('<?xml version="1.0" encoding="utf-8"?>')
      ..write('<D:multistatus xmlns:D="DAV:">');
    if (normalized == '/' || normalized.isEmpty) {
      // 根：只包含 Series 目录（作为 collection）。
      buffer
        ..write('<D:response><D:href>/Series/</D:href><D:propstat><D:prop>')
        ..write('<D:displayname>Series</D:displayname>')
        ..write('<D:getcontentlength>0</D:getcontentlength>')
        ..write('<D:resourcetype><D:collection/></D:resourcetype>')
        ..write(
          '</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>',
        );
    } else {
      // /Series/：两个图片文件。
      for (final name in _files) {
        buffer
          ..write(
            '<D:response><D:href>/Series/$name</D:href><D:propstat><D:prop>',
          )
          ..write('<D:displayname>$name</D:displayname>')
          ..write('<D:getcontentlength>${_tinyPng.length}</D:getcontentlength>')
          ..write('<D:resourcetype/>')
          ..write(
            '</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>',
          );
      }
    }
    buffer.write('</D:multistatus>');
    final body = utf8.encode(buffer.toString());
    final response = request.response
      ..statusCode = 207
      ..headers.contentType = ContentType.parse(
        'application/xml; charset=utf-8',
      )
      ..headers.contentLength = body.length;
    response.add(body);
    await response.close();
  }

  Future<void> _head(HttpRequest request, String path) async {
    final size = path.endsWith('.png') ? _tinyPng.length : 0;
    final response = request.response
      ..statusCode = HttpStatus.ok
      ..headers.contentLength = size
      ..headers.set('Accept-Ranges', 'bytes');
    await response.close();
  }

  Future<void> _get(HttpRequest request, String path, String? range) async {
    if (!path.endsWith('.png')) {
      // 真实 WebDAV 对 collection 的普通 GET 返回 200（HTML/XML 列表）。
      // 生产 connect 阶段会对 browsing root 做 range probe（GET），因此这里不能 404。
      final body = utf8.encode('ok');
      final response = request.response
        ..statusCode = HttpStatus.ok
        ..headers.contentType = ContentType.text
        ..headers.contentLength = body.length;
      response.add(body);
      await response.close();
      return;
    }
    final total = _tinyPng.length;
    if (range != null && range.startsWith('bytes=')) {
      final spec = range.substring('bytes='.length).split(',').first.trim();
      final parts = spec.split('-');
      final start = int.tryParse(parts.first) ?? 0;
      final end = parts.length > 1 && parts[1].isNotEmpty
          ? int.parse(parts[1])
          : total - 1;
      final slice = _tinyPng.sublist(start, end + 1);
      final response = request.response
        ..statusCode = HttpStatus.partialContent
        ..headers.contentLength = slice.length
        ..headers.set(
          HttpHeaders.contentRangeHeader,
          'bytes $start-$end/$total',
        )
        ..headers.set('Accept-Ranges', 'bytes');
      response.add(slice);
      await response.close();
      return;
    }
    final response = request.response
      ..statusCode = HttpStatus.ok
      ..headers.contentLength = total
      ..headers.set('Accept-Ranges', 'bytes');
    response.add(_tinyPng);
    await response.close();
  }
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  testWidgets('real WebDAV blocked scan remains active until pause worker exits', (
    tester,
  ) async {
    if (Platform.isWindows) {
      const path = String.fromEnvironment('RCH_ACCEPTANCE_SUPPORT');
      if (path.isEmpty) {
        throw StateError('isolated Windows support path required');
      }
      await Directory(path).create(recursive: true);
      PathProviderPlatform.instance = _IsolatedPaths(path);
    }
    final support = await getApplicationSupportDirectory();
    final root = Directory('${support.path}/remote-stop-fixture');
    await root.create(recursive: true);
    final db = File('${root.path}/database.db');
    if (!await db.exists()) await db.create();
    await writeCacheRootMarker(root.path);
    final fixture = await _WebDavFixture.start();
    addTearDown(() async {
      if (!fixture.release.isCompleted) fixture.release.complete();
      await fixture.close();
    });
    await app.main();
    await tester.pumpAndSettle(const Duration(milliseconds: 800));
    await tester.runAsync(() async {
      final source = BookSource(
        id: 'stop-fixture-${DateTime.now().microsecondsSinceEpoch}',
        type: 'webdav',
        name: 'Stop Fixture',
        url: fixture.baseUrl,
        username: 'u',
        password: 'p',
      );
      await LibraryStore.instance.addSource(source);
      await dbUpsertSource(
        source: BookSourceDto(
          id: source.id,
          type: source.type,
          name: source.name,
          path: source.path,
          url: source.url,
          username: source.username,
          password: source.password,
          note: source.note,
          capabilityLabel: source.capabilityLabel,
          remoteOnly: source.remoteOnly,
        ),
      );
      final session = await webdavSessionFor(source);
      final scan = RemoteScanCoordinator.instance.rescanFull(source, session);
      await fixture.blocked.future.timeout(const Duration(seconds: 25));
      var pauseFinished = false;
      final pause = RemoteScanCoordinator.instance
          .pause(source.id)
          .whenComplete(() {
            pauseFinished = true;
          });
      await Future<void>.delayed(const Duration(milliseconds: 400));
      final during = await native.remoteScanStatus(sourceId: source.id);
      // ignore: avoid_print
      print(
        'REAL_REMOTE_DURING status=${during?.status} active=${LongTaskRegistry.instance.activeSnapshot().length} requests=${fixture.requestLog}',
      );
      expect(pauseFinished, isFalse);
      expect(during?.status, 'pausing');
      expect(
        LongTaskRegistry.instance.activeSnapshot().any(
          (t) => t.kind == 'remote_source_scan',
        ),
        isTrue,
      );
      fixture.release.complete();
      await pause.timeout(const Duration(seconds: 15));
      await scan.timeout(const Duration(seconds: 15));
      final after = await native.remoteScanStatus(sourceId: source.id);
      // ignore: avoid_print
      print(
        'REAL_REMOTE_AFTER status=${after?.status} active=${LongTaskRegistry.instance.activeSnapshot().length}',
      );
      expect(after?.status, 'paused');
      expect(
        LongTaskRegistry.instance.activeSnapshot().any(
          (t) => t.kind == 'remote_source_scan',
        ),
        isFalse,
      );

      final slow = await _WebDavFixture.start();
      addTearDown(() async {
        if (!slow.release.isCompleted) slow.release.complete();
        await slow.close();
      });
      final second = BookSource(
        id: 'cancel-fixture-${DateTime.now().microsecondsSinceEpoch}',
        type: 'webdav',
        name: 'Cancel Fixture',
        url: slow.baseUrl,
        username: 'u',
        password: 'p',
      );
      await LibraryStore.instance.addSource(second);
      await dbUpsertSource(
        source: BookSourceDto(
          id: second.id,
          type: second.type,
          name: second.name,
          path: second.path,
          url: second.url,
          username: second.username,
          password: second.password,
          note: second.note,
          capabilityLabel: second.capabilityLabel,
          remoteOnly: second.remoteOnly,
        ),
      );
      final secondSession = await webdavSessionFor(second);
      final secondScan = RemoteScanCoordinator.instance.rescanFull(
        second,
        secondSession,
      );
      await slow.blocked.future.timeout(const Duration(seconds: 25));
      Object? cancelError;
      try {
        await RemoteScanCoordinator.instance
            .cancel(second.id)
            .timeout(const Duration(seconds: 16));
      } catch (error) {
        cancelError = error;
      }
      expect(
        cancelError,
        isNotNull,
        reason: 'blocked worker must not be reported stopped',
      );
      expect(
        cancelError,
        isNot(isA<TimeoutException>()),
        reason: 'the native stop timeout must return before the test watchdog',
      );
      final stopping = await native.remoteScanStatus(sourceId: second.id);
      // ignore: avoid_print
      print(
        'REAL_REMOTE_CANCEL_TIMEOUT status=${stopping?.status} active=${LongTaskRegistry.instance.activeSnapshot().length} error=$cancelError',
      );
      expect(stopping?.status, 'cancelling');
      expect(
        LongTaskRegistry.instance.activeSnapshot().any(
          (t) => t.kind == 'remote_source_scan',
        ),
        isTrue,
      );
      slow.release.complete();
      await secondScan.timeout(const Duration(seconds: 15));
      final deadline = DateTime.now().add(const Duration(seconds: 15));
      while (LongTaskRegistry.instance.activeSnapshot().any(
            (t) => t.kind == 'remote_source_scan',
          ) &&
          DateTime.now().isBefore(deadline)) {
        await Future<void>.delayed(const Duration(milliseconds: 100));
      }
      final stopped = await native.remoteScanStatus(sourceId: second.id);
      // ignore: avoid_print
      print(
        'REAL_REMOTE_CANCEL_AFTER status=${stopped?.status} active=${LongTaskRegistry.instance.activeSnapshot().length}',
      );
      expect(stopped?.status, 'cancelled');
      expect(
        LongTaskRegistry.instance.activeSnapshot().any(
          (t) => t.kind == 'remote_source_scan',
        ),
        isFalse,
      );
    });
  });
}
