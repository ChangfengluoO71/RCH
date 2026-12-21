import 'package:flutter/foundation.dart';
import 'package:flutter/painting.dart';

enum AdaptiveLibraryShell {
  legacy,
  windowsHeader,
  windowsRail,
  windowsSidebar,
  tabletSinglePane,
  tabletTwoPane,
}

/// Resolves presentation only. Feed [tabletProfile] from the existing
/// resolveLayoutProfile rather than reclassifying a split window as a phone.
/// [usableWindow] is the local available region after safe-area subtraction.
/// Only a caller able to rule out intersecting display features should pass
/// [displayFeaturesKnownSafe] as true. A two-pane choice never spans a hinge.
AdaptiveLibraryShell resolveAdaptiveLibraryShell({
  required TargetPlatform platform,
  required bool tabletProfile,
  required bool web,
  required Size usableWindow,
  required bool displayFeaturesKnownSafe,
}) {
  final width = usableWindow.width;
  final height = usableWindow.height;
  if (web || !width.isFinite || !height.isFinite || width <= 0 || height <= 0) {
    return AdaptiveLibraryShell.legacy;
  }
  if (platform == TargetPlatform.windows) {
    if (width >= 1024) return AdaptiveLibraryShell.windowsSidebar;
    if (width >= 720) return AdaptiveLibraryShell.windowsRail;
    return AdaptiveLibraryShell.windowsHeader;
  }
  if (platform != TargetPlatform.android || !tabletProfile) {
    return AdaptiveLibraryShell.legacy;
  }
  const navigationRail = 72.0;
  const minimumPane = 320.0;
  final twoPanes = displayFeaturesKnownSafe &&
      width > height &&
      width >= navigationRail + 2 * minimumPane;
  return twoPanes
      ? AdaptiveLibraryShell.tabletTwoPane
      : AdaptiveLibraryShell.tabletSinglePane;
}
