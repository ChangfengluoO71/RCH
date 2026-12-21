import 'dart:math' as math;
import 'dart:ui' show ImageFilter, SemanticsRole;

import 'package:app/theme/overlay_material_scope.dart';
import 'package:app/theme/window_material_scope.dart';
import 'package:app/store/library_store.dart';
import 'package:app/ui/common.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

typedef RchModalViewport = Widget Function(
  BuildContext context,
  WidgetBuilder buildPage,
  VoidCallback onInvalidated,
);

/// Exact owner for one opt-in Reader dialog or sheet. A geometry/owner
/// invalidation is different from the user dismissing a dialog with null.
class RchPrivateDialogSession {
  VoidCallback? _dismissRoute;
  bool _acceptsResult = true;
  bool get acceptsResult => _acceptsResult;

  void dismiss() {
    if (!_acceptsResult) return;
    _acceptsResult = false;
    _dismissRoute?.call();
  }

  Future<T?> _push<T>(NavigatorState navigator, ModalRoute<T> route) {
    if (!_acceptsResult) return Future<T?>.value();
    assert(_dismissRoute == null);
    _dismissRoute = () {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (navigator.mounted &&
            route.isActive &&
            identical(route.navigator, navigator)) {
          navigator.removeRoute(route);
        }
      });
      WidgetsBinding.instance.ensureVisualUpdate();
    };
    return navigator.push<T>(route).whenComplete(() {
      _dismissRoute = null;
    });
  }
}

Future<T?> showRchDialog<T>({
  required BuildContext context,
  required WidgetBuilder builder,
  bool barrierDismissible = true,
  bool useRootNavigator = true,
  Offset? anchorPoint,
  RchModalViewport? viewport,
  RchPrivateDialogSession? privateSession,
}) {
  if (viewport != null && privateSession != null) {
    final acrylic = _shouldUseAcrylic(context);
    final theme = Theme.of(context);
    final navigator = Navigator.of(context, rootNavigator: useRootNavigator);
    return privateSession._push<T>(navigator, _ViewportDialogRoute<T>(
      viewport: viewport,
      onInvalidated: privateSession.dismiss,
      context: context,
      builder: acrylic ? (_) => _FrostedDialog(builder: builder) : builder,
      themes: InheritedTheme.capture(from: context, to: navigator.context),
      barrierDismissible: barrierDismissible,
      barrierColor: acrylic
          ? theme.colorScheme.scrim.withValues(alpha: 0.18)
          : DialogTheme.of(context).barrierColor ??
              theme.dialogTheme.barrierColor ?? Colors.black54,
      traversalEdgeBehavior: TraversalEdgeBehavior.closedLoop,
    ));
  }
  if (!_shouldUseAcrylic(context)) {
    return showDialog<T>(
      context: context,
      builder: builder,
      barrierDismissible: barrierDismissible,
      useRootNavigator: useRootNavigator,
      anchorPoint: anchorPoint,
    );
  }

  final barrierColor = Theme.of(
    context,
  ).colorScheme.scrim.withValues(alpha: 0.18);
  return showDialog<T>(
    context: context,
    barrierDismissible: barrierDismissible,
    useRootNavigator: useRootNavigator,
    anchorPoint: anchorPoint,
    barrierColor: barrierColor,
    builder: (dialogContext) => _FrostedDialog(builder: builder),
  );
}

