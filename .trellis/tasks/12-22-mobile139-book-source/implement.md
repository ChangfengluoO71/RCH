# 实施记录

- 2026-12-22：建立任务，按夸克书源模板实现移动云盘扫码 + 目录/阅读/扫描。

## 已实现（2026-12-22）

- Rust `source/mobile139.rs`：
  - 扫码登录：`getRsaPublicKey`（Mcloud-Sign）→ RSA PKCS1v15 加密随机 16 位 AESKey → 二维码深链 `https://yun.139.com/w/#/qrcLogin?sID=...&dID=...&cType=9` → 每 2s `/user/thirdlogin`（AES-256-CBC 信封 + 签名）→ AES-128-ECB 解出账号/令牌拼成 `Authorization`；状态码 541 等待/548 已扫/542 过期/549 取消/543 等失败/未知码连续 3 次失败；成功后清空 skey/AESKey。
  - 登录态：`pc:account:tokenInfo` 解析账号/到期；临期通过 `tellin/authTokenRefresh.do` 续期并更新 Authorization；续期失败保留未过期旧 token，过期提示重新扫码。
  - 业务：`qryRoutePolicy` 解析个人云动态 host 并缓存；`/file/list` pageCursor 100/页分页；`/file/getDownloadUrl`（cdnUrl 优先）10 分钟短缓存 + 401/403 刷新/重取；Range `bytes=0-0` 探测、Range 流式读、整本 raw 缓存回退；`139.api` 1.5s 限速。
  - 扫码会话保存在 Rust 内存；取消/关闭时清空敏感值；新增 5 个单元测试（签名、状态码、Authorization 解析、AES-ECB 回包、CBC 信封），另有 2 个 `#[ignore]` 真实网络冒烟测试。
- Rust 接入：`api/source.rs` QR/connect/list/open/cover/progress/raw cache；`RemoteSessionClient::Mobile139` 支持 remote_scan/remote folder；`api/cache.rs`、`api/library.rs`、`db/mod.rs`、`remote_scan/persistence.rs`、`catalog_context.rs` 139 分支（根默认 `/`、缓存命名空间 `139|139:{root}|{fileId}`、raw key `139:{root}{fileId}`）。
- Flutter：新 `store/mobile139_session.dart`、`ui/mobile139_qr_scan.dart`；`BookSource.type='139'`（显示「移动云盘」，根默认 `/`）；添加/编辑书源只提供扫码登录 + 选择文件夹（无粘贴框）；复用 `Cloud115FolderPickerDialog`；列表/打开/封面/扫描/详情/封面编辑/AI 超分/阅读器登录失效后重扫均已接入。
- 验证：
  - Rust lib 隔离单线程：610 通过 / 6 忽略（含 2 个移动云盘 live 冒烟） / 0 失败。
  - 真实网络冒烟（`--ignored`）：`getRsaPublicKey` 通过；`qr_start` 生成有效 qrcode（RSA 解析/加密成功）；`qr_poll` 在未扫码时返回等待（thirdlogin 请求/加密/响应解析链路打通）。
  - Flutter 全量：661 通过 / 1 跳过；`flutter analyze --no-pub` 无问题。
  - Windows debug 与 Android x86_64 debug APK 构建成功；Windows DLL 已同步 `rust/target/debug`。

## 待真实账号验证

- 用手机中国移动云盘 App 实际扫码确认登录、自动续期、选择文件夹、浏览/扫描/打开 EPUB/CBZ 阅读与封面；当前没有真实 139 账号凭据，上述链路只验证到未扫码等待态。

## 真实账号验证（2026-12-22，MuMu Android）

- 手机端扫码登录：用户用中国移动云盘 App 扫码确认 → 模拟器移动云盘扫码弹窗自动关闭，添加书源界面显示“已登录，可以继续选择文件夹或直接添加”。
- 保存到相册：点击“保存到相册”成功写入 `/sdcard/Pictures/RCH/rch-115-qr-*.png`（8K PNG，可识别）；成功提示“二维码已保存到相册（相册 RCH）”。
- 选择文件夹：打开文件选择器，列出真实个人云根目录（AI空间/壁纸/我的应用收藏/手机图片/手机备份/手机视频/来自链接分享/漫画 等），进入「漫画」（fileId 回填）并确认，名称自动填「漫画」，根文件夹 ID 自动回填。
- 添加书源：创建「漫画 · #17979345」，打开书源触发远程全量扫描；目录检查 1 个、发现 1 本 128.6MB zip；封面加载成功；打开详情并点“开始阅读”，远端 Range 读取并正常渲染首页。
- 修复：`Cloud115FolderPickerDialog` 标题原先写死“选择 115 漫画文件夹”，现改为可选 title；移动云盘/夸克显示各自名称，115 保持默认。
- 最终回归：Flutter 目标测试 5 通过；analyze 无问题；Windows debug 与 Android debug 重新构建成功（含标题修正）。
