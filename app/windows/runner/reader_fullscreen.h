#ifndef RUNNER_READER_FULLSCREEN_H_
#define RUNNER_READER_FULLSCREEN_H_

#include <windows.h>
#include <flutter_windows.h>

#include <algorithm>
#include <optional>
#include <string>

// Keeps one existing top-level HWND, its child Flutter view and its z-order.
// WINDOWPLACEMENT is kept opaque; screen rectangles are used for SetWindowPos.
class ReaderFullscreen {
 public:
  static constexpr UINT kRestoreAfterDisplayChange = WM_APP + 21;

  enum class State { kNormal, kEntered, kRestorePending };

  // Tests may fail exactly one native mutation without replacing the real HWND.
  struct Mutations {
    decltype(&SetWindowPos) position = &SetWindowPos;
    decltype(&SetWindowPlacement) placement = &SetWindowPlacement;
  };

  ReaderFullscreen() = default;
  explicit ReaderFullscreen(Mutations mutations) : mutations_(mutations) {}

  bool active() const { return before_.has_value(); }
  State state() const {
    if (!active()) return State::kNormal;
    return entered_ ? State::kEntered : State::kRestorePending;
  }
  bool transitioning() const { return transitioning_; }
  WPARAM generation() const { return generation_; }

  bool Enter(HWND window) {
    if (active() || transitioning_ || !IsWindow(window) || IsIconic(window) ||
        !IsWindowVisible(window)) {
      return false;
    }
    Snapshot saved{};
    saved.placement.length = sizeof(saved.placement);
    saved.monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
    if (!ReadStyle(window, GWL_STYLE, saved.style) ||
        !ReadStyle(window, GWL_EXSTYLE, saved.ex_style) ||
        !GetWindowPlacement(window, &saved.placement) ||
        !GetWindowRect(window, &saved.screen_rect) ||
        !ReadMonitor(saved.monitor, saved.monitor_rect, saved.work_rect)) {
      return false;
    }

    saved.dpi = FlutterDesktopGetDpiForMonitor(saved.monitor);
    before_ = saved;
    ++generation_;
    bool entered = false;
    {
      Transition hold(transitioning_);
      auto placement = saved.placement;
      placement.flags &= ~WPF_RESTORETOMAXIMIZED;
      placement.showCmd = SW_SHOWNOACTIVATE;
      const LONG_PTR style =
          (saved.style & ~(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX |
                           WS_MAXIMIZEBOX | WS_MAXIMIZE | WS_MINIMIZE)) |
          static_cast<LONG_PTR>(WS_POPUP);
      const LONG_PTR ex_style =
          saved.ex_style & ~(WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE |
                             WS_EX_STATICEDGE | WS_EX_DLGMODALFRAME);
      const bool cleared_zoom =
          !IsZoomed(window) ||
          (mutations_.placement(window, &placement) && !IsZoomed(window));
      entered = cleared_zoom && WriteStyle(window, GWL_STYLE, style) &&
                WriteStyle(window, GWL_EXSTYLE, ex_style) &&
                SetFrame(window, saved.monitor_rect) &&
                HasFullscreenGeometry(window, saved.monitor_rect);
    }
    entered_ = entered;
    if (!entered) {
      // Keep the snapshot on a failed rollback so the owner can retry Exit.
      Exit(window);
    }
    return entered;
  }

  bool Exit(HWND window) {
    if (!active()) return true;
    if (transitioning_ || !IsWindow(window)) return false;
    Transition hold(transitioning_);
    entered_ = false;
    const auto& saved = *before_;
    const LONG_PTR style = saved.style & ~(WS_MAXIMIZE | WS_MINIMIZE);
    if (!WriteStyle(window, GWL_STYLE, style) ||
        !WriteStyle(window, GWL_EXSTYLE, saved.ex_style)) {
      return false;
    }
    const auto placement = saved.placement;
    const bool placed = mutations_.placement(window, &placement) != FALSE;
    RECT display{}, work{};
    const bool same_display = ReadMonitor(saved.monitor, display, work) &&
        EqualRect(&display, &saved.monitor_rect) &&
        EqualRect(&work, &saved.work_rect) &&
        FlutterDesktopGetDpiForMonitor(saved.monitor) == saved.dpi;
    const bool was_maximized = (saved.style & WS_MAXIMIZE) != 0;
    bool restored = false;
    if (was_maximized) {
      // Let Windows select a visible monitor using the original workspace
      // placement. Do not pass those coordinates to SetWindowPos.
      if (!placed || !IsZoomed(window)) ShowWindow(window, SW_MAXIMIZE);
      const bool framed = RefreshFrame(window);
      // Fallback may return a usable maximized frame but doesn't prove its
      // saved normal placement. Retain the snapshot so a later retry can fix it.
      WINDOWPLACEMENT actual{};
      actual.length = sizeof(actual);
      restored = placed && framed && IsZoomed(window) &&
          GetWindowPlacement(window, &actual) &&
          (!same_display ||
           EqualRect(&actual.rcNormalPosition, &placement.rcNormalPosition));
    } else if (placed && same_display) {
      // Normal/snapped: restore the actual original screen rectangle as well.
      RECT actual{};
      restored = SetFrame(window, saved.screen_rect) &&
          GetWindowRect(window, &actual) && EqualRect(&actual, &saved.screen_rect);
    } else {
      RECT current{};
      if (IsZoomed(window) || IsIconic(window)) ShowWindow(window, SW_RESTORE);
      if (placed && GetWindowRect(window, &current)) {
        restored = FitVisible(window, current);
      } else {
        restored = FitVisible(window, saved.screen_rect);
      }
    }
    if (placed && restored) before_.reset();
    return !active();
  }

