import 'dart:async';
import 'dart:ui' as ui;

import 'package:app/src/rust/api/source.dart';
import 'package:app/store/profile_timing.dart';
import 'package:app/store/qr_image_saver.dart';
import 'package:app/ui/rch_overlay.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:qr_flutter/qr_flutter.dart';

/// 移动云盘网页扫码登录：手机「中国移动云盘」App 扫码确认后返回
/// `Authorization` 字符串，调用方负责保存到书源 cookie 字段。
Future<String?> scanMobile139Login(
  BuildContext context, {
  void Function(String message)? onError,
}) async {
  try {
    final payload = await withProfileTiming(
      'cloud_139_qr_start',
      mobile139QrStart,
    ).timeout(const Duration(seconds: 20));
    if (!context.mounted) return null;
    return await showRchDialog<String>(
      context: context,
      barrierDismissible: false,
      builder: (c) => Mobile139QrScanDialog(payload: payload),
    );
  } catch (error) {
    onError?.call('获取移动云盘二维码失败：$error');
    return null;
  }
}

class Mobile139QrScanDialog extends StatefulWidget {
  const Mobile139QrScanDialog({super.key, required this.payload});

  final Mobile139QrPayload payload;

  @override
  State<Mobile139QrScanDialog> createState() => _Mobile139QrScanDialogState();
}

class _Mobile139QrScanDialogState extends State<Mobile139QrScanDialog> {
  final GlobalKey _qrKey = GlobalKey();
  Timer? _timer;
  String _status = '请用手机「中国移动云盘」App 扫码并确认';
  bool _finished = false;
  bool _polling = false;

  @override
  void initState() {
    super.initState();
    _timer = Timer.periodic(const Duration(seconds: 2), (_) => _poll());
  }

  @override
  void dispose() {
    _timer?.cancel();
    if (!_finished) {
      // 取消/关闭时让 Rust 清掉 skey/AESKey，不留后台会话。
      unawaited(
        mobile139QrCancel(token: widget.payload.token).catchError((_) {}),
      );
    }
    super.dispose();
  }

  Future<void> _poll() async {
    if (_finished || _polling || !mounted) return;
    _polling = true;
    try {
      final poll = await mobile139QrPoll(token: widget.payload.token);
      if (!mounted || _finished) return;
      if (poll.status == 2) {
        _finished = true;
        _timer?.cancel();
        setState(() => _status = '已确认，正在完成登录…');
        final login = await withProfileTiming(
          'cloud_139_qr_result',
          () => mobile139QrResult(token: widget.payload.token),
        );
        if (mounted) Navigator.of(context).pop(login.authorization);
        return;
      }
      if (poll.status == 3 || poll.status == 4 || poll.status == -1) {
        _finished = true;
        _timer?.cancel();
        setState(() => _status = poll.message);
        return;
      }
      final message = poll.message.contains('未找到设备')
          ? '等待扫码…（请用手机中国移动云盘 App 扫一扫）'
          : poll.message;
      setState(() => _status = message);
    } catch (error) {
      if (!mounted) return;
      setState(() => _status = '轮询失败：$error');
    } finally {
      _polling = false;
    }
  }

  Future<void> _saveQrToGallery(BuildContext c) async {
    final messenger = ScaffoldMessenger.of(c);
    try {
      final boundary =
          _qrKey.currentContext?.findRenderObject() as RenderRepaintBoundary?;
      final image = await boundary?.toImage(pixelRatio: 3);
      final data = await image?.toByteData(format: ui.ImageByteFormat.png);
      final bytes = data?.buffer.asUint8List();
      if (bytes == null || bytes.isEmpty) {
        throw StateError('二维码渲染失败');
      }
      await saveQrImageToGallery(bytes);
      messenger.showSnackBar(
        const SnackBar(content: Text('二维码已保存到相册（相册 RCH）')),
      );
    } catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('保存失败：$e')));
    }
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('移动云盘扫码登录'),
      content: SizedBox(
        width: 300,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            RepaintBoundary(
              key: _qrKey,
              child: Container(
                color: Theme.of(context).colorScheme.onSurface,
                padding: const EdgeInsets.all(8),
                child: QrImageView(
                  data: widget.payload.qrcode,
                  size: 220,
                  backgroundColor: Theme.of(context).colorScheme.onSurface,
                ),
              ),
            ),
            const SizedBox(height: 12),
            Text(_status, textAlign: TextAlign.center),
            const SizedBox(height: 6),
            Text(
              '用手机中国移动云盘 App 扫一扫并确认；登录成功后自动保存登录状态，之后会自动续期。',
              style: TextStyle(
                fontSize: 11,
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
              textAlign: TextAlign.center,
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => _saveQrToGallery(context),
          child: const Text('保存到相册'),
        ),
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('取消'),
        ),
      ],
    );
  }
}
