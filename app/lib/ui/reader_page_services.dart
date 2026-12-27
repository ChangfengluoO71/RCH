import 'dart:async';
import 'dart:typed_data';

import 'package:app/src/rust/api/ai.dart' as rust_ai;
import 'package:app/src/rust/api/book.dart' as rust_book;
import 'package:app/src/rust/api/cache.dart' as rust_cache;
import 'package:app/src/rust/api/source.dart' as rust_source;
import 'package:app/store/ai_upscale_manager.dart';
import 'package:app/store/book_open_coordinator.dart';
import 'package:app/store/foreground_work_coordinator.dart';
import 'package:app/store/library_catalog.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/store/mobile139_session.dart' as mobile139_session;
import 'package:app/store/quark_session.dart' as quark_session;
import 'package:app/store/random_read_selector.dart';
import 'package:app/store/remote_cache_cleanup.dart';
import 'package:app/store/remote_scan_coordinator.dart';
import 'package:app/store/remote_scan_models.dart';
import 'package:app/store/window_material_controller.dart';
import 'package:app/ui/common.dart';
import 'package:flutter/foundation.dart' show VoidCallback;

export 'package:app/store/window_material_controller.dart'
    show ReaderFullscreenEvent, ReaderFullscreenState, ReaderFullscreenStatus;

/// Per-ReaderPage boundary for stores, Rust/FRB, leases, and platform effects.
///
/// The base implementation deliberately fails closed. Tests override only the
/// exercised calls, so an unconfigured path cannot silently reach production.
class ReaderPageServices {
  const ReaderPageServices();

  static ReaderPageServices production() =>
      const ProductionReaderPageServices();

  Never _missing(String method) =>
      throw UnimplementedError('ReaderPageServices.$method is not configured');

  AppSettings get settings => _missing('settings');

  ReaderPageClock createClock() => _missing('createClock');

  Stream<ReaderFullscreenEvent> get readerFullscreenEvents => const Stream.empty();
  Future<ReaderFullscreenStatus?> getReaderFullscreen(String owner) async => null;
  Future<ReaderFullscreenStatus?> setReaderFullscreen(
    String owner,
    bool enabled,
  ) async => null;
  Future<void> releaseReaderFullscreen(String owner) async {}

  BookMeta readBookMeta({required BookSource source, required String path}) =>
      _missing('readBookMeta');

  void updateBookMeta(BookMeta meta) => _missing('updateBookMeta');

  ReaderPageLease acquireBookUseLease({
    required BookSource source,
    required String path,
    required bool enabled,
    required BookOpenStrategy strategy,
    bool isImageFolder = false,
  }) => _missing('acquireBookUseLease');

  Future<BookOpenResult> openSession({
    required BookSource? source,
    required String path,
    required String title,
    required BookOpenStrategy strategy,
    required BigInt? existingSession,
    required bool Function() isActive,
    required void Function(BookOpenStage stage) onStage,
    required void Function(double progress) onProgress,
    void Function(bool isImageFolder)? onRemoteImageFolder,
    void Function(String providerPath)? onProviderPathResolved,
  }) => _missing('openSession');

  Future<void> closeBook({required BigInt handle}) => _missing('closeBook');

  Future<void> recordRead({
    required BookSource source,
    required String path,
    required String title,
    int? page,
  }) => _missing('recordRead');

  Future<void> updateSource(
    String id, {
    String? cookie,
    String? hostKeyFingerprint,
    String? hostKeyEndpoint,
  }) => _missing('updateSource');

  Future<BigInt> quarkSessionFor(BookSource source) =>
      _missing('quarkSessionFor');

  void clearQuarkSession(String sourceId) => _missing('clearQuarkSession');

  Future<RemoteScanStatus> rescanQuarkFull(BookSource source, BigInt session) =>
      _missing('rescanQuarkFull');

  Future<BigInt> mobile139SessionFor(BookSource source) =>
      _missing('mobile139SessionFor');

  void clearMobile139Session(String sourceId) =>
      _missing('clearMobile139Session');

  Future<void> loadCatalogTree() => _missing('loadCatalogTree');

