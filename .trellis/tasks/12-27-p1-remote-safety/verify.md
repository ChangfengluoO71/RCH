# 验证证据（2026-12-28，v6 最终快照；第六轮独立复审 PASS，仅限隔离自动化范围）

范围：仅隔离运行；未触碰真实用户数据/凭据/MuMu。基线 HEAD `2a53464c27bfced4af5f96caa15405de4d8cc049`，全部改动在工作树未提交。设计见 [p2-design.md](p2-design.md)，实施与各轮复审修复见 [implement.md](implement.md) §6-§10 与 [review.md](review.md)。

## 环境

- `APPDATA=D:\rch-p2-home\appdata`、`LOCALAPPDATA=D:\rch-p2-home\localappdata`、`TEMP=TMP=D:\rch-p2-home\temp`
- `CARGO_TARGET_DIR=D:\rch-p2-target`（独立 target，不写入仓库 target）；`CARGO_NET_OFFLINE=true`；cargo `--locked --offline -j 1 -- --test-threads=1`
- Flutter：`PUB_CACHE=C:\Users\cfl\AppData\Local\Pub\Cache`（只读缓存，先 `flutter pub get --offline` 生成 .dart_tool）；APPDATA/LOCALAPPDATA/TEMP/TMP 同上隔离
- 假夸克：任务自有 `run_ffi_smoke.py` 强制覆盖并校验隔离目录后才建目录，仅绑定 `127.0.0.1:0`，假 cookie `__puus=ffi`；Rust e2e 自有 127.0.0.1:0 假源与 `__puus=e2e`。

## 结果汇总（v6，第五轮复审证据缺口修复后）

| 验证 | 结果 |
|---|---|
| Rust lib + 全部集成 target 串行（`cargo test --tests --locked --offline -j 1 -- --test-threads=1`） | **828 passed / 0 failed / 7 ignored / 12 filtered**（30 个 result：lib 655 passed/6 ignored；`remote_scan_contract` 19；`remote_scan_p1_contract` 22 passed/1 ignored；`remote_directory_view_contract` 4 等）；日志 `/tmp/rch-itest-v6.log` |
| 假夸克多页端到端（ignored 单独进程，`RCH_E2E_QUARK_BOOKS=500 RCH_QUARK_PAGE_SIZE=10 RCH_QUARK_API_INTERVAL_SECS=0`） | **通过 40.14s**（500 本/50 页/两轮扫描，第二轮注入 429 后完成，generation 2、ENUMERATED；indexed=500 仅由第一轮 n>100 分支断言，第二轮只断言完成态/来源状态/generation）；日志 `/tmp/rch-e2e-v6.log` |
| Flutter analyze（`flutter analyze --no-pub`） | No issues found（15.8s）；日志 `/tmp/rch-analyze-v6.log` |
| Flutter 全量测试 + 真实 DLL FFI smoke（`run_ffi_smoke.py --all`，RCH_RUST_LIB_PATH 指向隔离 DLL） | **676 passed / 1 skipped / 0 failed**；唯一 skip 是 `folder_snapshot_store_test.dart`（按默认文件名查找 DLL 未命中，非三份 FFI smoke）；含 EH Daily rules、EH manifest、remote scan 两轮含 429 三份真实 FFI smoke；日志 `/tmp/rch-flutter-v6.log` |

## 产物与源码指纹（sha256，v6）

