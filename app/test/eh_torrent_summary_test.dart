import 'package:app/store/eh_subscription_store.dart';
import 'package:app/store/eh_torrent_summary.dart';
import 'package:flutter_test/flutter_test.dart';

EhSavedItem _item({required String file, int bytes = 0}) => EhSavedItem(
  infohash: '',
  titleJpn: 't',
  rating: 0,
  downloads: 0,
  requiredDl: 0,
  postedUtc: '',
  ageYears: null,
  category: '',
  filecount: null,
  filesize: null,
  tags: const [],
  file: file,
  bytes: bytes,
);

EhCheckedManifestEntry _disk(
  String file, {
  int bytes = 0,
  EhSavedFileStatus fileStatus = EhSavedFileStatus.present,
  EhTorrentValidationStatus validation = EhTorrentValidationStatus.valid,
}) => EhCheckedManifestEntry(
  item: _item(file: file, bytes: bytes),
  fileStatus: fileStatus,
  validationStatus: validation,
  fullPath: '/tmp/$file',
);

EhManifestReport _diskReport(
  List<EhCheckedManifestEntry> entries, {
  EhManifestReadStatus status = EhManifestReadStatus.ready,
}) => EhManifestReport(status: status, entries: entries);

EhManifestReport _manifestReport(
  List<String> files, {
  EhManifestReadStatus status = EhManifestReadStatus.ready,
}) => EhManifestReport(
  status: status,
  entries: [
    for (final file in files)
      EhCheckedManifestEntry(
        item: _item(file: file),
        fileStatus: EhSavedFileStatus.present,
        validationStatus: EhTorrentValidationStatus.valid,
        fullPath: null,
      ),
  ],
);

void main() {
  group('数字来自磁盘，不是 manifest', () {
    test('磁盘 N 个种子、总占用、已校验数', () {
      final summary = EhTorrentSummary.from(
        disk: _diskReport([
          _disk('a.torrent', bytes: 1024),
          _disk('b.torrent', bytes: 2048),
          _disk(
            'c.torrent',
            bytes: 4096,
            validation: EhTorrentValidationStatus.invalidTorrent,
          ),
        ]),
        manifest: _manifestReport(['a.torrent', 'b.torrent']),
      );

      expect(summary.available, isTrue);
      expect(summary.diskCount, 3);
      expect(summary.totalBytes, 1024 + 2048 + 4096);
      expect(summary.verifiedCount, 2, reason: 'c 的 torrent 无效，不算已校验');
    });

    test('文件不在场的不算已校验', () {
      final summary = EhTorrentSummary.from(
        disk: _diskReport([
          _disk('a.torrent', fileStatus: EhSavedFileStatus.missing),
        ]),
        manifest: _manifestReport(['a.torrent']),
      );
      expect(summary.verifiedCount, 0);
      expect(summary.diskCount, 1, reason: '目录里记着这一条，但文件不在了');
    });
  });

  group('无对应记录', () {
    test('磁盘上有、manifest 里没有的才算', () {
      final summary = EhTorrentSummary.from(
        disk: _diskReport([
          _disk('a.torrent'),
          _disk('b.torrent'),
          _disk('orphan.torrent'),
        ]),
        manifest: _manifestReport(['a.torrent', 'b.torrent']),
      );
      expect(summary.orphanCount, 1);
      expect(summary.orphansKnown, isTrue);
    });

    test('manifest 没加载出来时是"未核对"，不是"零个"', () {
      // 这一条是重点：把"没数"显示成 0 会让人以为一切正常。
      final summary = EhTorrentSummary.from(
        disk: _diskReport([_disk('a.torrent'), _disk('b.torrent')]),
        manifest: _manifestReport(
          const [],
          status: EhManifestReadStatus.missing,
        ),
      );
      expect(summary.orphanCount, 0);
      expect(summary.orphansKnown, isFalse);
      expect(
        summary.parts.firstWhere((p) => p.label == '无对应记录').value,
        '未核对',
      );
    });

    test('manifest 为空是合法状态，此时所有磁盘种子都是无对应记录', () {
      final summary = EhTorrentSummary.from(
        disk: _diskReport([_disk('a.torrent')]),
        manifest: _manifestReport(const [], status: EhManifestReadStatus.empty),
      );
      expect(summary.orphansKnown, isTrue);
      expect(summary.orphanCount, 1);
    });
  });

  group('目录读不到时不给假数字', () {
    for (final status in [
      EhManifestReadStatus.unconfigured,
      EhManifestReadStatus.missing,
      EhManifestReadStatus.unreadable,
    ]) {
      test('$status', () {
        final summary = EhTorrentSummary.from(
          disk: _manifestReport(const [], status: status),
          manifest: _manifestReport(['x.torrent']),
        );
        expect(summary.available, isFalse);
        expect(summary.headline, '种子目录未配置');
        expect(summary.parts, isEmpty);
        expect(summary.headline, isNot(contains('0 个')));
      });
    }
  });

  group('体积格式', () {
    test('各单位与边界', () {
      expect(EhTorrentSummary.formatBytes(0), '0 B');
      expect(EhTorrentSummary.formatBytes(-5), '0 B');
      expect(EhTorrentSummary.formatBytes(512), '512 B');
      expect(EhTorrentSummary.formatBytes(1024), '1.0 KB');
      expect(EhTorrentSummary.formatBytes(1536), '1.5 KB');
      expect(EhTorrentSummary.formatBytes(1024 * 1024), '1.0 MB');
      expect(EhTorrentSummary.formatBytes(500 * 1024 * 1024), '500 MB');
      expect(EhTorrentSummary.formatBytes(2 * 1024 * 1024 * 1024), '2.0 GB');
    });
  });

  group('什么时候值得提一句', () {
    EhTorrentSummary build({int orphans = 0, int bytesEach = 0}) =>
        EhTorrentSummary.from(
          disk: _diskReport([
            for (var i = 0; i < 3; i++)
              _disk('known$i.torrent', bytes: bytesEach),
            for (var i = 0; i < orphans; i++)
              _disk('orphan$i.torrent', bytes: bytesEach),
          ]),
          manifest: _manifestReport([
            for (var i = 0; i < 3; i++) 'known$i.torrent',
          ]),
        );

    test('不多不少时不打扰', () {
      expect(build(orphans: 5).needsAttention, isFalse);
    });

    test('无对应记录超过 20 个就提示', () {
      expect(build(orphans: 21).needsAttention, isTrue);
    });

    test('占用超过 500MB 也提示', () {
      // 4 个文件（3 已知 + 1 无对应记录）各 150MB = 600MB。
      expect(
        build(orphans: 1, bytesEach: 150 * 1024 * 1024).needsAttention,
        isTrue,
      );
    });

    test('刚好 500MB 不提示', () {
      // 4 × 125MB = 500MB，正好等于阈值 —— 阈值是"超过"，不是"达到"。
      expect(
        build(orphans: 1, bytesEach: 125 * 1024 * 1024).needsAttention,
        isFalse,
      );
    });
  });
}

