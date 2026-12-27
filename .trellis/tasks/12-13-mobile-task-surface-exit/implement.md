# 实施计划

用户已明确批准本范围实施。1. 审计注册表、Android 返回及 Windows 关闭、设置持久化；2. 先加入聚合、空闲、样式、回退和退出测试，确认失败；3. 实现常驻光条与圆形、点击详情，设置与持久化；4. 实现双平台真实工作退出判断，保留生命周期安全；5. 运行定向测试、Flutter analyze/test，条件允许实测 Android 和 Windows；6. 检查差异、风险和其他改动，不提交。不同任务源需要正确区分活动和持久监控记录，非确定性未覆盖问题必须说明。

## 远程扫描追加实施
先写可控阻塞 worker 与 Dart coordinator 回归，证明发出暂停/取消但未停止时仍活动；设计 native 线程终结标记、请求转态和超时，按 job/generation 隔离；实现后验证完成、错误、超时、重复请求及新旧任务竞态，运行 Flutter 和 Rust 定向测试、analyze、平台路径验证，不提交。

本轮补充：暂停/取消请求等待实际 worker 与同源已跟踪封面 worker 结束，10 秒超时、异常或未确认时保持活动；恢复失败后不能把 pausing/cancelling 误判为已恢复。MuMu 隔离包的 WebDAV 阻塞扫描集成测试验证暂停确认前活动、释放请求并停止后不活动。独立完整扫描用例在提交扫描结果阶段返回 storage，根因未明，不能据此认定完整远程扫描或持久化已通过。原生退出实测与测试宿主结果必须分别报告。

后续隔离复测：MuMu 与 Windows 测试宿主均验证真实原生桥接的暂停、取消 10 秒超时及 worker 释放后的终态；Windows 测试必须显式指定新构建 DLL，否则从项目工作目录加载旧 release DLL。新鲜 Android 隔离库完整 WebDAV 扫描返回 complete，但另一个封面 UI 断言失败；原 degraded/storage 不再现，底层错误未捕获。隔离数据另暴露旧源 fingerprint NULL 导致 upsert 报错，尚不能证明与原 storage 是同一原因；不应当作本项回归擅自修改。

加载路径补救：Windows 真实应用入口原从项目工作目录加载旧 DLL，导致本任务原生停止契约无法生效；改为显式加载可执行文件同目录 DLL，缺失即报错，不静默回退旧版。真实隔离应用进程模块与不带加载器环境变量的 Windows 停止协议测试需分别验证。封面初始断言的夹具实证在挂卡片前 durable 已 ready；基线扫描也先消费封面再标 complete，此断言的前提不成立，不能据此判为本次回归或证明 StreamSink 传播。

REV P2 修订：panic 退出和正常退出都表示线程不再运行，但暂停/取消调用仍返回 panic 失败；同源封面 worker 在运行时继续显示活动，全部退出后呈现 failed/workerPanic，释放退出租约，持久化队列计数不得使该终态永久活动。恢复时在安全门通过后将残留 Running 状态恢复为 interrupted，再进入新代路径；新增 native 和 Dart 红绿回归，完成后交 REV 复审。

## 2026-12-21 v0.7.1 收口记录

- v0.7.1 提交包含该任务的浮条/圆形样式、退出屏障与提示、远程扫描停止确认、Windows 同目录 DLL 加载路径，并移除了未提交的 Cloud115 D+ 相关联动；Cloud115 Monitor 使用 d50a6a4 基线实现（`isPolling`、`stopForExit`、`refreshSummary`）。
- 本轮自动化：`long_task_registry`、`long_task_surface`、`exit_work_dialog`、`remote_scan_coordinator`、`remote_scan_status`、`eh_daily_result_retention`、`task_exit_surface_regression`、`native_library_path` 等均通过；Rust lib 隔离套件 600 通过 / 4 忽略 / 0 失败；`flutter analyze` 无问题。
- 仍未闭合（文档记录，不改写为通过）：最新版远程扫描停止契约的最终独立 Reviewer 复审结论未归档；完整远程扫描持久化此前在隔离用例中出现过的 storage/封面断言与旧源 fingerprint NULL 属历史夹具现象，后续新鲜扫描返回 complete；Windows 真实应用进程模块加载与最终版 MuMu/Windows 端到端退出、停止协议仍未重测。设备/真机项保持待办。
## 2026-12-21 独立复核

- 独立 Reviewer：代码 PASS；实机与持久化 UNVERIFIED。详见 `review.md`（含三个非阻断停止竞态风险与 Windows/MuMu 未验项）。
