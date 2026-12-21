import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:app/ui/common.dart';
import 'package:app/ui/rch_overlay.dart' show RchModalViewport, RchPaneMenuViewport;
import 'package:flutter/material.dart';

/// Preserve the existing route transition, back behavior and single reader
/// instance; only the viewport changes as an Android tablet folds/unfolds.
MaterialPageRoute<void> adaptiveReaderRoute({required WidgetBuilder builder}) =>
    MaterialPageRoute<void>(
      builder: (context) {
        final child = builder(context);
        return isAndroidPlatform ? _TabletReaderViewport(child: child) : child;
      },
    );

/// Wrap the existing SourceBrowser child only; its Navigator and route do not
/// change. Menus/dialogs still use their normal Flutter placement.
Widget adaptiveSourceBrowserViewport(Widget child) => isAndroidPlatform
    ? _TabletReaderViewport(forSourceBrowser: true, child: child)
    : child;

/// The modal Navigator lives outside the padded Reader viewport. Its anchor
/// must be in overlay coordinates, not in the isolated Reader's MediaQuery.
Offset? readerPaneModalAnchor(
  BuildContext context, {
  bool rootNavigator = true,
}) {
  final scope =
      context.getElementForInheritedWidgetOfExactType<_ReaderModalPane>();
  if (scope == null || !(scope.widget as _ReaderModalPane).canAnchor) {
    return null;
  }
  final paneBox = scope.findRenderObject();
  final overlayBox = Navigator.maybeOf(context, rootNavigator: rootNavigator)
      ?.overlay
      ?.context
      .findRenderObject();
  if (paneBox is! RenderBox ||
      !paneBox.attached ||
      !paneBox.hasSize ||
      overlayBox is! RenderBox ||
      !overlayBox.attached ||
      !overlayBox.hasSize) {
    return null;
  }
  final global = paneBox.localToGlobal(paneBox.size.center(Offset.zero));
  if (!global.isFinite) return null;
  final anchor = overlayBox.globalToLocal(global);
  return anchor.isFinite ? anchor : null;
}

typedef ReaderPrivateModalPlacement = ({
  RchModalViewport viewport,
  ModalRoute<dynamic> owner,
  Rect safePane,
  RchPaneMenuViewport? menuViewport,
});

/// Only the Reader's already laid-out, verified multi-fold pane may opt out
/// of Flutter's second split. Nothing is scoped to the Navigator itself.
ReaderPrivateModalPlacement? readerPrivateModalPlacement(
  BuildContext context, {
  required bool rootNavigator,
  Offset? globalTrigger,
}) {
  final scope =
      context.getElementForInheritedWidgetOfExactType<_ReaderModalPane>();
  if (scope == null) return null;
  final geometry = scope.widget as _ReaderModalPane;
  if (!geometry.canPlacePrivateModal) return null;
  final paneBox = scope.findRenderObject();
  final navigator = Navigator.maybeOf(context, rootNavigator: rootNavigator);
  final overlay = navigator?.overlay
      ?.context
      .findRenderObject();
  if (paneBox is! RenderBox ||
      !paneBox.attached ||
      !paneBox.hasSize ||
      overlay is! RenderBox ||
      !overlay.attached ||
      !overlay.hasSize ||
      (overlay.size.width - geometry.windowSize.width).abs() > 0.5 ||
      (overlay.size.height - geometry.windowSize.height).abs() > 0.5) {
    return null;
  }
  final actual = overlay.globalToLocal(paneBox.localToGlobal(Offset.zero));
  if (!actual.isFinite ||
      (actual - geometry.pane.topLeft).distance > 0.5 ||
      (paneBox.size.width - geometry.pane.width).abs() > 0.5 ||
      (paneBox.size.height - geometry.pane.height).abs() > 0.5) {
    return null;
  }
  final owner = ModalRoute.of(context);
  if (owner == null || !owner.isActive || !identical(owner.navigator, navigator)) {
    return null;
  }
  RchPaneMenuViewport? menuViewport;
  if (globalTrigger != null) {
    final trigger = overlay.globalToLocal(globalTrigger);
    if (!trigger.isFinite ||
        !geometry.safePane.contains(trigger) ||
        !owner.isCurrent) {
      return null;
    }
    menuViewport = (_, buildMenu) => Builder(
      builder: (routeContext) => _readerPrivateMenuViewport(
        routeContext,
        ownerContext: context,
        owner: owner,
        navigator: navigator!,
        globalTrigger: globalTrigger,
        buildMenu: buildMenu,
      ),
    );
  }
  return (
    viewport: (_, buildChild, onInvalidated) => _ReaderPrivateModalViewport(
      ownerContext: context,
      owner: owner,
      navigator: navigator!,
      buildChild: buildChild,
      onInvalidated: onInvalidated,
    ),
    owner: owner,
    safePane: geometry.safePane,
    menuViewport: menuViewport,
  );
}