Future<T?> showRchModalBottomSheet<T>({
  required BuildContext context,
  required WidgetBuilder builder,
  bool isScrollControlled = false,
  bool isDismissible = true,
  bool enableDrag = true,
  bool useRootNavigator = false,
  bool useSafeArea = false,
  Offset? anchorPoint,
  RchModalViewport? viewport,
  RchPrivateDialogSession? privateSession,
}) {
  if (viewport != null && privateSession != null) {
    final acrylic = _shouldUseAcrylic(context);
    final theme = Theme.of(context);
    final navigator = Navigator.of(context, rootNavigator: useRootNavigator);
    final labels = MaterialLocalizations.of(context);
    const radius = BorderRadius.vertical(top: Radius.circular(28));
    return privateSession._push<T>(navigator, _ViewportBottomSheetRoute<T>(
      viewport: viewport,
      onInvalidated: privateSession.dismiss,
      builder: acrylic
          ? (_) => _AcrylicSurface(
              borderRadius: radius, child: Builder(builder: builder),
            )
          : builder,
      capturedThemes: InheritedTheme.capture(from: context, to: navigator.context),
      barrierLabel: labels.scrimLabel,
      barrierOnTapHint: labels.scrimOnTapHint(labels.bottomSheetLabel),
      isScrollControlled: isScrollControlled,
      isDismissible: isDismissible,
      enableDrag: enableDrag,
      useSafeArea: useSafeArea,
      backgroundColor: acrylic ? Colors.transparent : null,
      elevation: acrylic ? 0 : null,
      shape: acrylic ? const RoundedRectangleBorder(borderRadius: radius) : null,
      clipBehavior: acrylic ? Clip.antiAlias : null,
      modalBarrierColor: acrylic
          ? theme.colorScheme.scrim.withValues(alpha: 0.18)
          : theme.bottomSheetTheme.modalBarrierColor,
    ));
  }
  if (!_shouldUseAcrylic(context)) {
    return showModalBottomSheet<T>(
      context: context,
      builder: builder,
      isScrollControlled: isScrollControlled,
      isDismissible: isDismissible,
      enableDrag: enableDrag,
      useRootNavigator: useRootNavigator,
      anchorPoint: anchorPoint,
      useSafeArea: useSafeArea,
    );
  }

  const borderRadius = BorderRadius.vertical(top: Radius.circular(28));
  return showModalBottomSheet<T>(
    context: context,
    isScrollControlled: isScrollControlled,
    isDismissible: isDismissible,
    enableDrag: enableDrag,
    useRootNavigator: useRootNavigator,
    anchorPoint: anchorPoint,
    useSafeArea: useSafeArea,
    backgroundColor: Colors.transparent,
    barrierColor: Theme.of(context).colorScheme.scrim.withValues(alpha: 0.18),
    elevation: 0,
    shape: const RoundedRectangleBorder(borderRadius: borderRadius),
    clipBehavior: Clip.antiAlias,
    builder: (sheetContext) => _AcrylicSurface(
      borderRadius: borderRadius,
      child: Builder(builder: builder),
    ),
  );
}

// The barrier/focus/animation remain on the original Navigator. Only its
// buildPage child gets the verified Reader viewport *before* Flutter splits it.
class _ViewportDialogRoute<T> extends DialogRoute<T> {
  _ViewportDialogRoute({
    required this.viewport,
    required this.onInvalidated,
    required super.context,
    required super.builder,
    super.themes,
    super.barrierColor,
    super.barrierDismissible,
    super.traversalEdgeBehavior,
  });

  final RchModalViewport viewport;
  final VoidCallback onInvalidated;

  @override
  Widget buildPage(BuildContext context, Animation<double> a, Animation<double> b) =>
      viewport(context, (inner) => super.buildPage(inner, a, b), onInvalidated);
}

class _ViewportBottomSheetRoute<T> extends ModalBottomSheetRoute<T> {
  _ViewportBottomSheetRoute({
    required this.viewport,
    required this.onInvalidated,
    required super.builder,
    super.capturedThemes,
    super.barrierLabel,
    super.barrierOnTapHint,
    required super.isScrollControlled,
    super.isDismissible,
    super.enableDrag,
    super.useSafeArea,
    super.backgroundColor,
    super.elevation,
    super.shape,
    super.clipBehavior,
    super.modalBarrierColor,
  });

  final RchModalViewport viewport;
  final VoidCallback onInvalidated;

  @override
  Widget buildPage(BuildContext context, Animation<double> a, Animation<double> b) =>
      viewport(context, (inner) => super.buildPage(inner, a, b), onInvalidated);
}

typedef RchPaneMenuViewport = Widget Function(
  BuildContext context,
  Widget Function(BuildContext, Offset?) buildMenu,
);

/// One menu invocation owned by a single mounted Reader. A disposed Reader
/// may remove its menu even while another route is on top of it.
class RchPaneMenuSession {
  VoidCallback? _dismiss;

  void dismiss() => _dismiss?.call();
}

