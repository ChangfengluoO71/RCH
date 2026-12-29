import 'dart:async';

import 'package:app/store/library_store.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('idle flush cannot discard a save queued in the same turn', () async {
    var writes = 0;
    final store = LibraryStore.forSaveTest(() async {
      writes++;
    });
    final exiting = store.flushPendingSave();
    final preference = store.saveToDisk();
    await exiting;
    expect(writes, 1);
    await preference;
  });

  test('close waits for both in-flight and newly queued settings', () async {
    final started = Completer<void>();
    final finish = Completer<void>();
    var writes = 0;
    final store = LibraryStore.forSaveTest(() async {
      if (++writes == 1) {
        started.complete();
        await finish.future;
      }
    });
    final first = store.saveToDisk();
    var closed = false;
    final exiting = store.flushPendingSave().then((_) => closed = true);
    await started.future;
    final second = store.saveToDisk();
    expect(closed, isFalse);
    finish.complete();
    await exiting;
    expect(writes, 2);
    await Future.wait([first, second]);
    expect(store.lastSaveError, isNull);
  });
}