Widget _readerPrivateMenuViewport(
  BuildContext context, {
  required BuildContext ownerContext,
  required ModalRoute<dynamic> owner,
  required NavigatorState navigator,
  required Offset globalTrigger,
  required Widget Function(BuildContext, Offset?) buildMenu,
}) {
  if (!ownerContext.mounted ||
      !owner.isActive ||
      !identical(owner.navigator, navigator)) {
    return buildMenu(context, null);
  }
  final media = MediaQuery.of(context);
  final bounds = Offset.zero & media.size;
  if (!isAndroidPlatform || !resolveLayoutProfile(context).tablet) {
    return buildMenu(context, null);
  }
  final (reader, _, _, multiVerified) = _readingPane(media, bounds);
  final safe = _paneMinusStableInsets(media, reader);
  final overlay = navigator.overlay?.context.findRenderObject();
  if (!multiVerified ||
      overlay is! RenderBox ||
      !overlay.attached ||
      !overlay.hasSize) {
    return buildMenu(context, null);
  }
  // Keep the physical touch in the same coordinate space as the new pane.
  // Never move the menu to a different pane if its trigger no longer belongs
  // to the Reader or the inherited geometry ceases to prove multi-fold.
  final trigger = overlay.globalToLocal(globalTrigger);
  if (!trigger.isFinite || !safe.contains(trigger)) {
    return buildMenu(context, null);
  }
  return Padding(
    padding: _paneOffset(bounds, safe),
    child: ClipRect(
      child: MediaQuery(
        data: _paneMedia(media, bounds, safe, forPrivateModal: true),
        child: Builder(builder: (inner) => buildMenu(inner, trigger - safe.topLeft)),
      ),
    ),
  );
}

typedef _StockReaderSurfaceGuardConfig = ({
  BuildContext ownerContext,
  ModalRoute<dynamic> owner,
  NavigatorState navigator,
  bool useRootNavigator,
  bool isDialog,
  bool Function()? readingGenerationIsCurrent,
  RouteSettings? popupIdentity,
});

enum _StockReaderModalRetirement { posture, ownerOrGeneration }

/// Owns one original stock Reader modal being watched for a posture change.
class ReaderStockModalPostureGuard {
  ReaderStockModalPostureGuard._(this._config);

  final _StockReaderSurfaceGuardConfig _config;
  _StockReaderModalRetirement? _retirement;
  ModalRoute<dynamic>? _capturedOwnedRoute;
  bool _removalQueued = false;

  bool get _retired => _retirement != null;
  ModalRoute<dynamic> get readerOwner => _config.owner;
  RouteSettings? get popupRouteSettings => _config.popupIdentity;

  bool get _ownsLifecycle => _config.isDialog || _config.popupIdentity != null;

  bool get _hasReaderOwner =>
      _config.ownerContext.mounted &&
      _config.navigator.mounted &&
      _config.owner.isActive &&
      identical(_config.owner.navigator, _config.navigator) &&
      (!_ownsLifecycle ||
          identical(ModalRoute.of(_config.ownerContext), _config.owner)) &&
      (_config.readingGenerationIsCurrent?.call() ?? true);

