import 'package:flutter/material.dart';

/// Reserves the default collapsed task indicator's band in the wide Home
/// workspace. The global surface stays mounted above the Navigator; expanded
/// panels and manual drags retain their existing overlay behavior.
class DesktopHomeTaskLane extends StatelessWidget {
  const DesktopHomeTaskLane({
    super.key,
    required this.windows,
    required this.child,
  });

  final bool windows;
  final Widget child;

  // The existing circle is 32 dp; the bar is 20 dp. Leave 8 dp breathing room
  // for the taller style, including its default elevation.
  static const _collapsedBand = 40.0;

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final width = media.size.width - media.padding.horizontal;
    final height = media.size.height - media.padding.vertical;
    final reserve = windows &&
        width.isFinite &&
        height.isFinite &&
        width >= 720 &&
        height >= 360;
    return Padding(
      // Keep the same child and element position across wide viewport changes.
      padding: EdgeInsets.only(
        top: reserve ? media.padding.top + _collapsedBand : 0,
      ),
      child: child,
    );
  }
}
