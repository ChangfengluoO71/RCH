import 'dart:async';
import 'dart:io' show Platform;
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:app/src/rust/api/book.dart' show BookInfo;
import 'package:app/store/book_open_coordinator.dart';
import 'package:app/store/sftp_session.dart';
import 'package:app/store/mobile139_session.dart'
    show isMobile139AuthExpiredError;
import 'package:app/store/quark_session.dart' show isQuarkCookieExpiredError;
import 'package:app/store/remote_scan_models.dart';
import 'package:app/ui/book_detail_page.dart';
import 'package:app/ui/opener.dart';
import 'package:app/store/models.dart';
import 'package:app/store/reader_display.dart';
import 'package:app/store/remote_cache_cleanup.dart';
import 'package:app/ui/reader_page_services.dart';
import 'package:app/ui/common.dart';
import 'package:app/ui/mobile139_qr_scan.dart';
import 'package:app/ui/quark_qr_scan.dart';
import 'package:app/ui/webtoon_navigation.dart';
import 'package:app/ui/rch_overlay.dart';
import 'package:app/ui/tablet_reader_viewport.dart';
import 'package:app/ui/sftp_host_key_dialog.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart'
    show
        GestureBinding,
        PointerCancelEvent,
        PointerDeviceKind,
        PointerEvent,
        PointerUpEvent;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:photo_view/photo_view.dart';

export 'package:app/store/reader_display.dart'
    show DisplayPage, DisplayPageRegion, ReaderPaging;

typedef _OwnedReaderDialog = ({
  ModalRoute<dynamic> owner,
  int generation,
  RchModalViewport viewport,
  RchPrivateDialogSession session,
});

typedef _ReaderScopedPickOwner = ({
  ModalRoute<dynamic> route,
  bool Function() isCurrent,
});

class ReaderPage extends StatefulWidget {
  final String path;
  final String title;
  final BigInt? webdavSession;
  final BookSource? source;
  final int initialPage;
  final bool skipAiCache;
  final ReaderPageServices? services;
  /// True when this reader route was pushed on top of the same book's
  /// BookDetailPage, so exiting to details only needs to pop.
  final bool openedFromDetails;
  ReaderPage({
    super.key,
    required String path,
    required this.title,
    this.webdavSession,
    this.source,
    this.initialPage = 0,
    this.skipAiCache = false,
    this.services,
    this.openedFromDetails = false,
  }) : path = normalizeLocalFilesystemPath(
         path,
         isLocalFs: source?.isLocalFs ?? (webdavSession == null),
         isWindows: Platform.isWindows,
       );
  @override
  State<ReaderPage> createState() => _ReaderPageState();
}

enum _PageLoadStatus { loading, success, failed }

class _PageLoadState {
  const _PageLoadState({
    required this.status,
    required this.attempts,
    required this.requestGeneration,
    required this.bookHandle,
    this.error,
  });

  final _PageLoadStatus status;
  final int attempts;
  final int requestGeneration;
  final BigInt bookHandle;
  final String? error;
}

class _QueuedPageLoad {
  const _QueuedPageLoad({
    required this.page,
    required this.book,
    required this.openGeneration,
    required this.requestGeneration,
    required this.watch,
  });

  final int page;
  final BookInfo book;
  final int openGeneration;
  final int requestGeneration;
  final Stopwatch watch;
}

enum _EndPromptAction { backToFirstPage, exitToDetails, pickRandomBook }

class _ReaderPageState extends State<ReaderPage> with WidgetsBindingObserver {
  late final ReaderPageServices _services;
  late final ReaderPageClock _readerClock;

  static int _nextFullscreenOwner = 0;
  final String _fullscreenOwner = (++_nextFullscreenOwner).toString();
  StreamSubscription<ReaderFullscreenEvent>? _fullscreenSubscription;
  bool _fullscreenSupported = false;
  bool _fullscreenPending = false;
  ReaderFullscreenState _fullscreenState = ReaderFullscreenState.normal;
  int _fullscreenRevision = -1;
  RchPaneMenuSession? _paneMenuSession;
  final _privateDialogSessions = <RchPrivateDialogSession>{};
  final _stockReaderDialogs = <ReaderStockModalPostureGuard>{};
  final _ownedRandomDeadlineHolds = <void Function(bool)>{};
  Object? _ownedRandomPickToken;

  void _applyFullscreenStatus(ReaderFullscreenStatus? status) {
    if (status == null || status.revision < _fullscreenRevision) return;
    _fullscreenRevision = status.revision;
    _fullscreenState = status.state;
    _fullscreenSupported = true;
  }

  void _attachFullscreen() {
    if (kIsWeb || defaultTargetPlatform != TargetPlatform.windows) return;
    _fullscreenSubscription = _services.readerFullscreenEvents.listen((event) {
      if (!mounted || event.owner != _fullscreenOwner ||
          event.status.revision < _fullscreenRevision) {
        return;
      }
      setState(() => _applyFullscreenStatus(event.status));
    });
    unawaited(_services.getReaderFullscreen(_fullscreenOwner).then((status) {
      if (mounted && status != null) {
        setState(() => _applyFullscreenStatus(status));
      }
    }));
  }

  Future<void> _changeFullscreen(bool enabled) async {
    if (!_fullscreenSupported || _fullscreenPending || !mounted) return;
    final route = ModalRoute.of(context);
    if (route == null || !route.isCurrent || _readerModalDepth != 0) return;
    setState(() => _fullscreenPending = true);
    final status = await _services.setReaderFullscreen(_fullscreenOwner, enabled);
    if (!mounted) return; // The ordered release is issued once by dispose.
    setState(() {
      _applyFullscreenStatus(status);
      _fullscreenPending = false;
    });
  }

