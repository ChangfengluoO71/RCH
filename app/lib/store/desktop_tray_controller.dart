import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// How a desktop window close request should be handled.
enum DesktopExitRoute { ask, hideToTray, directExit }

/// Persisted desktop exit preference values and routing rules.
abstract final class DesktopExitBehavior {
  static const String unset = '';
  static const String tray = 'tray';
  static const String direct = 'exit';

  static String normalize(String? value) =>
      value == tray || value == direct ? value! : unset;

  static DesktopExitRoute route({
    required String? savedBehavior,
    bool bypassTray = false,
  }) {
    if (bypassTray) return DesktopExitRoute.directExit;
    return switch (normalize(savedBehavior)) {
      tray => DesktopExitRoute.hideToTray,
      direct => DesktopExitRoute.directExit,
      _ => DesktopExitRoute.ask,
    };
  }
}

/// Bridge to the Windows runner's native system-tray controls.
///
/// Only Windows implements the channel. On every other platform calls are
/// harmless no-ops, so mobile/other desktop behavior stays unchanged.
abstract final class DesktopTrayController {
  static const MethodChannel _channel = MethodChannel('rch/desktop_tray');

  static bool get _isWindows =>
      !kIsWeb && defaultTargetPlatform == TargetPlatform.windows;

  static Future<void> Function()? _onTrayExitRequested;
  static bool _handlerInstalled = false;

  /// Registers the Dart side of native tray callbacks. Safe to call more
  /// than once; the latest callback wins.
  static void install({required Future<void> Function() onTrayExitRequested}) {
    _onTrayExitRequested = onTrayExitRequested;
    if (!_isWindows || _handlerInstalled) return;
    _handlerInstalled = true;
    _channel.setMethodCallHandler((call) async {
      if (call.method != 'trayExitRequested') return;
      final handler = _onTrayExitRequested;
      if (handler != null) await handler();
    });
  }

  static void uninstall() {
    _onTrayExitRequested = null;
  }

  static Future<bool> getCapabilities() async {
    if (!_isWindows) return false;
    try {
      final capabilities = await _channel.invokeMapMethod<String, dynamic>(
        'getCapabilities',
      );
      return capabilities?['tray'] == true;
    } on PlatformException {
      return false;
    } on MissingPluginException {
      return false;
    }
  }

  /// Creates the tray icon when needed and hides the main window. Returns
  /// false when the runner cannot expose a tray icon, in which case the
  /// caller must keep the window visible instead of silently exiting.
  static Future<bool> hideToTray() async {
    if (!_isWindows) return false;
    try {
      return await _channel.invokeMethod<bool>('hideToTray') ?? false;
    } on PlatformException {
      return false;
    } on MissingPluginException {
      return false;
    }
  }

  /// Shows and focuses the existing main window.
  static Future<void> showWindow() async {
    if (!_isWindows) return;
    try {
      await _channel.invokeMethod<void>('showWindow');
    } on PlatformException {
      // Older runner: nothing to restore.
    } on MissingPluginException {
      // Older runner: nothing to restore.
    }
  }

  /// Asks the native runner to post a close request through the normal
  /// WM_CLOSE/AppExitRequest path so the real exit flow (and active-task
  /// protection) still runs.
  static Future<void> requestClose() async {
    if (!_isWindows) return;
    try {
      await _channel.invokeMethod<void>('requestClose');
    } on PlatformException {
      // The window may already be gone.
    } on MissingPluginException {
      // No native runner available.
    }
  }
}