  Future<void> logReaderTiming({
    required String stage,
    required String sourceType,
    required String result,
    required int elapsedMs,
  }) => _missing('logReaderTiming');

  Future<bool?> readerPageSplitOverride(String bookKey, int pageIndex) =>
      _missing('readerPageSplitOverride');

  Future<void> setReaderPageSplitOverride(
    String bookKey,
    int pageIndex,
    bool? split,
  ) => _missing('setReaderPageSplitOverride');

  Future<rust_book.BookPageDimensions?> bookPageDimensions({
    required BigInt handle,
    required int index,
  }) => _missing('bookPageDimensions');

  Future<Uint8List> bookPage({
    required BigInt handle,
    required int index,
    int? targetWidth,
  }) => _missing('bookPage');

  Future<Uint8List> bookPagePrefetch({
    required BigInt handle,
    required int index,
    int? targetWidth,
  }) => _missing('bookPagePrefetch');

  /// Report navigation direction/streak to native prefetch scheduling.
  /// Default no-op keeps lightweight test fakes working.
  Future<void> bookSetPrefetchPlan({
    required BigInt handle,
    required int anchor,
    required int direction,
    required int streak,
    int? targetWidth,
  }) async {}

  Future<RandomReadCandidate?> pickRandomBook({
    BookSource? excludeSource,
    String? excludePath,
  }) => _missing('pickRandomBook');

  Future<void> openRandomCandidate({
    required RandomReadCandidate candidate,
    required Future<void> Function() open,
  }) => _missing('openRandomCandidate');

  Future<BigInt> deleteRawPackage({
    required String sourceType,
    required String path,
    String? url,
    int? port,
    required String rootPath,
    String? clientId,
    String? rootId,
    required bool cookieMode,
  }) => _missing('deleteRawPackage');

  Future<Uint8List?> lookupAiCache({
    required List<int> pageBytes,
    required int scale,
  }) => _missing('lookupAiCache');

  Future<Uint8List> superResolve({
    required List<int> pageBytes,
    required int scale,
  }) => _missing('superResolve');

  void addAiListener(VoidCallback listener) => _missing('addAiListener');

  void removeAiListener(VoidCallback listener) => _missing('removeAiListener');

  void setReadingBook(String? bookKey, {required Object owner}) =>
      _missing('setReadingBook');

  void clearReadingBook({required Object owner}) =>
      _missing('clearReadingBook');

  bool consumeForcedAiVersion(String bookKey) =>
      _missing('consumeForcedAiVersion');

  void enterReaderOrientation(Object owner) =>
      _missing('enterReaderOrientation');

  void leaveReaderOrientation(Object owner) =>
      _missing('leaveReaderOrientation');
}

/// Narrow lease contract lets each ReaderPage own and fake its cleanup handle.
abstract interface class ReaderPageLease {
  bool get enabled;

  Future<void> release({required bool completionCandidate});
}

/// Production bridge. All direct store, FRB, lease, and app-wide effects used
/// by ReaderPage stay behind this adapter.
class ProductionReaderPageServices extends ReaderPageServices {
  const ProductionReaderPageServices();

  @override
  ReaderPageClock createClock() => StopwatchReaderPageClock();

  @override
  Stream<ReaderFullscreenEvent> get readerFullscreenEvents =>
      WindowMaterialController.readerFullscreenEvents;

  @override
  Future<ReaderFullscreenStatus?> getReaderFullscreen(String owner) =>
      WindowMaterialController.getReaderFullscreen(owner);

  @override
  Future<ReaderFullscreenStatus?> setReaderFullscreen(
    String owner,
    bool enabled,
  ) => WindowMaterialController.setReaderFullscreen(owner, enabled);

  @override
  Future<void> releaseReaderFullscreen(String owner) =>
      WindowMaterialController.releaseReaderFullscreen(owner);

  @override
  AppSettings get settings => LibraryStore.instance.settings;

  @override
  BookMeta readBookMeta({required BookSource source, required String path}) =>
      LibraryStore.instance.metaOf(source, path);

  @override
  void updateBookMeta(BookMeta meta) => LibraryStore.instance.updateMeta(meta);

