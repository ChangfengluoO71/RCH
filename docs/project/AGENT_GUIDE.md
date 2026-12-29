# RCH Agent 快速索引

本文是 Agent/模型进入项目后的最短路径。它不替代源码、Trellis 或验收证据；当文档和代码冲突时，以当前代码、测试和 `docs/project/CURRENT_STATE.md` 为准。

## 0. 先看什么

1. `AGENTS.md`：项目规则与 Trellis 入口。
2. `docs/project/CURRENT_STATE.md`：当前版本、PASS/NOT_RUN、发布边界。
3. `docs/project/NEXT_PLAN_v0.7.8.md`：下一阶段顺序、依赖和停止条件。
4. `.trellis/tasks/`：任务 PRD、设计、测试和证据。
5. `audit071/roadmap.md`：产品路线和原始审计证据；其中图片、压缩包和本地样本不是全部都应提交。

## 1. 目录到职责

| 目标 | 首选入口 | 代码边界 |
|---|---|---|
| Flutter 启动/退出 | `app/lib/main.dart` | AppLifecycle、退出 barrier、托盘 |
| 设置/阅读记录 | `app/lib/store/library_store.dart` | 保存队列、设置、阅读记录 |
| 扫描协调 | `app/lib/store/remote_scan_coordinator.dart` | 代次、暂停、恢复、状态投影 |
| 长任务 UI | `app/lib/ui/long_task_surface.dart` | 任务条、Semantics、退出展示 |
| 阅读器 | `app/lib/ui/reader_page.dart` | 页序、双页、续读、模式切换 |
| SQLite | `app/rust/src/db/mod.rs` | schema、删除、墓碑、事务 |
| Android admission | `app/rust/src/db/android.rs` | 持久库迁移、WAL、READY、恢复副本 |
| 同步 | `app/rust/src/sync/` + `app/lib/store/sync_engine.dart` | 快照、merge、保护入口、历史 |
| 远程扫描 | `app/rust/src/remote_scan/` + `app/lib/store/remote_scan_coordinator.dart` | page progress、fencing、恢复 |

## 2. 任务工作流

```text
读取 CURRENT_STATE → 选 Trellis task → 读 PRD/design/implement
→ 先跑相关回归 → 最小改动 → 独立 review → 记录证据 → 再提交
```

不要把 `planning` 或 `in_progress` 当成功证据；必须写出测试命令、结果、未测边界。

## 3. 常用命令

```bash
# Flutter
cd app
flutter analyze --no-pub
flutter test --no-pub

# Rust
cd rust
cargo test --lib -- --test-threads=1
cargo test --lib db::android -- --test-threads=1

# Android Studio AVD（SDK/AVD 在 D 盘时显式设置）
set ANDROID_SDK_ROOT=D:\Android\sdk
set ANDROID_HOME=D:\Android\sdk
set ANDROID_AVD_HOME=D:\Android\avd
D:\Android\sdk\emulator\emulator.exe -list-avds
```

## 4. 验收口径

- `PASS`：有当前命令/日志/截图或真实运行证据。
- `NOT_RUN`：没有运行，不能用相邻测试替代。
- `UNVERIFIED`：自动化或 AVD 通过，但真实设备/provider 尚未验证。
- 真实手机、真实云服务、低空间、强杀恢复、正式签名包必须单独记录。
- 不要把 OpenList 中非漫画、过期或不可连接的挂载内容算入漫画覆盖率。

## 5. 提交前检查

- `git status`：不提交 `.trellis/workspace/`、构建物、临时脚本和大体积审计样本，除非明确需要。
- `git diff --check`：已有历史空白问题要区分本次新增。
- 版本号一致：`app/pubspec.yaml`、Android 配置、README、release notes。
- 发布前保留未测清单，禁止用 AVD 代替真实硬件结论。
