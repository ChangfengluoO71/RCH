用户要求暂停。未提交。Windows Release 构建成功（中间快照），阅读器70项通过；同步入口冻结，串行隔离验证见 protocol。Android storage/rust.log 三项失败待复核，未验 APK；atomic 可能仅有红测。下一步先核实各子目录状态和工作树，再串行隔离验证。

2026-12-29 继续：Android 迁移测试已修复并通过 3/3；READY 完整性检查与 admission receipt 恢复边界已加固。继续处理数据库 P0：记录、元数据、设置、标签及标签关联删除现已统一事务封装，失败墓碑写入会回滚。验证 cargo test --lib db::tests：52/52 通过；focused atomic_delete：1/1 通过。未提交。

2026-12-29 后续：退出保存/同步保护测试通过（library_exit_flush、sync_write_hold）；扫描恢复、退出对话框、桌面退出行为及 session hub 相关 Flutter 回归共 51 项通过。仍未完成 Android 真机/Release 迁移验收、真实远端同步验收及发布候选矩阵。

2026-12-29 Android Release：flutter build apk --release 成功，构建 armv7、aarch64、x86_64 原生 Rust，产物 app-release.apk 约 150.1MB。该结果证明 Release 构建链可用，但尚未证明真机安装、升级迁移、清缓存恢复或低空间场景。

2026-12-29 Round 2：adb devices 未发现可用 Android 设备，无法执行安装/迁移/清缓存真机验收；退出与扫描相关 Dart 静态分析通过（5 items, no issues）。Android 真机验证保持 UNVERIFIED，未放行。

2026-12-29 Round 3：Flutter 同步/扫描契约回归 35 passed、1 skipped（FFI smoke 需 RCH_QUARK_API_BASE）；Rust sync 模块 60 passed、1 ignored。未连接真实远端服务，真实同步和 FFI smoke 仍未验收。

2026-12-29 Round 4：阅读器、退出保存、桌面退出和退出对话框联合回归 63 passed、0 failed。阅读器 widget/GUI 相关自动化继续通过；真机阅读矩阵和 Android 迁移仍未验证。

2026-12-29 Round 5：Rust 数据库与 Android 核心回归 cargo test --lib db:: -- --test-threads=1：55 passed、0 failed。包括 3 项 Android 迁移、原子删除、旧 schema 兼容和同步支撑数据库测试。

2026-12-29 Round 7：再次检查 adb devices 仍为空；确认本机 OpenList HTTP 服务在 127.0.0.1:5244 响应，但 MuMu 尚未连接，Android 与真实 WebDAV 端到端验收仍未执行。

2026-12-29 Round 8：OpenList WebDAV 端点 http://127.0.0.1:5244/dav/ 通过 OPTIONS 返回 DAV 1/2 和 WebDAV 方法；但 adb devices 仍为空，尚未在应用内配置并验证真实漫画书源。

2026-12-29 Round 11：按用户要求启动 MuMu，启动首个 Android 15 实例后通过 adb connect 127.0.0.1:16384 成功上线设备；安装 app-release.apk 成功（157436278 bytes），启动 com.rch.reader 成功，ActivityTaskManager 报告 MainActivity fully drawn。已完成安装/启动证据，但旧库迁移、清缓存恢复、WebDAV 书源和真机阅读矩阵仍未执行。

2026-12-29 Round 11 补充：MuMu Android 实例当前可见并运行，RCH 包名为 com.rch.reader，Release 包 versionName 显示 0.7.7；MuMuNxDevice 的应用访问授权再次超时，因此未能读取模拟器窗口或通过 CUA 操作应用界面。

2026-12-29 Round 12：发现 Release 包仍为 0.7.7，已将 app/pubspec.yaml 更新为 0.7.8+100708，并同步更新 app/android/local.properties。重建 Release APK、重新安装到 127.0.0.1:16384 后确认 versionName=0.7.8、versionCode=100708；强停重启后 MainActivity fully drawn。

2026-12-29 Round 13：复核 v0.7.8 进程仍在运行，启动日志无 FATAL EXCEPTION/AndroidRuntime 崩溃；ActivityTaskManager 记录 MainActivity fully drawn。MuMuNxDevice 窗口访问授权仍超时，尚未操作应用界面配置 WebDAV。

2026-12-29 用户授权后：成功获取 MuMu Android 窗口并操作 RCH。已添加 WebDAV 书源 OpenList Comic，地址为本机 OpenList 的 Android 网关地址，界面显示该书源 239 本漫画。进入 /dav/ 后实际扫描持续进行，已发现 2181 本、封面可用 103 本；打开 /dav/日漫/ 看到真实漫画条目，进入详情并成功加载第一张真实远程页面，阅读器显示 1/67。说明 WebDAV 连接、远程索引、详情和页面读取端到端已打通。扫描期间有 1 个目录失败，完整扫描仍未结束。

2026-12-29 Round 15：强停并重启 v0.7.8 后，最近阅读保留远程漫画及“读到第2页/看过1次”；书源页显示 OpenList Comic 仍存在并更新为 2175 本漫画。证明远程书源配置和阅读进度在强停重开后持久化。全量扫描最终仍有目录失败/部分未完成，未标记为 100% 覆盖。

2026-12-29 Round 16：MuMu 数据分区 /data 与 /sdcard 均显示 2.8G 总容量、约 1.9G 可用；未执行破坏性清缓存操作。清缓存、迁移中断和低空间仍保持未验证。

2026-12-29 Round 17：尝试执行 Android 仅缓存清理命令时命令超时，未将其视为成功；随后手动重启 RCH，MainActivity fully drawn，最近阅读仍保留远程漫画及第2页/1次进度。缓存清理效果无法独立证明，因此仍标记 UNVERIFIED。

第19轮：MuMu Android 15 系统设置清除缓存 510 MB → 0 B，用户数据 164 MB 不变；强停重开后第2页/1次，两源284与2175。未验证收藏、同步基线或历史正式包升级。原生扫描停止契约串行9/9，Android 主机迁移5/5（新增中断后原库缺失保护备份、无收据目标与 JSON 共存拒绝）；不等同设备断电或低空间。

2026-12-29 Android Studio AVD：将 SDK、命令行工具、API35 system image、emulator 和 AVD 数据安装到 D:/Android；创建 rch-phone-api35（emulator-5554，1080x2400，420 DPI）与 rch-tablet-api35（emulator-5556，2560x1800，320 DPI）。两个 Android 15 AVD 均成功安装 v0.7.8 并确认 MainActivity fully drawn。此方案不占用 C 盘 SDK/AVD 数据，后续作为主验证环境。

2026-12-29 Android Studio AVD 主验收：D:/Android SDK/AVD 已启用；手机 emulator-5554（API35 1080x2400/420）和平板 emulator-5556（API35 2560x1800/320）均安装 v0.7.8 并 fully drawn。手机 v071_acceptance_probe 集成探针可复现：C/E/F 主要项通过，A 长条、B AI 超分、D EH 扫描失败（D 为 No element），E-4 按设计 SKIP；不将该探针标为整体通过。