  /// A forced null is not an ordinary dismissal, and a newer foreground
  /// route cannot act on a previous Reader's normal result.
  bool get canUseResult => !_retired && _hasReaderOwner && readerOwner.isCurrent;

  bool canActFrom(BuildContext dialogContext) {
    final route = _capturedOwnedRoute;
    return !_retired &&
        _hasReaderOwner &&
        dialogContext.mounted &&
        route?.isCurrent == true &&
        identical(ModalRoute.of(dialogContext), route);
  }

  void retireReaderOwner() {
    if (!_ownsLifecycle || _retired) return;
    _retirement = _StockReaderModalRetirement.ownerOrGeneration;
    _queueRetiredRouteRemoval();
  }

  void _captureOwnedRoute(ModalRoute<dynamic>? route) {
    if (!_ownsLifecycle ||
        _capturedOwnedRoute != null ||
        route == null ||
        !identical(route.navigator, _config.navigator)) {
      return;
    }
    _capturedOwnedRoute = route;
    if (_retired) _queueRetiredRouteRemoval();
  }

  void _queueRetiredRouteRemoval() {
    final route = _capturedOwnedRoute;
    if (_removalQueued || route == null) return;
    _removalQueued = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _removalQueued = false;
      final navigator = _config.navigator;
      if (navigator.mounted &&
          route.isActive &&
          identical(route.navigator, navigator)) {
        navigator.removeRoute(route);
      }
    });
    WidgetsBinding.instance.ensureVisualUpdate();
  }

  Widget wrap(Widget child) => _ReaderStockModalPaneGuard(
    guard: this,
    child: child,
  );
}

Widget Function(Widget)? readerStockSettingsPostureGuard(BuildContext context) =>
    _readerStockModalPostureGuard(
      context, useRootNavigator: false, isDialog: false,
    )?.wrap;

ReaderStockModalPostureGuard? readerStockDialogPostureGuard(
  BuildContext context, {
  required bool Function() readingGenerationIsCurrent,
}) => _readerStockModalPostureGuard(
  context,
  useRootNavigator: true,
  isDialog: true,
  readingGenerationIsCurrent: readingGenerationIsCurrent,
);

ReaderStockModalPostureGuard? readerStockPopupPostureGuard(
  BuildContext context, {
  required bool Function() readingGenerationIsCurrent,
}) => _readerStockModalPostureGuard(
  context,
  useRootNavigator: false,
  isDialog: false,
  readingGenerationIsCurrent: readingGenerationIsCurrent,
  capturePopup: true,
);

ReaderStockModalPostureGuard? _readerStockModalPostureGuard(
  BuildContext context, {
  required bool useRootNavigator,
  required bool isDialog,
  bool Function()? readingGenerationIsCurrent,
  bool capturePopup = false,
}) {
  if (!isAndroidPlatform) return null;
  final scope =
      context.getElementForInheritedWidgetOfExactType<_ReaderModalPane>();
  if (scope == null || (scope.widget as _ReaderModalPane).canPlacePrivateModal) {
    return null;
  }
  final navigator = Navigator.maybeOf(context, rootNavigator: useRootNavigator);
  final owner = ModalRoute.of(context);
  final overlayContext = navigator?.overlay?.context;
  if (navigator == null ||
      owner == null ||
      !owner.isCurrent ||
      !identical(owner.navigator, navigator) ||
      overlayContext == null ||
      !resolveLayoutProfile(overlayContext).tablet) {
    return null;
  }
  return ReaderStockModalPostureGuard._((
    ownerContext: context,
    owner: owner,
    navigator: navigator,
    useRootNavigator: useRootNavigator,
    isDialog: isDialog,
    readingGenerationIsCurrent: readingGenerationIsCurrent,
    // Unique per showMenu invocation, with no route name or arguments.
    popupIdentity: capturePopup ? RouteSettings() : null,
  ));
}

class _ReaderStockModalPaneGuard extends StatefulWidget {
  const _ReaderStockModalPaneGuard({
    required this.guard,
    required this.child,
  });

  final ReaderStockModalPostureGuard guard;
  final Widget child;

