# #97 C4/ObjectHub 原生文件访问层

施工记录见[开发说明、命令与实测数据](../archive/issue-97/README.md)，配置见[原生路径试用](../current/capabilities/native-c4.md)。本次仍为草稿，旧语言钩子尚未到达删除条件。

实施依据：[Issue #97](https://github.com/CurioForges/Kernel/issues/97) 完整原文、业主最新正式决策及 #95 实证。基线 0f3b79040fb8bf0a7b5f32a85d7bdbfda345cb8e（#96 已合并，GitHub/Gitea 一致）。

目标：在内核 C4/ObjectHub 职责内直接实现系统级原生文件访问，第三方库直接使用标准路径，非媒体外部资产不接管；保持既有逻辑对象/提交/一致性/权限和恢复契约。按工单验收，保留真实 FUSE Passthrough 与普通 FUSE 的区别，不用示例或模拟替代实际能力。参考 #95 Linux/WSL/原 C4 底层证据及未验证项。先复核当前 ABI、ObjectHub 和原生平台能力、职责及兼容方案；具体实现由施工者根据源码设计。

普通施工实行业主已确定的 Windows 与原生 Linux 本地验证、单 Linux x64 PR 快检，正式平台矩阵另属 #52。其他平台支持及限制依实际证据记录，不把 WSL 当作原生 Debian。涉及独立产品迁移、部署或新架构决策，明确责任与实际缺口。以最终真实源码、命令、原始证据、明确未验证项作为交付依据。