- 隔离 debug DLL：`D:\rch-p2-target\debug\rust_lib_app.dll` = `e7c23c2f78afe1ca2ef473c31a12da464af5c10142744cc374e34e46b3535f37`
- `app/rust/src/remote_scan/persistence.rs` = `c875c48faace07a182345fe2453808fa8635ae0ccacad9a6f5aed9510faec509`
- `app/rust/src/remote_scan/engine.rs` = `a69bc848404c6abc9c792d9976b1afa5fadf6973cdaa6c882dcf568701026954`
- `app/rust/src/api/remote_scan.rs` = `a01cf63103532eee14780a7d5edb65e9c304365b694b6e975b9566c3b3e2b022`
- `app/rust/src/api/library.rs` = `139700771980329edfd6280e614d1c015270aa804773b9fae1457813a9b7e164`
- `app/rust/src/remote_scan/catalog.rs` = `5dd56566a565a553fc38925de12c44ff4940009493871957bba1247fc61e374f`
- `app/rust/tests/remote_scan_p1_contract.rs` = `5860ab0cdff4ea498b3c102f5cf7537743eaf29f6d7b503fd7b39bd74d227f59`
- `app/rust/tests/remote_scan_contract.rs` = `1a64ccb6627516acc8fc6078c7ccf303d8ce4c53cd77565f07d05db7bc1d0764`
- `app/rust/tests/remote_directory_view_contract.rs` = `c63ef662e2081ad16cbb6587dd94435dfe1d48c74d29d85d921f1ff889d10af9`
- Dart FFI smoke：`app/test/eh_daily_rules_ffi_smoke_test.dart` = `ebfe6ccb3037b044dc109eef91a31c685280c93aa0963eae4148283ad9bd7080`；`app/test/eh_subscription_manifest_ffi_smoke_test.dart` = `c0cb260ce44140ed3087fb019684314a4df1e70f7cd43222b88f82aa463f4c0d`；`app/test/remote_scan_ffi_smoke_test.dart` = `b1898a02c9acb1c1d21a95f433361f43c1e98b680f1711d713ef612f94957e40`
- 任务自有假源 runner `.trellis/tasks/12-27-p1-remote-safety/run_ffi_smoke.py` = `bddc9c7033a1514651ff85cb4c5acc1a062395fe02ab2e239f2ffc5d389644e7`

## 本轮新增/强化的关键回归测试

- `worker_failure_decision_only_directory_scoped_errors_become_partial`：仅 5 类 directory-scoped → Partial；Provider/Unsupported/RangeUnavailable/Io/Cancelled/RateLimited/Transient/Unauthorized → Interrupted；Ok → Complete。
- `worker_non_directory_errors_keep_progress_or_empty_root_and_resume_without_partial`：实际调用 worker 使用的 `finalize_worker_outcome`，3 类错误 × 有/无 progress：内存 degraded+error_code、jobs 保留、DTO degraded/source_state 空/failed_directories=0/discovery=false、DB interrupted+PAUSED、无 failed、pages/progress/preview 精确保留 (1,1,1)/(0,0,0)、stage=0 未进入 finalize、显式 finalize 被拒、旋转 epoch 后前沿恢复原根/cursor。
- 扩展 `failed_directory_cleanup_escapes_like_and_bumps_view_revision`：/foo_bar 对 /foo/bar、/Foo_bar 大小写、/pct%dir 对 /pctXdir、materialize_preview_listing；notify（wake_decided_count）恰 1 次、view_revision 增长。
- 既有回归：R1 opaque 嵌套重建、R2 部分页后永久失败 PARTIAL、暂停→丢 job→取消、waiting_retry 清除、页事务故障注入回滚、崩溃 cursor 恢复、非权威 proof=0、copy preview、迁移一次性/原型清理等全部通过。

## Ignored / 过滤 / NOT_RUN（不得算 PASS）

- lib ignored 6：generate_sample_cbz、eh_tag_translation upstream_update_path_works、mobile139 两个 live_qr 网络 smoke、webdav 真实探测、bench_pipeline_100k；`remote_scan_p1_contract::e2e_fake_quark` 默认 ignored，已上表显式单独进程通过。
- `eh_daily_multiprocess` 三个二进制各 4 个过滤（共 12 filtered）→ NOT_RUN。
- 10,000 / 100,000 条规模端到端、真实 Android/MuMu/Windows 安装包、115/夸克/139/Baidu 真实账号与真实 opaque 深层目录、真实 kill -9/断电、429 后 worker 退出由 recover_due 自动恢复端到端、E2E `saw_waiting` 强断言（当前 429 由引擎内部重试消化，未证明进入 WAITING_RETRY/recover_due）：**NOT_RUN**。
- P1/FFI 独立复审子代理因账户配额失败，未形成独立结论（P1 本轮由主代理复核并加严 contract 断言）。第六轮独立只读复审见 [review.md](review.md)。