/// Used for a verified multi-fold Reader only. Flutter's public showMenu
/// delegates layout to a private route that would split the screen again.
Future<T?> showRchPaneMenu<T>({
  required BuildContext context,
  required RchPaneMenuViewport viewport,
  required RchPaneMenuSession session,
  required List<PopupMenuEntry<T>> items,
}) {
  final navigator = Navigator.of(context);
  final labels = MaterialLocalizations.of(context);
  final captured = InheritedTheme.capture(from: context, to: navigator.context);
  final route = _ViewportMenuRoute<T>(
    viewport: viewport,
    barrierLabel: labels.menuDismissLabel,
    menuBuilder: (context, trigger) => captured.wrap(CustomSingleChildLayout(
      delegate: _PaneMenuLayout(trigger, Directionality.of(context)),
      child: Builder(
        builder: (context) {
          final theme = Theme.of(context);
          final menu = theme.popupMenuTheme;
          return Material(
            color: menu.color ?? theme.colorScheme.surfaceContainer,
            surfaceTintColor: menu.surfaceTintColor,
            elevation: menu.elevation ?? 8,
            shape: menu.shape ?? RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(8),
            ),
            clipBehavior: Clip.antiAlias,
            child: ConstrainedBox(
              constraints: const BoxConstraints(minWidth: 112, maxWidth: 280),
              child: IntrinsicWidth(
                stepWidth: 56,
                child: Semantics(
                  role: SemanticsRole.menu,
                  scopesRoute: true,
                  namesRoute: true,
                  explicitChildNodes: true,
                  label: labels.popupMenuLabel,
                  child: SingleChildScrollView(
                    padding: const EdgeInsets.symmetric(vertical: 8),
                    child: Column(mainAxisSize: MainAxisSize.min, children: items),
                  ),
                ),
              ),
            ),
          );
        },
      ),
    )),
  );
  session._dismiss = route.dismissOwner;
  return navigator.push<T>(route).whenComplete(() {
    session._dismiss = null;
  });
}

class _ViewportMenuRoute<T> extends RawDialogRoute<T> {
  _ViewportMenuRoute({
    required this.viewport,
    required this.menuBuilder,
    required super.barrierLabel,
  }) : super(
         // buildPage supplies the clipped content and its menu semantics.
         pageBuilder: (_, _, _) => const SizedBox.shrink(),
         barrierColor: null,
         traversalEdgeBehavior: TraversalEdgeBehavior.closedLoop,
       );

  final RchPaneMenuViewport viewport;
  final Widget Function(BuildContext, Offset) menuBuilder;
  bool _ownerGone = false;
  bool _hasPlacement = true;
  bool _removalScheduled = false;

  void dismissOwner() {
    _ownerGone = true;
    _scheduleRemoval();
    WidgetsBinding.instance.ensureVisualUpdate();
  }

  void _scheduleRemoval() {
    if (_removalScheduled) return;
    _removalScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _removalScheduled = false;
      final nav = navigator;
      if ((_ownerGone || !_hasPlacement) &&
          isActive &&
          nav != null &&
          nav.mounted) {
        // Navigator.pop might dismiss an unrelated modal above this menu.
        nav.removeRoute(this);
      }
    });
  }

  @override
  Widget buildPage(BuildContext context, Animation<double> a, Animation<double> b) =>
      viewport(context, (inner, trigger) {
        _hasPlacement = trigger != null;
        if (_ownerGone || !_hasPlacement) {
          _scheduleRemoval();
          return const SizedBox.shrink();
        }
        return menuBuilder(inner, trigger!);
      });
}

class _PaneMenuLayout extends SingleChildLayoutDelegate {
  const _PaneMenuLayout(this.position, this.direction);
  final Offset position;
  final TextDirection direction;

  @override
  BoxConstraints getConstraintsForChild(BoxConstraints constraints) =>
      BoxConstraints.loose(constraints.biggest).deflate(const EdgeInsets.all(8));

  @override
  Offset getPositionForChild(Size size, Size childSize) {
    // Use the same available-space rule as showMenu, inside the verified pane
    // rather than relative to the whole window. A pointer is a zero-width anchor.
    final rightSpace = size.width - position.dx;
    final growLeft = position.dx > rightSpace ||
        (position.dx == rightSpace && direction == TextDirection.rtl);
    final wantedX = growLeft ? position.dx - childSize.width : position.dx;
    final x = wantedX.clamp(8.0, math.max(8.0, size.width - childSize.width - 8));
    final y = position.dy.clamp(8.0, math.max(8.0, size.height - childSize.height - 8));
    return Offset(x.toDouble(), y.toDouble());
  }

  @override
  bool shouldRelayout(_PaneMenuLayout oldDelegate) =>
      oldDelegate.position != position || oldDelegate.direction != direction;
}

