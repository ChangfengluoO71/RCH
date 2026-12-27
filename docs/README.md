# RCH 文档

> 2026-12-27 整理。这里只列入**仍在维护的活文档**；历史日志、旧提案、旧版发布说明统一归档到
> [archive/](archive/)，仅供追溯，不再更新。

## 使用与开发

- [用户手册](user-guide.md)
- [开发环境](development/setup.md)
- [系统架构](architecture.md)

## 项目记录（活文档）

- [项目接管指令](project/HANDOVER.md) — 接手先读：仓库现状、进行中的改造、红线
- [当前项目状态](project/CURRENT_STATE.md) — 唯一入口：版本基线、功能状态、验证记录
- [更新日志](project/CHANGELOG.md)
- [目录/索引生产不变量](project/catalog-production-invariants.md)
- 进行中的任务与阶段记录：`.trellis/tasks/`（每个任务一个目录：prd / design / implement）

## 归档（只读，不再更新）

- [archive/project/](archive/project/)：`LOG.md` 开发日志、`LOG-INDEX.md`、`DECISION.md` 架构决策、
  `SPEC.md` 设计规范、`TODO.md` 旧看板、旧问题记录
- [archive/releases/](archive/releases/)：v0.3.0–v0.7.6 各版本发布说明与公告
- [archive/superpowers/](archive/superpowers/)：2026-10 前后的 plans / specs
- [archive/research/](archive/research/)、[archive/reports/](archive/reports/)：调研与审计报告

发布信息以 GitHub Release 为准；验收证据与阶段结论以 `.trellis/tasks/` 下对应任务的
`implement.md` / `review.md` 为准。