  @override
  State<_ReaderStockModalPaneGuard> createState() =>
      _ReaderStockModalPaneGuardState();
}

class _ReaderStockModalPaneGuardState extends State<_ReaderStockModalPaneGuard>
    with WidgetsBindingObserver {
  ModalRoute<dynamic>? _route;
  bool _queued = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final candidate = ModalRoute.of(context);
    final popupIdentity = widget.guard.popupRouteSettings;
    final matches = popupIdentity != null
        ? candidate is PopupRoute<dynamic> && identical(candidate.settings, popupIdentity)
        : widget.guard._config.isDialog
          ? candidate is DialogRoute<dynamic>
          : candidate is ModalBottomSheetRoute<dynamic>;
    final route = matches ? candidate : null;
    widget.guard._captureOwnedRoute(route);
    if (!identical(_route, route)) {
      _route?.animation?.removeStatusListener(_onAnimation);
      _route = route;
      route?.animation?.addStatusListener(_onAnimation);
    }
    // Includes the stock modal becoming current again after another route.
    _checkAfterFrame();
  }

  @override
  void didChangeMetrics() => _checkAfterFrame();

  void _onAnimation(AnimationStatus status) {
    if (status == AnimationStatus.completed) _checkAfterFrame();
  }

  void _checkAfterFrame() {
    if (widget.guard._retired || _queued) return;
    _queued = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _queued = false;
      if (mounted) _retireOutsidePane();
    });
    WidgetsBinding.instance.ensureVisualUpdate();
  }

  void _retireOutsidePane() {
    final route = _route;
    final guard = widget.guard;
    final config = guard._config;
    final ownerContext = config.ownerContext;
    final owner = config.owner;
    final navigator = config.navigator;
    if (guard._ownsLifecycle && !guard._hasReaderOwner) {
      guard.retireReaderOwner();
      return;
    }
    if (guard._retired ||
        route == null ||
        !route.isCurrent ||
        route.animation?.status != AnimationStatus.completed ||
        !navigator.mounted ||
        !identical(route.navigator, navigator) ||
        !ownerContext.mounted ||
        !owner.isActive ||
        !identical(owner.navigator, navigator)) {
      return;
    }
    final placement = readerPrivateModalPlacement(ownerContext, rootNavigator: config.useRootNavigator);
    if (placement == null || !identical(placement.owner, owner)) return;

    // Probes are inside the public Dialog, BottomSheet or menu Material. Measure the
    // rendered surface, never guess from the Flutter scrim or old anchor.
    RenderBox? surface;
    context.visitAncestorElements((element) {
      if (element.widget is! Material) return true;
      final box = element.findRenderObject();
      if (box is RenderBox) surface = box;
      return false;
    });
    final box = surface;
    final overlay = navigator.overlay?.context.findRenderObject();
    if (box == null || !box.attached || !box.hasSize ||
        overlay is! RenderBox || !overlay.attached || !overlay.hasSize) {
      return;
    }
    final a = overlay.globalToLocal(box.localToGlobal(Offset.zero));
    final b = overlay.globalToLocal(box.localToGlobal(box.size.bottomRight(Offset.zero)));
    if (!a.isFinite || !b.isFinite || a.dx >= b.dx || a.dy >= b.dy) return;
    final safe = placement.safePane.inflate(0.5);
    if (safe.contains(a) && safe.contains(b)) return;

    // Set the reason before completion: stock end prompt ordinarily treats a
    // null result as a user request to exit, never as automatic retirement.
    guard._retirement = _StockReaderModalRetirement.posture;
    navigator.removeRoute(route);
  }

  @override
  void dispose() {
    _route?.animation?.removeStatusListener(_onAnimation);
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

class _ReaderPrivateModalViewport extends StatelessWidget {
  const _ReaderPrivateModalViewport({
    required this.ownerContext,
    required this.owner,
    required this.navigator,
    required this.buildChild,
    required this.onInvalidated,
  });

  final BuildContext ownerContext;
  final ModalRoute<dynamic> owner;
  final NavigatorState navigator;
  final WidgetBuilder buildChild;
  final VoidCallback onInvalidated;

  Widget _invalidate() {
    onInvalidated();
    return const SizedBox.shrink();
  }

  @override
  Widget build(BuildContext context) {
    if (!ownerContext.mounted ||
        !owner.isActive ||
        !identical(owner.navigator, navigator) ||
        !isAndroidPlatform ||
        !resolveLayoutProfile(context).tablet) {
      return _invalidate();
    }
    final media = MediaQuery.of(context);
    final bounds = Offset.zero & media.size;
    final (reader, singleVerified, _, multiVerified) = _readingPane(media, bounds);
    final safe = _paneMinusStableInsets(media, reader);
    if ((!singleVerified && !multiVerified) ||
        safe.width < 360 ||
        safe.height < 300) {
      return _invalidate();
    }
    // Recompute the certified pane without a second Flutter split. If the
    // owner or geometry stops being valid, never repaint in an unrelated pane.
    return Padding(
      padding: _paneOffset(bounds, safe),
      child: ClipRect(
        child: MediaQuery(
          data: _paneMedia(media, bounds, safe, forPrivateModal: true),
          child: Builder(builder: buildChild),
        ),
      ),
    );
  }
}

class _ReaderModalPane extends InheritedWidget {
  const _ReaderModalPane({
    required this.canAnchor,
    required this.canPlacePrivateModal,
    required this.pane,
    required this.safePane,
    required this.windowSize,
    required super.child,
  });

  final bool canAnchor;
  final bool canPlacePrivateModal;
  final Rect pane;
  final Rect safePane;
  final Size windowSize;

  @override
  bool updateShouldNotify(_ReaderModalPane oldWidget) =>
      oldWidget.canAnchor != canAnchor ||
      oldWidget.canPlacePrivateModal != canPlacePrivateModal ||
      oldWidget.pane != pane ||
      oldWidget.safePane != safePane ||
      oldWidget.windowSize != windowSize;
}

class _TabletReaderViewport extends StatelessWidget {
  const _TabletReaderViewport({
    this.forSourceBrowser = false,
    required this.child,
  });

  final bool forSourceBrowser;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final bounds = Offset.zero & media.size;
    final (readingPane, canAnchor, routePanes, multiVerified) =
        media.displayFeatures.isNotEmpty && resolveLayoutProfile(context).tablet
        ? _readingPane(media, bounds)
        : (bounds, false, const <Rect>[], false);
    final pane = forSourceBrowser
        ? _sourceBrowserPane(
            media, bounds, routePanes, Directionality.maybeOf(context),
          )
        : readingPane;
    final constrained = pane != bounds;
    final paneMedia = constrained ? _paneMedia(media, bounds, pane) : media;

    // Do not insert/remove wrappers on posture or display changes. A replaced
    // ReaderPage would reopen the book; SourceBrowser would lose its stack.
    return Padding(
      padding: _paneOffset(bounds, pane),
      child: _ReaderModalPane(
        canAnchor: !forSourceBrowser && canAnchor,
        canPlacePrivateModal: !forSourceBrowser && multiVerified,
        pane: pane,
        safePane: _paneMinusStableInsets(media, pane),
        windowSize: media.size,
        child: ClipRect(
          clipBehavior: constrained ? Clip.hardEdge : Clip.none,
          child: MediaQuery(data: paneMedia, child: child),
        ),
      ),
    );
  }
}

