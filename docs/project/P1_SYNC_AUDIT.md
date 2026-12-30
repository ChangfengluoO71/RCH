# P1 同步并发安全审计

## 当前事实

- `Manifest` 使用不可变 revision 文件名；未变化实体沿用当前 manifest 引用。
- `upload_state` 先读取 manifest，再比较 `expected_revision`，上传变化实体，最后覆盖 manifest。
- 代码已有 revision 冲突错误、空状态文件拒绝、缺行保护和 `sync_history` 阶段失败记录。
- 但当前 WebDAV CAS 是“读取后比较再写入”的应用层检查，不是服务器原生 If-Match/条件 PUT；两个客户端可以在检查后同时覆盖 manifest。

## P1 决策

在未提供服务器条件写能力前，不把当前逻辑称为并发安全。保持同步保护边界：对不支持条件提交的服务默认停写；revision 冲突必须重新拉取/合并，禁止盲目重试覆盖。

## 最小交付顺序

1. 探测并记录 WebDAV 服务是否支持条件写（ETag/If-Match 或等价不可变上传）。
2. 支持条件写的服务才开启双向发布；不支持者保持只读/保护模式。
3. 冲突进入恢复预览：展示本地、远端、base 的差异和显式墓碑，用户确认后再写。
4. 为竞争写入、取消恢复、缺行拒绝和显式删除补合成服务契约。
5. 真实 provider 和多进程并发仍需独立验收。

## 当前证据

- Rust sync 模块已有 revision/history/merge 测试。
- v0.7.8 已验证残缺快照不隐式删除、显式墓碑传播和保护入口。
- 真实双端条件提交尚未验证，保持 `UNVERIFIED`。

## 禁止事项

- 不用客户端重试代替条件提交。
- 不扩展 canonical identity schema。
- 不把全量快照缺行当删除。