  @override
  ReaderPageLease acquireBookUseLease({
    required BookSource source,
    required String path,
    required bool enabled,
    required BookOpenStrategy strategy,
    bool isImageFolder = false,
  }) => _ProductionReaderPageLease(
    RemoteBookUseRegistry.instance.acquire(
      source: source,
      path: path,
      enabled: enabled,
      strategy: strategy,
      isImageFolder: isImageFolder,
    ),
  );

  @override
  Future<BookOpenResult> openSession({
    required BookSource? source,
    required String path,
    required String title,
    required BookOpenStrategy strategy,
    required BigInt? existingSession,
    required bool Function() isActive,
    required void Function(BookOpenStage stage) onStage,
    required void Function(double progress) onProgress,
    void Function(bool isImageFolder)? onRemoteImageFolder,
    void Function(String providerPath)? onProviderPathResolved,
  }) => ForegroundWorkCoordinator.instance.runForeground(
    () => BookOpenCoordinator.instance.open(
      source: source,
      path: path,
      title: title,
      strategy: strategy,
      existingSession: existingSession,
      isActive: isActive,
      onStage: onStage,
      onProgress: onProgress,
      onRemoteImageFolder: onRemoteImageFolder,
      onProviderPathResolved: onProviderPathResolved,
    ),
  );

  @override
  Future<void> closeBook({required BigInt handle}) =>
      rust_book.closeBook(handle: handle);

  @override
  Future<void> recordRead({
    required BookSource source,
    required String path,
    required String title,
    int? page,
  }) => LibraryStore.instance.recordRead(
    source: source,
    path: path,
    title: title,
    page: page,
  );

  @override
  Future<void> updateSource(
    String id, {
    String? cookie,
    String? hostKeyFingerprint,
    String? hostKeyEndpoint,
  }) => LibraryStore.instance.updateSource(
    id,
    cookie: cookie,
    hostKeyFingerprint: hostKeyFingerprint,
    hostKeyEndpoint: hostKeyEndpoint,
  );

  @override
  Future<BigInt> quarkSessionFor(BookSource source) =>
      quark_session.quarkSessionFor(source);

  @override
  void clearQuarkSession(String sourceId) =>
      quark_session.clearQuarkSession(sourceId);

  @override
  Future<RemoteScanStatus> rescanQuarkFull(BookSource source, BigInt session) =>
      RemoteScanCoordinator.instance.rescanFull(source, session);

  @override
  Future<BigInt> mobile139SessionFor(BookSource source) =>
      mobile139_session.mobile139SessionFor(source);

  @override
  void clearMobile139Session(String sourceId) =>
      mobile139_session.clearMobile139Session(sourceId);

  @override
  Future<void> loadCatalogTree() => LibraryCatalogStore.instance.loadTree();

  @override
  Future<void> logReaderTiming({
    required String stage,
    required String sourceType,
    required String result,
    required int elapsedMs,
  }) => rust_source.logReaderTiming(
    stage: stage,
    sourceType: sourceType,
    result: result,
    elapsedMs: elapsedMs,
  );

  @override
  Future<bool?> readerPageSplitOverride(String bookKey, int pageIndex) =>
      LibraryStore.instance.readerPageSplitOverride(bookKey, pageIndex);

  @override
  Future<void> setReaderPageSplitOverride(
    String bookKey,
    int pageIndex,
    bool? split,
  ) => LibraryStore.instance.setReaderPageSplitOverride(
    bookKey,
    pageIndex,
    split,
  );

  @override
  Future<rust_book.BookPageDimensions?> bookPageDimensions({
    required BigInt handle,
    required int index,
  }) => rust_book.bookPageDimensions(handle: handle, index: index);

  @override
  Future<Uint8List> bookPage({
    required BigInt handle,
    required int index,
    int? targetWidth,
  }) => rust_book.bookPage(
    handle: handle,
    index: index,
    targetWidth: targetWidth,
  );

  @override
  Future<Uint8List> bookPagePrefetch({
    required BigInt handle,
    required int index,
    int? targetWidth,
  }) => rust_book.bookPagePrefetch(
    handle: handle,
    index: index,
    targetWidth: targetWidth,
  );

