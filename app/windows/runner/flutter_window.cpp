#include "flutter_window.h"

#include <dwmapi.h>
#include <shellapi.h>
#include <optional>

#include "flutter/generated_plugin_registrant.h"
#include "resource.h"


namespace {

constexpr UINT kTrayCallbackMessage = WM_APP + 0x51;
constexpr UINT kTrayIconId = 1;
constexpr UINT kTrayShowCommand = 0x5201;
constexpr UINT kTrayExitCommand = 0x5202;

const char* ReaderFullscreenStateName(ReaderFullscreen::State state) {
  switch (state) {
    case ReaderFullscreen::State::kEntered:
      return "entered";
    case ReaderFullscreen::State::kRestorePending:
      return "restorePending";
    case ReaderFullscreen::State::kNormal:
      return "normal";
  }
  return "normal";
}

flutter::EncodableValue ReaderFullscreenStateValue(
    ReaderFullscreen::State state, int64_t revision, const std::string& owner = "") {
  flutter::EncodableMap value;
  value[flutter::EncodableValue("state")] =
      flutter::EncodableValue(ReaderFullscreenStateName(state));
  value[flutter::EncodableValue("revision")] = flutter::EncodableValue(revision);
  if (!owner.empty()) {
    value[flutter::EncodableValue("owner")] = flutter::EncodableValue(owner);
  }
  return flutter::EncodableValue(value);
}

}  // namespace

FlutterWindow::FlutterWindow(const flutter::DartProject& project)
    : project_(project) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());

  window_material_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "rch/window_material",
          &flutter::StandardMethodCodec::GetInstance());
  window_material_channel_->SetMethodCallHandler(
      [this](const flutter::MethodCall<flutter::EncodableValue>& call,
             std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                 result) {
        if (call.method_name() == "getCapabilities") {
          flutter::EncodableMap capabilities;
          capabilities[flutter::EncodableValue("mica")] =
              flutter::EncodableValue(IsMicaSupported());
          capabilities[flutter::EncodableValue("readerFullscreenV2")] =
              flutter::EncodableValue(true);
          result->Success(flutter::EncodableValue(capabilities));
          return;
        }

        const auto& method = call.method_name();
        if (method == "getReaderFullscreenV2" ||
            method == "setReaderFullscreenV2" ||
            method == "releaseReaderFullscreenV2") {
          const auto* args = std::get_if<flutter::EncodableMap>(call.arguments());
          if (!args) {
            result->Error("bad_arguments");
            return;
          }
          const auto id_entry = args->find(flutter::EncodableValue("owner"));
          const auto* owner = id_entry == args->end()
              ? nullptr
              : std::get_if<std::string>(&id_entry->second);
          if (!owner || owner->empty()) {
            result->Error("bad_arguments");
            return;
          }
          if (method == "getReaderFullscreenV2") {
            result->Success(ReaderFullscreenStateValue(
                reader_fullscreen_.StateFor(*owner), reader_fullscreen_revision_));
            return;
          }
          if (method == "releaseReaderFullscreenV2") {
            if (reader_fullscreen_.owner() == *owner) {
              reader_fullscreen_.Release(GetHandle(), *owner);
              ++reader_fullscreen_revision_;
            }
            result->Success();
            return;
          }

          const auto on_entry = args->find(flutter::EncodableValue("enabled"));
          const auto* enabled = on_entry == args->end()
              ? nullptr
              : std::get_if<bool>(&on_entry->second);
          if (!enabled) {
            result->Error("bad_arguments");
            return;
          }
          const auto state = reader_fullscreen_.Request(GetHandle(), *owner, *enabled);
          result->Success(ReaderFullscreenStateValue(state, ++reader_fullscreen_revision_));
          return;
        }

        if (call.method_name() == "setCaptionColors") {
          const auto* arguments =
              std::get_if<flutter::EncodableMap>(call.arguments());
          auto decode = [&](const char* key, COLORREF& color) -> bool {
            if (!arguments) return false;
            const auto entry =
                arguments->find(flutter::EncodableValue(key));
            if (entry == arguments->end()) return false;
            const auto* value64 = std::get_if<int64_t>(&entry->second);
            const auto* value32 = std::get_if<int32_t>(&entry->second);
            if (!value64 && !value32) return false;
            const uint32_t argb = value64
                ? static_cast<uint32_t>(*value64)
                : static_cast<uint32_t>(*value32);
            color = RGB((argb >> 16) & 0xFF, (argb >> 8) & 0xFF,
                        argb & 0xFF);
            return true;
          };
          COLORREF caption = 0;
          COLORREF text = 0;
          COLORREF border = 0;
          if (!decode("caption", caption) || !decode("text", text) ||
              !decode("border", border)) {
            result->Error("bad_arguments");
            return;
          }
          const HWND hwnd = GetHandle();
          const HRESULT caption_result = DwmSetWindowAttribute(
              hwnd, static_cast<DWMWINDOWATTRIBUTE>(35), &caption,
              sizeof(caption));
          DwmSetWindowAttribute(hwnd, static_cast<DWMWINDOWATTRIBUTE>(36),
                                &text, sizeof(text));
          DwmSetWindowAttribute(hwnd, static_cast<DWMWINDOWATTRIBUTE>(34),
                                &border, sizeof(border));
          result->Success(flutter::EncodableValue(SUCCEEDED(caption_result)));
          return;
        }

        if (call.method_name() == "setMaterial") {
          const auto* arguments =
              std::get_if<flutter::EncodableMap>(call.arguments());
          if (!arguments) {
            result->Success(flutter::EncodableValue(false));
            return;
          }

          const auto material_entry =
              arguments->find(flutter::EncodableValue("material"));
          if (material_entry == arguments->end()) {
            result->Success(flutter::EncodableValue(false));
            return;
          }

          const auto* material =
              std::get_if<std::string>(&material_entry->second);
          const auto theme_mode_entry =
              arguments->find(flutter::EncodableValue("themeMode"));
          if (!material || (*material != "standard" && *material != "mica") ||
              theme_mode_entry == arguments->end()) {
            result->Success(flutter::EncodableValue(false));
            return;
          }

          const auto* theme_mode =
              std::get_if<std::string>(&theme_mode_entry->second);
          if (!theme_mode || (*theme_mode != "light" &&
                              *theme_mode != "dark" &&
                              *theme_mode != "system")) {
            result->Success(flutter::EncodableValue(false));
            return;
          }

          std::optional<bool> dark_mode_override;
          if (*theme_mode != "system") {
            dark_mode_override = *theme_mode == "dark";
          }
          const bool applied =
              SetMicaBackdrop(*material == "mica", dark_mode_override);
          result->Success(flutter::EncodableValue(applied));
          return;
        }

        result->NotImplemented();
      });

  tray_channel_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      flutter_controller_->engine()->messenger(), "rch/desktop_tray",
      &flutter::StandardMethodCodec::GetInstance());
  tray_channel_->SetMethodCallHandler(
      [this](const flutter::MethodCall<flutter::EncodableValue>& call,
             std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                 result) {
        const auto& method = call.method_name();
        if (method == "getCapabilities") {
          flutter::EncodableMap capabilities;
          capabilities[flutter::EncodableValue("tray")] =
              flutter::EncodableValue(true);
          result->Success(flutter::EncodableValue(capabilities));
          return;
        }
        if (method == "hideToTray") {
          result->Success(flutter::EncodableValue(HideToTray()));
          return;
        }
        if (method == "showWindow") {
          ShowFromTray();
          result->Success();
          return;
        }
        if (method == "requestClose") {
          if (HWND hwnd = GetHandle()) {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
          }
          result->Success();
          return;
        }
        result->NotImplemented();
      });

  SetChildContent(flutter_controller_->view()->GetNativeWindow());

  flutter_controller_->engine()->SetNextFrameCallback([&]() {
    this->Show();
  });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  return true;
}