EdgeInsets _paneOffset(Rect bounds, Rect pane) => EdgeInsets.fromLTRB(
  pane.left, pane.top, bounds.right - pane.right, bounds.bottom - pane.bottom,
);

Rect _paneMinusStableInsets(MediaQueryData media, Rect pane) {
  final insets = media.removeDisplayFeatures(pane).viewPadding;
  return Rect.fromLTRB(
    pane.left + insets.left, pane.top + insets.top,
    pane.right - insets.right, pane.bottom - insets.bottom,
  );
}

MediaQueryData _paneMedia(
  MediaQueryData media,
  Rect bounds,
  Rect pane, {
  bool forPrivateModal = false,
}) {
  final offset = _paneOffset(bounds, pane);
  return media.removeDisplayFeatures(pane).copyWith(
    size: pane.size,
    systemGestureInsets: EdgeInsets.fromLTRB(
      math.max(0.0, media.systemGestureInsets.left - offset.left),
      math.max(0.0, media.systemGestureInsets.top - offset.top),
      math.max(0.0, media.systemGestureInsets.right - offset.right),
      math.max(0.0, media.systemGestureInsets.bottom - offset.bottom),
    ),
    // The private modal was validated against the actual full-window folds.
    // Do not let its stock page re-split only this clipped subtree.
    displayFeatures: forPrivateModal ? const [] : [
      for (final feature in media.displayFeatures)
        if (feature.bounds.overlaps(pane))
          ui.DisplayFeature(
            bounds: feature.bounds.intersect(pane).shift(-pane.topLeft),
            type: feature.type,
            state: feature.state,
          ),
    ],
  );
}