bool _shouldUseAcrylic(BuildContext context) {
  final media = MediaQuery.maybeOf(context);
  if (media?.highContrast == true) return false;
  if (isAndroidPlatform) {
    return !appOrientationCoordinator.readerActive &&
        media?.disableAnimations != true &&
        resolveLayoutProfile(context).tablet &&
        LibraryStore.instance.settings.tabletOverlayMaterial == 'frosted';
  }
  final selected =
      OverlayMaterialScope.maybeOf(context)?.acrylicSelected ?? false;
  final supported =
      WindowMaterialScope.maybeOf(context)?.micaSupported ?? false;
  return defaultTargetPlatform == TargetPlatform.windows &&
      selected &&
      supported;
}

/// Dialog widgets occupy the whole route even though their Material surface is
/// much smaller. Locate that surface after layout and clip only its backdrop.
/// Unknown dialog implementations keep their normal, opaque Flutter surface.
class _FrostedDialog extends StatefulWidget {
  const _FrostedDialog({required this.builder});

  final WidgetBuilder builder;

  @override
  State<_FrostedDialog> createState() => _FrostedDialogState();
}

class _FrostedDialogState extends State<_FrostedDialog> {
  final _stackKey = GlobalKey();
  final _contentKey = GlobalKey();
  Rect? _surfaceRect;
  bool _measureScheduled = false;

  void _scheduleMeasure() {
    if (_measureScheduled) return;
    _measureScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _measureScheduled = false;
      if (!mounted) return;
      final stack = _stackKey.currentContext?.findRenderObject();
      final root = _contentKey.currentContext;
      if (stack is! RenderBox || root == null || !stack.hasSize) return;
      Element? dialog;
      void findDialog(Element element) {
        if (dialog != null) return;
        if (element.widget is Dialog) {
          dialog = element;
          return;
        }
        element.visitChildElements(findDialog);
      }

      root.visitChildElements(findDialog);
      Element? surface;
      void findSurface(Element element) {
        if (surface != null) return;
        if (element.widget is Material) {
          surface = element;
          return;
        }
        element.visitChildElements(findSurface);
      }

      dialog?.visitChildElements(findSurface);
      final box = surface?.findRenderObject();
      Rect? next;
      if (box is RenderBox && box.hasSize && box.attached) {
        next = box.localToGlobal(Offset.zero, ancestor: stack) & box.size;
      }
      if (next != _surfaceRect) setState(() => _surfaceRect = next);
    });
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final rect = _surfaceRect;
    _scheduleMeasure();
    return _DialogLayoutObserver(
      onLayout: _scheduleMeasure,
      child: Stack(
        key: _stackKey,
        children: [
          if (rect != null)
            Positioned.fromRect(
              rect: rect,
              child: _AcrylicSurface(
                borderRadius: BorderRadius.circular(28),
                child: const SizedBox.expand(),
              ),
            ),
          Positioned.fill(
            child: KeyedSubtree(
              key: _contentKey,
              child: Theme(
                data: rect == null
                    ? theme
                    : theme.copyWith(
                        dialogTheme: theme.dialogTheme.copyWith(
                          backgroundColor: Colors.transparent,
                          surfaceTintColor: Colors.transparent,
                          shadowColor: Colors.transparent,
                        ),
                      ),
                child: Builder(builder: widget.builder),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _DialogLayoutObserver extends SingleChildRenderObjectWidget {
  const _DialogLayoutObserver({required this.onLayout, required super.child});

  final VoidCallback onLayout;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      _DialogLayoutRenderObject(onLayout);

  @override
  void updateRenderObject(
    BuildContext context,
    _DialogLayoutRenderObject renderObject,
  ) => renderObject.onLayout = onLayout;
}

class _DialogLayoutRenderObject extends RenderProxyBox {
  _DialogLayoutRenderObject(this.onLayout);

  VoidCallback onLayout;

  @override
  void performLayout() {
    super.performLayout();
    onLayout();
  }

  @override
  void paint(PaintingContext context, Offset offset) {
    super.paint(context, offset);
    // A dialog may relayout inside its own boundary without resizing the route.
    onLayout();
  }
}

class _AcrylicSurface extends StatelessWidget {
  const _AcrylicSurface({required this.borderRadius, required this.child});

  final BorderRadius borderRadius;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return ClipRRect(
      borderRadius: borderRadius,
      child: BackdropFilter(
        filter: ImageFilter.blur(sigmaX: 18, sigmaY: 18),
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: scheme.surface.withValues(alpha: 0.78),
            borderRadius: borderRadius,
            border: Border.all(
              color: scheme.outlineVariant.withValues(alpha: 0.55),
            ),
          ),
          child: child,
        ),
      ),
    );
  }
}
