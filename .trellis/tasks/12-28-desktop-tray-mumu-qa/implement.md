# 实施与验证记录（2026-12-28）

## 桌面退出行为与系统托盘（已实施）
- AppSettings 新增 desktopExitBehavior：''=首次退出询问 / tray / exit；toJson/fromJson 校验并兼容旧数据。
- Windows 设置「外观与布局」新增「退出行为」两项 ChoiceChip 与说明（settings-desktop-exit-tray/exit）。
- 首次退出弹 DesktopExitBehaviorDialog（退出到托盘 / 直接退出 / 取消），选择持久化；选择托盘时不进入退出屏障，直接隐藏到托盘，后台任务继续；直接退出沿用原有活动任务确认/暂停流程。
- Windows runner 新增 rch/desktop_tray 通道 + Shell_NotifyIconW 托盘：hideToTray 先创建托盘图标再 SW_HIDE，失败返回 false 保持窗口可见；左键/双击恢复；右键菜单“显示主窗口/退出 RCH”；托盘退出先显示窗口并经 trayExitRequested→requestClose→WM_CLOSE→真实 didRequestAppExit 流程，保留活动任务保护。
- 验证：flutter analyze 无问题；新增 desktop_exit_behavior_test.dart 7 passed；全量 flutter test（隔离环境+新 DLL+fake quark runner）683 passed / 1 skipped；flutter build windows --debug 成功（app/build/windows/x64/runner/Debug/RCH.exe）。桌面运行时隔离启动 RCH.exe（APPDATA/LOCALAPPDATA/TEMP=D:\rch-desktop-smoke\*），发送 WM_CLOSE 后进程仍存活且窗口可见（首次退出拦截生效）；未做人工点击托盘选择/托盘菜单实拍（CUA 授权超时，NOT_RUN）。

## Android 更新与 MuMu 验证（已完成核查；搜索项 FAIL，详见下）
- 构建：flutter build apk --debug --target-platform android-x64 --no-pub，产出 app/build/app/outputs/flutter-apk/app-debug.apk（184,419,457 bytes，sha256 bc76fbd38ca2aed53cdf0d8442c865dfa55dce54e4e79ba2500ca264a48485e6，Android Debug 证书，版本 0.7.6+100706）。
- 安装前发现旧装 app 签名不同；已用 run-as tar 备份全量旧 app 数据到 /tmp/rch-mumu-app-backup.tar（125MB），uninstall 后安装新包并 restore，旧数据保留（quark 源 1 个、library_index 587 行、284 本书离线索引、最近阅读记录保留）。
- 基础验证：版本 0.7.6/100706 启动正常；拒绝所有文件权限后进入主页；设置→缓存与存储→清空全部缓存成功（磁盘占用 6.4MB→0.0MB，数据库仍在）；书源页显示 1 个书源 284 本；离线状态可浏览 284 本；强制停止后重启主页与数据保持；无应用 FATAL/Unhandled 异常（logcat 的 SIGSEGV 属 uiautomator Shutdown thread，不是 app）。
- 凭据恢复过程：旧密文因卸载重装丢失 Android Keystore 旧密钥（VERIFICATION_FAILED），恢复密文后新 Cookie 无法写入。用户于 12:35 左右在 MuMu 中通过夸克扫码重新登录后，应用内存中获得新会话但 vault.put 仍因旧密文无法解密而失败。处理：将失效密文改名保留为 files/rch_credentials_v1.enc.orphaned-20261228（原备份仍在 /tmp/rch-mumu-app-backup.tar），通过点击已选中的深色主题触发幂等保存，新 Cookie 成功写入新 Keystore 密钥加密的 rch_credentials_v1.enc（1147 bytes）；之后重启不再出现 credential vault migration failed / 401。未修改应用源码。

