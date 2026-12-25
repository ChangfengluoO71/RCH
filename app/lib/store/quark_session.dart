import 'package:app/src/rust/api/source.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/store/remote_scan_coordinator.dart';

/// True only for errors that mean the Quark account cookie needs to be
/// authenticated again. File-not-found and catalog-route failures must not
/// send the user through QR login.
bool isQuarkCookieExpiredError(Object error) {
  final message = error.toString().toLowerCase();
  return message.contains('登录状态失效') ||
      message.contains('请重新粘贴夸克 cookie') ||
      message.contains('夸克 api http 401') ||
      message.contains('夸克 api 错误(401)') ||
      message.contains('夸克 api 错误(4000)') ||
      message.contains('夸克直链未支持 range(http 401)') ||
      message.contains('下载失败:http 401');
}

/// 夸克网盘会话缓存（按书源 id），避免每次打开都重新连接。
final Map<String, BigInt> _quarkSessions = {};

/// 获取/重连夸克网盘书源会话；连接成功后把会话内续期后的 cookie 回写 DB。
Future<BigInt> quarkSessionFor(BookSource source) async {
  final cached = _quarkSessions[source.id];
  if (cached != null) {
    return cached;
  }
  final s = await quarkConnect(
    cookie: source.cookie ?? '',
    rootId: source.rootId ?? '0',
  );
  _quarkSessions[source.id] = s.id;
  if (s.cookie.isNotEmpty && s.cookie != source.cookie) {
    source.cookie = s.cookie;
    await LibraryStore.instance.updateSource(source.id, cookie: s.cookie);
  }
  remoteSessionSuccessHub.emit(source, s.id);
  return s.id;
}

/// 添加书源时的验证连接已经拿到 session：直接复用，避免再连一次。
void seedQuarkSession(BookSource source, BigInt sessionId) {
  _quarkSessions[source.id] = sessionId;
  remoteSessionSuccessHub.emit(source, sessionId);
}

/// 书源被编辑（Cookie 变更）/删除后使会话失效（下次自动重连）。
void clearQuarkSession(String sourceId) {
  _quarkSessions.remove(sourceId);
}
