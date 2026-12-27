import 'package:app/store/sync_engine.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('自动同步默认关闭，只有显式 true 才开启', () {
    expect(SyncEngine.instance.autoSync, isFalse);
    expect(autoSyncSettingEnabled(null), isFalse);
    expect(autoSyncSettingEnabled('false'), isFalse);
    expect(autoSyncSettingEnabled('1'), isFalse);
    expect(autoSyncSettingEnabled('true'), isTrue);
  });
}
