import 'package:app/src/rust/api/source.dart';
import 'package:app/store/library_store.dart';
import 'package:app/store/models.dart';
import 'package:app/store/remote_scan_coordinator.dart';

/// 只有明确的登录失效错误才触发重新扫码；目录/网络错误不弹二维码。
bool isMobile139AuthExpiredError(Object error) {
  final message = error.toString().toLowerCase();
  return message.contains('移动云盘登录已失效') ||
      message.contains('请重新扫码') ||
      message.contains('移动云盘 api http 401') ||
      message.contains('移动云盘直链未支持 range(http 401)') ||
      message.contains('下载失败:http 401');
}

/// 移动云盘会话缓存（按书源 id），避免每次打开都重新连接。
final Map<String, BigInt> _mobile139Sessions = {};

/// 获取/重连移动云盘书源会话；连接成功后把会话内续期后的 Authorization 回写 DB。
Future<BigInt> mobile139SessionFor(BookSource source) async {
  final cached = _mobile139Sessions[source.id];
  if (cached != null) {
    return cached;
  }
  final root = source.effectiveRootPath;
  final s = await mobile139Connect(
    authorization: source.cookie ?? '',
    rootId: root,
  );
  _mobile139Sessions[source.id] = s.id;
  if (s.authorization.isNotEmpty && s.authorization != source.cookie) {
    source.cookie = s.authorization;
    await LibraryStore.instance.updateSource(source.id, cookie: s.authorization);
  }
  remoteSessionSuccessHub.emit(source, s.id);
  return s.id;
}

/// 添加书源时的验证连接已经拿到 session：直接复用，避免再连一次。
void seedMobile139Session(BookSource source, BigInt sessionId) {
  _mobile139Sessions[source.id] = sessionId;
  remoteSessionSuccessHub.emit(source, sessionId);
}

/// 书源被编辑（登录状态变更）/删除后使会话失效（下次自动重连）。
void clearMobile139Session(String sourceId) {
  _mobile139Sessions.remove(sourceId);
}
