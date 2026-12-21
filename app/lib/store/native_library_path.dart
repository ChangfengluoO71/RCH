import 'dart:io';

/// The native bridge shipped with a Windows executable must be loaded from
/// that executable's directory, never from a stale working-directory build.
String packagedWindowsRustLibraryPath(String executablePath) =>
    '${File(executablePath).parent.path}${Platform.pathSeparator}rust_lib_app.dll';
