import 'package:app/main.dart';
import 'package:app/src/rust/frb_generated.dart';
import 'package:app/store/long_task_registry.dart';
import 'package:flutter/widgets.dart';

// ignore: unused_element
LongTaskLease? _smokeLease;

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  // This test-only entrypoint runs the normal Android Activity and RchApp
  // without starting scans, network jobs, or loading the user's library.
  _smokeLease = LongTaskRegistry.instance.register(
    kind: 'exit_prompt_smoke',
    label: '退出提示系统事件验证',
    phase: '等待 Android 系统返回',
    progress: 0.5,
    canDismiss: false,
  );
  runApp(const RchApp());
}