(Rect, bool, List<Rect>, bool) _readingPane(MediaQueryData media, Rect bounds) {
  final separators = <Rect>{};
  for (final feature in media.displayFeatures) {
    if (feature.type != ui.DisplayFeatureType.hinge &&
        (feature.type != ui.DisplayFeatureType.fold ||
            feature.state != ui.DisplayFeatureState.postureHalfOpened)) {
      continue;
    }
    final r = feature.bounds;
    if (!r.isFinite || r.width < 0 || r.height < 0) continue;
    final vertical = r.top <= bounds.top &&
        r.bottom >= bounds.bottom &&
        r.left > bounds.left &&
        r.right < bounds.right;
    final horizontal = r.left <= bounds.left &&
        r.right >= bounds.right &&
        r.top > bounds.top &&
        r.bottom < bounds.bottom;
    if (vertical || horizontal) separators.add(r);
  }
  if (separators.isEmpty) return (bounds, false, const [], false);

  // Cut only existing rectangles. Flutter's route helper can expand a pane
  // across an earlier separator when another full-length separator follows.
  final ordered = separators.toList()
    ..sort((a, b) {
      final top = a.top.compareTo(b.top);
      if (top != 0) return top;
      final left = a.left.compareTo(b.left);
      if (left != 0) return left;
      final bottom = a.bottom.compareTo(b.bottom);
      return bottom == 0 ? a.right.compareTo(b.right) : bottom;
    });
  var panes = [bounds];
  for (final separator in ordered) {
    final vertical = separator.top <= bounds.top &&
        separator.bottom >= bounds.bottom;
    final remaining = <Rect>[];
    for (final pane in panes) {
      if (vertical &&
          separator.right > pane.left &&
          separator.left < pane.right) {
        if (pane.left < separator.left) {
          remaining.add(Rect.fromLTRB(
            pane.left, pane.top, separator.left, pane.bottom,
          ));
        }
        if (separator.right < pane.right) {
          remaining.add(Rect.fromLTRB(
            separator.right, pane.top, pane.right, pane.bottom,
          ));
        }
      } else if (!vertical &&
          separator.bottom > pane.top &&
          separator.top < pane.bottom) {
        if (pane.top < separator.top) {
          remaining.add(Rect.fromLTRB(
            pane.left, pane.top, pane.right, separator.top,
          ));
        }
        if (separator.bottom < pane.bottom) {
          remaining.add(Rect.fromLTRB(
            pane.left, separator.bottom, pane.right, pane.bottom,
          ));
        }
      } else {
        remaining.add(pane);
      }
    }
    panes = remaining;
  }

  // Base the choice on stable system padding, not keyboard insets. Earlier
  // panes win ties regardless of feature order or repeated reports.
  Rect? selected;
  var largest = -1.0;
  for (final pane in panes) {
    final safe = media.removeDisplayFeatures(pane).viewPadding;
    final area = math.max(0.0, pane.width - safe.horizontal) *
        math.max(0.0, pane.height - safe.vertical);
    if (area > largest) {
      largest = area;
      selected = pane;
    }
  }
  if (selected == null) return (bounds, false, const [], false);

  // DialogRoute and BottomSheet still use Flutter's splitter. A notch can
  // appear in avoidBounds without dividing a pane; compare the actual panes,
  // never the number of reported obstacles. Multi-divider routes stay default.
  if (separators.length != 1) {
    final safe = _paneMinusStableInsets(media, selected);
    final complete = safe.width >= 360 && safe.height >= 300 &&
        separators.every((rect) => _validRouteObstacle(rect, bounds)) &&
        media.displayFeatures.every((feature) {
          final obstacle = feature.bounds;
          final physical = feature.type == ui.DisplayFeatureType.hinge ||
              (feature.type == ui.DisplayFeatureType.fold &&
                  feature.state == ui.DisplayFeatureState.postureHalfOpened);
          // An unclassified partial hinge is not equivalent to the reported
          // full-window separators. Nor may an untrimmed cutout overlap the
          // actually usable pane.
          if (physical) return separators.contains(obstacle);
          if (feature.type == ui.DisplayFeatureType.fold &&
              obstacle.shortestSide == 0 &&
              feature.state == ui.DisplayFeatureState.postureFlat) {
            return true;
          }
          return _validRouteObstacle(obstacle, bounds) && !obstacle.overlaps(safe);
        });
    return (selected, false, const [], complete);
  }
  final obstacles = DisplayFeatureSubScreen.avoidBounds(media).toList();
  if (obstacles.isEmpty ||
      obstacles.any((rect) => !_validRouteObstacle(rect, bounds))) {
    return (selected, false, const [], false);
  }
  final routePanes = DisplayFeatureSubScreen.subScreensInBounds(
    bounds,
    obstacles,
  ).toList();
  final canAnchor = routePanes.length == panes.length &&
      routePanes.toSet().containsAll(panes);
  return (selected, canAnchor, canAnchor ? routePanes : const [], false);
}

