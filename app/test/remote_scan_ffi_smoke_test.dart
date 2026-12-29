// Real Dart -> Rust (rust_lib_app.dll) -> SQLite call chain for the P1/P1.1
// remote-scan contract.  Requires the debug DLL built from the current
// workspace and the test launched with RCH_QUARK_API_BASE pointing at a fake
// Quark server it starts itself (the env var must exist before Dart starts,
// so the runner script sets it via a tiny helper below: the fake server is
// actually started by rust, not Dart -- see `remote_scan_ffi_runner`).

import 'dart:io';

import 'package:app/src/rust/api/cache.dart' as cache;
import 'package:app/src/rust/api/db.dart' as db;
import 'package:app/src/rust/api/remote_cover.dart' as cover;
import 'package:app/src/rust/api/remote_scan.dart' as scan;
import 'package:app/src/rust/api/source.dart' as src;
import 'package:app/src/rust/frb_generated.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

Future<scan.RemoteScanStatusDto?> waitTerminal(
  String sourceId, {
  Duration timeout = const Duration(seconds: 1800),
}) async {
  final deadline = DateTime.now().add(timeout);
  scan.RemoteScanStatusDto? last;
  while (DateTime.now().isBefore(deadline)) {
    final s = await scan.remoteScanStatus(sourceId: sourceId);
    last = s;
    if (s != null && s.status != 'running' && s.status != 'queued') {
      return s;
    }
    await Future<void>.delayed(const Duration(milliseconds: 100));
  }
  if (last != null) {
    // ignore: avoid_print
    print(
      'waitTerminal timeout: status=${last.status} state=${last.sourceState} books=${last.discoveredBooks} err=${last.errorCode}',
    );
  }
  return null;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test(
    'real Dart -> Rust DLL -> SQLite remote scan chain',
    () async {
      final dll = File(
        Platform.environment['RCH_RUST_LIB_PATH'] ??
            'rust/target/debug/rust_lib_app.dll',
      ).absolute;
      expect(dll.existsSync(), isTrue, reason: 'build the debug DLL first');
      final base = Platform.environment['RCH_QUARK_API_BASE'];
      expect(
        base,
        isNotNull,
        reason: 'launch via run_ffi_smoke.mjs which pre-starts the fake server',
      );
      final expectedBooks = int.parse(
        Platform.environment['RCH_E2E_QUARK_BOOKS'] ?? '30',
      );
      final root = await Directory.systemTemp.createTemp('rch-ffi-scan-');
      try {
        await RustLib.init(externalLibrary: ExternalLibrary.open(dll.path));
        await cache.setCacheRootPath(path: root.path);
        await db.reopenDataDb();
        expect(
          (await cache.cacheRootPath()).toLowerCase(),
          contains('rch-ffi-scan-'),
        );

        await db.dbUpsertSource(
          source: db.BookSourceDto(
            id: 'ffi-quark',
            type: 'quark',
            name: 'ffi quark',
            path: '/0',
            rootId: '0',
            cookie: '__puus=ffi',
            note: '',
            capabilityLabel: 'quark',
            remoteOnly: false,
          ),
        );

        final session = await src.quarkConnect(
          cookie: '__puus=ffi',
          rootId: '0',
        );
        expect(session.id > BigInt.zero, isTrue);

        final job = await scan.remoteScanStart(
          sourceType: 'quark',
          sourceId: 'ffi-quark',
          session: session.id,
          rootPath: '/0',
          mode: 'full',
          initialListingJson: null,
        );
        expect(job.generation, 1);
        final s = await waitTerminal('ffi-quark');
        if (s == null) {
          final last = await scan.remoteScanStatus(sourceId: 'ffi-quark');
          // ignore: avoid_print
          print(
            'status after timeout: ${last?.status} ${last?.errorCode} ${last?.discoveredBooks}',
          );
        }
        expect(s, isNotNull);
        expect(s!.status, 'complete');
        expect(s.sourceState, 'ENUMERATED');
        expect(s.discoveredBooks.toInt(), expectedBooks);

        final view = await cover.remoteDirectoryView(
          sourceId: 'ffi-quark',
          logicalPath: '/0',
          offset: 0,
          limit: 50,
        );
        expect(view.entries.length, expectedBooks.clamp(0, 50));

        // Second run with an injected 429 at the fake server: the worker waits
        // for the provider window and continues the same logical scan.  The
        // inject control endpoint is read by node's fake server via a tiny
        // file to avoid Flutter's test HttpClient (which stubs all HTTP).
        File(
          '${Directory.systemTemp.path}/rch_fake_quark_inject_429',
        ).writeAsStringSync('2');
        await Future<void>.delayed(const Duration(milliseconds: 300));
        final job2 = await scan.remoteScanStart(
          sourceType: 'quark',
          sourceId: 'ffi-quark',
          session: session.id,
          rootPath: '/0',
          mode: 'full',
          initialListingJson: null,
        );
        expect(job2.generation, 2);
        final s2 = await waitTerminal(
          'ffi-quark',
          timeout: const Duration(seconds: 1800),
        );
        expect(s2, isNotNull);
        expect(s2!.status, 'complete');
        expect(s2.sourceState, 'ENUMERATED');
        expect(s2.discoveredBooks.toInt(), expectedBooks);
      } finally {
        // The SQLite connection keeps database.db open; the Windows
        // temp dir is cleaned by the OS/runner, so best effort only.
        try {
          await root.delete(recursive: true);
        } on FileSystemException {
          // ignore: the DB file is still held by the native library
        }
      }
    },
    skip: Platform.environment['RCH_QUARK_API_BASE'] == null
        ? 'requires run_ffi_smoke.py fake Quark server (RCH_QUARK_API_BASE)'
        : false,
    timeout: const Timeout(Duration(minutes: 40)),
  );
}
