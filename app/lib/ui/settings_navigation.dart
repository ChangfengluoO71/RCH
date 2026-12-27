/// Lets global overlays (task progress panel) open a specific settings category.
class SettingsNavigation {
  SettingsNavigation._();
  static void Function(String categoryTitle)? _open;
  static void open(String categoryTitle) => _open?.call(categoryTitle);
  static void register(void Function(String categoryTitle) handler) {
    _open = handler;
  }
  static void unregister(void Function(String categoryTitle) handler) {
    if (_open == handler) _open = null;
  }
}