  KeyEventResult _onFullscreenKey(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent ||
        _readerModalDepth != 0 ||
        ModalRoute.of(context)?.isCurrent != true ||
        HardwareKeyboard.instance.isAltPressed ||
        HardwareKeyboard.instance.isControlPressed ||
        HardwareKeyboard.instance.isMetaPressed ||
        HardwareKeyboard.instance.isShiftPressed) {
      return KeyEventResult.ignored;
    }
    final key = event.logicalKey;
    if (key == LogicalKeyboardKey.escape) {
      if (_fullscreenState != ReaderFullscreenState.entered) {
        return KeyEventResult.ignored;
      }
      if (!_fullscreenPending) unawaited(_changeFullscreen(false));
      return KeyEventResult.handled;
    }
    if (key != LogicalKeyboardKey.f11 ||
        kIsWeb ||
        defaultTargetPlatform != TargetPlatform.windows ||
        !_fullscreenSupported ||
        _fullscreenState == ReaderFullscreenState.restorePending) {
      return KeyEventResult.ignored;
    }
    // Leave every existing user binding with the Reader's original key
    // handler. Unassigned F11 is local to this Windows Reader, never global.
    final keys = _keys;
    if (key == keys.forwardKey ||
        key == keys.backKey ||
        key == keys.zoomInKey ||
        key == keys.zoomOutKey ||
        key == keys.zoomResetKey) {
      return KeyEventResult.ignored;
    }
    if (!_fullscreenPending) {
      unawaited(_changeFullscreen(_fullscreenState != ReaderFullscreenState.entered));
    }
    return KeyEventResult.handled;
  }

  /// 到达最后一屏后**延迟 3 秒**再提示（不打断最后一页的显示）；
  /// 离开末屏会取消计时并允许下次再提示。
  static const Duration _readerChromeIdleDelay = Duration(seconds: 3);
  ReaderPageTimer? _readerDeadlineTimer;
  Duration? _chromeIdleDeadline;
  Duration? _endPromptDeadline;
  bool _chromeVisible = true;
  final Set<int> _activeReaderPointers = <int>{};
  final Set<int> _invalidatedReaderPointers = <int>{};
  int _readerGestureEpoch = 0;
  int _readerModalDepth = 0;
  int _readerDeadlinePauseDepth = 0;
  bool _readerHasFocus = true;
  bool _readerAppResumed = true;
  bool _endPrompted = false;
  BookInfo? _book;
  int _page = 0;
  int _viewIndex = 0;
  int _prefetchDirection = 0;
  int _prefetchStreak = 0;
  String? _error;
  BookOpenStage _openStage = BookOpenStage.openingBook;
  BookOpenStage? _failedAtStage;
  int _openGeneration = 0;
  bool _quarkCookieRecoveryAttempted = false;
  bool _mobile139RecoveryAttempted = false;
  bool _refreshingQuarkIndex = false;
  int _initialPageIndex = 0;
  bool _firstPageLogged = false;
  bool _readRecordStarted = false;
  Stopwatch? _firstPageWatch;
  bool _remoteImageFolder = false;
  String? _providerPath;
  final Object _aiReadingOwner = Object();
  bool _randomBookPicking = false;

  /// 下载进度: 0.0~1.0, null=非下载中或已完成。
  double? _downloadProgress;
  final Map<int, Uint8List> _bytes = {};
  final Map<int, double> _splitSeams = {};
  final Map<int, int> _splitQuarterTurns = {};
  final Map<int, bool> _splitOverrides = {};
  final Set<int> _resolvedWidePages = {};
  final Set<int> _loadedSplitOverrides = {};
  final Set<int> _resolvingSplitPages = {};
  final Map<int, int?> _loadedSourceWidths = {};
  final Map<int, Future<ui.Image>> _decodedImageFutures = {};
  final Map<int, ui.Image> _decodedImages = {};
  final Map<int, Uint8List> _decodedImageSources = {};
  final Map<int, _PageLoadState> _pageLoads = {};
  final Map<int, int> _pageRequestGenerations = {};
  final Map<int, _QueuedPageLoad> _queuedPageLoads = {};
  final Set<_QueuedPageLoad> _activePageLoads = {};
  final Set<_QueuedPageLoad> _activePrefetchLoads = {};
  static const int _maxConcurrentPageLoads = 3;
  bool _aiProcessing = false;
  bool _useAiVersion = true;
  bool _rotationMode = false; // 右键「界面旋转」进入旋转模式
  final Map<int, int> _rotations = {}; // pageIndex -> 度数(0/90/180/270)
  /// 单页模式下每个页面独立的缩放控制器。PageView 滑动时新旧页会同时挂载,
  /// 共用控制器会导致新页图片加载回写缩放时旧页跟着跳动。
  final Map<int, PhotoViewController> _photoCtrls = {};
  final Map<int, PhotoViewScaleStateController> _scaleStateCtrls = {};
  final TransformationController _dualZoomCtrl = TransformationController();
  final TransformationController _webtoonZoomCtrl = TransformationController();
  final GlobalKey _webtoonViewerKey = GlobalKey();
  final Map<int, Offset> _webtoonTouchPoints = <int, Offset>{};
  final List<int> _webtoonPinchPointerIds = <int>[];
  double? _webtoonPinchStartDistance;
  double _webtoonPinchStartScale = 1;
  Offset? _webtoonPinchLastCentroid;
  bool _webtoonMultiTouchLocked = false;
  bool _webtoonPointerRouteAttached = false;
  ScrollHoldController? _webtoonScrollHold;
  bool _webtoonRightToLeft = true;
  PageController? _pageCtrl;
  bool _dualZoomed = false; // 双页模式已放大(>1)时接管拖拽,否则让给 PageView 翻页
  final FocusNode _focus = FocusNode();
  final ScrollController _webtoonCtrl = ScrollController();

  Duration get _readerNow => _readerClock.now;

  bool get _hasReadableReaderPage =>
      _openStage == BookOpenStage.ready && _currentReadingViewHasBytes();

  bool get _canRunReaderDeadlines =>
      mounted &&
      _readerDeadlinePauseDepth == 0 &&
      _readerModalDepth == 0 &&
      _activeReaderPointers.isEmpty &&
      _readerHasFocus &&
      _readerAppResumed &&
      _hasReadableReaderPage;

  bool get _showReaderChrome =>
      _chromeVisible || _openStage != BookOpenStage.ready;

  void _cancelReaderDeadlineTimer() {
    _readerDeadlineTimer?.cancel();
    _readerDeadlineTimer = null;
  }

  void _pauseReaderDeadlines() {
    _readerDeadlinePauseDepth++;
    _cancelReaderDeadlineTimer();
  }

  void _resumeReaderDeadlines({bool schedule = true}) {
    if (_readerDeadlinePauseDepth == 0) return;
    _readerDeadlinePauseDepth--;
    if (_readerDeadlinePauseDepth != 0 || !schedule || !mounted) return;
    _scheduleReaderDeadlines();
  }

  void _scheduleReaderDeadlines() {
    _cancelReaderDeadlineTimer();
    if (!_canRunReaderDeadlines) return;

    Duration? nextDeadline;
    final endDeadline = _endPromptDeadline;
    if (endDeadline != null && !_endPrompted && _isAtEndWithReadablePage) {
      nextDeadline = endDeadline;
    }
    final chromeDeadline = _chromeIdleDeadline;
    if (_chromeVisible && chromeDeadline != null) {
      if (nextDeadline == null || chromeDeadline.compareTo(nextDeadline) < 0) {
        nextDeadline = chromeDeadline;
      }
    }
    if (nextDeadline == null) return;

    final scheduledDeadline = nextDeadline;
    final remaining = scheduledDeadline - _readerNow;
    _readerDeadlineTimer = _readerClock.createTimer(
      remaining.isNegative ? Duration.zero : remaining,
      () => _processReaderDeadlines(scheduledDeadline),
    );
  }

  bool get _isAtEndWithReadablePage {
    final book = _book;
    if (book == null || !_currentReadingViewHasBytes()) return false;
    final total = _mode == ReadMode.webtoon ? book.pageCount : _viewCount();
    final current = _mode == ReadMode.webtoon ? _page : _viewIndex;
    return total > 0 && current >= total - 1;
  }

  void _processReaderDeadlines(Duration scheduledDeadline) {
    _readerDeadlineTimer = null;
    if (!_canRunReaderDeadlines) return;

    final endDeadline = _endPromptDeadline;
    final chromeDeadline = _chromeIdleDeadline;
    final endIsDue =
        endDeadline != null &&
        !_endPrompted &&
        _isAtEndWithReadablePage &&
        endDeadline.compareTo(scheduledDeadline) <= 0;
    final chromeIsDue =
        _chromeVisible &&
        chromeDeadline != null &&
        chromeDeadline.compareTo(scheduledDeadline) <= 0;

    // At an equal deadline, the end-of-book prompt wins regardless of which
    // callback happened to be registered first.
    if (endIsDue &&
        (!chromeIsDue || endDeadline.compareTo(chromeDeadline) <= 0)) {
      _endPromptDeadline = null;
      _endPrompted = true;
      _chromeIdleDeadline = null;
      if (!_chromeVisible) _setChromeVisibility(true);
      unawaited(_showEndPrompt());
      return;
    }

    if (chromeIsDue) {
      _chromeIdleDeadline = null;
      _setChromeVisibility(false);
    }
    _scheduleReaderDeadlines();
  }

  void _scheduleChromeIdle({bool reset = false}) {
    if (!_chromeVisible || !_hasReadableReaderPage) {
      _chromeIdleDeadline = null;
      _scheduleReaderDeadlines();
      return;
    }
    if (reset || _chromeIdleDeadline == null) {
      _chromeIdleDeadline = _readerNow + _readerChromeIdleDelay;
    }
    _scheduleReaderDeadlines();
  }

  void _noteReaderActivity() => _scheduleChromeIdle(reset: true);

  void _runReaderChromeAction(VoidCallback action) {
    _noteReaderActivity();
    action();
  }

  void _setChromeVisibility(bool visible) {
    if (_chromeVisible == visible) return;

    final listContext = _mode == ReadMode.webtoon && _webtoonCtrl.hasClients
        ? _webtoonListKey.currentContext
        : null;
    final renderObject = listContext?.findRenderObject();
    final viewport = renderObject is RenderBox ? renderObject : null;
    final oldListTop = viewport?.localToGlobal(Offset.zero).dy;
    final oldPosition = _webtoonCtrl.hasClients ? _webtoonCtrl.position : null;
    final oldOffset = oldPosition?.pixels;
    final wasAtStart =
        oldPosition != null &&
        oldPosition.pixels <= oldPosition.minScrollExtent + 0.5;
    final wasAtEnd =
        oldPosition != null &&
        oldPosition.maxScrollExtent - oldPosition.pixels <= 0.5;

    setState(() => _chromeVisible = visible);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted ||
          _chromeVisible != visible ||
          oldListTop == null ||
          oldOffset == null ||
          !_webtoonCtrl.hasClients) {
        return;
      }
      final newRenderObject = _webtoonListKey.currentContext
          ?.findRenderObject();
      if (newRenderObject is! RenderBox) return;
      final position = _webtoonCtrl.position;
      final newListTop = newRenderObject.localToGlobal(Offset.zero).dy;
      final target = wasAtStart
          ? position.minScrollExtent
          : wasAtEnd
          ? position.maxScrollExtent
          : (oldOffset + newListTop - oldListTop)
                .clamp(position.minScrollExtent, position.maxScrollExtent)
                .toDouble();
      if ((position.pixels - target).abs() > 0.5) {
        _webtoonCtrl.jumpTo(target);
      }
    });
  }

  void _onReaderDoubleTap() {
    if (_mode == ReadMode.webtoon) {
      _toggleZoomByDoubleTap(_webtoonZoomCtrl);
      return;
    }
    if (_isDual()) {
      _toggleZoomByDoubleTap(_dualZoomCtrl);
      return;
    }
    final scaleState = _scaleStateCtrlOf(_page);
    scaleState.scaleState = defaultScaleStateCycle(scaleState.scaleState);
  }

  void _toggleReaderChrome(int gestureEpoch) {
    if (gestureEpoch != _readerGestureEpoch ||
        _book == null ||
        _openStage != BookOpenStage.ready ||
        _readerModalDepth != 0) {
      return;
    }
    _setChromeVisibility(!_chromeVisible);
    if (_chromeVisible) {
      _chromeIdleDeadline = _readerNow + _readerChromeIdleDelay;
    } else {
      _chromeIdleDeadline = null;
    }
    _scheduleReaderDeadlines();
  }

  void _onReaderPointerDown(PointerDownEvent event, int gestureEpoch) {
    if (gestureEpoch != _readerGestureEpoch || _readerModalDepth != 0) return;
    _invalidatedReaderPointers.remove(event.pointer);
    _activeReaderPointers.add(event.pointer);
    if (event.kind == PointerDeviceKind.touch && _mode == ReadMode.webtoon) {
      final previousTouchCount = _webtoonTouchPoints.length;
      _webtoonTouchPoints[event.pointer] = event.position;
      if (previousTouchCount == 1 && _webtoonTouchPoints.length == 2) {
        _beginWebtoonMultiTouch();
      } else if (_webtoonMultiTouchLocked &&
          _webtoonPinchPointerIds.length < 2 &&
          _webtoonTouchPoints.length >= 2) {
        _resetWebtoonPinchBaseline();
      }
    }
    _cancelReaderDeadlineTimer();
  }

  void _beginWebtoonMultiTouch() {
    if (!_webtoonMultiTouchLocked) {
      _webtoonMultiTouchLocked = true;
      _cancelWebtoonTargetStabilize();
      _attachWebtoonPointerRoute();
      _webtoonNavigation.cancelPendingForUserGesture();
      _webtoonScrollGeneration++;
      _webtoonProgrammaticScroll = false;
      _webtoonLoadTarget = null;
      _webtoonPendingAttachPage = null;
      _holdWebtoonScrollPosition();
      if (mounted) setState(() {});
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _webtoonMultiTouchLocked) {
          _holdWebtoonScrollPosition();
        }
      });
    }
    _resetWebtoonPinchBaseline();
  }

  void _attachWebtoonPointerRoute() {
    if (_webtoonPointerRouteAttached) return;
    GestureBinding.instance.pointerRouter.addGlobalRoute(
      _onWebtoonGlobalPointerRoute,
    );
    _webtoonPointerRouteAttached = true;
  }

  void _detachWebtoonPointerRoute() {
    if (!_webtoonPointerRouteAttached) return;
    _webtoonPointerRouteAttached = false;
    GestureBinding.instance.pointerRouter.removeGlobalRoute(
      _onWebtoonGlobalPointerRoute,
    );
  }

  /// Route-level terminal-event fallback. The reader Listener is the primary
  /// owner of the touch session, but pointer up/cancel is also observed here
  /// so a listener path that misses its terminal event (detached hit-test
  /// route, rebuilt subtree) cannot leave the Webtoon list pinned to
  /// NeverScrollableScrollPhysics.
  void _onWebtoonGlobalPointerRoute(PointerEvent event) {
    if (event.kind != PointerDeviceKind.touch) return;
    if (event is! PointerUpEvent && event is! PointerCancelEvent) return;
    if (!_activeReaderPointers.contains(event.pointer) &&
        !_webtoonTouchPoints.containsKey(event.pointer)) {
      return;
    }
    _onReaderPointerEnd(event.pointer, _readerGestureEpoch);
  }

  void _holdWebtoonScrollPosition() {
    if (!_webtoonMultiTouchLocked ||
        _webtoonScrollHold != null ||
        !_webtoonCtrl.hasClients) {
      return;
    }
    _webtoonScrollHold = _webtoonCtrl.position.hold(() {
      _webtoonScrollHold = null;
    });
  }

  void _releaseWebtoonMultiTouchLock({bool rebuild = true}) {
    _detachWebtoonPointerRoute();
    if (!_webtoonMultiTouchLocked && _webtoonScrollHold == null) return;
    _webtoonMultiTouchLocked = false;
    final hold = _webtoonScrollHold;
    _webtoonScrollHold = null;
    hold?.cancel();
    if (rebuild && mounted) setState(() {});
  }

  void _resetWebtoonPinchBaseline() {
    if (_webtoonTouchPoints.length < 2) {
      _webtoonPinchPointerIds.clear();
      _webtoonPinchStartDistance = null;
      _webtoonPinchLastCentroid = null;
      return;
    }
    _webtoonPinchPointerIds
      ..clear()
      ..addAll(_webtoonTouchPoints.keys.take(2));
    final points = _webtoonPinchPointerIds
        .map((pointer) => _webtoonTouchPoints[pointer]!)
        .toList(growable: false);
    _webtoonPinchStartDistance = (points[0] - points[1]).distance;
    _webtoonPinchStartScale = _webtoonZoomCtrl.value.getMaxScaleOnAxis();
    final viewerObject = _webtoonViewerKey.currentContext?.findRenderObject();
    if (viewerObject is! RenderBox || !viewerObject.hasSize) {
      _webtoonPinchLastCentroid = null;
      return;
    }
    _webtoonPinchLastCentroid = viewerObject.globalToLocal(
      (points[0] + points[1]) / 2,
    );
  }

  void _onWebtoonPointerMove(PointerMoveEvent event, int gestureEpoch) {
    if (gestureEpoch != _readerGestureEpoch ||
        _mode != ReadMode.webtoon ||
        event.kind != PointerDeviceKind.touch ||
        !_webtoonTouchPoints.containsKey(event.pointer)) {
      return;
    }
    _webtoonTouchPoints[event.pointer] = event.position;
    if (!_webtoonMultiTouchLocked ||
        !_webtoonPinchPointerIds.contains(event.pointer)) {
      return;
    }
    _holdWebtoonScrollPosition();
    final startDistance = _webtoonPinchStartDistance;
    if (_webtoonPinchPointerIds.length < 2 || startDistance == null) return;

    final points = _webtoonPinchPointerIds
        .map((pointer) => _webtoonTouchPoints[pointer])
        .whereType<Offset>()
        .toList(growable: false);
    if (points.length != 2) return;
    final distance = (points[0] - points[1]).distance;
    if (startDistance <= 0) {
      // Degenerate start: both touches landed on the same point. Wait for a
      // real separation, then use it as the new scale baseline.
      if (distance > 0) _resetWebtoonPinchBaseline();
      return;
    }
    final viewerObject = _webtoonViewerKey.currentContext?.findRenderObject();
    if (viewerObject is! RenderBox || !viewerObject.hasSize) return;
    final localCentroid = viewerObject.globalToLocal(
      (points[0] + points[1]) / 2,
    );
    final previousCentroid = _webtoonPinchLastCentroid;
    if (previousCentroid == null) {
      _webtoonPinchLastCentroid = localCentroid;
      return;
    }
    final nextScale = (_webtoonPinchStartScale * distance / startDistance)
        .clamp(1.0, 4.0)
        .toDouble();
    _webtoonPinchLastCentroid = localCentroid;
    if (nextScale <= 1.0) {
      // A 1x Webtoon page already covers the viewport, so pan is meaningless
      // and the matrix must be exactly identity (including pinch-in after a
      // double-tap 2x zoom).
      _webtoonZoomCtrl.value = Matrix4.identity();
      return;
    }

    final size = viewerObject.size;
    // Follow-the-finger invariant: anchor the scene point under the previous
    // local centroid using the previous (already clamped) matrix, then solve
    // translation for the current centroid and new scale. A fixed pinch-start
    // anchor drifts outside the scene viewport at a clamped edge, which causes
    // sticky frames and lagging catch-up; this reference always stays inside
    // the visible scene.
    final sceneAnchor = _webtoonZoomCtrl.toScene(previousCentroid);
    final translationX = (localCentroid.dx - nextScale * sceneAnchor.dx).clamp(
      size.width * (1 - nextScale),
      0.0,
    );
    final translationY = (localCentroid.dy - nextScale * sceneAnchor.dy).clamp(
      size.height * (1 - nextScale),
      0.0,
    );
    _webtoonZoomCtrl.value = Matrix4.identity()
      ..setEntry(0, 0, nextScale)
      ..setEntry(1, 1, nextScale)
      ..setEntry(2, 2, nextScale)
      ..setEntry(0, 3, translationX)
      ..setEntry(1, 3, translationY);
  }

  void _finishWebtoonTouchPointer(int pointer) {
    if (_webtoonTouchPoints.remove(pointer) == null) return;
    if (_webtoonPinchPointerIds.contains(pointer) ||
        _webtoonTouchPoints.length < 2) {
      _resetWebtoonPinchBaseline();
    }
  }

  void _onReaderPointerEnd(int pointer, int gestureEpoch) {
    _finishWebtoonTouchPointer(pointer);
    if (_invalidatedReaderPointers.remove(pointer)) return;
    if (gestureEpoch != _readerGestureEpoch) return;
    if (!_activeReaderPointers.remove(pointer)) return;
    if (_activeReaderPointers.isNotEmpty) {
      return;
    }
    final settleTransformedWebtoon = _webtoonMultiTouchLocked;
    if (settleTransformedWebtoon) {
      _releaseWebtoonMultiTouchLock();
      _onWebtoonScroll(useTransformedViewportCenter: true);
      _webtoonNavigation.settle();
    }
    if (_chromeVisible && _hasReadableReaderPage) {
      _chromeIdleDeadline = _readerNow + _readerChromeIdleDelay;
    }
    _scheduleReaderDeadlines();
  }

  void _invalidateReaderPointers() {
    final settleTransformedWebtoon = _webtoonMultiTouchLocked;
    _releaseWebtoonMultiTouchLock();
    _webtoonTouchPoints.clear();
    _webtoonPinchPointerIds.clear();
    _webtoonPinchStartDistance = null;
    _webtoonPinchLastCentroid = null;
    _invalidatedReaderPointers.addAll(_activeReaderPointers);
    _activeReaderPointers.clear();
    _advanceReaderGestureEpoch();
    _chromeIdleDeadline = null;
    _cancelReaderDeadlineTimer();
    if (settleTransformedWebtoon && _mode == ReadMode.webtoon) {
      _onWebtoonScroll(useTransformedViewportCenter: true);
    }
  }

  void _advanceReaderGestureEpoch() {
    _readerGestureEpoch++;
    if (mounted) setState(() {});
  }

  void _onReaderFocusChanged(bool focused) {
    if (_readerModalDepth > 0 || _readerHasFocus == focused) return;
    _readerHasFocus = focused;
    if (!focused) {
      _invalidateReaderPointers();
      return;
    }
    _advanceReaderGestureEpoch();
    _resumeReaderDeadlinesAfterFrame();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final resumed = state == AppLifecycleState.resumed;
    if (_readerAppResumed == resumed) return;
    _readerAppResumed = resumed;
    if (!resumed) {
      _flushPendingReadProgress();
      _invalidateReaderPointers();
      return;
    }
    _advanceReaderGestureEpoch();
    _resumeReaderDeadlinesAfterFrame();
  }

  void _resumeReaderDeadlinesAfterFrame() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted ||
          !_readerHasFocus ||
          !_readerAppResumed ||
          _readerDeadlinePauseDepth != 0 ||
          _readerModalDepth != 0 ||
          _activeReaderPointers.isNotEmpty) {
        return;
      }
      if (_chromeVisible && _hasReadableReaderPage) {
        _chromeIdleDeadline = _readerNow + _readerChromeIdleDelay;
      }
      _scheduleReaderDeadlines();
    });
  }

  _OwnedReaderDialog? _capturePrivateDialog({required bool rootNavigator}) {
    final placement = readerPrivateModalPlacement(context, rootNavigator: rootNavigator);
    if (placement == null) return null;
    return (
      owner: placement.owner,
      generation: _openGeneration,
      viewport: placement.viewport,
      session: RchPrivateDialogSession(),
    );
  }

  bool _ownsPrivateDialog(_OwnedReaderDialog dialog) =>
      mounted &&
      dialog.session.acceptsResult &&
      dialog.generation == _openGeneration &&
      dialog.owner.isActive &&
      identical(ModalRoute.of(context), dialog.owner);

  bool _privateDialogCanAct(_OwnedReaderDialog? dialog, BuildContext modalContext) =>
      dialog == null ||
      (_ownsPrivateDialog(dialog) &&
          modalContext.mounted &&
          ModalRoute.of(modalContext)?.isCurrent == true);

  bool _privateDialogReaderIsCurrent(_OwnedReaderDialog dialog) =>
      _ownsPrivateDialog(dialog) && dialog.owner.isCurrent;

  void Function(bool) _holdOwnedRandomDeadline() {
    _pauseReaderDeadlines();
    late final void Function(bool) release;
    release = (schedule) {
      if (!_ownedRandomDeadlineHolds.remove(release)) return;
      _resumeReaderDeadlines(schedule: schedule);
    };
    _ownedRandomDeadlineHolds.add(release);
    return release;
  }

  ReaderStockModalPostureGuard? _captureStockReaderDialog() {
    final generation = _openGeneration;
    return readerStockDialogPostureGuard(
      context,
      readingGenerationIsCurrent: () => mounted && generation == _openGeneration,
    );
  }

  bool _stockReaderDialogCanAct(
    ReaderStockModalPostureGuard? guard,
    BuildContext modalContext,
  ) => guard == null || guard.canActFrom(modalContext);

  void _retireOwnedReaderDialogs() {
    for (final session in _privateDialogSessions) {
      session.dismiss();
    }
    _privateDialogSessions.clear();
    for (final dialog in _stockReaderDialogs) {
      dialog.retireReaderOwner();
    }
    _stockReaderDialogs.clear();
    // A replaced book or disposed Reader may stop owning the pending pick
    // before its service responds. Retire only the owned pick and its holds.
    for (final release in _ownedRandomDeadlineHolds.toList()) {
      release(false);
    }
    if (_ownedRandomPickToken != null) {
      _ownedRandomPickToken = null;
      _randomBookPicking = false;
    }
  }

  Future<T?> _runReaderModal<T>(
    Future<T?> Function() showModal, {
    bool resumeDeadlines = true,
    _OwnedReaderDialog? privateDialog,
    ReaderStockModalPostureGuard? stockDialog,
  }) async {
    final session = privateDialog?.session;
    if (privateDialog != null) {
      if (!_ownsPrivateDialog(privateDialog) || !privateDialog.owner.isCurrent) {
        privateDialog.session.dismiss();
        return null;
      }
      _privateDialogSessions.add(privateDialog.session);
    }
    if (stockDialog != null) {
      if (!stockDialog.canUseResult) {
        stockDialog.retireReaderOwner();
        return null;
      }
      _stockReaderDialogs.add(stockDialog);
    }
    final generation = _openGeneration;
    _readerModalDepth++;
    _pauseReaderDeadlines();
    if (_readerModalDepth == 1 &&
        !_chromeVisible &&
        _book != null &&
        _openStage == BookOpenStage.ready) {
      _setChromeVisibility(true);
      _chromeIdleDeadline = _readerNow + _readerChromeIdleDelay;
    }
    try {
      return await showModal();
    } finally {
      if (session != null) _privateDialogSessions.remove(session);
      if (stockDialog != null) _stockReaderDialogs.remove(stockDialog);
      if (_readerModalDepth > 0) _readerModalDepth--;
      final shouldResume =
          resumeDeadlines &&
          mounted &&
          _readerModalDepth == 0 &&
          generation == _openGeneration;
      if (shouldResume) {
        if (_chromeVisible &&
            _hasReadableReaderPage &&
            _chromeIdleDeadline == null) {
          _chromeIdleDeadline = _readerNow + _readerChromeIdleDelay;
        }
      }
      _resumeReaderDeadlines(schedule: shouldResume);
    }
  }

  /// 条漫模式各页实际渲染高度缓存(图片高度不一,滚动时据此定位视口页码)。
  final List<double> _webtoonHeights = [];
  final WebtoonNavigationModel _webtoonNavigation = WebtoonNavigationModel(
    pageCount: 0,
    estimatedHeight: webtoonPlaceholderHeight,
  );
  int _webtoonScrollGeneration = 0;

  /// 阅读进度唯一提交入口：条漫稳定页防抖，离开/切后台强制 flush。
  Timer? _progressCommitTimer;
  int? _pendingProgressPage;
  int? _lastCommittedProgressPage;
  int? _programmaticViewTarget;
  String? _lastPrefetchPlanSignature;

  /// 条漫滚动锚点守护:视口上方的页由占位高度收敛成真实高度时,等量补偿滚动偏移,
  /// 否则 SliverList 只保持像素偏移 ⇒ 可见内容被整体推走("划着划着突然跳回好几页前")。
  final WebtoonAnchorKeeper _webtoonAnchor = WebtoonAnchorKeeper();
  final GlobalKey _webtoonListKey = GlobalKey();

  /// 条漫程序化滚动(底部按钮/键盘)进行中:期间不做锚点补偿,避免与滚动动画互相拉扯。
  bool _webtoonProgrammaticScroll = false;
  bool _webtoonUserScrollActive = false;
  double _webtoonDisplayWidth = 0;
  Timer? _webtoonStabilizeTimer;
  int? _webtoonStabilizeTarget;
  int _webtoonStabilizeAttempts = 0;

  /// 保留显式远跳目标，直到其首帧布局完成，避免布局期间把预取窗口移回列表起点。
  int? _webtoonLoadTarget;
  int? _webtoonPendingAttachPage;
  bool _webtoonAttachCallbackScheduled = false;
  late ReadMode _mode;
  late DualPageMode _dual;
  late WidePageMode _widePageMode;
  late int _gap;
  late bool _skipCover;
  late KeyBinds _keys;

  final Object _readerOrientationOwner = Object();
  final ReadingCompletionState _completion = ReadingCompletionState(
    pageCount: 0,
  );
  ReaderPageLease? _cleanupLease;
  int _controllerCleanupGeneration = 0;
  bool? _widePortraitViewport;
  bool _wideViewportRecheckScheduled = false;
  int _wideDisplayGeneration = 0;

  // ---- 视口页 ↔ 真实页映射(双页模式一视口对应两页) ----
  ReaderPaging get _paging => ReaderPaging(
    dual: _mode != ReadMode.webtoon && _dual != DualPageMode.off,
    skipCover: _skipCover,
    pageCount: _book?.pageCount ?? 1,
    splitSeams: _mode == ReadMode.webtoon ? const {} : _splitSeams,
    splitQuarterTurns: _mode == ReadMode.webtoon
        ? const {}
        : _splitQuarterTurns,
    rightToLeft: _mode == ReadMode.manga,
  );
  int _viewCount() => _paging.viewCount;
  int _viewOfPage(int p) => _paging.viewOfPage(p);
  int _pageOfView(int v) => _paging.pageOfView(v);
  DisplayPage _displayPageOfView(int view) => _paging.displayPageOfView(view);
  DisplayPage get _currentDisplayPage => _displayPageOfView(_viewIndex);

  void _observeCurrentCompletion() {
    final book = _book;
    if (book == null) return;
    if (_mode == ReadMode.webtoon) {
      _completion.observeStablePage(_page);
    } else if (_paging.dual && _viewIndex >= _viewCount() - 1) {
      _completion.observeStablePage(book.pageCount - 1);
    } else {
      _completion.observeStableDisplayPage(_currentDisplayPage);
    }
  }

  /// 重建 PageController(书打开后、阅读设置变更后调用),保证初始视口与 _page 一致。
  void _recreatePageCtrl() {
    _programmaticViewTarget = null;
    _webtoonScrollGeneration++;
    _webtoonProgrammaticScroll = false;
    _webtoonUserScrollActive = false;
    _cancelWebtoonTargetStabilize();
    _webtoonLoadTarget = _mode == ReadMode.webtoon && !_bytes.containsKey(_page)
        ? _page
        : null;
    _webtoonPendingAttachPage = null;
    _webtoonNavigation.cancelPendingForUserGesture();
    final old = _pageCtrl;
    final vc = _viewCount();
    _pageCtrl = PageController(
      initialPage: _book == null || vc <= 0 ? 0 : _viewIndex.clamp(0, vc - 1),
    );
    if (old != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) old.dispose();
      });
    }
  }

  PhotoViewController _photoCtrlOf(int page) =>
      _photoCtrls.putIfAbsent(page, () => PhotoViewController());
  PhotoViewScaleStateController _scaleStateCtrlOf(int page) =>
      _scaleStateCtrls.putIfAbsent(page, () => PhotoViewScaleStateController());

  /// Release distant PhotoView controllers only after the frame has detached
  /// their page subtree. Re-check the current keep window and object identity.
  void _disposeDistantPhotoCtrls() {
    final cleanupGeneration = ++_controllerCleanupGeneration;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || cleanupGeneration != _controllerCleanupGeneration) return;
      final keep = <int>{for (var i = _page - 1; i <= _page + 1; i++) i};
      for (final entry in _photoCtrls.entries.toList()) {
        if (keep.contains(entry.key) ||
            !identical(_photoCtrls[entry.key], entry.value)) {
          continue;
        }
        _photoCtrls.remove(entry.key);
        entry.value.dispose();
      }
      for (final entry in _scaleStateCtrls.entries.toList()) {
        if (keep.contains(entry.key) ||
            !identical(_scaleStateCtrls[entry.key], entry.value)) {
          continue;
        }
        _scaleStateCtrls.remove(entry.key);
        entry.value.dispose();
      }
      for (final page in _decodedImageFutures.keys.toList()) {
        if (!keep.contains(page)) _clearDecodedImage(page);
      }
    });
  }

  void _onDualZoomChanged() {
    final zoomed = _dualZoomCtrl.value.getMaxScaleOnAxis() > 1.01;
    if (zoomed != _dualZoomed) setState(() => _dualZoomed = zoomed);
  }

  /// 双击在 1x / 2x 之间切换（条漫、双页模式；单页 PhotoView 自带双击缩放）。
  void _toggleZoomByDoubleTap(TransformationController c) {
    final zoomed = c.value.getMaxScaleOnAxis() > 1.01;
    c.value = zoomed
        ? Matrix4.identity()
        : (Matrix4.identity()..scaleByDouble(2.0, 2.0, 2.0, 1.0));
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final size = MediaQuery.sizeOf(context);
    final portrait = size.width < size.height;
    final previousPortrait = _widePortraitViewport;
    _widePortraitViewport = portrait;
    if (previousPortrait != null && previousPortrait != portrait) {
      _wideDisplayGeneration++;
      _scheduleWideViewportRecheck();
    }
  }

  void _scheduleWideViewportRecheck() {
    if (_wideViewportRecheckScheduled) return;
    _wideViewportRecheckScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _wideViewportRecheckScheduled = false;
      if (!mounted || _book == null || !_canResolveWidePages) return;
      setState(() {
        _resolvedWidePages.clear();
        _splitSeams.clear();
        _splitQuarterTurns.clear();
        _viewIndex = _viewOfPage(_page);
      });
      _recreatePageCtrl();
      _observeCurrentCompletion();
      _scheduleEndPrompt();
      _ensureVisiblePagedPages(_page);
    });
  }

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _readerAppResumed =
        WidgetsBinding.instance.lifecycleState == null ||
        WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed;
    _services = widget.services ?? ReaderPageServices.production();
    _readerClock = _services.createClock();
    _attachFullscreen();
    _dualZoomCtrl.addListener(_onDualZoomChanged);
    _webtoonCtrl.addListener(_onWebtoonScroll);
    _services.enterReaderOrientation(_readerOrientationOwner);
    final g = _services.settings;
    _mode = g.readMode;
    _webtoonRightToLeft = g.readMode != ReadMode.comic;
    _dual = g.dualPageMode;
    _widePageMode = g.widePageMode;
    _gap = g.dualPageGap;
    _skipCover = g.skipFrontCover;
    _keys = g.keys;
    final s0 = widget.source;
    _openStage = s0?.needsSession == true
        ? BookOpenStage.connecting
        : BookOpenStage.openingBook;
    if (s0 != null) {
      _rotations.addAll(
        _services.readBookMeta(source: s0, path: widget.path).rotations,
      );
      _cleanupLease = _services.acquireBookUseLease(
        source: s0,
        path: widget.path,
        enabled: true,
        strategy: g.bookOpenStrategy,
        isImageFolder: false,
      );
    }
    _open();
    _services.addAiListener(_onAiManager);
    final s = widget.source;
    // 延迟到本帧构建结束后再通知 AI 管理器：setReadingBook 会 notifyListeners，
    // 若在 initState（Navigator push 构建期间）同步触发，详情页监听器 setState 会
    // 抛 "setState() called during build"。
    final bk = s == null ? null : bookKeyOf(s.type, s.id, widget.path);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _services.setReadingBook(bk, owner: _aiReadingOwner);
      }
    });
  }

  void _onAiManager() {
    final s = widget.source;
    if (s == null) return;
    final bookKey = bookKeyOf(s.type, s.id, widget.path);
    if (_services.consumeForcedAiVersion(bookKey) && !_useAiVersion) {
      _toggleAiVersion();
    }
  }

  /// 原版 / 超分版本切换：清空当前视口页并重新加载，页码不变。
  void _toggleAiVersion() {
    final unknownHeightEstimate = _webtoonNavigation.estimatedUnknownHeight;
    setState(() {
      _useAiVersion = !_useAiVersion;
      _webtoonHeights.clear(); // 超分图 2x 分辨率,显示高度变化,页高缓存作废
      _webtoonAnchor.reset();
      _webtoonLoadTarget = _mode == ReadMode.webtoon ? _page : null;
      final book = _book;
      if (book != null) {
        _webtoonNavigation.reset(pageCount: book.pageCount, initialPage: _page);
        _webtoonNavigation.freezeUnknownHeight(unknownHeightEstimate);
      }
      for (var i = _page - 1; i <= _page + 2; i++) {
        if (i >= 0) {
          _bytes.remove(i);
          _loadedSourceWidths.remove(i);
          _clearDecodedImage(i);
          _pageLoads.remove(i);
          _pageRequestGenerations[i] = (_pageRequestGenerations[i] ?? 0) + 1;
        }
      }
    });
    _photoCtrlOf(_page).reset();
    _scaleStateCtrlOf(_page).reset();
    _dualZoomCtrl.value = Matrix4.identity();
    _webtoonZoomCtrl.value = Matrix4.identity();
    if (_mode == ReadMode.webtoon) {
      _ensureWebtoonWindow(_page);
    } else {
      _ensureVisiblePagedPages(_page);
    }
    _pumpPageLoadQueue();
  }

  // ---- 页面旋转(每页独立,右键「界面旋转」进入) ----
  int _rotationOf(int page) => _rotations[page] ?? 0;

  void _toggleRotationMode() {
    if (_mode == ReadMode.webtoon) {
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(const SnackBar(content: Text('条漫模式暂不支持旋转')));
      return;
    }
    setState(() => _rotationMode = !_rotationMode);
  }

  void _rotatePage(int page) {
    final next = (_rotationOf(page) + 90) % 360;
    setState(() {
      if (next == 0) {
        _rotations.remove(page);
      } else {
        _rotations[page] = next;
      }
      if (_canResolveWidePages) {
        _resolvedWidePages.remove(page);
        _splitSeams.remove(page);
        _splitQuarterTurns.remove(page);
        _bytes.remove(page);
        _loadedSourceWidths.remove(page);
        _pageLoads.remove(page);
        _pageRequestGenerations[page] =
            (_pageRequestGenerations[page] ?? 0) + 1;
        _clearDecodedImage(page);
        if (page == _page) _viewIndex = _viewOfPage(page);
      }
    });
    if (_canResolveWidePages && page == _page) {
      _recreatePageCtrl();
      _ensure(page);
    }
    final s = widget.source;
    if (s == null) return;
    final m = _services.readBookMeta(source: s, path: widget.path);
    m.rotations
      ..clear()
      ..addAll(_rotations);
    _services.updateBookMeta(m);
  }

  Future<void> _open() async {
    _retireOwnedReaderDialogs();
    final generation = ++_openGeneration;
    _cancelReaderDeadlineTimer();
    _chromeIdleDeadline = null;
    _endPromptDeadline = null;
    _releaseWebtoonMultiTouchLock(rebuild: false);
    _activeReaderPointers.clear();
    _invalidatedReaderPointers.clear();
    _webtoonTouchPoints.clear();
    _webtoonPinchPointerIds.clear();
    _webtoonPinchStartDistance = null;
    _webtoonPinchLastCentroid = null;
    _readerGestureEpoch++;
    _chromeVisible = true;
    _endPrompted = false;
    _webtoonScrollGeneration++;
    _webtoonProgrammaticScroll = false;
    _webtoonUserScrollActive = false;
    _cancelWebtoonTargetStabilize();
    _webtoonLoadTarget = null;
    _webtoonPendingAttachPage = null;
    _prefetchDirection = 0;
    _prefetchStreak = 0;
    _progressCommitTimer?.cancel();
    _progressCommitTimer = null;
    _pendingProgressPage = null;
    _lastCommittedProgressPage = null;
    _programmaticViewTarget = null;
    _lastPrefetchPlanSignature = null;
    final source = widget.source;
    final strategy = _services.settings.bookOpenStrategy;
    final oldBook = _book;
    _book = null;
    if (oldBook != null) {
      try {
        await _services.closeBook(handle: oldBook.handle);
      } catch (_) {}
    }
    if (!mounted || generation != _openGeneration) return;
    setState(() {
      _error = null;
      _downloadProgress = null;
      _failedAtStage = null;
      _openStage = source?.needsSession == true
          ? BookOpenStage.connecting
          : BookOpenStage.openingBook;
      _bytes.clear();
      _splitSeams.clear();
      _splitQuarterTurns.clear();
      _splitOverrides.clear();
      _resolvedWidePages.clear();
      _loadedSplitOverrides.clear();
      _resolvingSplitPages.clear();
      _loadedSourceWidths.clear();
      for (final image in _decodedImages.values) {
        image.dispose();
      }
      _decodedImages.clear();
      _decodedImageFutures.clear();
      _decodedImageSources.clear();
      _pageLoads.clear();
      _pageRequestGenerations.clear();
      _queuedPageLoads.clear();
      _providerPath = null;
    });
    _firstPageLogged = false;
    _firstPageWatch = null;
    var failureStage = source?.needsSession == true
        ? BookOpenStage.connecting
        : BookOpenStage.openingBook;

    bool isCurrent() => mounted && generation == _openGeneration;

    try {
      final result = await _services.openSession(
        source: source,
        path: widget.path,
        title: widget.title,
        strategy: strategy,
        existingSession: widget.webdavSession,
        isActive: isCurrent,
        onStage: (stage) {
          if (!isCurrent()) return;
          failureStage = stage;
          setState(() {
            _openStage = stage;
            if (stage == BookOpenStage.openingBook) {
              _downloadProgress = null;
            }
          });
        },
        onProgress: (progress) {
          if (isCurrent()) setState(() => _downloadProgress = progress);
        },
        onRemoteImageFolder: (isImageFolder) {
          if (!isCurrent()) return;
          _updateRemoteImageFolderLease(source, isImageFolder);
        },
        onProviderPathResolved: (providerPath) {
          if (isCurrent()) _providerPath = providerPath;
        },
      );
      if (!isCurrent()) {
        try {
          await _services.closeBook(handle: result.book.handle);
        } catch (_) {}
        return;
      }
      if (result.book.pageCount <= 0) {
        try {
          await _services.closeBook(handle: result.book.handle);
        } catch (_) {}
        throw StateError('这本漫画没有可读取的页面');
      }
      if (source != null && !_readRecordStarted) {
        _readRecordStarted = true;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!isCurrent()) return;
          unawaited(
            _services.recordRead(
              source: source,
              path: widget.path,
              title: widget.title,
            ),
          );
        });
      }
      setState(() {
        _book = result.book;
        _remoteImageFolder = result.remoteImageFolder;
        _providerPath = result.providerPath;
        _page = widget.initialPage.clamp(0, result.book.pageCount - 1);
        _viewIndex = _viewOfPage(_page);
        _openStage = BookOpenStage.loadingFirstPage;
        _downloadProgress = null;
      });
      _initialPageIndex = _page;
      _firstPageWatch = Stopwatch()..start();
      _completion.reset(pageCount: result.book.pageCount, initialPage: _page);
      _webtoonNavigation.reset(
        pageCount: result.book.pageCount,
        initialPage: _page,
      );
      _webtoonLoadTarget = _mode == ReadMode.webtoon ? _page : null;
      _recreatePageCtrl();
      if (_mode == ReadMode.webtoon) {
        _ensureWebtoonWindow(_page);
      } else {
        _ensureVisiblePagedPages(_page);
      }
      if (_mode == ReadMode.webtoon && _page > 0) {
        final initialPage = _page;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (isCurrent()) _scrollWebtoonToPage(initialPage);
        });
      }
    } catch (error) {
      if (!isCurrent()) return;
      final recovered = await _tryRecoverQuarkCookie(
        error,
        isCurrent: isCurrent,
      );
      if (recovered || !isCurrent()) return;
      final recovered139 = await _tryRecoverMobile139Auth(
        error,
        isCurrent: isCurrent,
      );
      if (recovered139 || !isCurrent()) return;
      if (!mounted) return;
      if (error is SftpHostKeyTrustRequired &&
          source != null &&
          source.isSftp) {
        final trusted = await confirmSftpHostKeyTrust(
          context,
          host: error.host,
          port: error.port,
          expectedFingerprint: error.expectedFingerprint,
          actualFingerprint: error.actualFingerprint,
          expectedEndpoint: error.expectedEndpoint,
          actualEndpoint: error.actualEndpoint,
        );
        if (!mounted || !isCurrent()) return;
        if (trusted) {
          await _services.updateSource(
            source.id,
            hostKeyFingerprint: error.actualFingerprint,
            hostKeyEndpoint: error.actualEndpoint,
          );
          if (!isCurrent()) return;
          await _open();
          return;
        }
      }
      final partialBook = _book;
      _book = null;
      if (partialBook != null) {
        unawaited(
          _services.closeBook(handle: partialBook.handle).catchError((_) {}),
        );
      }
      setState(() {
        _error = '$error';
        _downloadProgress = null;
        _failedAtStage = failureStage;
        _openStage = BookOpenStage.failed;
      });
    }
  }

  Future<bool> _tryRecoverQuarkCookie(
    Object error, {
    required bool Function() isCurrent,
  }) async {
    final source = widget.source;
    if (source == null ||
        !source.isQuark ||
        _quarkCookieRecoveryAttempted ||
        !isQuarkCookieExpiredError(error)) {
      return false;
    }

    _quarkCookieRecoveryAttempted = true;
    final messenger = ScaffoldMessenger.of(context);
    final cookie = await scanQuarkCookie(
      context,
      onError: (message) {
        if (!isCurrent()) return;
        messenger.showSnackBar(SnackBar(content: Text(message)));
      },
    );
    if (!isCurrent() || cookie == null || cookie.trim().isEmpty) return false;

    try {
      source.cookie = cookie;
      await _services.updateSource(source.id, cookie: cookie);
      _services.clearQuarkSession(source.id);
    } catch (saveError) {
      if (isCurrent()) {
        messenger.showSnackBar(
          SnackBar(content: Text('保存夸克登录状态失败：$saveError')),
        );
      }
      return false;
    }

    if (!isCurrent()) return false;
    await _open();
    return true;
  }

  Future<bool> _tryRecoverMobile139Auth(
    Object error, {
    required bool Function() isCurrent,
  }) async {
    final source = widget.source;
    if (source == null ||
        !source.isMobile139 ||
        _mobile139RecoveryAttempted ||
        !isMobile139AuthExpiredError(error)) {
      return false;
    }
    _mobile139RecoveryAttempted = true;
    final messenger = ScaffoldMessenger.of(context);
    final auth = await scanMobile139Login(
      context,
      onError: (message) {
        if (!isCurrent()) return;
        messenger.showSnackBar(SnackBar(content: Text(message)));
      },
    );
    if (!isCurrent() || auth == null || auth.trim().isEmpty) return false;
    try {
      source.cookie = auth;
      await _services.updateSource(source.id, cookie: auth);
    } catch (saveError) {
      if (isCurrent()) {
        messenger.showSnackBar(
          SnackBar(content: Text('保存移动云盘登录状态失败：$saveError')),
        );
      }
      return false;
    }
    try {
      _services.clearMobile139Session(source.id);
    } catch (_) {}
    if (!isCurrent()) return false;
    await _open();
    return true;
  }

  void _retryOpen() {
    _quarkCookieRecoveryAttempted = false;
    _mobile139RecoveryAttempted = false;
    unawaited(_open());
  }

  bool get _canRefreshQuarkIndex =>
      widget.source?.isQuark == true &&
      (_error?.contains('远程书籍索引缺少有效的文件映射') == true ||
          _error?.startsWith('刷新夸克书源失败：') == true);

  Future<void> _refreshQuarkIndexAndRetry() async {
    final source = widget.source;
    if (source == null || !source.isQuark || _refreshingQuarkIndex) return;

    _retireOwnedReaderDialogs();
    final generation = ++_openGeneration;
    bool isCurrent() => mounted && generation == _openGeneration;
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _refreshingQuarkIndex = true);

    try {
      final session = await _services.quarkSessionFor(source);
      final scan = await _services.rescanQuarkFull(source, session);
      if (!isCurrent()) return;
      final scanStatus = scan.status.trim().toLowerCase();
      if (scanStatus != 'complete' &&
          scanStatus != 'completed' &&
          scanStatus != 'succeeded') {
        throw StateError(scan.errorCode ?? '扫描状态：${scan.status}');
      }

      await _services.loadCatalogTree();
      if (!isCurrent()) return;
      setState(() => _refreshingQuarkIndex = false);
      _quarkCookieRecoveryAttempted = false;
      await _open();
    } catch (error) {
      if (!isCurrent()) return;
      setState(() => _refreshingQuarkIndex = false);
      if (isQuarkCookieExpiredError(error)) {
        final recovered = await _tryRecoverQuarkCookie(
          error,
          isCurrent: isCurrent,
        );
        if (recovered || !isCurrent()) return;
      }
      if (!isCurrent()) return;
      final message = remoteErrorMessage(error, fallback: '夸克书源刷新失败，请稍后重试');
      setState(() => _error = '刷新夸克书源失败：$message');
      messenger.showSnackBar(SnackBar(content: Text(message)));
    }
  }

  void _updateRemoteImageFolderLease(BookSource? source, bool isImageFolder) {
    if (source == null) return;
    final wasImageFolder = _remoteImageFolder;
    _remoteImageFolder = isImageFolder;
    if (!isImageFolder || wasImageFolder) return;

    final oldLease = _cleanupLease;
    _cleanupLease = _services.acquireBookUseLease(
      source: source,
      path: widget.path,
      enabled: true,
      strategy: _services.settings.bookOpenStrategy,
      isImageFolder: true,
    );
    if (oldLease != null && oldLease.enabled) {
      unawaited(oldLease.release(completionCandidate: false));
    }
    if (mounted) setState(() {});
  }

  void _logReaderTiming(String result) {
    final watch = _firstPageWatch;
    if (watch == null || _firstPageLogged) return;
    _firstPageLogged = true;
    final sourceType =
        widget.source?.type ??
        (widget.webdavSession == null ? 'local' : 'webdav');
    unawaited(
      _services
          .logReaderTiming(
            stage: 'first_page',
            sourceType: sourceType,
            result: result,
            elapsedMs: watch.elapsedMilliseconds,
          )
          .catchError((Object _) {}),
    );
  }

  void _logPageLoadTiming(String result, int elapsedMs) {
    final sourceType =
        widget.source?.type ??
        (widget.webdavSession == null ? 'local' : 'webdav');
    unawaited(
      _services
          .logReaderTiming(
            stage: 'page_load',
            sourceType: sourceType,
            result: result,
            elapsedMs: elapsedMs,
          )
          .catchError((Object _) {}),
    );
  }

  void _markFirstPageReady(int page) {
    if (page != _initialPageIndex) return;
    _logReaderTiming('success');
    if (_openStage != BookOpenStage.ready && mounted) {
      setState(() => _openStage = BookOpenStage.ready);
    }
    _scheduleChromeIdle(reset: true);
  }

  void _markFirstPageFailed(int page) {
    if (page != _initialPageIndex) return;
    _logReaderTiming('error');
    _chromeIdleDeadline = null;
    _cancelReaderDeadlineTimer();
    if (_openStage != BookOpenStage.failed && mounted) {
      setState(() {
        _openStage = BookOpenStage.failed;
        _chromeVisible = true;
      });
    }
  }

  /// D7：把设置里的渲染宽度模式解析成像素宽。
  ///
  /// `null` = 沿用 Rust 侧默认（1600，页缓存路径与历史一致）；
  /// 省流档给 1080；跟随屏幕按"逻辑宽 × DPR"算（Rust 侧按宽度分目录，互不污染）。
  int? _renderWidthPixelsForDisplay({bool split = false}) {
    final media = MediaQuery.of(context);
    return readerSourceTargetWidth(
      _services.settings.renderWidth,
      screenWidth: media.size.width,
      devicePixelRatio: media.devicePixelRatio,
      split: split,
    );
  }

  bool get _canResolveWidePages =>
      widePageSplittingAllowed(dualPageMode: _dual);
  bool _isSplitSourcePage(int page) =>
      _canResolveWidePages && _splitSeams.containsKey(page);

  List<DisplayPage> _webtoonDisplayPages(int page) {
    final seam = _splitSeams[page];
    if (!_isSplitSourcePage(page) || seam == null) {
      return [DisplayPage.whole(page)];
    }
    final first = _webtoonRightToLeft
        ? DisplayPageRegion.right
        : DisplayPageRegion.left;
    final second = _webtoonRightToLeft
        ? DisplayPageRegion.left
        : DisplayPageRegion.right;
    final turns = _splitQuarterTurns[page] ?? 0;
    return [
      DisplayPage(
        sourcePageIndex: page,
        region: first,
        partNumber: 1,
        partCount: 2,
        seamX: seam,
        quarterTurns: turns,
      ),
      DisplayPage(
        sourcePageIndex: page,
        region: second,
        partNumber: 2,
        partCount: 2,
        seamX: seam,
        quarterTurns: turns,
      ),
    ];
  }

  String get _splitOverrideBookKey {
    final source = widget.source;
    return source == null
        ? bookKeyOf('local', 'local', widget.path)
        : bookKeyOf(source.type, source.id, widget.path);
  }

  /// 条漫页在 SliverVariedExtentList 里必须先有确定的显示高度：
  /// 从图片头读出宽高，按当前列表宽度换算成逻辑高度，再交给高度模型和
  /// itemExtentBuilder，保证 ListView 的布局偏移与模型始终一致。
  Future<double?> _measureWebtoonImageHeight(
    Uint8List bytes,
    int page,
    double displayWidth,
  ) async {
    if (displayWidth <= 0) return null;
    ui.ImmutableBuffer? buffer;
    ui.ImageDescriptor? descriptor;
    try {
      buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
      descriptor = await ui.ImageDescriptor.encoded(buffer);
      final width = descriptor.width;
      final height = descriptor.height;
      if (width <= 0 || height <= 0) return null;
      final pages = _webtoonDisplayPages(page);
      if (pages.length <= 1) {
        return displayWidth * height / width;
      }
      final turns = pages.first.quarterTurns % 4;
      final orientedWidth = turns.isOdd ? height : width;
      final orientedHeight = turns.isOdd ? width : height;
      var total = 0.0;
      for (final displayPage in pages) {
        final cropWidth =
            orientedWidth * (displayPage.cropRight - displayPage.cropLeft);
        if (cropWidth <= 0) return null;
        total += displayWidth * orientedHeight / cropWidth;
      }
      return total;
    } catch (_) {
      return null;
    } finally {
      descriptor?.dispose();
      buffer?.dispose();
    }
  }

  Future<({int width, int height, Uint8List rgba})?> _decodeWidePreview(
    Uint8List bytes,
  ) async {
    ui.Codec? codec;
    ui.Image? image;
    try {
      codec = await ui.instantiateImageCodec(bytes, targetWidth: 512);
      final frame = await codec.getNextFrame();
      image = frame.image;
      final data = await image.toByteData(format: ui.ImageByteFormat.rawRgba);
      if (data == null) return null;
      return (
        width: image.width,
        height: image.height,
        rgba: data.buffer.asUint8List(),
      );
    } catch (_) {
      return null;
    } finally {
      image?.dispose();
      codec?.dispose();
    }
  }

  void _clearDecodedImage(int page) {
    _decodedImageFutures.remove(page);
    _decodedImageSources.remove(page);
    _decodedImages.remove(page)?.dispose();
  }

  Future<ui.Image> _decodedImageForPage(
    int page,
    Uint8List bytes, {
    required int targetWidth,
  }) {
    final existing = _decodedImageFutures[page];
    if (existing != null && identical(_decodedImageSources[page], bytes)) {
      return existing;
    }
    _clearDecodedImage(page);
    _decodedImageSources[page] = bytes;
    late final Future<ui.Image> future;
    future = () async {
      final codec = await ui.instantiateImageCodec(
        bytes,
        targetWidth: targetWidth,
      );
      try {
        final image = (await codec.getNextFrame()).image;
        if (mounted &&
            identical(_decodedImageFutures[page], future) &&
            identical(_bytes[page], bytes)) {
          _decodedImages[page] = image;
        } else {
          image.dispose();
        }
        return image;
      } finally {
        codec.dispose();
      }
    }();
    _decodedImageFutures[page] = future;
    return future;
  }

  Future<void> _resolveWidePage(int page) async {
    final book = _book;
    if (book == null ||
        page < 0 ||
        page >= book.pageCount ||
        !_canResolveWidePages ||
        _resolvedWidePages.contains(page) ||
        !_resolvingSplitPages.add(page)) {
      return;
    }
    final openGeneration = _openGeneration;
    final displayGeneration = _wideDisplayGeneration;
    final pageRequestGeneration = _pageRequestGenerations[page] ?? 0;
    final requestedMode = _widePageMode;
    final requestedRotation = _rotationOf(page);
    final viewportSize = MediaQuery.sizeOf(context);
    final portraitViewport = viewportSize.width < viewportSize.height;
    bool isCurrent() =>
        mounted &&
        _openGeneration == openGeneration &&
        identical(_book, book) &&
        _canResolveWidePages &&
        _wideDisplayGeneration == displayGeneration &&
        _widePageMode == requestedMode &&
        _rotationOf(page) == requestedRotation &&
        (_pageRequestGenerations[page] ?? 0) == pageRequestGeneration;
    var override = _splitOverrides[page];
    try {
      await WidgetsBinding.instance.endOfFrame;
      if (!isCurrent()) return;
      if (!_loadedSplitOverrides.contains(page)) {
        try {
          override = await _services.readerPageSplitOverride(
            _splitOverrideBookKey,
            page,
          );
        } catch (_) {
          override = null;
        }
        if (!isCurrent()) return;
        _loadedSplitOverrides.add(page);
        if (override == null) {
          _splitOverrides.remove(page);
        } else {
          _splitOverrides[page] = override;
        }
      }

      final mode = requestedMode;
      if (override == false ||
          (override == null && mode == WidePageMode.keepWhole)) {
        _resolvedWidePages.add(page);
        _applyWideSplitDecision(page, null, 0);
        _ensure(page);
        return;
      }

      final dimensions = await _services
          .bookPageDimensions(handle: book.handle, index: page)
          .catchError((Object _) => null);
      if (!isCurrent()) return;

      var width = dimensions?.width ?? 0;
      var height = dimensions?.height ?? 0;
      Uint8List? previewBytes;
      ({int width, int height, Uint8List rgba})? preview;
      final turns = (_rotationOf(page) ~/ 90) % 4;
      if (width > 0 && height > 0) {
        if (!maySplitWidePage(
          mode: mode,
          pageOverride: override,
          width: width,
          height: height,
          quarterTurns: turns,
          portraitViewport: portraitViewport,
        )) {
          _resolvedWidePages.add(page);
          _applyWideSplitDecision(page, null, turns);
          _ensure(page);
          return;
        }
      }

      previewBytes = await _services.bookPage(
        handle: book.handle,
        index: page,
        targetWidth: 512,
      );
      if (!isCurrent()) return;
      preview = await _decodeWidePreview(previewBytes);
      if (!isCurrent()) return;
      if (preview == null) {
        final canCenterSplit =
            override == true ||
            (width > 0 &&
                height > 0 &&
                mode == WidePageMode.split &&
                maySplitWidePage(
                  mode: mode,
                  pageOverride: override,
                  width: width,
                  height: height,
                  quarterTurns: turns,
                  portraitViewport: portraitViewport,
                ));
        _resolvedWidePages.add(page);
        _applyWideSplitDecision(page, canCenterSplit ? 0.5 : null, turns);
        _ensure(page);
        return;
      }
      width = preview.width;
      height = preview.height;
      if (!maySplitWidePage(
        mode: mode,
        pageOverride: override,
        width: width,
        height: height,
        quarterTurns: turns,
        portraitViewport: portraitViewport,
      )) {
        _resolvedWidePages.add(page);
        _applyWideSplitDecision(page, null, turns);
        _ensure(page);
        return;
      }
      final rotated = rotateRgbaQuarterTurns(
        rgba: preview.rgba,
        width: preview.width,
        height: preview.height,
        quarterTurns: turns,
      );
      final detected = WidePageDetector.detect(
        rgba: rotated.rgba,
        width: rotated.width,
        height: rotated.height,
      );
      final shouldSplit = shouldSplitWidePage(
        mode: mode,
        pageOverride: override,
        width: width,
        height: height,
        quarterTurns: turns,
        portraitViewport: portraitViewport,
        hasCenterSeam: detected != null,
      );
      final seam = shouldSplit ? (detected ?? 0.5) : null;
      _resolvedWidePages.add(page);
      _applyWideSplitDecision(page, seam, turns);
      _ensure(page);
    } catch (_) {
      if (!isCurrent()) return;
      _resolvedWidePages.add(page);
      _applyWideSplitDecision(page, null, 0);
      _ensure(page);
    } finally {
      if (_openGeneration == openGeneration) {
        _resolvingSplitPages.remove(page);
        if (mounted &&
            identical(_book, book) &&
            _canResolveWidePages &&
            !_resolvedWidePages.contains(page)) {
          scheduleMicrotask(() => _ensure(page));
        }
      }
    }
  }

  void _applyWideSplitDecision(int page, double? seam, int quarterTurns) {
    final oldSeam = _splitSeams[page];
    final oldTurns = _splitQuarterTurns[page] ?? 0;
    if (oldSeam == seam && (seam == null || oldTurns == quarterTurns)) return;
    final priorDisplayPage = _currentDisplayPage;
    setState(() {
      if (seam == null) {
        _splitSeams.remove(page);
        _splitQuarterTurns.remove(page);
      } else {
        _splitSeams[page] = seam;
        _splitQuarterTurns[page] = quarterTurns;
      }
      if (priorDisplayPage.sourcePageIndex == page &&
          priorDisplayPage.region == DisplayPageRegion.whole &&
          seam != null) {
        _viewIndex = _viewOfPage(page);
      } else {
        _viewIndex = _paging.viewOfDisplayPage(priorDisplayPage);
      }
      _page = _pageOfView(_viewIndex);
    });
    _completion.observeStableDisplayPage(_currentDisplayPage);
    _recreatePageCtrl();
    _scheduleEndPrompt();
  }

  void _ensure(int page) {
    final book = _book;
    if (book == null || page < 0 || page >= book.pageCount) return;
    if (_canResolveWidePages && !_resolvedWidePages.contains(page)) {
      unawaited(_resolveWidePage(page));
      return;
    }
    final targetWidth = _renderWidthPixelsForDisplay(
      split: _isSplitSourcePage(page),
    );
    if (_bytes.containsKey(page) &&
        _loadedSourceWidths.containsKey(page) &&
        _loadedSourceWidths[page] == targetWidth) {
      if (_isFocusedPageLoad(page)) _pushPrefetchPlan(page);
      return;
    }
    if (_bytes.containsKey(page)) {
      _bytes.remove(page);
      _loadedSourceWidths.remove(page);
      _clearDecodedImage(page);
      _pageLoads.remove(page);
      _pageRequestGenerations[page] = (_pageRequestGenerations[page] ?? 0) + 1;
    }
    final existing = _pageLoads[page];
    if (existing?.status == _PageLoadStatus.loading) {
      if (_isFocusedPageLoad(page)) {
        _pushPrefetchPlan(page);
        _promotePrefetchPage(page, book, existing!);
      }
      return;
    }
    if (existing != null) return;
    final requestGeneration = (_pageRequestGenerations[page] ?? 0) + 1;
    _pageRequestGenerations[page] = requestGeneration;
    final openGeneration = _openGeneration;
    _pageLoads[page] = _PageLoadState(
      status: _PageLoadStatus.loading,
      attempts: 1,
      requestGeneration: requestGeneration,
      bookHandle: book.handle,
    );
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted ||
          _openGeneration != openGeneration ||
          !identical(_book, book) ||
          _pageRequestGenerations[page] != requestGeneration) {
        return;
      }
      _enqueuePageLoad(
        _QueuedPageLoad(
          page: page,
          book: book,
          openGeneration: openGeneration,
          requestGeneration: requestGeneration,
          watch: Stopwatch()..start(),
        ),
      );
    });
  }

  /// A low-priority request may already be waiting in Rust when the user lands
  /// on that page. Issue a fresh foreground request so the target can jump the
  /// prefetch queue; the stale response is ignored by its request generation.
  void _promotePrefetchPage(int page, BookInfo book, _PageLoadState state) {
    final prefetchIsActive = _activePageLoads.any(
      (request) =>
          request.page == page &&
          request.requestGeneration == state.requestGeneration &&
          _activePrefetchLoads.contains(request),
    );
    if (!prefetchIsActive) return;
    final requestGeneration = state.requestGeneration + 1;
    _pageRequestGenerations[page] = requestGeneration;
    _pageLoads[page] = _PageLoadState(
      status: _PageLoadStatus.loading,
      attempts: 1,
      requestGeneration: requestGeneration,
      bookHandle: book.handle,
    );
    _enqueuePageLoad(
      _QueuedPageLoad(
        page: page,
        book: book,
        openGeneration: _openGeneration,
        requestGeneration: requestGeneration,
        watch: Stopwatch()..start(),
      ),
    );
  }

  bool _isCurrentQueuedPageLoad(_QueuedPageLoad request) {
    final state = _pageLoads[request.page];
    return mounted &&
        _openGeneration == request.openGeneration &&
        identical(_book, request.book) &&
        _pageRequestGenerations[request.page] == request.requestGeneration &&
        state?.status == _PageLoadStatus.loading &&
        state?.requestGeneration == request.requestGeneration &&
        state?.bookHandle == request.book.handle &&
        !_bytes.containsKey(request.page);
  }

  bool _pageLoadIsInActiveWindow(int page) {
    final book = _book;
    if (book == null || page < 0 || page >= book.pageCount) return false;
    if (page == _initialPageIndex &&
        _openStage == BookOpenStage.loadingFirstPage) {
      return true;
    }
    if (_mode == ReadMode.webtoon) {
      final requestedTarget = _webtoonLoadTarget;
      if (requestedTarget != null && !_bytes.containsKey(requestedTarget)) {
        return page == requestedTarget;
      }
      final center =
          _webtoonLoadTarget ??
          _webtoonNavigation.pendingTarget ??
          _webtoonNavigation.viewportPage ??
          _page;
      return (page - center).abs() <= webtoonPageLoadRadius;
    }
    return _isPageVisibleInCurrentView(page);
  }

  int _pageLoadFocusPage() => _mode == ReadMode.webtoon
      ? _webtoonLoadTarget ??
            _webtoonNavigation.pendingTarget ??
            _webtoonNavigation.viewportPage ??
            _page
      : _page;

  bool _isFocusedPageLoad(int page) {
    if (_mode == ReadMode.webtoon) return page == _pageLoadFocusPage();
    return _isPageVisibleInCurrentView(page);
  }

  bool _isPageVisibleInCurrentView(int page) => _dual == DualPageMode.off
      ? page == _page
      : _viewOfPage(page) == _viewIndex;

  int _pageLoadQueuePriority(int page) {
    final focus = _pageLoadFocusPage();
    if (page == focus) return 0;
    if (_mode != ReadMode.webtoon && _isFocusedPageLoad(page)) return 1;
    final delta = page - focus;
    final aligned = _prefetchDirection != 0 &&
            delta.sign == _prefetchDirection
        ? 0
        : 1;
    return 2 + delta.abs() * 2 + aligned;
  }

  void _enqueuePageLoad(_QueuedPageLoad request) {
    if (!_isCurrentQueuedPageLoad(request)) return;
    _queuedPageLoads[request.page] = request;
    _pumpPageLoadQueue();
  }

  void _pumpPageLoadQueue() {
    if (!mounted) {
      _queuedPageLoads.clear();
      return;
    }

    final staleRequests = _queuedPageLoads.values
        .where(
          (request) =>
              !_isCurrentQueuedPageLoad(request) ||
              !_pageLoadIsInActiveWindow(request.page),
        )
        .toList();
    for (final request in staleRequests) {
      if (!identical(_queuedPageLoads[request.page], request)) continue;
      _queuedPageLoads.remove(request.page);
      final state = _pageLoads[request.page];
      if (state?.requestGeneration == request.requestGeneration &&
          state?.status == _PageLoadStatus.loading) {
        _pageRequestGenerations[request.page] = request.requestGeneration + 1;
        _pageLoads.remove(request.page);
      }
    }

    // Keep the ordinary budget at three and allow one urgent visible target
    // into Rust's priority queue when stale calls already occupy those slots.
    while (_activePageLoads.length < _maxConcurrentPageLoads + 1) {
      final orderedRequests = _queuedPageLoads.values.toList()
        ..sort((a, b) {
          final priority = _pageLoadQueuePriority(
            a.page,
          ).compareTo(_pageLoadQueuePriority(b.page));
          return priority != 0 ? priority : a.page.compareTo(b.page);
        });
      final focusedActive = _activePageLoads
          .where(
            (active) =>
                _isFocusedPageLoad(active.page) &&
                _pageRequestGenerations[active.page] ==
                    active.requestGeneration,
          )
          .length;
      final backgroundActive = _activePageLoads.length - focusedActive;
      final backgroundLimit = focusedActive >= _maxConcurrentPageLoads
          ? 0
          : _maxConcurrentPageLoads - focusedActive - 1;
      _QueuedPageLoad? next;
      for (final request in orderedRequests) {
        final activeSamePage = _activePageLoads
            .where(
              (active) =>
                  active.page == request.page &&
                  active.openGeneration == request.openGeneration &&
                  identical(active.book, request.book),
            )
            .toList();
        final promotesPrefetch =
            _isFocusedPageLoad(request.page) &&
            activeSamePage.any(_activePrefetchLoads.contains);
        if (activeSamePage.isNotEmpty && !promotesPrefetch) continue;
        if (_isFocusedPageLoad(request.page)) {
          final focusedLimit = _mode == ReadMode.webtoon
              ? 1
              : (pairOf(_page).$2 == null ? 1 : 2);
          if (focusedActive >= focusedLimit && !promotesPrefetch) continue;
        } else if (_activePageLoads.length >= _maxConcurrentPageLoads ||
            backgroundActive >= backgroundLimit) {
          continue;
        }
        next = request;
        break;
      }
      if (next == null) break;
      final request = next;
      _queuedPageLoads.remove(request.page);
      _activePageLoads.add(request);
      final prefetch = !_isFocusedPageLoad(request.page);
      if (prefetch) _activePrefetchLoads.add(request);
      unawaited(
        _loadPage(
          request.page,
          request.book,
          request.openGeneration,
          request.requestGeneration,
          1,
          watch: request.watch,
          prefetch: prefetch,
        ).whenComplete(() {
          _activePageLoads.remove(request);
          _activePrefetchLoads.remove(request);
          _pumpPageLoadQueue();
        }),
      );
    }
  }

  Future<void> _loadPage(
    int page,
    BookInfo book,
    int openGeneration,
    int requestGeneration,
    int attempt, {
    required Stopwatch watch,
    required bool prefetch,
  }) async {
    final handle = book.handle;
    final currentState = _pageLoads[page];
    bool isCurrent() {
      final state = _pageLoads[page];
      return mounted &&
          _openGeneration == openGeneration &&
          identical(_book, book) &&
          book.handle == handle &&
          _pageRequestGenerations[page] == requestGeneration &&
          (state == null ||
              (state.requestGeneration == requestGeneration &&
                  state.bookHandle == handle));
    }

    if (!isCurrent()) return;
    final webtoonDisplayWidth = _webtoonDisplayWidth > 0
        ? _webtoonDisplayWidth
        : MediaQuery.sizeOf(context).width;
    if (currentState?.status != _PageLoadStatus.loading ||
        currentState?.attempts != attempt) {
      setState(() {
        _pageLoads[page] = _PageLoadState(
          status: _PageLoadStatus.loading,
          attempts: attempt,
          requestGeneration: requestGeneration,
          bookHandle: handle,
        );
      });
    }

    try {
      final split = _isSplitSourcePage(page);
      final targetWidth = _renderWidthPixelsForDisplay(split: split);
      // 预取计划在真正发出前台页请求的这一刻才上报；Rust 侧再延迟 150ms
      // 启动邻居预取，保证目标页永远是本次导航的第一个远端请求。
      if (!prefetch) _pushPrefetchPlan(page);
      final original = prefetch
          ? await _services.bookPagePrefetch(
              handle: handle,
              index: page,
              targetWidth: targetWidth,
            )
          : await _services.bookPage(
              handle: handle,
              index: page,
              targetWidth: targetWidth,
            );
      if (!prefetch) _logPageLoadTiming('success', watch.elapsedMilliseconds);
      if (!isCurrent()) return;
      final previousHeight =
          _mode == ReadMode.webtoon ? _webtoonNavigation.heightFor(page) : 0.0;
      if (_mode == ReadMode.webtoon) {
        final measuredHeight = await _measureWebtoonImageHeight(
          original,
          page,
          webtoonDisplayWidth,
        );
        if (!isCurrent()) return;
        if (measuredHeight != null &&
            measuredHeight.isFinite &&
            measuredHeight > 0) {
          _webtoonNavigation.measure(page, measuredHeight);
        }
        _webtoonAnchor.announceGrowth(page, previousHeight);
      }
      if (page == _page) {
        _observeCurrentCompletion();
      }
      setState(() {
        _bytes[page] = original;
        _loadedSourceWidths[page] = targetWidth;
        _pageLoads[page] = _PageLoadState(
          status: _PageLoadStatus.success,
          attempts: attempt,
          requestGeneration: requestGeneration,
          bookHandle: handle,
        );
        if (_mode == ReadMode.webtoon && _webtoonLoadTarget == page) {
          _webtoonLoadTarget = null;
        }
      });
      _markFirstPageReady(page);
      if (_currentReadingViewHasBytes()) {
        _scheduleEndPrompt();
        _scheduleChromeIdle();
      }
      if (!widget.skipAiCache && _useAiVersion) {
        unawaited(
          _applyCachedAiPage(
            page: page,
            book: book,
            openGeneration: openGeneration,
            requestGeneration: requestGeneration,
            original: original,
          ),
        );
      }
    } catch (error) {
      if (!prefetch) _logPageLoadTiming('error', watch.elapsedMilliseconds);
      if (!isCurrent()) return;
      if (!_pageLoadIsInActiveWindow(page)) {
        _pageRequestGenerations[page] = requestGeneration + 1;
        setState(() => _pageLoads.remove(page));
        return;
      }
      final isQuarkAuthFailure =
          widget.source?.isQuark == true && isQuarkCookieExpiredError(error);
      if (isQuarkAuthFailure) {
        final recovered = await _tryRecoverQuarkCookie(
          error,
          isCurrent: isCurrent,
        );
        if (recovered || !isCurrent()) return;
      }
      final isMobile139AuthFailure =
          widget.source?.isMobile139 == true &&
          isMobile139AuthExpiredError(error);
      if (isMobile139AuthFailure) {
        final recovered = await _tryRecoverMobile139Auth(
          error,
          isCurrent: isCurrent,
        );
        if (recovered || !isCurrent()) return;
      }
      if (attempt < 3 && !isQuarkAuthFailure && !isMobile139AuthFailure) {
        setState(() {
          _pageLoads[page] = _PageLoadState(
            status: _PageLoadStatus.loading,
            attempts: attempt,
            requestGeneration: requestGeneration,
            bookHandle: handle,
            error: '$error',
          );
        });
        final queueSaturated = '$error'.contains(
          'blocking request priority queue is full',
        );
        await Future<void>.delayed(
          Duration(
            milliseconds: queueSaturated
                ? (attempt == 1 ? 750 : 1500)
                : (attempt == 1 ? 250 : 750),
          ),
        );
        if (!isCurrent()) return;
        if (!_pageLoadIsInActiveWindow(page)) {
          _pageRequestGenerations[page] = requestGeneration + 1;
          setState(() => _pageLoads.remove(page));
          return;
        }
        await _loadPage(
          page,
          book,
          openGeneration,
          requestGeneration,
          attempt + 1,
          watch: watch,
          prefetch: !_isFocusedPageLoad(page),
        );
        return;
      }
      setState(() {
        _pageLoads[page] = _PageLoadState(
          status: _PageLoadStatus.failed,
          attempts: attempt,
          requestGeneration: requestGeneration,
          bookHandle: handle,
          error: '$error',
        );
      });
      _markFirstPageFailed(page);
    }
  }

  Future<void> _applyCachedAiPage({
    required int page,
    required BookInfo book,
    required int openGeneration,
    required int requestGeneration,
    required Uint8List original,
  }) async {
    try {
      final ai = await _services.lookupAiCache(
        pageBytes: original.toList(),
        scale: 2,
      );
      if (ai == null ||
          !mounted ||
          _openGeneration != openGeneration ||
          !identical(_book, book) ||
          _pageRequestGenerations[page] != requestGeneration ||
          !_useAiVersion ||
          widget.skipAiCache) {
        return;
      }
      final state = _pageLoads[page];
      if (state?.status != _PageLoadStatus.success ||
          state?.requestGeneration != requestGeneration ||
          state?.bookHandle != book.handle) {
        return;
      }
      _clearDecodedImage(page);
      setState(() => _bytes[page] = ai);
    } catch (_) {
      // The original image is already visible; cache lookup is best-effort.
    }
  }

  void _retryPage(int page) {
    final book = _book;
    final state = _pageLoads[page];
    if (book == null || state?.status != _PageLoadStatus.failed) return;
    _quarkCookieRecoveryAttempted = false;
    _mobile139RecoveryAttempted = false;
    final requestGeneration = (_pageRequestGenerations[page] ?? 0) + 1;
    setState(() {
      _bytes.remove(page);
      _loadedSourceWidths.remove(page);
      _clearDecodedImage(page);
      _pageLoads[page] = _PageLoadState(
        status: _PageLoadStatus.loading,
        attempts: 1,
        requestGeneration: requestGeneration,
        bookHandle: book.handle,
      );
      _pageRequestGenerations[page] = requestGeneration;
      if (page == _initialPageIndex) {
        _openStage = BookOpenStage.loadingFirstPage;
      }
    });
    if (page == _initialPageIndex) {
      _firstPageLogged = false;
      _firstPageWatch = Stopwatch()..start();
    }
    _enqueuePageLoad(
      _QueuedPageLoad(
        page: page,
        book: book,
        openGeneration: _openGeneration,
        requestGeneration: requestGeneration,
        watch: Stopwatch()..start(),
      ),
    );
  }

  Widget _pagePlaceholder(int page) {
    final state = _pageLoads[page];
    if (state?.status != _PageLoadStatus.failed) {
      return const Center(child: CircularProgressIndicator());
    }
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(20),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const Icon(Icons.broken_image_outlined, size: 36),
            const SizedBox(height: 8),
            Text('第 ${page + 1} 页加载失败'),
            if ((state?.error ?? '').isNotEmpty) ...[
              const SizedBox(height: 4),
              Text(
                state!.error!,
                maxLines: 3,
                overflow: TextOverflow.ellipsis,
                textAlign: TextAlign.center,
                style: TextStyle(
                  color: Theme.of(context).colorScheme.onSurfaceVariant,
                  fontSize: 12,
                ),
              ),
            ],
            const SizedBox(height: 8),
            TextButton.icon(
              onPressed: () => _retryPage(page),
              icon: const Icon(Icons.refresh),
              label: const Text('重试本页'),
            ),
          ],
        ),
      ),
    );
  }

  // ---- 双页配对 ----
  (int, int?) pairOf(int page) {
    final b = _book;
    if (b == null || page < 0 || page >= b.pageCount) return (page, null);
    if (_mode == ReadMode.webtoon || _dual == DualPageMode.off) {
      return (page, null);
    }
    final isManga = _mode == ReadMode.manga;
    if (_skipCover && page == 0) return (0, null);
    int base = _skipCover
        ? 1 + ((page - 1) - (page - 1) % 2)
        : page - (page % 2);
    final first = base, second = base + 1;
    // Validate source-page bounds before swapping for manga reading direction.
    // Otherwise an incomplete final spread can include a nonexistent page.
    if (first < 0 || second >= b.pageCount) return (page, null);
    final left = isManga ? second : first, right = isManga ? first : second;
    return (left, right);
  }

  bool _isDual() => pairOf(_page).$2 != null;

  // ---- 翻页 ----
  /// 只更新翻页趋势；预取计划等前台目标页真正发出请求时才上报。
  void _reportPrefetchTrend(int oldPage, int newPage, {required bool jump}) {
    if (oldPage == newPage) return;
    final dir = newPage > oldPage ? 1 : -1;
    if (jump) {
      _prefetchDirection = dir;
      _prefetchStreak = 0;
    } else if (dir == _prefetchDirection) {
      _prefetchStreak = (_prefetchStreak + 1).clamp(0, 5);
    } else {
      _prefetchDirection = dir;
      _prefetchStreak = 1;
    }
  }

  void _pushPrefetchPlan(int page) {
    final book = _book;
    if (book == null) return;
    final width = _renderWidthPixelsForDisplay(
      split: _isSplitSourcePage(page),
    );
    final signature =
        '${book.handle}|$page|$_prefetchDirection|$_prefetchStreak|${width ?? 0}';
    if (signature == _lastPrefetchPlanSignature) return;
    _lastPrefetchPlanSignature = signature;
    unawaited(
      _services
          .bookSetPrefetchPlan(
            handle: book.handle,
            anchor: page,
            direction: _prefetchDirection,
            streak: _prefetchStreak,
            targetWidth: width,
          )
          .catchError((_) {}),
    );
  }

  void _writeReadProgress(int page) {
    final source = widget.source;
    if (source == null) return;
    _lastCommittedProgressPage = page;
    unawaited(
      _services.recordRead(
        source: source,
        path: widget.path,
        title: widget.title,
        page: page,
      ),
    );
  }

  void _commitReadProgressNow(int page) {
    _progressCommitTimer?.cancel();
    _progressCommitTimer = null;
    _pendingProgressPage = null;
    if (_lastCommittedProgressPage == page) return;
    _writeReadProgress(page);
  }

  void _scheduleWebtoonProgressCommit(int page) {
    if (_lastCommittedProgressPage == page && _pendingProgressPage == null) {
      return;
    }
    _pendingProgressPage = page;
    _progressCommitTimer?.cancel();
    _progressCommitTimer = Timer(const Duration(milliseconds: 450), () {
      _progressCommitTimer = null;
      final pending = _pendingProgressPage;
      _pendingProgressPage = null;
      if (pending != null && pending != _lastCommittedProgressPage) {
        _writeReadProgress(pending);
      }
    });
  }

  void _flushPendingReadProgress({bool commitCurrentPage = false}) {
    _progressCommitTimer?.cancel();
    _progressCommitTimer = null;
    final pending = _pendingProgressPage;
    _pendingProgressPage = null;
    if (pending != null) {
      if (pending != _lastCommittedProgressPage) _writeReadProgress(pending);
      return;
    }
    if (!commitCurrentPage ||
        _mode != ReadMode.webtoon ||
        _lastCommittedProgressPage == null ||
        _book == null) {
      return;
    }
    // 用户在惯性滚动尚未 settle 时直接返回：提交当前视口/目标页。
    final current =
        _webtoonNavigation.pendingTarget ??
        _webtoonNavigation.viewportPage ??
        _page;
    if (current != _lastCommittedProgressPage) {
      _writeReadProgress(current);
    }
  }

  /// 前进一屏。**在已经到达阅读顺序末端时继续前进**才提示"要不要再随机一本"
  /// （而不是一翻到尾页就弹窗——那会在正常阅读到最后一页时打扰）。
  void _forward() {
    final s = _dual != DualPageMode.off ? 2 : 1;
    _go(_mode == ReadMode.manga ? -s : s);
  }

  void _back() {
    final s = _dual != DualPageMode.off ? 2 : 1;
    _go(_mode == ReadMode.manga ? s : -s);
  }

  /// 确保条漫滚动/跳页窗口附近的页面已开始加载。
  void _ensureWebtoonWindow(int centerPage) {
    _ensure(centerPage);
    final requestedTarget = _webtoonLoadTarget;
    if (requestedTarget != null && !_bytes.containsKey(requestedTarget)) {
      return;
    }
    for (var distance = 1; distance <= webtoonPageLoadRadius; distance++) {
      _ensure(centerPage - distance);
      _ensure(centerPage + distance);
    }
  }

  /// Paged mode asks Rust only for the page currently shown and its visible
  /// spread. Reader::spawn_prefetch handles nearby pages at background priority.
  void _ensureVisiblePagedPages(int page) {
    _ensure(page);
    final (leftPage, rightPage) = pairOf(page);
    if (leftPage != page) _ensure(leftPage);
    if (rightPage != null && rightPage != page && rightPage != leftPage) {
      _ensure(rightPage);
    }
  }

  bool _shouldLoadWebtoonPage(int page) {
    final requestedTarget = _webtoonLoadTarget;
    if (requestedTarget != null && !_bytes.containsKey(requestedTarget)) {
      return page == requestedTarget;
    }
    final center =
        _webtoonLoadTarget ??
        _webtoonNavigation.pendingTarget ??
        _webtoonNavigation.viewportPage ??
        _page;
    return (page - center).abs() <= webtoonPageLoadRadius;
  }

  void _schedulePendingWebtoonJumpAfterAttach() {
    if (_webtoonPendingAttachPage == null || _webtoonAttachCallbackScheduled) {
      return;
    }
    _webtoonAttachCallbackScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _webtoonAttachCallbackScheduled = false;
      if (!mounted || _mode != ReadMode.webtoon) return;
      final page = _webtoonPendingAttachPage;
      if (page == null || !_webtoonCtrl.hasClients) return;
      _webtoonPendingAttachPage = null;
      _scrollWebtoonToPage(page);
    });
  }

  void _cancelWebtoonTargetStabilize() {
    _webtoonStabilizeTimer?.cancel();
    _webtoonStabilizeTimer = null;
    _webtoonStabilizeTarget = null;
    _webtoonStabilizeAttempts = 0;
  }

  void _scheduleWebtoonTargetStabilize(int page) {
    _webtoonStabilizeTarget = page;
    _webtoonStabilizeAttempts = 0;
    _scheduleWebtoonStabilizeTimer();
  }

  void _scheduleWebtoonStabilizeTimer() {
    _webtoonStabilizeTimer?.cancel();
    _webtoonStabilizeTimer = Timer(const Duration(milliseconds: 350), () {
      _webtoonStabilizeTimer = null;
      if (!mounted ||
          _mode != ReadMode.webtoon ||
          _book == null ||
          !_webtoonCtrl.hasClients ||
          _webtoonMultiTouchLocked) {
        return;
      }
      final target = _webtoonStabilizeTarget;
      if (target == null) return;
      final pending = _webtoonNavigation.pendingTarget;
      if (pending != null && pending != target) return;
      if (_webtoonStabilizeAttempts < 2 &&
          (_page != target || pending != target)) {
        _webtoonStabilizeAttempts++;
        _scrollWebtoonToPage(target, stabilize: false);
        _scheduleWebtoonStabilizeTimer();
      } else {
        _webtoonStabilizeTarget = null;
        _webtoonStabilizeAttempts = 0;
      }
    });
  }

  double _webtoonCenteredOffset(WebtoonNavigationIntent intent) {
    final position = _webtoonCtrl.position;
    final top = _webtoonNavigation.offsetForIntent(intent);
    final height = _webtoonNavigation.heightFor(intent.targetPage);
    final centered = top + height / 2 - position.viewportDimension / 2;
    return centered
        .clamp(position.minScrollExtent, position.maxScrollExtent)
        .toDouble();
  }

  void _scrollWebtoonToPage(int page, {bool stabilize = true}) {
    if (stabilize) _scheduleWebtoonTargetStabilize(page);
    final generation = ++_webtoonScrollGeneration;
    _webtoonProgrammaticScroll = false;
    _webtoonNavigation.freezeUnknownHeight();
    if (!_webtoonCtrl.hasClients) {
      _webtoonNavigation.selectExplicit(page);
      _webtoonLoadTarget = _bytes.containsKey(page) ? null : page;
      _webtoonPendingAttachPage = page;
      _ensureWebtoonWindow(page);
      _pumpPageLoadQueue();
      return;
    }
    _webtoonPendingAttachPage = null;
    final intent = _webtoonNavigation.requestTarget(page);
    _webtoonLoadTarget = _bytes.containsKey(intent.targetPage)
        ? null
        : intent.targetPage;
    _webtoonProgrammaticScroll = true;
    _ensureWebtoonWindow(intent.targetPage);
    _pumpPageLoadQueue();
    final targetOffset = _webtoonCenteredOffset(intent);
    if ((_webtoonCtrl.offset - targetOffset).abs() < 0.5) {
      _webtoonNavigation.completeProgrammatic(intent);
      _webtoonProgrammaticScroll = false;
      _webtoonLoadTarget = _bytes.containsKey(intent.targetPage)
          ? null
          : intent.targetPage;
      _pumpPageLoadQueue();
      return;
    }
    _webtoonCtrl.jumpTo(targetOffset);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || generation != _webtoonScrollGeneration) return;
      _webtoonNavigation.completeProgrammatic(intent);
      _webtoonProgrammaticScroll = false;
      _webtoonLoadTarget = _bytes.containsKey(intent.targetPage)
          ? null
          : intent.targetPage;
      _pumpPageLoadQueue();
    });
  }

  Future<void> _go(int d) async {
    _noteReaderActivity();
    final b = _book;
    if (b == null) return;
    if (_mode == ReadMode.webtoon) {
      // 条漫: 直接滚动到下一页/上一页(方向由 _forward/_back 已按 manga 翻转传入)。
      final n = (_page + d).clamp(0, b.pageCount - 1);
      if (n == _page) return;
      setState(() => _page = n);
      _disposeDistantPhotoCtrls();
      _observeCurrentCompletion();
      _webtoonNavigation.freezeUnknownHeight();
      final generation = ++_webtoonScrollGeneration;
      _webtoonProgrammaticScroll = false;
      _webtoonLoadTarget = n;
      _webtoonPendingAttachPage = null;
      if (_webtoonCtrl.hasClients) {
        final intent = _webtoonNavigation.requestTarget(n);
        _webtoonProgrammaticScroll = true;
        _webtoonCtrl
            .animateTo(
              _webtoonCenteredOffset(intent),
              duration: const Duration(milliseconds: 220),
              curve: Curves.easeOut,
            )
            .whenComplete(() {
              _webtoonNavigation.completeProgrammatic(intent);
              if (generation == _webtoonScrollGeneration) {
                _webtoonProgrammaticScroll = false;
                _webtoonLoadTarget = _bytes.containsKey(n) ? null : n;
              }
            });
      } else {
        _webtoonNavigation.selectExplicit(n);
        _webtoonPendingAttachPage = n;
      }
      _ensureWebtoonWindow(n);
      _commitReadProgressNow(n);
      _scheduleEndPrompt();
      return;
    }
    // 用**视口序号**推进，而不是页号加减：
    //   · 双页模式下 1 个视口 = 2 页，按页号 +2 可能落到"配对越界"的页
    //     （实测：200 页的书出现 200-201/200 → 请求不存在的第 201 页 → 永远加载中）；
    //   · 视口推进先做越界判断，越界即"翻过最后一页"，直接提示，不再请求坏页。
    final curView = _viewIndex;
    final targetView = curView + (d >= 0 ? 1 : -1);
    if (targetView < 0 || targetView >= _viewCount()) return; // 视口边界：原地不动
    final n = _pageOfView(targetView);
    if (targetView == _viewIndex) return;
    final oldPage = _page;
    setState(() {
      _page = n;
      _viewIndex = targetView;
    });
    _reportPrefetchTrend(oldPage, n, jump: false);
    _observeCurrentCompletion();
    _photoCtrlOf(n).reset();
    _scaleStateCtrlOf(n).reset();
    _dualZoomCtrl.value = Matrix4.identity();
    _programmaticViewTarget = targetView;
    final animation = _pageCtrl?.animateToPage(
      targetView,
      duration: const Duration(milliseconds: 220),
      curve: Curves.easeOutCubic,
    );
    if (animation != null) {
      unawaited(
        animation.whenComplete(() {
          if (_programmaticViewTarget == targetView) {
            _programmaticViewTarget = null;
          }
        }),
      );
    }
    _scheduleEndPrompt();
    _disposeDistantPhotoCtrls();
    _ensureVisiblePagedPages(n);
    _commitReadProgressNow(n);
  }

  // ---- 缩放(仅 +/-/0 键,无滚轮) ----
  void _zoomIn() => _zoomBy(1.25);
  void _zoomOut() => _zoomBy(1 / 1.25);
  void _zoomReset() {
    if (_mode == ReadMode.webtoon) {
      _webtoonZoomCtrl.value = Matrix4.identity();
    } else if (_isDual()) {
      _dualZoomCtrl.value = Matrix4.identity();
    } else {
      _photoCtrlOf(_page).reset();
      _scaleStateCtrlOf(_page).reset();
    }
  }

  void _zoomBy(double f) {
    if (_mode == ReadMode.webtoon) {
      _zoomIV(_webtoonZoomCtrl, f);
    } else if (_isDual()) {
      _zoomIV(_dualZoomCtrl, f);
    } else {
      final c = _photoCtrlOf(_page);
      final cur = c.scale ?? 1.0;
      c.scale = (cur * f).clamp(0.5, 8.0);
    }
  }

  void _zoomIV(TransformationController c, double f) {
    final cur = c.value.getMaxScaleOnAxis();
    final next = (cur * f).clamp(1.0, 4.0);
    c.value = Matrix4.identity()..scaleByDouble(next, next, next, 1.0);
  }

  void _showJumpDialog() {
    final book = _book;
    if (book == null) return;
    final ctrl = TextEditingController();
    final privateDialog = _capturePrivateDialog(rootNavigator: true);
    final stockGuard = privateDialog == null ? _captureStockReaderDialog() : null;
    void submit(String value, BuildContext dialogContext) {
      if (_privateDialogCanAct(privateDialog, dialogContext) &&
          _stockReaderDialogCanAct(stockGuard, dialogContext)) {
        _doJump(value, dialogContext);
      }
    }
    unawaited(
      _runReaderModal<void>(
        () => showRchDialog<void>(
          context: context,
          anchorPoint: readerPaneModalAnchor(context),
          viewport: privateDialog?.viewport,
          privateSession: privateDialog?.session,
          builder: (ctx) => AlertDialog(
            title: stockGuard?.wrap(const Text('跳转到页码')) ?? const Text('跳转到页码'),
            content: TextField(
              controller: ctrl,
              keyboardType: TextInputType.number,
              autofocus: true,
              decoration: const InputDecoration(
                hintText: '输入页码',
                border: OutlineInputBorder(),
              ),
              onSubmitted: (value) => submit(value, ctx),
            ),
            actions: [
              TextButton(
                onPressed: () {
                  if (_privateDialogCanAct(privateDialog, ctx) &&
                      _stockReaderDialogCanAct(stockGuard, ctx)) {
                    Navigator.of(ctx).pop();
                  }
                },
                child: const Text('取消'),
              ),
              FilledButton(
                onPressed: () => submit(ctrl.text, ctx),
                child: const Text('跳转'),
              ),
            ],
          ),
        ),
        privateDialog: privateDialog,
        stockDialog: stockGuard,
      ),
    );
  }

  void _doJump(String value, BuildContext ctx) {
    final book = _book;
    if (book == null) return;
    final requestedPage = int.tryParse(value.trim());
    if (requestedPage != null) {
      _navigateToPage(requestedPage - 1);
    }
    Navigator.of(ctx).pop();
  }

  void _navigateToPage(int requestedPage) {
    _noteReaderActivity();
    final book = _book;
    if (book == null || book.pageCount <= 0) return;
    final page = requestedPage.clamp(0, book.pageCount - 1);
    final waitingForFirstPage = _openStage == BookOpenStage.loadingFirstPage;
    final oldPage = _page;
    setState(() {
      _page = page;
      _viewIndex = _viewOfPage(page);
      if (waitingForFirstPage) _initialPageIndex = page;
    });
    if (waitingForFirstPage) {
      _firstPageLogged = false;
      _firstPageWatch = Stopwatch()..start();
    }
    _reportPrefetchTrend(oldPage, page, jump: true);
    _observeCurrentCompletion();
    if (_mode == ReadMode.webtoon) {
      _scrollWebtoonToPage(page);
      _disposeDistantPhotoCtrls();
    } else {
      _programmaticViewTarget = null;
      _photoCtrlOf(page).reset();
      _scaleStateCtrlOf(page).reset();
      _dualZoomCtrl.value = Matrix4.identity();
      _pageCtrl?.jumpToPage(_viewIndex);
      _disposeDistantPhotoCtrls();
      _ensureVisiblePagedPages(page);
    }
    if (waitingForFirstPage && _bytes.containsKey(page)) {
      _markFirstPageReady(page);
    }
    _pumpPageLoadQueue();
    _commitReadProgressNow(page);
    _scheduleEndPrompt();
  }

  // ---- 键盘(可自定义的 5 个动作) ----
  KeyEventResult _onKey(FocusNode n, KeyEvent e) {
    final fullscreen = _onFullscreenKey(n, e);
    if (fullscreen == KeyEventResult.handled) return fullscreen;
    if (e is! KeyDownEvent) return KeyEventResult.ignored;
    _noteReaderActivity();
    final k = e.logicalKey;
    if (k == _keys.zoomInKey || k == LogicalKeyboardKey.add) {
      _zoomIn();
      return KeyEventResult.handled;
    }
    if (k == _keys.zoomOutKey || k == LogicalKeyboardKey.numpadSubtract) {
      _zoomOut();
      return KeyEventResult.handled;
    }
    if (k == _keys.zoomResetKey || k == LogicalKeyboardKey.numpad0) {
      _zoomReset();
      return KeyEventResult.handled;
    }
    if (_mode == ReadMode.webtoon) {
      if (k == _keys.forwardKey ||
          k == LogicalKeyboardKey.arrowDown ||
          k == LogicalKeyboardKey.space) {
        _webtoonCtrl.animateTo(
          _webtoonCtrl.offset + 400,
          duration: const Duration(milliseconds: 150),
          curve: Curves.easeOut,
        );
        return KeyEventResult.handled;
      }
      if (k == _keys.backKey || k == LogicalKeyboardKey.arrowUp) {
        _webtoonCtrl.animateTo(
          _webtoonCtrl.offset - 400,
          duration: const Duration(milliseconds: 150),
          curve: Curves.easeOut,
        );
        return KeyEventResult.handled;
      }
      return KeyEventResult.ignored;
    }
    bool isManga = _mode == ReadMode.manga;
    if (k == _keys.forwardKey ||
        k == LogicalKeyboardKey.space ||
        k == LogicalKeyboardKey.pageDown) {
      isManga ? _back() : _forward();
      return KeyEventResult.handled;
    }
    if (k == _keys.backKey || k == LogicalKeyboardKey.pageUp) {
      isManga ? _forward() : _back();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  /// 翻到最后一屏时提示"要不要再随机挑一本"。
  ///
  /// 只在首次到达时弹；选择"再随机一本"会关闭当前阅读器并打开另一本。
  /// 到达最后一屏后**延迟 3 秒**再提示。
  ///
  /// 为什么不判断"翻过末页"：实测各模式（双页/条漫）下落点与方向判断难以覆盖，
  /// 且末页配对容易越界导致不触发；改为"到达末屏即计时"最稳且不打断阅读。
  bool _currentReadingViewHasBytes() {
    final book = _book;
    if (book == null || _page < 0 || _page >= book.pageCount) return false;
    if (_mode == ReadMode.webtoon) return _bytes.containsKey(_page);
    final (firstPage, secondPage) = pairOf(_page);
    return _bytes.containsKey(firstPage) &&
        (secondPage == null || _bytes.containsKey(secondPage));
  }

  void _scheduleEndPrompt() {
    final b = _book;
    final total = _mode == ReadMode.webtoon ? b?.pageCount ?? 0 : _viewCount();
    if (b == null || total <= 0) {
      _endPromptDeadline = null;
      _scheduleReaderDeadlines();
      return;
    }
    final current = _mode == ReadMode.webtoon ? _page : _viewIndex;
    final atEnd = current >= total - 1;
    if (!atEnd) {
      // 离开末屏：取消计时并重置，下次再到末屏仍会提示
      _endPromptDeadline = null;
      _endPrompted = false;
      _scheduleReaderDeadlines();
      return;
    }
    // A history record can open directly on the final view. Start the prompt
    // timer only after the visible page or spread has finished loading.
    if (!_currentReadingViewHasBytes()) {
      _endPromptDeadline = null;
      _scheduleReaderDeadlines();
      return;
    }
    if (_endPrompted) {
      _scheduleReaderDeadlines();
      return;
    }
    _endPromptDeadline ??= _readerNow + _readerChromeIdleDelay;
    _scheduleReaderDeadlines();
  }

  Future<void> _showEndPrompt() async {
    final privateDialog = _capturePrivateDialog(rootNavigator: true);
    final stockGuard = privateDialog == null ? _captureStockReaderDialog() : null;
    final _ReaderScopedPickOwner? pickOwner;
    if (privateDialog != null) {
      pickOwner = (
        route: privateDialog.owner,
        isCurrent: () => _privateDialogReaderIsCurrent(privateDialog),
      );
    } else if (stockGuard != null) {
      pickOwner = (
        route: stockGuard.readerOwner,
        isCurrent: () => stockGuard.canUseResult,
      );
    } else {
      pickOwner = null;
    }
    void Function(bool)? releaseOwnedPick;
    try {
      final action = await _runReaderModal<_EndPromptAction>(
        () => showRchDialog<_EndPromptAction>(
          context: context,
          anchorPoint: readerPaneModalAnchor(context),
          viewport: privateDialog?.viewport,
          privateSession: privateDialog?.session,
          builder: (c) => AlertDialog(
            title: stockGuard?.wrap(const Text('已经读到最后一页')) ??
                const Text('已经读到最后一页'),
            content: const Text('要不要再随机挑一本接着看？'),
            actions: [
              TextButton(
                onPressed: () {
                  if (_privateDialogCanAct(privateDialog, c) &&
                      _stockReaderDialogCanAct(stockGuard, c)) {
                    Navigator.of(c).pop(_EndPromptAction.exitToDetails);
                  }
                },
                child: const Text('退出到漫画详情页'),
              ),
              TextButton(
                onPressed: () {
                  if (_privateDialogCanAct(privateDialog, c) &&
                      _stockReaderDialogCanAct(stockGuard, c)) {
                    Navigator.of(c).pop(_EndPromptAction.backToFirstPage);
                  }
                },
                child: const Text('回到漫画第一页'),
              ),
              FilledButton(
                onPressed: () {
                  if (!_privateDialogCanAct(privateDialog, c) ||
                      !_stockReaderDialogCanAct(stockGuard, c)) {
                    return;
                  }
                  // Transfer a pause to the asynchronous picker before the
                  // prompt route closes, so pointer/focus events cannot re-arm
                  // idle between the modal and the selector.
                  if (pickOwner == null) {
                    _pauseReaderDeadlines();
                  } else {
                    if (releaseOwnedPick != null) return;
                    releaseOwnedPick = _holdOwnedRandomDeadline();
                  }
                  Navigator.of(c).pop(_EndPromptAction.pickRandomBook);
                },
                child: const Text('再随机一本'),
              ),
            ],
          ),
        ),
        // Keep idle suspended until the selected end-prompt action is complete.
        // In particular, random selection can wait on storage/network and may
        // replace or pop this route.
        resumeDeadlines: false,
        privateDialog: privateDialog,
        stockDialog: stockGuard,
      );
      if (!mounted ||
          (stockGuard != null && !stockGuard.canUseResult) ||
          (privateDialog != null && !_privateDialogReaderIsCurrent(privateDialog))) {
        return;
      }
      if (action == _EndPromptAction.backToFirstPage) {
        _navigateToPage(0);
        return;
      }
      if (action == _EndPromptAction.pickRandomBook) {
        if (pickOwner != null && releaseOwnedPick == null) return;
        await _openRandomBook(
          deadlinePauseHeld: true,
          scopedOwner: pickOwner,
        );
        return;
      }
      if (action == _EndPromptAction.exitToDetails) {
        final source = widget.source;
        final navigator = Navigator.of(context);
        if (source != null && !widget.openedFromDetails) {
          navigator.pushReplacement(
            MaterialPageRoute(
              builder: (_) => BookDetailPage(
                source: source,
                path: widget.path,
                title: widget.title,
              ),
            ),
          );
        } else {
          navigator.pop();
        }
        return;
      }
      if (action == null) {
        Navigator.of(context).pop();
      }
    } finally {
      final release = releaseOwnedPick;
      if (release != null) {
        release(pickOwner?.isCurrent() == true);
      }
    }
  }

  Future<void> _openRandomBook({
    bool deadlinePauseHeld = false,
    _ReaderScopedPickOwner? scopedOwner,
  }) async {
    assert(scopedOwner == null || deadlinePauseHeld);
    if (scopedOwner != null && !scopedOwner.isCurrent()) {
      return;
    }
    if (_randomBookPicking) {
      if (deadlinePauseHeld && scopedOwner == null) {
        _resumeReaderDeadlines(schedule: false);
      }
      return;
    }
    if (!deadlinePauseHeld) _pauseReaderDeadlines();
    final generation = _openGeneration;
    final pickToken = scopedOwner == null ? null : Object();
    if (pickToken != null) _ownedRandomPickToken = pickToken;
    bool ownsPick() =>
        pickToken == null || identical(pickToken, _ownedRandomPickToken);
    bool canUseOwnedPick() =>
        scopedOwner == null || (ownsPick() && scopedOwner.isCurrent());
    setState(() => _randomBookPicking = true);
    final messenger = ScaffoldMessenger.of(context);
    if (scopedOwner == null) {
      messenger.showSnackBar(const SnackBar(content: Text('正在挑选下一本漫画…')));
    }
    try {
      final next = await _services.pickRandomBook(
        excludeSource: widget.source,
        excludePath: widget.path,
      );
      if (!mounted || !canUseOwnedPick()) {
        // A late owned pick cannot hide another route's current snackbar.
        if (scopedOwner == null) messenger.hideCurrentSnackBar();
        return;
      }
      if (scopedOwner == null) messenger.hideCurrentSnackBar();
      if (next == null) {
        messenger.showSnackBar(
          const SnackBar(content: Text('漫画库里暂时没有别的可随机阅读的漫画')),
        );
        return;
      }
      if (scopedOwner != null) {
        await _services.openRandomCandidate(
          candidate: next,
          open: () async {
            // The service may defer the callback. Check again at the actual
            // mutation, not merely when the candidate future completed.
            if (!canUseOwnedPick()) return;
            final nav = scopedOwner.route.navigator;
            if (nav == null || !nav.mounted || !identical(Navigator.of(context), nav)) {
              return;
            }
            nav.pop();
            if (!nav.mounted || scopedOwner.route.isCurrent) return;
            await openBook(nav.context, next.source, next.path, next.title);
          },
        );
        return;
      }
      final nav = Navigator.of(context);
      nav.pop();
      await _services.openRandomCandidate(
        candidate: next,
        open: () => openBook(nav.context, next.source, next.path, next.title),
      );
    } catch (_) {
      if (!canUseOwnedPick()) return;
      if (scopedOwner == null) messenger.hideCurrentSnackBar();
      if (!mounted) return;
      messenger.showSnackBar(const SnackBar(content: Text('随机挑选失败，请稍后重试')));
    } finally {
      final ownsThisPick = ownsPick();
      final shouldResume =
          mounted && generation == _openGeneration && canUseOwnedPick();
      if (pickToken != null && ownsThisPick) _ownedRandomPickToken = null;
      if (mounted && ownsThisPick) {
        setState(() => _randomBookPicking = false);
        if (shouldResume && _chromeVisible && _hasReadableReaderPage) {
          _chromeIdleDeadline = _readerNow + _readerChromeIdleDelay;
        }
      }
      if (scopedOwner == null) _resumeReaderDeadlines(schedule: shouldResume);
    }
  }

  @override
  void dispose() {
    _flushPendingReadProgress(commitCurrentPage: true);
    _cancelWebtoonTargetStabilize();
    _programmaticViewTarget = null;
    _paneMenuSession?.dismiss();
    _paneMenuSession = null;
    _retireOwnedReaderDialogs();
    WidgetsBinding.instance.removeObserver(this);
    final fullscreenEvents = _fullscreenSubscription;
    if (fullscreenEvents != null) unawaited(fullscreenEvents.cancel());
    if (_fullscreenSupported || _fullscreenPending) {
      unawaited(_services.releaseReaderFullscreen(_fullscreenOwner));
    }
    _openGeneration++;
    _webtoonScrollGeneration++;
    _controllerCleanupGeneration++;
    _cancelReaderDeadlineTimer();
    _releaseWebtoonMultiTouchLock(rebuild: false);
    _activeReaderPointers.clear();
    _invalidatedReaderPointers.clear();
    _webtoonTouchPoints.clear();
    _webtoonPinchPointerIds.clear();
    _webtoonPinchStartDistance = null;
    _webtoonPinchLastCentroid = null;
    _services.removeAiListener(_onAiManager);
    final aiReadingOwner = _aiReadingOwner;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _services.clearReadingBook(owner: aiReadingOwner);
    });
    _services.leaveReaderOrientation(_readerOrientationOwner);
    final b = _book;
    if (b != null) _services.closeBook(handle: b.handle);
    // 第 71 轮：整包下载模式下，若设置在"阅读完成后自动删除整包"，关闭书本即删 raw 包。
    // 只删 raw（封面缓存与页面缓存保留）；流式模式不动任何缓存。
    final delSrc = widget.source;
    final delSettings = _services.settings;
    if (delSrc != null &&
        delSettings.deletePackageAfterReading &&
        delSettings.bookOpenStrategy != BookOpenStrategy.stream) {
      unawaited(
        _services
            .deleteRawPackage(
              sourceType: delSrc.type,
              path: _providerPath ?? widget.path,
              url: delSrc.url,
              port: delSrc.port,
              rootPath: delSrc.effectiveRootPath,
              clientId: delSrc.clientId,
              rootId: delSrc.rootId,
              cookieMode: (delSrc.cookie ?? '').isNotEmpty,
            )
            .catchError((Object e) {
              debugPrint('[reader] delete raw package failed: $e');
              return BigInt.zero;
            }),
      );
    }
    final lease = _cleanupLease;
    if (lease != null) {
      unawaited(
        lease.release(completionCandidate: _completion.completionCandidate),
      );
    }
    for (final c in _photoCtrls.values) {
      c.dispose();
    }
    for (final c in _scaleStateCtrls.values) {
      c.dispose();
    }
    for (final image in _decodedImages.values) {
      image.dispose();
    }
    _dualZoomCtrl.removeListener(_onDualZoomChanged);
    _dualZoomCtrl.dispose();
    _webtoonZoomCtrl.dispose();
    _pageCtrl?.dispose();
    _focus.dispose();
    _webtoonCtrl.dispose();
    super.dispose();
  }

  // ========== 布局 ==========
  /// 构建 body: 下载进度 / 加载中 / 错误 / 阅读视图。
  Widget _buildBody() {
    if (_refreshingQuarkIndex) {
      return const Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            CircularProgressIndicator(),
            SizedBox(height: 16),
            Text('正在全量刷新夸克书源索引…'),
          ],
        ),
      );
    }
    if (_error != null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              const Icon(Icons.cloud_off_outlined, size: 44),
              const SizedBox(height: 12),
              Text(
                _failedAtStage == BookOpenStage.connecting
                    ? '连接书源失败'
                    : '打开漫画失败',
              ),
              const SizedBox(height: 8),
              SelectableText(
                _error!,
                textAlign: TextAlign.center,
                style: TextStyle(
                  color: Theme.of(context).colorScheme.onSurfaceVariant,
                ),
              ),
              const SizedBox(height: 16),
              FilledButton.icon(
                onPressed: _canRefreshQuarkIndex
                    ? _refreshQuarkIndexAndRetry
                    : _retryOpen,
                icon: const Icon(Icons.refresh),
                label: Text(_canRefreshQuarkIndex ? '刷新夸克书源并重试' : '重新打开'),
              ),
            ],
          ),
        ),
      );
    }
    if (_downloadProgress != null) {
      final pct = _downloadProgress!;
      return Center(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 48),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              const SizedBox(
                width: 48,
                height: 48,
                child: CircularProgressIndicator(strokeWidth: 3),
              ),
              const SizedBox(height: 20),
              const Text('正在下载漫画…', style: TextStyle(fontSize: 16)),
              const SizedBox(height: 12),
              ClipRRect(
                borderRadius: BorderRadius.circular(4),
                child: LinearProgressIndicator(value: pct, minHeight: 8),
              ),
              const SizedBox(height: 8),
              Text(
                '${(pct * 100).toStringAsFixed(0)}%',
                style: const TextStyle(
                  fontSize: 18,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: 4),
              Text(
                '下载完成后即可阅读',
                style: TextStyle(
                  fontSize: 11,
                  color: Theme.of(context).colorScheme.onSurfaceVariant,
                ),
              ),
            ],
          ),
        ),
      );
    }
    final b = _book;
    if (b == null) {
      final message = switch (_openStage) {
        BookOpenStage.connecting => '正在连接书源…',
        BookOpenStage.openingBook => '正在打开漫画…',
        BookOpenStage.loadingFirstPage => '正在加载首屏…',
        BookOpenStage.ready => '阅读就绪',
        BookOpenStage.failed => '打开失败',
      };
      return Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const CircularProgressIndicator(),
            const SizedBox(height: 16),
            Text(message),
          ],
        ),
      );
    }
    final reader = _mode == ReadMode.webtoon
        ? _buildWebtoon()
        : _buildMangaOrComic();
    if (_openStage != BookOpenStage.loadingFirstPage) return reader;
    return Stack(
      children: [
        Positioned.fill(child: reader),
        Positioned(
          top: 8,
          left: 0,
          right: 0,
          child: Center(
            child: Material(
              color: Theme.of(context).colorScheme.surfaceContainerHighest,
              borderRadius: BorderRadius.circular(20),
              child: const Padding(
                padding: EdgeInsets.symmetric(horizontal: 14, vertical: 8),
                child: Text('正在加载首屏…'),
              ),
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildImage(Uint8List bytes, int page, [DisplayPage? displayPage]) {
    if (displayPage != null && displayPage.region != DisplayPageRegion.whole) {
      return _buildSplitImage(bytes, page, displayPage);
    }
    final targetWidth = _renderWidthPixelsForDisplay() ?? 1600;
    final viewer = PhotoView(
      controller: _photoCtrlOf(page),
      scaleStateController: _scaleStateCtrlOf(page),
      imageProvider: ResizeImage(MemoryImage(bytes), width: targetWidth),
      backgroundDecoration: const BoxDecoration(color: Colors.black),
      initialScale: PhotoViewComputedScale.contained,
      minScale: PhotoViewComputedScale.contained,
      maxScale: PhotoViewComputedScale.covered * 8,
    );
    final q = _rotationOf(page) ~/ 90;
    // 未放大时把水平拖拽让给外层 PageView 翻页(photo_view 官方 PageView 适配)。
    return PhotoViewGestureDetectorScope(
      axis: Axis.horizontal,
      child: q == 0 ? viewer : RotatedBox(quarterTurns: q, child: viewer),
    );
  }

  Widget _buildSplitImage(Uint8List bytes, int page, DisplayPage displayPage) {
    final targetWidth = _renderWidthPixelsForDisplay(split: true) ?? 3200;
    return FutureBuilder<ui.Image>(
      future: _decodedImageForPage(page, bytes, targetWidth: targetWidth),
      builder: (context, snapshot) {
        final image = snapshot.data;
        if (image == null) return _pagePlaceholder(page);
        final turns = displayPage.quarterTurns % 4;
        final orientedWidth = turns.isOdd ? image.height : image.width;
        final orientedHeight = turns.isOdd ? image.width : image.height;
        final cropWidth =
            orientedWidth * (displayPage.cropRight - displayPage.cropLeft);
        final childSize = Size(cropWidth, orientedHeight.toDouble());
        final viewer = PhotoView.customChild(
          controller: _photoCtrlOf(page),
          scaleStateController: _scaleStateCtrlOf(page),
          childSize: childSize,
          backgroundDecoration: const BoxDecoration(color: Colors.black),
          initialScale: PhotoViewComputedScale.contained,
          minScale: PhotoViewComputedScale.contained,
          maxScale: PhotoViewComputedScale.covered * 8,
          // PhotoView uses non-none filterQuality as a signal to skip its
          // computed scale for custom children. Keep scaling enabled here;
          // the painter itself still uses high-quality image sampling.
          filterQuality: FilterQuality.none,
          child: SizedBox.fromSize(
            size: childSize,
            child: CustomPaint(
              painter: _SplitPagePainter(image, displayPage),
              size: childSize,
            ),
          ),
        );
        return PhotoViewGestureDetectorScope(
          axis: Axis.horizontal,
          child: viewer,
        );
      },
    );
  }

  Widget _buildWebtoonPageImage(
    Uint8List bytes,
    int page, {
    required double displayWidth,
    required int fallbackDecodeWidth,
  }) {
    final split = _isSplitSourcePage(page);
    final targetWidth =
        _renderWidthPixelsForDisplay(split: split) ?? fallbackDecodeWidth;
    if (!split) {
      return Image(
        image: ResizeImage(MemoryImage(bytes), width: targetWidth),
        fit: BoxFit.fitWidth,
      );
    }

    return FutureBuilder<ui.Image>(
      future: _decodedImageForPage(page, bytes, targetWidth: targetWidth),
      builder: (context, snapshot) {
        final image = snapshot.data;
        if (image == null) {
          return SizedBox(
            width: displayWidth,
            height: _webtoonNavigation.heightFor(page),
            child: _pagePlaceholder(page),
          );
        }
        final pages = _webtoonDisplayPages(page);
        final turns = pages.first.quarterTurns % 4;
        final orientedWidth = turns.isOdd ? image.height : image.width;
        final orientedHeight = turns.isOdd ? image.width : image.height;
        return Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (final displayPage in pages)
              Builder(
                builder: (context) {
                  final cropWidth =
                      orientedWidth *
                      (displayPage.cropRight - displayPage.cropLeft);
                  final height = displayWidth * orientedHeight / cropWidth;
                  return SizedBox(
                    width: displayWidth,
                    height: height,
                    child: CustomPaint(
                      painter: _SplitPagePainter(
                        image,
                        displayPage,
                        scale: displayWidth / cropWidth,
                      ),
                      size: Size(displayWidth, height),
                    ),
                  );
                },
              ),
          ],
        );
      },
    );
  }

  Widget _rotationButton(int page) => Tooltip(
    message: '旋转该页（当前 ${_rotationOf(page)}°）',
    child: Material(
      color: Theme.of(
        context,
      ).colorScheme.inverseSurface.withValues(alpha: 0.8),
      shape: const CircleBorder(),
      child: InkWell(
        customBorder: const CircleBorder(),
        onTap: () => _rotatePage(page),
        child: Padding(
          padding: EdgeInsets.all(8),
          child: Icon(
            Icons.rotate_right,
            size: 22,
            color: Theme.of(context).colorScheme.onInverseSurface,
          ),
        ),
      ),
    ),
  );

  /// 日漫/美漫模式：PageView 承载页面实现滑动翻页,点按区域/旋转按钮保留。
  Widget _buildMangaOrComic() {
    final b = _book;
    if (b == null) return const Center(child: CircularProgressIndicator());
    final ctrl = _pageCtrl;
    if (ctrl == null) return const Center(child: CircularProgressIndicator());
    return PageView.builder(
      // A new page map needs a new ScrollPosition. Reattaching a new
      // controller alone retains the old offset instead of its initialPage.
      key: ObjectKey(ctrl),
      controller: ctrl,
      itemCount: _viewCount(),
      onPageChanged: (v) {
        if (_programmaticViewTarget != null) {
          if (v != _programmaticViewTarget) return;
          _programmaticViewTarget = null;
        }
        final p = _pageOfView(v);
        if (v == _viewIndex) return;
        _noteReaderActivity();
        final oldPage = _page;
        setState(() {
          _page = p;
          _viewIndex = v;
          _photoCtrlOf(p).reset();
          _scaleStateCtrlOf(p).reset();
          _dualZoomCtrl.value = Matrix4.identity();
        });
        _reportPrefetchTrend(oldPage, p, jump: false);
        _observeCurrentCompletion();
        _disposeDistantPhotoCtrls();
        _ensureVisiblePagedPages(p);
        _commitReadProgressNow(p);
        _scheduleEndPrompt();
      },
      itemBuilder: (context, v) =>
          _buildMangaOrComicPage(_displayPageOfView(v)),
    );
  }

  Widget _buildMangaOrComicPage(DisplayPage displayPage) {
    final page = displayPage.sourcePageIndex;
    final bytes = _bytes[page];
    final (leftPage, rightPage) = pairOf(page);
    final isCurrentView = _paging.viewOfDisplayPage(displayPage) == _viewIndex;
    late final Widget pageView;
    if (bytes == null) {
      if (isCurrentView) _ensure(page);
      pageView = _pagePlaceholder(page);
    } else if (rightPage != null) {
      if (isCurrentView) {
        _ensure(leftPage);
        _ensure(rightPage);
      }
      final leftBytes = _bytes[leftPage];
      final rightBytes = _bytes[rightPage];
      pageView = leftBytes != null
          ? _buildPair(
              leftBytes: leftBytes,
              leftIdx: leftPage,
              rightBytes: rightBytes,
              rightIdx: rightPage,
            )
          : _pagePlaceholder(leftPage);
    } else {
      pageView = _buildImage(bytes, page, displayPage);
    }
    final visiblePages = <int>{page, leftPage, ?rightPage};
    final loading =
        isCurrentView &&
        visiblePages.any(
          (visiblePage) =>
              _pageLoads[visiblePage]?.status == _PageLoadStatus.loading,
        );
    return Stack(
      children: [
        Positioned.fill(child: pageView),
        if (loading)
          const Positioned(
            top: 8,
            right: 8,
            child: SizedBox(
              width: 20,
              height: 20,
              child: CircularProgressIndicator(strokeWidth: 2),
            ),
          ),
        if (_rotationMode) ...[
          if (rightPage == null)
            Positioned(
              left: 0,
              right: 0,
              bottom: 10,
              child: Center(child: _rotationButton(page)),
            )
          else ...[
            Positioned(left: 12, bottom: 10, child: _rotationButton(leftPage)),
            Positioned(
              right: 12,
              bottom: 10,
              child: _rotationButton(rightPage),
            ),
          ],
        ],
      ],
    );
  }

  Widget _buildPair({
    required Uint8List leftBytes,
    required int leftIdx,
    Uint8List? rightBytes,
    required int rightIdx,
  }) {
    return Center(
      child: InteractiveViewer(
        transformationController: _dualZoomCtrl,
        minScale: 1.0,
        maxScale: 4.0,
        scaleEnabled: false,
        panEnabled: _dualZoomed,
        child: LayoutBuilder(
          builder: (context, c) {
            final div = _gap.clamp(0, 20);
            // 向下取整保证 2*halfW+div <= maxWidth，避免双页拼接 Row 亚像素溢出
            // （round() 向上取整会偶发 RIGHT OVERFLOWED BY 0.x PIXELS 遮挡画面）。
            final halfW = ((c.maxWidth - div) / 2).floor().clamp(1, 4096);
            Widget tile(Uint8List b, int idx) => ClipRect(
              child: FittedBox(
                fit: BoxFit.contain,
                child: RotatedBox(
                  quarterTurns: _rotationOf(idx) ~/ 90,
                  child: SizedBox(
                    width: halfW.toDouble(),
                    child: Image(
                      image: ResizeImage(MemoryImage(b), width: halfW),
                      fit: BoxFit.contain,
                    ),
                  ),
                ),
              ),
            );
            Widget leftWidget = tile(leftBytes, leftIdx);
            Widget rightWidget = rightBytes != null
                ? tile(rightBytes, rightIdx)
                : SizedBox(
                    width: halfW.toDouble(),
                    height: c.maxHeight,
                    child: _pagePlaceholder(rightIdx),
                  );
            return Row(
              // pairOf already resolved the physical left/right slots.
              textDirection: TextDirection.ltr,
              mainAxisSize: MainAxisSize.min,
              children: [
                leftWidget,
                if (div > 0) SizedBox(width: div.toDouble()),
                rightWidget,
              ],
            );
          },
        ),
      ),
    );
  }

  // ---- 条漫 ----
  /// 滚动时按各页累计高度定位「视口中心」对应的页，页码(AppBar 标题)实时跟随。
  /// 仅页码变化时 setState，避免滚动期间高频重建。
  void _onWebtoonScroll({
    bool forceRebuild = false,
    bool useTransformedViewportCenter = false,
  }) {
    if (_mode != ReadMode.webtoon) return;
    if (_webtoonMultiTouchLocked && !useTransformedViewportCenter) return;
    final b = _book;
    if (b == null || !_webtoonCtrl.hasClients) return;
    final position = _webtoonCtrl.position;
    var offset = position.pixels;
    if (useTransformedViewportCenter) {
      final viewerObject = _webtoonViewerKey.currentContext?.findRenderObject();
      if (viewerObject is RenderBox && viewerObject.hasSize) {
        final viewportCenter = viewerObject.size.center(Offset.zero);
        final sceneCenter = _webtoonZoomCtrl.toScene(viewportCenter);
        offset += sceneCenter.dy - position.viewportDimension / 2;
      }
    }
    final scrolling = useTransformedViewportCenter
        ? false
        : position.isScrollingNotifier.value;
    _webtoonNavigation.observe(
      offset: offset,
      viewportExtent: position.viewportDimension,
      isScrolling: scrolling,
    );
    if (useTransformedViewportCenter) _webtoonNavigation.settle();
    final p =
        _webtoonNavigation.pendingTarget ?? _webtoonNavigation.viewportPage;
    if (p == null || b.pageCount == 0) return;
    var pageChanged = false;
    if (p != _page && mounted) {
      pageChanged = true;
      final oldPage = _page;
      setState(() => _page = p);
      _reportPrefetchTrend(oldPage, p, jump: false);
      _ensureWebtoonWindow(p);
      _disposeDistantPhotoCtrls();
      _completion.observeStablePage(p);
    } else if (forceRebuild && mounted) {
      setState(() {});
    }
    if (mounted && (pageChanged || useTransformedViewportCenter)) {
      // 条漫：滚到最后一屏同样计时提示；变换视口 settle 后即使页码不变，
      // 也要按当前页/图片就绪状态重新评估末页提示。
      _scheduleEndPrompt();
    }
    _pumpPageLoadQueue();
  }

  Widget _buildWebtoon() {
    final book = _book;
    if (book == null) {
      return const Center(child: CircularProgressIndicator());
    }
    _schedulePendingWebtoonJumpAfterAttach();
    return LayoutBuilder(
      builder: (context, constraints) {
        _webtoonDisplayWidth = constraints.maxWidth;
        final decodeWidth =
            (constraints.maxWidth * MediaQuery.devicePixelRatioOf(context))
                .ceil()
                .clamp(1, 4096);
        return InteractiveViewer(
          key: _webtoonViewerKey,
          transformationController: _webtoonZoomCtrl,
          minScale: 1.0,
          maxScale: 4.0,
          // ListView wins the scale gesture arena, so touch moves are scaled by the reader Listener.
          scaleEnabled: false,
          panEnabled: false,
          child: NotificationListener<ScrollNotification>(
            onNotification: (notification) {
              if (notification is ScrollStartNotification) {
                if (!_webtoonProgrammaticScroll) {
                  _webtoonNavigation.freezeUnknownHeight();
                }
                if (notification.dragDetails != null) {
                  _webtoonUserScrollActive = true;
                  _cancelWebtoonTargetStabilize();
                  _webtoonNavigation.cancelPendingForUserGesture();
                  _webtoonScrollGeneration++;
                  _webtoonProgrammaticScroll = false;
                  _webtoonLoadTarget = null;
                  _webtoonPendingAttachPage = null;
                  _pumpPageLoadQueue();
                }
              } else if (notification is ScrollEndNotification &&
                  !_webtoonProgrammaticScroll) {
                final userScroll = _webtoonUserScrollActive;
                _webtoonUserScrollActive = false;
                if (!userScroll) return false;
                _webtoonNavigation.settle();
                final stable = _webtoonNavigation.stablePage;
                if (!_webtoonMultiTouchLocked) {
                  _scheduleWebtoonProgressCommit(stable);
                }
              }
              return false;
            },
            child: ListView.builder(
              key: _webtoonListKey,
              controller: _webtoonCtrl,
              physics: _webtoonMultiTouchLocked
                  ? const NeverScrollableScrollPhysics()
                  : null,
              itemCount: book.pageCount,
              // 用同一张高度表决定每项布局高度；否则 SliverList 会用已构建项
              // 的平均高度估算远跳位置，和 WebtoonNavigationModel 的估算偏移
              // 越差越远，视图落到未请求的页上变成永久转圈。
              itemExtentBuilder: (index, _) =>
                  _webtoonNavigation.heightFor(index),
              itemBuilder: (context, page) {
                final bytes = _bytes[page];
                late final Widget item;
                if (bytes == null) {
                  // SliverList may build every item before a distant pixel
                  // offset. Only the active window may start page I/O.
                  if (_shouldLoadWebtoonPage(page)) _ensure(page);
                  item = SizedBox(
                    height: _webtoonNavigation.heightFor(page),
                    child: _pagePlaceholder(page),
                  );
                } else {
                  item = _buildWebtoonPageImage(
                    bytes,
                    page,
                    displayWidth: constraints.maxWidth,
                    fallbackDecodeWidth: decodeWidth,
                  );
                }

                return Builder(
                  builder: (itemContext) {
                    WidgetsBinding.instance.addPostFrameCallback((_) {
                      if (!mounted || !itemContext.mounted) return;
                      final renderObject = itemContext.findRenderObject();
                      if (renderObject is! RenderBox) return;
                      final height = renderObject.size.height;
                      if (height <= 0) return;
                      if (page >= _webtoonHeights.length) {
                        _webtoonHeights.addAll(
                          List<double>.filled(
                            page + 1 - _webtoonHeights.length,
                            0,
                          ),
                        );
                      }
                      _webtoonHeights[page] = height;

                      // 安全兜底：如果 Sliver 因估算差异把未加载页建在了视口附近，
                      // 不能因为页号超出模型窗口就永远不请求它。
                      if (bytes == null) {
                        final viewportCtx = _webtoonListKey.currentContext;
                        final viewportObj = viewportCtx?.findRenderObject();
                        if (viewportObj is RenderBox) {
                          final top = viewportObj
                              .globalToLocal(
                                renderObject.localToGlobal(Offset.zero),
                              )
                              .dy;
                          if (top <
                                  viewportObj.size.height +
                                      webtoonPageLoadRadius *
                                          webtoonPlaceholderHeight &&
                              top + height >
                                  -webtoonPageLoadRadius *
                                      webtoonPlaceholderHeight) {
                            _ensure(page);
                          }
                        }
                      }

                      // A placeholder is only a layout estimate. It must
                      // not be fed back into the measured image heights.
                      final imageHeightChanged =
                          bytes != null &&
                          _webtoonNavigation.measure(page, height);

                      var correctionApplied = false;
                      if (!_webtoonProgrammaticScroll) {
                        final listContext = _webtoonListKey.currentContext;
                        if (listContext != null && listContext.mounted) {
                          final listObject = listContext.findRenderObject();
                          if (listObject is RenderBox) {
                            final top = listObject
                                .globalToLocal(
                                  renderObject.localToGlobal(Offset.zero),
                                )
                                .dy;
                            final correction = _webtoonAnchor.record(
                              index: page,
                              newHeight: height,
                              itemTopInViewport: top,
                            );
                            if (correction != 0 && _webtoonCtrl.hasClients) {
                              final position = _webtoonCtrl.position;
                              final target = (position.pixels + correction)
                                  .clamp(
                                    position.minScrollExtent,
                                    position.maxScrollExtent,
                                  );
                              position.correctBy(target - position.pixels);
                              correctionApplied = true;
                            }
                          }
                        }
                      }
                      if ((imageHeightChanged || correctionApplied) &&
                          mounted) {
                        _onWebtoonScroll(forceRebuild: true);
                      }
                    });
                    return item;
                  },
                );
              },
            ),
          ),
        );
      },
    );
  }

  // ---- 右键菜单 ----
  Future<void> _setPageSplitOverride(bool? split) async {
    final page = _page;
    try {
      await _services.setReaderPageSplitOverride(
        _splitOverrideBookKey,
        page,
        split,
      );
      if (!mounted) return;
      setState(() {
        if (split == null) {
          _splitOverrides.remove(page);
        } else {
          _splitOverrides[page] = split;
        }
        _loadedSplitOverrides.add(page);
        _resolvedWidePages.remove(page);
        _bytes.remove(page);
        _loadedSourceWidths.remove(page);
        _pageLoads.remove(page);
        _pageRequestGenerations[page] =
            (_pageRequestGenerations[page] ?? 0) + 1;
        _clearDecodedImage(page);
      });
      if (split == false) {
        _resolvedWidePages.add(page);
        _applyWideSplitDecision(page, null, 0);
        _ensure(page);
      } else {
        _ensure(page);
      }
      _pumpPageLoadQueue();
    } catch (error) {
      if (!mounted) return;
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text('本页拆分设置保存失败：$error')));
    }
  }

  void _onRightClick(TapUpDetails details) {
    final generation = _openGeneration;
    final stockGuard = readerStockPopupPostureGuard(
      context,
      readingGenerationIsCurrent: () => mounted && generation == _openGeneration,
    );
    unawaited(
      _runReaderModal<String>(() async {
        const settingsItem = ListTile(
          leading: Icon(Icons.tune),
          title: Text('阅读设置'),
          dense: true,
        );
        final items = <PopupMenuEntry<String>>[
            if (_canResolveWidePages) ...[
              const PopupMenuItem(
                value: 'split_page',
                child: ListTile(
                  leading: Icon(Icons.call_split),
                  title: Text('拆分本页为两页'),
                  dense: true,
                ),
              ),
              const PopupMenuItem(
                value: 'whole_page',
                child: ListTile(
                  leading: Icon(Icons.crop_free),
                  title: Text('本页保持整页'),
                  dense: true,
                ),
              ),
              const PopupMenuItem(
                value: 'auto_page',
                child: ListTile(
                  leading: Icon(Icons.auto_awesome),
                  title: Text('恢复本页自动判断'),
                  dense: true,
                ),
              ),
            ],
            if (!isAndroidPlatform)
              PopupMenuItem(
                value: 'ai_version',
                child: ListTile(
                  leading: Icon(
                    _useAiVersion
                        ? Icons.image_not_supported
                        : Icons.auto_fix_high,
                  ),
                  title: Text(_useAiVersion ? '使用原版' : '使用超分版本'),
                  dense: true,
                ),
              ),
            PopupMenuItem(
              value: 'settings',
              // A child-only probe: Flutter keeps the original entry, hit
              // targets, keyboard/semantics and typed selection unchanged.
              child: stockGuard?.wrap(settingsItem) ?? settingsItem,
            ),
            if (!isAndroidPlatform)
              PopupMenuItem(
                value: 'ai',
                child: ListTile(
                  leading: Icon(Icons.auto_fix_high),
                  title: Text('AI 超分 (2x)'),
                  dense: true,
                ),
              ),
            PopupMenuItem(
              value: 'rotate',
              child: ListTile(
                leading: Icon(
                  _rotationMode ? Icons.rotate_left : Icons.rotate_right,
                ),
                title: Text(_rotationMode ? '退出旋转模式' : '界面旋转'),
                dense: true,
              ),
            ),
        ];
        final placement = readerPrivateModalPlacement(
          context, rootNavigator: false, globalTrigger: details.globalPosition,
        );
        final paneViewport = placement?.menuViewport;
        String? value;
        if (paneViewport == null) {
          value = await showMenu<String>(
            position: RelativeRect.fromLTRB(
              details.globalPosition.dx,
              details.globalPosition.dy,
              details.globalPosition.dx + 1,
              details.globalPosition.dy + 1,
            ),
            context: context,
            items: items,
            routeSettings: stockGuard?.popupRouteSettings,
          );
          if (stockGuard != null && !stockGuard.canUseResult) return null;
        } else {
          final owner = ModalRoute.of(context);
          if (_paneMenuSession != null || owner?.isCurrent != true) return null;
          final session = RchPaneMenuSession();
          _paneMenuSession = session;
          try {
            value = await showRchPaneMenu<String>(
              context: context,
              viewport: paneViewport,
              session: session,
              items: items,
            );
            if (!mounted ||
                !context.mounted ||
                !identical(_paneMenuSession, session) ||
                owner?.isCurrent != true ||
                !identical(ModalRoute.of(context), owner)) {
              return null;
            }
          } finally {
            if (identical(_paneMenuSession, session)) _paneMenuSession = null;
          }
        }
        if (value == 'ai_version') _toggleAiVersion();
        if (value == 'split_page') unawaited(_setPageSplitOverride(true));
        if (value == 'whole_page') unawaited(_setPageSplitOverride(false));
        if (value == 'auto_page') unawaited(_setPageSplitOverride(null));
        if (value == 'settings') _showSettings();
        if (value == 'ai') _doAiSuperResolve();
        if (value == 'rotate') _toggleRotationMode();
        return value;
      }, stockDialog: stockGuard),
    );
  }

  Future<void> _doAiSuperResolve() async {
    if (_aiProcessing) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(const SnackBar(content: Text('AI 超分处理中，请稍候')));
      }
      return;
    }
    _aiProcessing = true;
    try {
      final bytes = _bytes[_page];
      if (bytes == null) {
        if (mounted) {
          ScaffoldMessenger.of(
            context,
          ).showSnackBar(const SnackBar(content: Text('当前页尚未加载，请等待加载完成')));
        }
        return;
      }
      final b = _book;
      if (b == null) return;

      setState(() {});
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text('AI 超分处理中...'),
          duration: Duration(seconds: 2),
        ),
      );
      try {
        final result = await _services.superResolve(pageBytes: bytes, scale: 2);
        if (!mounted) return;
        _clearDecodedImage(_page);
        setState(() {
          _bytes[_page] = result;
        });
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(
            content: Text('AI 超分完成 ✓'),
            duration: Duration(seconds: 2),
          ),
        );
      } catch (e) {
        if (!mounted) return;
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('AI 超分失败: $e'),
            duration: const Duration(seconds: 4),
          ),
        );
      }
    } finally {
      _aiProcessing = false;
    }
  }

  Widget _wrapReaderSettingsChild(
    Widget Function(Widget)? guard,
    Widget child,
  ) => guard?.call(child) ?? child;

  // ---- 设置 ----
  void _showSettings() {
    final privateDialog = _capturePrivateDialog(rootNavigator: false);
    final stockGuard = privateDialog == null
        ? readerStockSettingsPostureGuard(context)
        : null;
    unawaited(
      _runReaderModal<void>(
        () => showRchModalBottomSheet<void>(
          context: context,
          anchorPoint: readerPaneModalAnchor(context, rootNavigator: false),
          viewport: privateDialog?.viewport,
          privateSession: privateDialog?.session,
          isScrollControlled: true,
          builder: (ctx) => _wrapReaderSettingsChild(stockGuard, StatefulBuilder(
            builder: (ctx, ss) => SingleChildScrollView(
              padding: EdgeInsets.fromLTRB(20, 12, 20, 24),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Center(
                    child: Container(
                      width: 36,
                      height: 4,
                      decoration: BoxDecoration(
                        color: Theme.of(context).colorScheme.outlineVariant,
                        borderRadius: BorderRadius.circular(2),
                      ),
                    ),
                  ),
                  const SizedBox(height: 16),
                  const Text(
                    '阅读设置(仅对本会话)',
                    style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 12),
                  const Text('阅读模式'),
                  const SizedBox(height: 6),
                  SegmentedButton<ReadMode>(
                    segments: ReadMode.values
                        .map(
                          (r) => ButtonSegment(value: r, label: Text(r.label)),
                        )
                        .toList(),
                    selected: {_mode},
                    onSelectionChanged: (vs) {
                      if (!_privateDialogCanAct(privateDialog, ctx)) return;
                      ss(() {});
                      final oldMode = _mode;
                      final nextMode = vs.first;
                      if (nextMode == ReadMode.webtoon &&
                          oldMode != ReadMode.webtoon) {
                        _webtoonRightToLeft = oldMode == ReadMode.manga;
                      } else if (nextMode != ReadMode.webtoon) {
                        _webtoonRightToLeft = nextMode == ReadMode.manga;
                      }
                      if ((oldMode == ReadMode.webtoon) !=
                          (nextMode == ReadMode.webtoon)) {
                        _wideDisplayGeneration++;
                      }
                      setState(() {
                        _mode = nextMode;
                        if ((oldMode == ReadMode.webtoon) !=
                            (_mode == ReadMode.webtoon)) {
                          _resolvedWidePages.clear();
                          _splitSeams.clear();
                          _splitQuarterTurns.clear();
                        }
                        _viewIndex = _viewOfPage(_page);
                      });
                      _observeCurrentCompletion();
                      _recreatePageCtrl();
                      _disposeDistantPhotoCtrls();
                      if (_mode == ReadMode.webtoon) {
                        if (oldMode != ReadMode.webtoon) {
                          _webtoonPendingAttachPage = _page;
                        }
                        _ensureWebtoonWindow(_page);
                      } else {
                        _ensureVisiblePagedPages(_page);
                      }
                      _scheduleEndPrompt();
                    },
                  ),
                  const SizedBox(height: 16),
                  const Text('宽页处理'),
                  const SizedBox(height: 6),
                  SegmentedButton<WidePageMode>(
                    segments: WidePageMode.values
                        .map(
                          (mode) => ButtonSegment(
                            value: mode,
                            label: Text(mode.label),
                          ),
                        )
                        .toList(),
                    selected: {_widePageMode},
                    onSelectionChanged: (values) {
                      if (!_privateDialogCanAct(privateDialog, ctx)) return;
                      ss(() {});
                      _wideDisplayGeneration++;
                      setState(() {
                        _widePageMode = values.first;
                        _resolvedWidePages.clear();
                        _splitSeams.clear();
                        _splitQuarterTurns.clear();
                        _viewIndex = _viewOfPage(_page);
                      });
                      _observeCurrentCompletion();
                      _recreatePageCtrl();
                      if (_canResolveWidePages) _ensureVisiblePagedPages(_page);
                      _scheduleEndPrompt();
                    },
                  ),
                  const SizedBox(height: 6),
                  Text(
                    '适合手机竖屏单页阅读双页扫描图；智能模式只在检测到清晰中缝时拆分。使用拆页时，请将「双页拼接」设为「关」。',
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                  const SizedBox(height: 16),
                  const Text('双页拼接'),
                  const SizedBox(height: 6),
                  SegmentedButton<DualPageMode>(
                    segments: DualPageMode.values
                        .map(
                          (d) => ButtonSegment(value: d, label: Text(d.label)),
                        )
                        .toList(),
                    selected: {_dual},
                    onSelectionChanged: (vs) {
                      if (!_privateDialogCanAct(privateDialog, ctx)) return;
                      ss(() {});
                      setState(() {
                        _dual = vs.first;
                        if (_dual == DualPageMode.off &&
                            _mode != ReadMode.webtoon) {
                          _wideDisplayGeneration++;
                          _resolvedWidePages.clear();
                          _splitSeams.clear();
                          _splitQuarterTurns.clear();
                        }
                        _viewIndex = _viewOfPage(_page);
                      });
                      _observeCurrentCompletion();
                      _recreatePageCtrl();
                      _disposeDistantPhotoCtrls();
                      if (_mode != ReadMode.webtoon) {
                        _ensureVisiblePagedPages(_page);
                      }
                      _scheduleEndPrompt();
                    },
                  ),
                  const SizedBox(height: 6),
                  Text(
                    '适合电脑或平板大屏，将相邻原始页并排显示。启用时请将「宽页处理」设为「保持整页」；不要同时使用拆页和拼接。',
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                  const SizedBox(height: 8),
                  Row(
                    children: [
                      const Text('拼接间隙:'),
                      SizedBox(
                        width: 120,
                        child: Slider(
                          value: _gap.toDouble(),
                          min: 0,
                          max: 20,
                          divisions: 20,
                          label: '${_gap}px',
                          onChanged: (v) {
                            if (!_privateDialogCanAct(privateDialog, ctx)) return;
                            ss(() {});
                            setState(() {
                              _gap = v.toInt();
                            });
                          },
                        ),
                      ),
                      Text('${_gap}px'),
                    ],
                  ),
                  const SizedBox(height: 10),
                  Row(
                    children: [
                      const Text('首页单独显示(不参与拼接)'),
                      const Spacer(),
                      Switch(
                        value: _skipCover,
                        onChanged: (v) {
                          if (!_privateDialogCanAct(privateDialog, ctx)) return;
                          ss(() {});
                          setState(() {
                            _skipCover = v;
                            if (_paging.dual) _viewIndex = _viewOfPage(_page);
                          });
                          if (_paging.dual) {
                            _recreatePageCtrl();
                            _ensureVisiblePagedPages(_page);
                          }
                        },
                      ),
                    ],
                  ),
                  const SizedBox(height: 16),
                  Text(
                    '左右点击翻页已移除；点击阅读画面只显示或隐藏控制栏。翻页请使用滑动、箭头按钮或键盘。',
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                  if (!isAndroidPlatform) ...[
                    SizedBox(height: 16),
                    Text(
                      '🤖 AI 超分',
                      style: TextStyle(
                        color: Theme.of(context).colorScheme.onSurfaceVariant,
                        fontSize: 12,
                      ),
                    ),
                    SizedBox(height: 6),
                    SizedBox(
                      width: double.infinity,
                      child: Card(
                        child: Padding(
                          padding: EdgeInsets.all(12),
                          child: Text(
                            '右键当前页选择 \'AI 超分 (2x)\' 即可端侧推理放大图片，已启用。',
                            style: TextStyle(
                              fontSize: 12,
                              color: Theme.of(
                                context,
                              ).colorScheme.onSurfaceVariant,
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ),
          )),
        ),
        privateDialog: privateDialog,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final b = _book;
    final showChrome = _showReaderChrome;
    final gestureEpoch = _readerGestureEpoch;
    final isManga = _mode == ReadMode.manga;
    final (leftPg, rightPg) = pairOf(_page);
    // 左键=后退(日漫为前进),右键=前进(日漫为后退);箭头一律指向目标方向。
    final showL = Icons.chevron_left, showR = Icons.chevron_right;
    String pageLabel;
    if (b == null) {
      pageLabel = '';
    } else if (rightPg != null) {
      final l = leftPg + 1, r = rightPg + 1;
      pageLabel = isManga ? '$r-$l / ${b.pageCount}' : '$l-$r / ${b.pageCount}';
    } else if (_mode != ReadMode.webtoon &&
        _dual == DualPageMode.off &&
        _currentDisplayPage.partCount > 1) {
      pageLabel =
          '${_page + 1} · ${_currentDisplayPage.partNumber}/${_currentDisplayPage.partCount} / ${b.pageCount}';
    } else {
      pageLabel = '${_page + 1} / ${b.pageCount}';
    }
    final page = PopScope(
      canPop: true,
      child: Scaffold(
        appBar: showChrome
            ? AppBar(
                title: GestureDetector(
                  onTap: () => _runReaderChromeAction(_showJumpDialog),
                  child: Text(
                    b == null ? widget.title : '${b.title}  ($pageLabel)',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                actions: [
                  if (_fullscreenSupported)
                    IconButton(
                      icon: Icon(switch (_fullscreenState) {
                        ReaderFullscreenState.normal => Icons.fullscreen,
                        ReaderFullscreenState.entered => Icons.fullscreen_exit,
                        ReaderFullscreenState.restorePending => Icons.settings_backup_restore,
                      }),
                      tooltip: switch (_fullscreenState) {
                        ReaderFullscreenState.normal => '进入全屏',
                        ReaderFullscreenState.entered => '退出全屏',
                        ReaderFullscreenState.restorePending => '恢复窗口',
                      },
                      onPressed: _fullscreenPending
                          ? null
                          : () => _runReaderChromeAction(
                              () => unawaited(_changeFullscreen(
                                _fullscreenState == ReaderFullscreenState.normal,
                              )),
                            ),
                    ),
                  if (!isAndroidPlatform)
                    IconButton(
                      icon: Icon(
                        _useAiVersion
                            ? Icons.auto_fix_high
                            : Icons.image_not_supported,
                      ),
                      tooltip: _useAiVersion
                          ? '当前为超分版本，点击切换原版'
                          : '当前为原版，点击切换超分版本',
                      onPressed: () => _runReaderChromeAction(_toggleAiVersion),
                    ),
                  IconButton(
                    icon: const Icon(Icons.casino_outlined),
                    tooltip: '随机阅读一本',
                    onPressed: _randomBookPicking
                        ? null
                        : () => _runReaderChromeAction(
                            () => unawaited(_openRandomBook()),
                          ),
                  ),
                  IconButton(
                    icon: const Icon(Icons.tune),
                    tooltip: '阅读设置',
                    onPressed: () => _runReaderChromeAction(_showSettings),
                  ),
                ],
              )
            : null,
        body: SafeArea(
          top: !showChrome,
          bottom: !showChrome,
          // Full-bleed reading canvas: horizontal cutout insets are left to
          // the chrome only (AppBar has its own SafeArea for the toolbar and
          // the bottom bar is wrapped in SafeArea), matching mainstream manga
          // readers where pages may extend into the cutout area. The canvas
          // therefore keeps the legacy full-width body rectangle.
          left: false,
          right: false,
          child: Focus(
            focusNode: _focus,
            autofocus: true,
            onFocusChange: _onReaderFocusChanged,
            onKeyEvent: _onKey,
            child: KeyedSubtree(
              key: ValueKey<int>(gestureEpoch),
              child: Listener(
                onPointerDown: (event) =>
                    _onReaderPointerDown(event, gestureEpoch),
                onPointerMove: (event) =>
                    _onWebtoonPointerMove(event, gestureEpoch),
                onPointerUp: (event) =>
                    _onReaderPointerEnd(event.pointer, gestureEpoch),
                onPointerCancel: (event) =>
                    _onReaderPointerEnd(event.pointer, gestureEpoch),
                child: GestureDetector(
                  onTap: () => _toggleReaderChrome(gestureEpoch),
                  // Keep a competing double-tap recognizer at this surface so
                  // single-tap chrome toggles do not steal PhotoView zooms.
                  onDoubleTap: _onReaderDoubleTap,
                  onSecondaryTapUp: _onRightClick,
                  onLongPressStart: (d) => _onRightClick(
                    TapUpDetails(
                      kind: PointerDeviceKind.touch,
                      globalPosition: d.globalPosition,
                    ),
                  ),
                  child: _buildBody(),
                ),
              ),
            ),
          ),
        ),
        bottomNavigationBar: b == null || !showChrome
            ? null
            : SafeArea(
                child: Padding(
                  padding: EdgeInsets.symmetric(vertical: 2),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.center,
                    children: [
                      IconButton(
                        icon: Icon(showL),
                        onPressed: () => _runReaderChromeAction(_back),
                      ),
                      GestureDetector(
                        onTap: () => _runReaderChromeAction(_showJumpDialog),
                        child: Text(
                          pageLabel,
                          style: const TextStyle(
                            decoration: TextDecoration.underline,
                            decorationStyle: TextDecorationStyle.dotted,
                          ),
                        ),
                      ),
                      IconButton(
                        icon: Icon(showR),
                        onPressed: () => _runReaderChromeAction(_forward),
                      ),
                    ],
                  ),
                ),
              ),
      ),
    );
    if (kIsWeb || defaultTargetPlatform != TargetPlatform.windows) return page;
    return Focus(
      canRequestFocus: false,
      skipTraversal: true,
      onKeyEvent: _onFullscreenKey,
      child: page,
    );
  }
}

/// 阅读器「视口 ↔ 真实页」映射。
class _SplitPagePainter extends CustomPainter {
  const _SplitPagePainter(this.image, this.page, {this.scale = 1});

  final ui.Image image;
  final DisplayPage page;
  final double scale;

  @override
  void paint(Canvas canvas, Size size) {
    final turns = page.quarterTurns % 4;
    final orientedWidth = turns.isOdd ? image.height : image.width;
    final orientedHeight = turns.isOdd ? image.width : image.height;
    final cropWidth = orientedWidth * (page.cropRight - page.cropLeft);
    canvas.save();
    canvas.scale(scale, scale);
    canvas.clipRect(Rect.fromLTWH(0, 0, cropWidth, orientedHeight.toDouble()));
    canvas.translate(-page.cropLeft * orientedWidth, 0);
    canvas.save();
    switch (turns) {
      case 1:
        canvas.translate(image.height.toDouble(), 0);
        canvas.rotate(math.pi / 2);
        break;
      case 2:
        canvas.translate(image.width.toDouble(), image.height.toDouble());
        canvas.rotate(math.pi);
        break;
      case 3:
        canvas.translate(0, image.width.toDouble());
        canvas.rotate(-math.pi / 2);
        break;
    }
    canvas.drawImage(
      image,
      Offset.zero,
      Paint()..filterQuality = FilterQuality.high,
    );
    canvas.restore();
    canvas.restore();
  }

  @override
  bool shouldRepaint(covariant _SplitPagePainter oldDelegate) =>
      oldDelegate.image != image ||
      oldDelegate.page != page ||
      oldDelegate.scale != scale;
}
