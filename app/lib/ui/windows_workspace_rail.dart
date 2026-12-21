import 'package:flutter/material.dart';

/// Reuses the existing sidebar in a menu. This slot never owns the workspace.
class WindowsWorkspaceRail extends StatefulWidget {
  const WindowsWorkspaceRail({
    super.key,
    required this.panelHeight,
    required this.sidebarBuilder,
    this.inHeader = false,
    this.menuController,
  });

  final bool inHeader;
  final MenuController? menuController;
  final double panelHeight;
  final Widget Function(VoidCallback closeForAction) sidebarBuilder;

  @override
  State<WindowsWorkspaceRail> createState() => _WindowsWorkspaceRailState();
}

class _WindowsWorkspaceRailState extends State<WindowsWorkspaceRail> {
  final _localMenu = MenuController();
  MenuController get _menu => widget.menuController ?? _localMenu;
  final _triggerFocus = FocusNode(debugLabel: 'workspace rail trigger');

  void _closeForAction() {
    if (_menu.isOpen) _menu.close();
    // Do not request focus: the underlying destination may be opening a modal.
  }

  @override
  void dispose() {
    _triggerFocus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => SizedBox(
    width: widget.inHeader ? 56 : 72,
    height: widget.inHeader ? 48 : null,
    child: Material(
      color: Theme.of(context).colorScheme.surfaceContainerLow,
      child: Align(
        alignment: Alignment.topCenter,
        child: MenuAnchor(
          controller: _menu,
          childFocusNode: _triggerFocus,
          menuChildren: [
            SizedBox(
              width: 230,
              height: widget.panelHeight,
              child: widget.sidebarBuilder(_closeForAction),
            ),
          ],
          builder: (context, controller, _) => IconButton(
            tooltip: '打开书库导航',
            focusNode: _triggerFocus,
            icon: const Icon(Icons.menu),
            onPressed: () {
              if (controller.isOpen) {
                controller.close();
              } else {
                controller.open();
              }
            },
          ),
        ),
      ),
    ),
  );
}