 private:
  struct Snapshot {
    LONG_PTR style = 0;
    LONG_PTR ex_style = 0;
    WINDOWPLACEMENT placement{};
    HMONITOR monitor = nullptr;
    UINT dpi = 0;
    RECT screen_rect{};
    RECT monitor_rect{};
    RECT work_rect{};
  };

  struct Transition {
    explicit Transition(bool& flag) : flag(flag) { flag = true; }
    ~Transition() { flag = false; }
    bool& flag;
  };

  static constexpr UINT kFrameFlags =
      SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER;

  static bool ReadStyle(HWND window, int slot, LONG_PTR& value) {
    SetLastError(ERROR_SUCCESS);
    value = GetWindowLongPtrW(window, slot);
    return value != 0 || GetLastError() == ERROR_SUCCESS;
  }

  static bool WriteStyle(HWND window, int slot, LONG_PTR value) {
    SetLastError(ERROR_SUCCESS);
    const auto previous = SetWindowLongPtrW(window, slot, value);
    return previous != 0 || GetLastError() == ERROR_SUCCESS;
  }

  static bool ReadMonitor(HMONITOR monitor, RECT& display, RECT& work) {
    MONITORINFO info{};
    info.cbSize = sizeof(info);
    if (!monitor || !GetMonitorInfoW(monitor, &info)) return false;
    display = info.rcMonitor;
    work = info.rcWork;
    return display.right > display.left && display.bottom > display.top &&
        work.right > work.left && work.bottom > work.top;
  }

  static bool HasFullscreenGeometry(HWND window, const RECT& expected) {
    RECT window_rect{}, client_rect{};
    POINT origin{};
    return GetWindowRect(window, &window_rect) &&
        EqualRect(&window_rect, &expected) &&
        GetClientRect(window, &client_rect) &&
        ClientToScreen(window, &origin) &&
        origin.x == expected.left && origin.y == expected.top &&
        client_rect.right == expected.right - expected.left &&
        client_rect.bottom == expected.bottom - expected.top;
  }

  bool SetFrame(HWND window, const RECT& rect) const {
    if (rect.right <= rect.left || rect.bottom <= rect.top) return false;
    return mutations_.position(window, nullptr, rect.left, rect.top,
                        rect.right - rect.left, rect.bottom - rect.top,
                        kFrameFlags) != FALSE;
  }

  bool RefreshFrame(HWND window) const {
    return mutations_.position(window, nullptr, 0, 0, 0, 0,
                        kFrameFlags | SWP_NOMOVE | SWP_NOSIZE) != FALSE;
  }

  bool FitVisible(HWND window, RECT rect) const {
    RECT display{}, work{};
    const auto monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
    if (!ReadMonitor(monitor, display, work)) return false;
    const LONG width =
        std::clamp(rect.right - rect.left, 1L, work.right - work.left);
    const LONG height =
        std::clamp(rect.bottom - rect.top, 1L, work.bottom - work.top);
    rect.left = std::clamp(rect.left, work.left, work.right - width);
    rect.top = std::clamp(rect.top, work.top, work.bottom - height);
    rect.right = rect.left + width;
    rect.bottom = rect.top + height;
    RECT actual{};
    return SetFrame(window, rect) && GetWindowRect(window, &actual) &&
        EqualRect(&actual, &rect);
  }

  Mutations mutations_;
  std::optional<Snapshot> before_;
  bool entered_ = false;
  bool transitioning_ = false;
  WPARAM generation_ = 0;
};

// All platform-channel requests and the native smoke use the same owner rules.
class OwnedReaderFullscreen {
 public:
  using State = ReaderFullscreen::State;

  OwnedReaderFullscreen() = default;
  explicit OwnedReaderFullscreen(ReaderFullscreen::Mutations mutations)
      : window_(mutations) {}

  State state() const { return window_.state(); }
  bool transitioning() const { return window_.transitioning(); }
  WPARAM generation() const { return window_.generation(); }
  const std::string& owner() const { return owner_; }

  State StateFor(const std::string& owner) const {
    if (!window_.active()) return State::kNormal;
    if (owner_.empty()) return State::kRestorePending;
    return owner == owner_ ? window_.state() : State::kNormal;
  }

  State Request(HWND window, const std::string& owner, bool enabled) {
    if (owner.empty() || (!owner_.empty() && owner_ != owner)) {
      return State::kNormal;
    }
    if (window_.active() && owner_.empty()) {
      // Recover an abandoned window as a separate visible operation. Even a
      // delayed Enter click must return here; only a later click may enter.
      Exit(window);
      return StateFor(owner);
    }
    if (enabled && !window_.active()) {
      owner_ = owner;
      window_.Enter(window);
      if (!window_.active()) owner_.clear();
    } else if (!enabled && owner_ == owner) {
      Exit(window);
    }
    return StateFor(owner);
  }

  void Release(HWND window, const std::string& owner) {
    if (owner_.empty() || owner_ != owner) return;
    Exit(window);
    // The departing route is gone even if native restoration failed.
    owner_.clear();
  }

  bool Exit(HWND window) {
    const bool restored = window_.Exit(window);
    if (restored) owner_.clear();
    return restored;
  }

 private:
  ReaderFullscreen window_;
  std::string owner_;
};

#endif  // RUNNER_READER_FULLSCREEN_H_
