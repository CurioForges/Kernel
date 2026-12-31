# Issue #71 施工记录

权威依据：[Issue #71](https://github.com/CurioForges/Kernel/issues/71) 及业主最新正式决策。

## 状态

沿用 PR82 工作分支，同步双主干 e059bb8 后对齐原生 ABI、生成绑定、C4、两轴处理器模式、持久/临时投递、真实日志及平台范围。原历史 SDK 候选说明不再用于当前版本。公开入口：[Agent Skill 安装与示例](../current/operations/agent-skill.md)。[最终双端验收报告](../archive/issue-71/README.md)。

## 边界

仅一个 atelier-kernel Skill；真实 CLI help、自描述、原生 ABI 为权威；动态发现、调用、扩展和维护。不固化业务清单、不重复内核能力，不恢复旧 SDK 或增加协议。Windows/Linux x86_64 正式支持，Linux ARM64 可选，不虚报兼容性。

## 交付

保持既定草稿 PR，完成双端真实运行及交付检查后转待审；独立审查及合并以业主授权为准。后续完整功能验收和正式发版保持独立。
