# Issue #71 · 施工或审计入口

权威任务定义：[Issue #71](https://github.com/CurioForges/Kernel/issues/71) 及其最新业主正式回复。

## 状态
实现及候选验收已完成，后续由 Dot 独立核对。构建基线为 GitHub/Gitea 主干 `2d94c9007a58795d39d2c6f70621dcee15b08676`。安装入口见 [Agent Skill](../current/operations/agent-skill.md)，实测记录见 [#71 验收报告](../archive/issue-71-agent-skill-acceptance.md)。0.1.0 最终契约核对由 #75 承接。

## 边界
按业主要求作为 0.1.0 发布前最后任务，待所有前置能力及稳定 CLI/SDK 契约确定后实施。仅一个 atelier-kernel Skill；真实 help 与自描述为权威，动态发现、调用、扩展与维护，不固化业务清单、不重复内核能力或新增协议。完整安装入口、示例，Windows/Linux 实际验收、兼容范围如实记录。具体布局在施工前依据实际规范决定。

## 交付
沿用本 PR 及分支；提交并推送实际结果，完整说明 SHA、变更、测试环境、命令、结果与未执行项。按原工单验收，涉及架构决策先请业主定案。保持草稿直至交付核对，未经授权不得合并、发布或部署。此文档不替代正式工单，也不授权提前施工。