### 夸克书源在线全链路实测（MuMu Android 15 / x86_64，2026-12-28 12:35–12:49）
- PASS 在线重连与全量扫描：重启后打开现有夸克书源「漫画」不再弹连接失败；DB remote_scan_state status=Succeeded/mode=Snapshot/generation=4，remote_scan_run state=ENUMERATED，remote_listing_state 8 个目录 listing_complete=1，已发现 284 本，library_index 587 行（15 dir + 572 file）。UI 状态「漫画：本轮扫描结束，未验证全量一致性（全量扫描）」「目录：已检查 8 个，已发现 284 本」。注意 ENUMERATED 是产品定义的非“已验证完整”状态，不是扫描失败。
- PASS 封面按需恢复：清空缓存后 9/284 可用、等待 273；进入漫画目录并向下滚动后，可见项封面从远程重新取回，磁盘 .cover-v2 从 9 增长到 26（约 163,208 bytes/张），UI 最终「封面：可用 26 / 共 284 本，等待 256，进行中 0，失败 2」。剩余 256 为按需加载（未滚动到全部 284 本，不是全部失败）。2 个失败任务 error_code=cover_size_missing：025 救赎之心.pdf、9.epub。
- PASS 在线随机：主页「随机一本」直接打开远程书《029 殊色凋零》，Reader 显示「029 殊色凋零 (1 / 4)」，4 页缓存 0..3.bin 共约 34.9MB，截图像素出现正文内容带（x≈384–515，亮像素 73,546），加载完成后正常显示。
- PASS 流式阅读：书源目录→《001 妖刀浩劫.pdf》详情→开始阅读，Reader「001 妖刀浩劫 (1 / 4)」；缓存页 0..3.bin（7.4MB/11.4MB/11.8MB/9.3MB，共约 39.9MB），截图正文亮像素 85,771；滑动翻页后页标显示「(2 / 4)」，截图像素差 205,391 像素、亮像素 143,508，确认第 2 页渲染；返回后主页记录“读到第 2 页 · 看过 1 次”。
- PASS 阅读记录与重启持久化：最终 force-stop 重启后主页仍显示上次阅读《029 殊色凋零.pdf》读到第 1 页、阅读历史《001 妖刀浩劫.pdf》读到 2 页、9.epub；打开书源直接进入在线目录（封面计数 26/284 保留）；logcat 无 vault/401/FATAL 错误；新 vault 保留在 files/rch_credentials_v1.enc（1147 bytes，仅本机 MuMu 应用私有目录）。
- FAIL 跨书源搜索：主页搜索范围→跨书源搜索，空查询和查询“001”均显示「0 本 / 没有匹配的漫画」。原因定位：Rust app/rust/src/api/library.rs build_book_query 的 `ORDER BY title COLLATE NOCASE` 在 JOIN book_metas m 和 read_records r（两者都有 title 列）后产生 SQLite 错误 `ambiguous column name: title`；已在拉取的同一 DB 上复现该错误，将 ORDER BY 改为 COALESCE(m.title, li.name) 后同一查询可返回结果；该行在 HEAD 已存在，不是本次桌面改动引入。GlobalSearchResults 的 catch 静默吞掉异常所以 UI 只显示 0 本。对照：搜索范围→筛选最近阅读，输入“001”可正确筛出《001 妖刀浩劫.pdf》；正文阅读/目录不依赖该 SQL，已 PASS。本次只做核查未改源码。
- 115 未触碰：DB book_sources 仅 1 行 type=quark id=quark_1798175700463 name=漫画 deleted=0；cloud115_bt_monitor_run/task_monitor/task_event 均 0 行；未新增或修改 115 书源。
- NOT_RUN：未滚完 284 本以确认全部封面（仅验证按需恢复，余 256 本等待）；未验证 115、Android 平板布局；桌面端人工点击托盘选项/托盘菜单 GUI 实拍仍 NOT_RUN（CUA 授权超时）。

## 后续修复：跨书源搜索（18:45–18:57）
- 已将上述 FAIL 根因修复为 `ORDER BY COALESCE(m.title, li.name) COLLATE NOCASE`，新增 Rust 回归测试（修复前复现 ambiguous、修复后 api::library::tests 5 passed）；重编 Android APK 并 `adb install -r` 覆盖安装到 MuMu（凭据/数据保留）。实测跨书源搜索空查询 100 本（首页）、查询 001 返回 5 本含《001 妖刀浩劫.pdf》。详见同目录 search-fix.md。
