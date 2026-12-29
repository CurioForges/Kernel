# Issue #72 · 施工或审计入口

权威任务定义：[Issue #72](https://github.com/CurioForges/Kernel/issues/72) 及其最新业主正式回复。

## 状态
实现基于 `0b5e24126ac473d4ffffd6fc48883226cb91059d`，以 PR 正式批准的架构和回执为准。双平台验收、独立复审及后续合并均在草稿 PR #79 跟踪。 [架构复审](https://github.com/CurioForges/Kernel/pull/79#issuecomment-8110948932) · [业主批准](https://github.com/CurioForges/Kernel/pull/79#issuecomment-8110967802)

## 边界
现有生命周期操作统一写入实例 SQLite 的私有装配表。域通过注册、应用 Ready 和接任准备后，SQLite 决定持久规格，Supervisor 随即发布路由。挂接回执保留原时点。明确未提交的错误保留原规格；结果未知或持久提交后无法发布时隔离受影响域，宿主重启后以数据库结果恢复。卸载确认回收后删记录。空实例零域启动，装配文件路径移除。 [控制面与诊断](../current/operations/control-plane.md)

## 交付
沿用本 PR 及分支；提交并推送实际结果，完整说明 SHA、变更、测试环境、命令、结果与未执行项。按原工单验收，涉及架构决策先请业主定案。保持草稿直至交付核对，未经授权不得合并、发布或部署。此文档不替代正式工单，也不授权提前施工。
