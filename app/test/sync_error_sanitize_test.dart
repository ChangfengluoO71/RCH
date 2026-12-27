import 'package:app/store/sync_engine.dart';
import 'package:flutter_test/flutter_test.dart';

/// 同步历史脱敏（`sanitizeSyncError`）的回归。
///
/// **输入取自 Rust 侧真实的错误构造方式**（行号为 `v0.7.0` / `28b9862`）：
/// - `app/rust/src/source/webdav.rs:217`：`propfind` 的 `.context("PROPFIND 请求失败")`
///   —— anyhow 的 `Caused by:` 链里，reqwest 会打印 `error sending request for url (<url>)`。
/// - `app/rust/src/source/webdav.rs:230`：正文 > 300 字符时
///   `bail!("PROPFIND 失败:HTTP {} {}{}", status, hint, &body[..300])`
///   —— **状态码、提示、服务端正文拼在同一个字符串里，没有分隔符**。
/// - `app/rust/src/source/webdav.rs:237`：正文非空但 ≤300 时
///   `bail!("PROPFIND 失败:HTTP {} {}. 请检查地址…(如 /dav)。{}", status, hint, body)`
/// - `app/rust/src/source/webdav.rs:244`：正文为空时
///   `bail!("PROPFIND 失败:HTTP {} {}. ({})", status, hint, self.url(path))`
///   —— **完整 URL 在同一行的括号里**。
/// - `app/rust/src/remote_scan/adapter.rs:28`：`RemoteScanError` 的 `Display` 等于 `Debug`，
///   因此 Dart 会收到 `HttpStatus { stage: "range_probe", status: 500 }` /
///   `TransientNetwork("range_probe_network")` 这样的形态。
/// - FRB 把 `anyhow::Error` 以 `format!("{self:?}")` 传给 Dart
///   （`flutter_rust_bridge-2.12.0/src/misc/into_dart.rs:350`），
///   而 Dart 的 `AnyhowException.toString()` 是 `'AnyhowException($message)'`
///   （`flutter_rust_bridge-2.12.0/lib/src/exceptions.dart:25`）。
///   所以 `'$e'` 的真实形态是 `AnyhowException(<多行 anyhow Debug>)`。
void main() {
  group('sanitizeSyncError 不泄漏 URL / 凭据 / 正文', () {
    test('reqwest 的 Caused by 链里的 URL 被移除（webdav.rs:217）', () {
      const raw = 'AnyhowException(PROPFIND 请求失败\n'
          '\n'
          'Caused by:\n'
          '    error sending request for url '
          '(https://nas.example.com:5006/dav/RCH/sync))';

      final out = sanitizeSyncError(raw);

      expect(out, isNot(contains('https://')));
      expect(out, isNot(contains('nas.example.com')));
      expect(out, isNot(contains('/dav')));
      expect(out, isNot(contains('RCH/sync')));
      expect(out, isNot(contains('Caused by')));
      expect(out, contains('无法连接同步服务'));
    });

    test('同一行括号里的完整 URL 被移除（webdav.rs:244）', () {
      const raw = 'AnyhowException(PROPFIND 失败:HTTP 405 '
          '地址可能缺少 WebDAV 路径前缀(如 /dav),或服务不支持 PROPFIND. '
          '(https://nas.example.com:5006/dav))';

      final out = sanitizeSyncError(raw);

      expect(out, isNot(contains('https://')));
      expect(out, isNot(contains('nas.example.com')));
      expect(out, isNot(contains('5006')));
      // 状态码与确认过的安全提示必须保留。
      expect(out, contains('405'));
      expect(out, contains('服务不支持该操作'));
    });

    test('同一行拼接的服务端正文（>300 字符分支）整体被丢弃（webdav.rs:230）', () {
      const raw = 'AnyhowException(PROPFIND 失败:HTTP 401 用户名或密码错误'
          '<?xml version="1.0" encoding="utf-8"?>'
          '<d:error xmlns:d="DAV:" xmlns:s="http://sabredav.org/ns">'
          '<s:exception>Sabre\\DAV\\Exception\\NotAuthenticated</s:exception>'
          '<s:message>Username or password does not match</s:message>'
          '<s:href>/dav/internal/private-share/secret-plan.cbz</s:href>'
          '</d:error>';

      final out = sanitizeSyncError(raw);

      // 正文里的敏感内容与内部路径一概不得出现。
      expect(out, isNot(contains('<?xml')));
      expect(out, isNot(contains('sabredav')));
      expect(out, isNot(contains('NotAuthenticated')));
      expect(out, isNot(contains('does not match')));
      expect(out, isNot(contains('internal/private-share')));
      expect(out, isNot(contains('secret-plan')));
      // 可确认的信息保留。
      expect(out, contains('401'));
      expect(out, contains('认证失败'));
    });

    test('同一行拼接的正文（≤300 字符分支）同样被丢弃（webdav.rs:237）', () {
      const raw = 'AnyhowException(PROPFIND 失败:HTTP 404 路径不存在. '
          '请检查地址是否包含完整的 WebDAV 路径(如 /dav)。'
          '<html><body>/mnt/volume1/private/index.html</body></html>)';

      final out = sanitizeSyncError(raw);

      expect(out, isNot(contains('<html')));
      expect(out, isNot(contains('/mnt/volume1')));
      expect(out, isNot(contains('index.html')));
      expect(out, contains('404'));
      expect(out, contains('路径不存在'));
    });

    test('URL 里的 user:pass@ 不得残留', () {
      const raw = 'AnyhowException(无效的 WebDAV URL\n'
          '\n'
          'Caused by:\n'
          '    relative URL with a colon in the first segment: '
          'https://alice:s3cret-token@nas.example.com/dav)';

      final out = sanitizeSyncError(raw);

      expect(out, isNot(contains('alice')));
      expect(out, isNot(contains('s3cret-token')));
      expect(out, isNot(contains('@')));
      expect(out, contains('同步地址格式无效'));
    });
  });

  group('sanitizeSyncError 保留可确认信息', () {
    test('已知 HTTP 状态码映射到固定安全提示', () {
      const cases = <String, String>{
        '401': '认证失败',
        '403': '没有访问权限',
        '404': '路径不存在',
        '429': '请求过于频繁',
        '507': '存储空间不足',
      };
      for (final entry in cases.entries) {
        final out = sanitizeSyncError(
          'AnyhowException(PROPFIND 失败:HTTP ${entry.key} <body>)',
        );
        expect(out, contains(entry.key), reason: 'status ${entry.key}');
        expect(out, contains(entry.value), reason: 'status ${entry.key}');
      }
    });

    test('未知 5xx 归类为服务端错误但仍保留状态码', () {
      final out = sanitizeSyncError(
        'AnyhowException(PROPFIND 失败:HTTP 503 )',
      );
      expect(out, contains('503'));
      expect(out, contains('服务端错误'));
    });

    test('RemoteScanError 的 Debug 形态（adapter.rs:28）', () {
      final out = sanitizeSyncError(
        'AnyhowException(HttpStatus { stage: "range_probe", status: 500 })',
      );
      expect(out, contains('500'));
      expect(out, isNot(contains('HttpStatus')));
      expect(out, isNot(contains('stage:')));
      expect(out, isNot(contains('range_probe')));
    });

    test('TransientNetwork 形态（adapter.rs:12）', () {
      final out = sanitizeSyncError(
        'AnyhowException(TransientNetwork("range_probe_network"))',
      );
      expect(out, contains('同步连接中断'));
      expect(out, isNot(contains('TransientNetwork')));
    });

    test('URL 缺少主机（webdav.rs:163）', () {
      final out = sanitizeSyncError('AnyhowException(URL 缺少主机)');
      expect(out, contains('同步地址缺少主机'));
    });
  });

  group('sanitizeSyncError 安全降级', () {
    test('多行错误不把后续正文写入历史', () {
      const raw = 'AnyhowException(创建 HTTP 客户端失败\n'
          '\n'
          'Caused by:\n'
          '    0: tls handshake failed for api_key=AKIA-SECRET\n'
          '    1: certificate verify failed at /etc/ssl/private/ca.pem';

      final out = sanitizeSyncError(raw);

      expect(out, isNot(contains('\n')));
      expect(out, isNot(contains('Caused by')));
      expect(out, isNot(contains('AKIA-SECRET')));
      expect(out, isNot(contains('/etc/ssl')));
      expect(out, contains('同步客户端初始化失败'));
    });

    test('无法识别的错误一律降级为固定文案，不回显原文', () {
      const raw = 'AnyhowException(WeirdFailure { detail: "user_id=42, '
          'token=abc.def.ghi, path=/srv/private" })';

      final out = sanitizeSyncError(raw);

      expect(out, isNot(contains('WeirdFailure')));
      expect(out, isNot(contains('user_id')));
      expect(out, isNot(contains('abc.def.ghi')));
      expect(out, isNot(contains('/srv/private')));
      expect(out, contains('未识别的错误'));
    });

    test('任意长度输入只产生有界的固定输出', () {
      // 长度上限不来自截断分支（那个分支已删，白名单拼接天然有界），
      // 而是来自“输出只由固定词表拼装”：无论输入多长，输出长度恒定。
      const short = 'AnyhowException(PROPFIND 失败:HTTP 401 用户名或密码错误)';
      final long = 'AnyhowException(PROPFIND 失败:HTTP 401 用户名或密码错误'
          '${'<payload>' * 500})';

      final shortOut = sanitizeSyncError(short);
      final longOut = sanitizeSyncError(long);

      // 输入长度差 4000 字符，输出长度完全一致（19 vs 4019 无法影响输出）。
      expect(longOut.length, shortOut.length);
      expect(long, isNot(equals(short)));
      // 输出远小于输入，且不包含任何原文片段。
      expect(longOut.length, lessThan(80));
      expect(longOut, isNot(contains('<payload>')));
      expect(longOut, contains('401'));
    });

    test('空输入不抛异常', () {
      expect(sanitizeSyncError(''), '');
      expect(sanitizeSyncError('   '), '');
    });

    test('输出始终以固定前缀开头，便于 UI 与历史判读', () {
      final samples = <String>[
        '',
        'AnyhowException(URL 缺少主机)',
        'AnyhowException(PROPFIND 失败:HTTP 401 x)',
        'AnyhowException(Whatever)',
      ];
      for (final raw in samples) {
        final out = sanitizeSyncError(raw);
        if (out.isEmpty) continue;
        expect(out, startsWith('连接同步服务失败'));
      }
    });
  });
}
