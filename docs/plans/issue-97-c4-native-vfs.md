# #97 C4/ObjectHub 原生文件访问层

按 21:29 决定，C4 只使用真实挂载。Linux 默认根据实际能力选择 FUSE 数据路径，Windows 使用 WinFsp。见[最终变更、原始验证及未验证项](../archive/issue-97/native-only/README.md)。

[WinFsp 实现与复测](../archive/issue-97/winfsp/README.md)落实 20:47 决定。Windows 使用实际挂载。Debian 6.1 的普通 FUSE 性能差异单独记录。[修订实测及未达标项](../archive/issue-97/revised/README.md)包含合入 8879d036 后的复测。[初版实测](../archive/issue-97/README.md)仅适用于 c2f17b5。[现行契约](../current/capabilities/native-c4.md)按 12 月 30 日最新正式决定调整。两域原生访问验证后已移除内核发行包的过渡钩子。独立产品域未迁移。

实施依据：[Issue #97](https://github.com/CurioForges/Kernel/issues/97) 完整原文、业主最新正式决策及 #95 实证。初始基线 0f3b79040fb8bf0a7b5f32a85d7bdbfda345cb8e（#96 已合并，GitHub/Gitea 一致）。

目标为原生文件访问、真实直通、显式提交、跨域操作、创建域事实、代际隔离、原子替换和恢复。工作目录归内核确定。TMP 自最后实际读写起默认保留三天，由 ObjectHub 独立回收。

普通施工实行业主已确定的 Windows 与原生 Linux 本地验证、单 Linux x64 PR 快检，正式平台矩阵另属 #52。其他平台支持及限制依实际证据记录，不把 WSL 当作原生 Debian。涉及独立产品迁移、部署或新架构决策，明确责任与实际缺口。以最终真实源码、命令、原始证据、明确未验证项作为交付依据。
