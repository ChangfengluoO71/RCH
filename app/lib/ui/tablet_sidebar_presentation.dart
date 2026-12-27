import 'package:app/ui/adaptive_library_shell.dart';

typedef TabletSidebarPresentation = ({double width, bool touchTargets});

/// Presentation for the existing wide Home row; never chooses or owns a shell.
TabletSidebarPresentation tabletSidebarPresentation({
  required AdaptiveLibraryShell shell,
  required double usableHeight,
}) {
  if (shell == AdaptiveLibraryShell.tabletTwoPane &&
      usableHeight.isFinite &&
      usableHeight >= 480) {
    return (width: 260, touchTargets: true);
  }
  return (width: 230, touchTargets: false);
}
