# 独立 Reviewer 复核记录（2026-12-21）

对象：v0.7.1 提交 `1d6a7469b8ef0066f6893a534f0212aab6d4176a`（只读审查干净 worktree `D:/Projects/RCH-v071`；未改文件、未复跑测试）。

结论：**代码 PASS；实机与持久化 UNVERIFIED。**

- Cloud115 D+ 已确认移除：`cloud115_bt_monitor.dart`、`daily_workflow`、`session`、monitor 测试的 blob 与 `d50a6a4` 完全一致；FRB 的 Cloud115 函数表与 `d50a6a4` 相同，只新增 `remote_cover_workers_{active,begin,end_exit_barrier}`；全树无 schedule/abandon/ledger-owner/foreground-projection 符号；EH/115 pending-delete 保留。
- 浮条：默认 bar、非法/缺失回退 bar、bar/circle 持久化、等权平均、任一未知即不确定动画、空闲静态空轨常驻，随 LibraryStore 设置即时生效。
- 退出：Windows 关闭与 Android 根级 PopScope 共用 `didRequestAppExit`，`ExitRequestGate` 去重，native cover 屏障 + 任务准入屏障在确认前保持、取消/失败释放，`prepareForExit` 重取 `activeSnapshot`，flush 失败或发现新活动会恢复 monitor；调用方改用 `tryRegister` 并处理 null。
- 远程扫描停止：native 以 worker 退出 + 同源 cover worker 退出作确认，未确认时 status API 返回 pausing/cancelling，超时/panic 返回错误且 Dart 保留 lease 继续轮询，确认后才释放或置 paused，未确认时拒绝 resume/新代。恢复失败不会被当成已恢复。

## 非阻断风险

- pause/cancel 在 worker 确认前就写入持久层与 config 的 paused/cancelled（展示层遮为 pausing/cancelling）。
- pause 与 listing 完成竞态时 worker 会落成 cancelled。
- 停止超时窗口内崩溃的路径无测试。

## 未验

- Windows 真实进程是否从 exe 同目录加载新 DLL（路径函数+单测只证明意图）。
- MuMu/Windows 端到端退出与停止。
- 完整远程扫描持久化（历史 storage/封面断言与旧源 fingerprint NULL）。