  @override
  Future<void> bookSetPrefetchPlan({
    required BigInt handle,
    required int anchor,
    required int direction,
    required int streak,
    int? targetWidth,
  }) => rust_book.bookSetPrefetchPlan(
    handle: handle,
    anchor: anchor,
    direction: direction,
    streak: streak,
    targetWidth: targetWidth,
  );

  @override
  Future<RandomReadCandidate?> pickRandomBook({
    BookSource? excludeSource,
    String? excludePath,
  }) {
    final store = LibraryStore.instance;
    return RandomReadSelector.instance.pick(
      loadCandidates: LibraryCatalogStore.instance.randomCandidates,
      sourceById: store.sourceById,
      recentBookKeys: store.settings.recentRandomBookKeys,
      recordSelection: store.recordRandomSelection,
      excludeSource: excludeSource,
      excludePath: excludePath,
    );
  }

  @override
  Future<void> openRandomCandidate({
    required RandomReadCandidate candidate,
    required Future<void> Function() open,
  }) => open();

  @override
  Future<BigInt> deleteRawPackage({
    required String sourceType,
    required String path,
    String? url,
    int? port,
    required String rootPath,
    String? clientId,
    String? rootId,
    required bool cookieMode,
  }) => rust_cache.deleteRawPackage(
    sourceType: sourceType,
    path: path,
    url: url,
    port: port,
    rootPath: rootPath,
    clientId: clientId,
    rootId: rootId,
    cookieMode: cookieMode,
  );

  @override
  Future<Uint8List?> lookupAiCache({
    required List<int> pageBytes,
    required int scale,
  }) => rust_ai.lookupCache(pageBytes: pageBytes, scale: scale);

  @override
  Future<Uint8List> superResolve({
    required List<int> pageBytes,
    required int scale,
  }) => rust_ai.superResolve(pageBytes: pageBytes, scale: scale);

  @override
  void addAiListener(VoidCallback listener) =>
      AiUpscaleManager.instance.addListener(listener);

  @override
  void removeAiListener(VoidCallback listener) =>
      AiUpscaleManager.instance.removeListener(listener);

  @override
  void setReadingBook(String? bookKey, {required Object owner}) =>
      AiUpscaleManager.instance.setReadingBook(bookKey, owner: owner);

  @override
  void clearReadingBook({required Object owner}) =>
      AiUpscaleManager.instance.clearReadingBook(owner: owner);

  @override
  bool consumeForcedAiVersion(String bookKey) {
    final manager = AiUpscaleManager.instance;
    if (manager.forceAiVersionBookKey != bookKey) return false;
    manager.consumeForceAiVersion();
    return true;
  }

  @override
  void enterReaderOrientation(Object owner) =>
      appOrientationCoordinator.enterReader(owner);

  @override
  void leaveReaderOrientation(Object owner) =>
      appOrientationCoordinator.leaveReader(owner);
}

class _ProductionReaderPageLease implements ReaderPageLease {
  const _ProductionReaderPageLease(this._lease);

  final RemoteBookUseLease _lease;

  @override
  bool get enabled => _lease.enabled;

  @override
  Future<void> release({required bool completionCandidate}) async {
    await _lease.release(completionCandidate: completionCandidate);
  }
}

abstract interface class ReaderPageClock {
  Duration get now;

  ReaderPageTimer createTimer(Duration delay, VoidCallback callback);
}

abstract interface class ReaderPageTimer {
  void cancel();
}

class StopwatchReaderPageClock implements ReaderPageClock {
  StopwatchReaderPageClock() : _stopwatch = Stopwatch()..start();

  final Stopwatch _stopwatch;

  @override
  Duration get now => _stopwatch.elapsed;

  @override
  ReaderPageTimer createTimer(Duration delay, VoidCallback callback) =>
      _SystemReaderPageTimer(Timer(delay, callback));
}

class _SystemReaderPageTimer implements ReaderPageTimer {
  const _SystemReaderPageTimer(this._timer);

  final Timer _timer;

  @override
  void cancel() => _timer.cancel();
}
