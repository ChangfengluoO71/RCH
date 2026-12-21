import 'package:app/ui/common.dart';
import 'package:flutter/material.dart';

/// Keeps the existing wide tablet workspace inside the system safe insets.
/// This wrapper neither chooses a pane arrangement nor handles fold hinges.
class TabletHomeViewport extends StatelessWidget {
  const TabletHomeViewport({
    super.key,
    required this.profile,
    required this.child,
  });

  final LayoutProfile profile;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final inset = isAndroidPlatform && profile.tablet && !profile.compact;
    return SafeArea(
      left: inset,
      top: inset,
      right: inset,
      bottom: inset,
      child: child,
    );
  }
}