void FlutterWindow::OnDestroy() {
  RemoveTrayIcon();
  if (tray_channel_) {
    tray_channel_->SetMethodCallHandler(nullptr);
    tray_channel_.reset();
  }
  if (window_material_channel_) {
    window_material_channel_->SetMethodCallHandler(nullptr);
    window_material_channel_.reset();
  }
  if (flutter_controller_) {
    flutter_controller_ = nullptr;
  }

  Win32Window::OnDestroy();
}

bool FlutterWindow::EnsureTrayIcon() {
  if (tray_icon_added_) return true;
  HWND hwnd = GetHandle();
  if (!hwnd || !IsWindow(hwnd)) return false;
  NOTIFYICONDATAW data{};
  data.cbSize = sizeof(data);
  data.hWnd = hwnd;
  data.uID = kTrayIconId;
  data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
  data.uCallbackMessage = kTrayCallbackMessage;
  data.hIcon = LoadIcon(GetModuleHandle(nullptr), MAKEINTRESOURCE(IDI_APP_ICON));
  if (!data.hIcon) data.hIcon = LoadIcon(nullptr, IDI_APPLICATION);
  wcscpy_s(data.szTip, L"RCH");
  if (!Shell_NotifyIconW(NIM_ADD, &data)) return false;
  tray_icon_added_ = true;
  return true;
}

void FlutterWindow::RemoveTrayIcon() {
  if (!tray_icon_added_) return;
  HWND hwnd = GetHandle();
  if (hwnd && IsWindow(hwnd)) {
    NOTIFYICONDATAW data{};
    data.cbSize = sizeof(data);
    data.hWnd = hwnd;
    data.uID = kTrayIconId;
    Shell_NotifyIconW(NIM_DELETE, &data);
  }
  tray_icon_added_ = false;
}

