#ifndef RUNNER_FLUTTER_WINDOW_H_
#define RUNNER_FLUTTER_WINDOW_H_

#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>

#include <cstdint>
#include <memory>

#include "reader_fullscreen.h"
#include "win32_window.h"

// A window that does nothing but host a Flutter view.
class FlutterWindow : public Win32Window {
 public:
  // Creates a new FlutterWindow hosting a Flutter view running |project|.
  explicit FlutterWindow(const flutter::DartProject& project);
  virtual ~FlutterWindow();

 protected:
  // Win32Window:
  bool OnCreate() override;
  void OnDestroy() override;
  LRESULT MessageHandler(HWND window, UINT const message, WPARAM const wparam,
                         LPARAM const lparam) noexcept override;

 private:
  bool ExitReaderFullscreen(bool notify = true);
  // System-tray support for the desktop "exit to tray" behavior.
  bool EnsureTrayIcon();
  void RemoveTrayIcon();
  bool HideToTray();
  void ShowFromTray();
  void ShowTrayMenu();
  void RequestTrayExit();
  bool tray_icon_added_ = false;
  OwnedReaderFullscreen reader_fullscreen_;
  int64_t reader_fullscreen_revision_ = 0;

  // The project to run.
  flutter::DartProject project_;

  // The Flutter instance hosted by this window.
  std::unique_ptr<flutter::FlutterViewController> flutter_controller_;

  // Kept for the engine lifetime; the handler is unregistered on teardown.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      window_material_channel_;

  // Native side of the desktop tray bridge (rch/desktop_tray).
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      tray_channel_;
};

#endif  // RUNNER_FLUTTER_WINDOW_H_