Rect _sourceBrowserPane(
  MediaQueryData media,
  Rect bounds,
  List<Rect> verifiedRoutePanes,
  TextDirection? direction,
) {
  if (direction == null || verifiedRoutePanes.length != 2) return bounds;
  // Do not promote a layout with another, unclassified physical obstruction
  // just because Flutter ignored that obstruction when choosing its pane.
  final physicalBounds = {
    for (final feature in media.displayFeatures)
      if (feature.type == ui.DisplayFeatureType.hinge ||
          (feature.type == ui.DisplayFeatureType.fold &&
              feature.state == ui.DisplayFeatureState.postureHalfOpened))
        feature.bounds,
  };
  if (physicalBounds.length != 1) return bounds;
  // Flutter's default dialog anchor is the top leading corner. Never pick the
  // opposite pane merely because it is larger; legacy dialogs would diverge.
  for (final pane in verifiedRoutePanes) {
    final leading = direction == TextDirection.ltr
        ? pane.left == bounds.left
        : pane.right == bounds.right;
    if (pane.top != bounds.top || !leading) continue;
    final insets = media.removeDisplayFeatures(pane).viewPadding;
    // Keep the two leading buttons, compact actions, path and some list
    // visible. Ignore transient IME insets when choosing the pane.
    if (pane.width - insets.horizontal >= 360 &&
        pane.height - insets.vertical >= 320) {
      return pane;
    }
  }
  return bounds;
}

bool _validRouteObstacle(Rect rect, Rect bounds) {
  if (!rect.isFinite ||
      rect.width < 0 ||
      rect.height < 0 ||
      rect.left < bounds.left ||
      rect.right > bounds.right ||
      rect.top < bounds.top ||
      rect.bottom > bounds.bottom) {
    return false;
  }
  // A zero-thickness fold can divide the interior. A point or a zero-width/
  // zero-height report on an outside edge cannot establish geometry.
  if (rect.width == 0) {
    return rect.height > 0 &&
        rect.left > bounds.left &&
        rect.right < bounds.right;
  }
  if (rect.height == 0) {
    return rect.top > bounds.top && rect.bottom < bounds.bottom;
  }
  return true;
}
