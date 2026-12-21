import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

enum ReaderFullscreenState { normal, entered, restorePending }

typedef ReaderFullscreenStatus = ({ReaderFullscreenState state, int revision});
typedef ReaderFullscreenEvent = ({String owner, ReaderFullscreenStatus status});

/// Narrow bridge to the Windows runner's native window-backdrop controls.
abstract final class WindowMaterialController {
  static const MethodChannel _channel = MethodChannel('rch/window_material');

  static bool get _isWindows => defaultTargetPlatform == TargetPlatform.windows;

  static Future<bool> isMicaSupported() async {
    if (!_isWindows) return false;
    try {
      final capabilities = await _channel.invokeMapMethod<String, dynamic>(
        'getCapabilities',
      );
      return capabilities?['mica'] == true;
    } on PlatformException {
      return false;
    } on MissingPluginException {
      return false;
    }
  }

  static final _readerFullscreenEvents =
      StreamController<ReaderFullscreenEvent>.broadcast();
  static bool _readerFullscreenHandlerReady = false;

  static Stream<ReaderFullscreenEvent> get readerFullscreenEvents {
    if (!_isWindows || kIsWeb) return const Stream.empty();
    if (!_readerFullscreenHandlerReady) {
      _readerFullscreenHandlerReady = true;
      _channel.setMethodCallHandler((call) async {
        final value = call.arguments;
        if (call.method != 'readerFullscreenStateV2' || value is! Map) return;
        final owner = value['owner'];
        final status = _decodeFullscreenStatus(value);
        if (owner is String && status != null) {
          _readerFullscreenEvents.add((owner: owner, status: status));
        }
      });
    }
    return _readerFullscreenEvents.stream;
  }

  static ReaderFullscreenStatus? _decodeFullscreenStatus(Object? value) {
    if (value is! Map) return null;
    final revision = value['revision'];
    if (revision is! int || revision < 0) return null;
    final state = switch (value['state']) {
      'normal' => ReaderFullscreenState.normal,
      'entered' => ReaderFullscreenState.entered,
      'restorePending' => ReaderFullscreenState.restorePending,
      _ => null,
    };
    return state == null ? null : (state: state, revision: revision);
  }

  static Future<ReaderFullscreenStatus?> getReaderFullscreen(String owner) =>
      _readerFullscreenRequest('getReaderFullscreenV2', {'owner': owner});

  static Future<ReaderFullscreenStatus?> setReaderFullscreen(
    String owner,
    bool enabled,
  ) => _readerFullscreenRequest('setReaderFullscreenV2', {
    'owner': owner,
    'enabled': enabled,
  });

  static Future<ReaderFullscreenStatus?> _readerFullscreenRequest(
    String method,
    Map<String, Object> arguments,
  ) async {
    if (!_isWindows || kIsWeb) return null;
    try {
      return _decodeFullscreenStatus(
        await _channel.invokeMethod<Object?>(method, arguments),
      );
    } on PlatformException {
      return null;
    } on MissingPluginException {
      return null;
    }
  }

  static Future<void> releaseReaderFullscreen(String owner) async {
    if (!_isWindows || kIsWeb) return;
    try {
      await _channel.invokeMethod<void>('releaseReaderFullscreenV2', {
        'owner': owner,
      });
    } on PlatformException {
      // Route has gone; a surviving snapshot stays in the runner.
    } on MissingPluginException {
      // An older runner has no fullscreen to release.
    }
  }

  static Future<bool> setCaptionColors({
    required int caption,
    required int text,
    required int border,
  }) async {
    if (!_isWindows || kIsWeb) return false;
    try {
      return await _channel.invokeMethod<bool>('setCaptionColors', {
            'caption': caption,
            'text': text,
            'border': border,
          }) ??
          false;
    } on PlatformException {
      return false;
    } on MissingPluginException {
      return false;
    }
  }

  static Future<bool> setMaterial(
    String material, {
    required String themeMode,
  }) async {
    if (!_isWindows || (material != 'standard' && material != 'mica')) {
      return false;
    }
    try {
      return await _channel.invokeMethod<bool>('setMaterial', {
            'material': material,
            'themeMode': themeMode,
          }) ??
          false;
    } on PlatformException {
      return false;
    } on MissingPluginException {
      return false;
    }
  }
}
