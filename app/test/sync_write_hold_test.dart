import 'package:app/store/automation_coordinator.dart';
import 'package:app/store/sync_engine.dart';
import 'package:app/store/sync_manager.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('production sync hold precedes session, catalog and timer work', () async {
    final engine = SyncEngine.instance;
    final coordinator = AutomationCoordinator.instance;
    final manager = SyncManager.instance;
    final original = manager.webdavUrl;
    final connect = engine.webdavConnectFn;
    var connections = 0;
    addTearDown(() {
      manager.webdavUrl = original;
      engine.webdavConnectFn = connect;
    });
    manager.webdavUrl = 'https://nas.example.test/dav';
    engine.webdavConnectFn = ({
      required String url,
      required String username,
      required String password,
    }) async {
      connections++;
      throw StateError('network must not be reached');
    };
    await coordinator.init();
    await coordinator.setAutoRun(true);
    await engine.setAutoSync(true);
    expect(coordinator.autoRun, isFalse);
    expect(engine.autoSync, isFalse);
    coordinator.markDirty();
    engine.markDirty();
    await engine.triggerAutomatic(quickPoll: true);
    expect((await engine.probeQuickPoll())?.changesKnown, isFalse);
    for (final background in [true, false]) {
      final result = await engine.syncNowWithOutcome(background: background);
      expect(result.status, SyncRunStatus.skipped);
      expect(result.changesKnown, isFalse);
      expect(result.message, SyncEngine.protectionMessage);
    }
    await coordinator.runCycle(trigger: 'manual-sync', includeScrape: true);
    expect(coordinator.lastSyncStatus, SyncEngine.protectionMessage);
    expect(connections, 0);
    expect(engine.hasPendingDebounceForTesting, isFalse);
  });
}
