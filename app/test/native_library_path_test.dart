import 'dart:io';
import 'package:app/store/native_library_path.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'Windows Rust DLL is chosen beside the executable, not working directory',
    () {
      final executable =
          '${Directory.systemTemp.path}${Platform.pathSeparator}rch-test${Platform.pathSeparator}RCH.exe';
      expect(
        packagedWindowsRustLibraryPath(executable),
        '${File(executable).parent.path}${Platform.pathSeparator}rust_lib_app.dll',
      );
    },
  );
}