bool FlutterWindow::HideToTray() {
  HWND hwnd = GetHandle();
  if (!hwnd || !IsWindow(hwnd)) return false;
  // Only hide the window after the tray icon exists; if the shell rejects
  // NIM_ADD the caller keeps RCH visible instead of losing access to it.
  if (!EnsureTrayIcon()) return false;
  ShowWindow(hwnd, SW_HIDE);
  return true;
}

void FlutterWindow::ShowFromTray() {
  HWND hwnd = GetHandle();
  if (!hwnd || !IsWindow(hwnd)) return;
  ShowWindow(hwnd, SW_SHOW);
  if (IsIconic(hwnd)) ShowWindow(hwnd, SW_RESTORE);
  SetForegroundWindow(hwnd);
}

void FlutterWindow::ShowTrayMenu() {
  HWND hwnd = GetHandle();
  if (!hwnd || !IsWindow(hwnd)) return;
  HMENU menu = CreatePopupMenu();
  if (!menu) return;
  AppendMenuW(menu, MF_STRING, kTrayShowCommand, L"显示主窗口");
  AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
  AppendMenuW(menu, MF_STRING, kTrayExitCommand, L"退出 RCH");
  POINT cursor{};
  GetCursorPos(&cursor);
  SetForegroundWindow(hwnd);
  const UINT command = TrackPopupMenu(
      menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, cursor.x, cursor.y,
      0, hwnd, nullptr);
  if (command) PostMessageW(hwnd, WM_NULL, 0, 0);
  DestroyMenu(menu);
  if (command == kTrayShowCommand) {
    ShowFromTray();
  } else if (command == kTrayExitCommand) {
    RequestTrayExit();
  }
}

void FlutterWindow::RequestTrayExit() {
  // Reveal the window first so active-task confirmation dialogs are visible,
  // then let Dart run the real exit flow through WM_CLOSE/didRequestAppExit.
  ShowFromTray();
  if (tray_channel_) {
    tray_channel_->InvokeMethod(
        "trayExitRequested",
        std::make_unique<flutter::EncodableValue>(flutter::EncodableValue()));
  } else if (HWND hwnd = GetHandle()) {
    PostMessageW(hwnd, WM_CLOSE, 0, 0);
  }
}

bool FlutterWindow::ExitReaderFullscreen(bool notify) {
  const auto owner = reader_fullscreen_.owner();
  const bool restored = reader_fullscreen_.Exit(GetHandle());
  if (notify && !owner.empty() && window_material_channel_) {
    const auto event = ReaderFullscreenStateValue(
        reader_fullscreen_.StateFor(owner), ++reader_fullscreen_revision_, owner);
    window_material_channel_->InvokeMethod(
        "readerFullscreenStateV2",
        std::make_unique<flutter::EncodableValue>(event));
  }
  return restored;
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  using FullscreenState = ReaderFullscreen::State;
  if (message == kTrayCallbackMessage) {
    switch (LOWORD(lparam)) {
      case WM_LBUTTONUP:
      case WM_LBUTTONDBLCLK:
        ShowFromTray();
        return 0;
      case WM_RBUTTONUP:
      case WM_CONTEXTMENU:
        ShowTrayMenu();
        return 0;
      default:
        return 0;
    }
  }
  if (message == ReaderFullscreen::kRestoreAfterDisplayChange) {
    if (reader_fullscreen_.state() == FullscreenState::kEntered &&
        wparam == reader_fullscreen_.generation()) {
      ExitReaderFullscreen();
    }
    return 0;
  }

  if (reader_fullscreen_.state() == FullscreenState::kEntered &&
      !reader_fullscreen_.transitioning()) {
    if (message == WM_DISPLAYCHANGE || message == WM_DPICHANGED ||
        (message == WM_SETTINGCHANGE && wparam == SPI_SETWORKAREA)) {
      // Leave one queued attempt to the original Reader generation; when
      // restoration is pending, later notifications cannot spin on it.
      PostMessageW(hwnd, ReaderFullscreen::kRestoreAfterDisplayChange,
                   reader_fullscreen_.generation(), 0);
    } else if (message == WM_SYSCOMMAND) {
      switch (wparam & 0xFFF0) {
        case SC_RESTORE:
          ExitReaderFullscreen();
          return 0;
        case SC_MINIMIZE:
        case SC_MAXIMIZE:
        case SC_MOVE:
        case SC_SIZE:
          ExitReaderFullscreen();
          break;
      }
    }
  }

  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

  switch (message) {
    case WM_FONTCHANGE:
      flutter_controller_->engine()->ReloadSystemFonts();
      break;
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
