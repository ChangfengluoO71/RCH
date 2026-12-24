# 115 重新登录后封面“暂不可用”恢复

## 根因
- 115 旧会话被顶下线后，封面读取有两类失败：
  - API/鉴权失败 → `blocked/authExpired`；
  - 旧直链 CDN 403“115 直链失效，请重试” → `scan_io_error` 误归为 `Forbidden` → `blocked/forbidden`；适配器未按注释在 403 后失效直链缓存并重取一次。
- `reconcile_cover_compensation_for_source_on` 原先只清除 `authExpired` 且要求 blocked job 的旧 generation 已通过 rebind 绑定新 session；新扫描启动/增量扫描跳过未变目录时旧 generation 无法重绑，旧 blocked 永久保留；`forbidden` 永远不清；`remote_cover_reset_to_current_profile` 也不处理 blocked。
- 另发现 115 扫码等待态返回 `{"code":0,"data":{}}`（缺 `status`），`QrStatusData` 无 `serde(default)`，导致正常等待被报“解析 115 扫码状态失败”。

## 修改
- `api/source.rs`：`scan_error`/`scan_io_error` 将“直链失效”归为 `TransientNetwork("direct_link_expired")`（不落 blocked）；`SessionRemoteAdapter::read_range` 对 115 Cookie 的直链失效先 `invalidate_downurl` 重取一次再重试 Range，仍失败进入有界重试/6h 补偿。
- `remote_scan/cover_store.rs`：`reconcile_cover_compensation_for_source_on` 阻塞解除改为 source 级：只要有绑定当前 session 的 epoch，就把该源所有 blocked（不限旧 generation，同步 variant）、错误码为 `authExpired` 的 job 批量重挂到当前 epoch；115 额外清旧版误写的 `forbidden`；清 error/attempt/lease，bump revision，wake worker；真实非 115 forbidden 保持 blocked。revision bump 优先当前 generation。
- `api/remote_cover.rs`：`remote_cover_reset_to_current_profile` 重排队时也包含 `authExpired` blocked 与 115 的 legacy `forbidden` blocked。
- `source/cloud115.rs`：`QrStatusData.status` 加 `#[serde(default)]`（等待态缺省 0）。

## 验证
- Rust lib（隔离 APPDATA）626 通过 / 6 忽略；新增 `expired_115_direct_link_is_transient_not_forbidden`、`web_qr_status_accepts_empty_data_while_waiting`；集成分支新增 `session_ready_clears_and_rebinds_blocks_from_older_generations`、`non_115_forbidden_blocks_stay_blocked_on_session_ready`。
- 集成契约：compensation 17、reconcile_wake 1、progress 8、nested_wake 5、revision 12、stream 10、remote_scan 18 全部通过。
- MuMu 实测：DB 预先模拟 7 个旧 generation blocked（3 个 115 forbidden + 4 个 authExpired，同步 variant blocked；可用从 316 降到 311）；用真实 115 扫码重新登录后：
  - `cover_reconcile source=115_... cleared=7 created=0 truncated=false`；
  - 全量扫描完成（354 本，多发现 1 本），blocked 0；7 个模拟项全部回到 ready（其中 2 个原 failed 也恢复），封面可用 319/354，失败 35；
  - 扫码等待态不再报解析失败；二维码登录成功。
  - 数据库备份与对比见 `feedback/coverfix/`。
