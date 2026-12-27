import 'dart:async';

import 'package:flutter/material.dart';

/// 汇报当前等待阶段的回调。
///
/// [alwaysShow] 为 true 时立刻把阶段文案显示出来，不等防抖窗口。
/// 联网段必须这样 —— 那一段最久，用户需要看到"在做事"，
/// 而不是一个转圈图标凭空卡在那里。
typedef EhImportStageReporter = void Function(
  String stage, {
  bool alwaysShow,
});

/// 执行一次导入流程；流程内部通过 [report] 上报阶段。
typedef EhImportRunner = Future<void> Function(EhImportStageReporter report);

/// 「从 E 站导入」按钮：等待期间禁用 + 转圈 + 阶段文案。
///
/// 为什么单独成一个 widget 而不是在页面里散着写几个字段：
/// 这三件事（禁用、转圈、阶段文案的防抖）必须一起才成立，
/// 拆开放很容易出现"转圈在但按钮还能再点"这类半步状态，
/// 而且那样也没法单独测。
class EhImportButton extends StatefulWidget {
  const EhImportButton({
    super.key,
    required this.runner,
    this.revealDelay = const Duration(milliseconds: 800),
  });

  final EhImportRunner runner;

  /// 超过这个时长还没结束才把阶段文案露出来，避免快速完成时闪一下。
  final Duration revealDelay;

  @override
  State<EhImportButton> createState() => _EhImportButtonState();
}

class _EhImportButtonState extends State<EhImportButton> {
  bool _busy = false;
  bool _revealed = false;
  String _stage = '';
  Timer? _revealTimer;

  @override
  void dispose() {
    _revealTimer?.cancel();
    super.dispose();
  }

  void _report(String stage, {bool alwaysShow = false}) {
    if (!mounted) return;
    setState(() {
      _stage = stage;
      if (alwaysShow) _revealed = true;
    });
  }

  Future<void> _start() async {
    // 连点保护：按钮虽然会被禁用，但同帧内的重复回调仍可能进来。
    if (_busy) return;
    setState(() {
      _busy = true;
      _stage = '';
      _revealed = false;
    });
    _revealTimer?.cancel();
    _revealTimer = Timer(widget.revealDelay, () {
      if (mounted && _busy) setState(() => _revealed = true);
    });
    try {
      await widget.runner(_report);
    } catch (error, stack) {
      // runner 给用户看的失败路径（snackbar 等）由它自己负责。
      // 这里接住只是为了两件事：不让一个编程失误变成未处理的异步异常，
      // 以及保证 finally 把按钮从忙碌态放出来 —— 否则一次抛错就把入口锁死。
      FlutterError.reportError(
        FlutterErrorDetails(
          exception: error,
          stack: stack,
          library: 'eh_import_button',
          context: ErrorDescription('执行「从 E 站导入」'),
        ),
      );
    } finally {
      _revealTimer?.cancel();
      if (mounted) {
        setState(() {
          _busy = false;
          _revealed = false;
          _stage = '';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.end,
      children: [
        TextButton.icon(
          key: const ValueKey('eh_import_button'),
          onPressed: _busy ? null : _start,
          icon: _busy
              ? SizedBox(
                  key: const ValueKey('eh_import_spinner'),
                  width: 18,
                  height: 18,
                  child: CircularProgressIndicator(
                    strokeWidth: 2,
                    color: scheme.onSurfaceVariant,
                  ),
                )
              : const Icon(Icons.cloud_download_outlined, size: 18),
          label: const Text('从 E 站导入'),
        ),
        if (_busy && _revealed && _stage.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(top: 2),
            child: Text(
              _stage,
              key: const ValueKey('eh_import_stage'),
              style: TextStyle(color: scheme.onSurfaceVariant, fontSize: 11),
            ),
          ),
      ],
    );
  }
}
