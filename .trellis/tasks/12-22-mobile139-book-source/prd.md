# 移动云盘（139 网盘）云端书源

## 目标

- 新增书源类型 `139`（显示「移动云盘」），只读接入个人云 `personal_new`。
- 登录：手机中国移动云盘 App 扫码登录（网页版私有扫码协议），不弹浏览器，不提供粘贴 Authorization 兜底。
- 凭据自动续期，登录态写入本地凭据保险库。
- 选择文件夹：复用现有 Cloud115FolderPickerDialog，列 `/file/list` 的 folder fileId 并填根文件夹 ID；根目录默认 `/`。
- 完整接入：列目录、分支/扫描（remote_scan）、Range 流式阅读（ByteSource）、封面缩略图、书源浏览/详情/随机阅读/书源编辑。
- 直链 `/file/getDownloadUrl` 短 TTL 缓存，Range `bytes=0-0` 探测；非 206 回退 raw 缓存；403/过期重取一次。

## 验收

- 添加书源选中「移动云盘」→ 扫码登录成功自动拿到 Authorization → 选择文件夹 → 建立书源。
- 浏览器/书源页可列目录、扫描发现图书、显示封面；可打开 EPUB/CBZ 阅读并正常翻页。
- 扫码状态（等待/已扫/过期/取消/失败）、取消与重试；续期成功写回；续期失败提示重新扫码。
- 回归：flutter analyze、Flutter 全量测试、Rust 隔离测试、Windows/Android 构建。
