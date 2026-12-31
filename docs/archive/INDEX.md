# 归档索引

这里保留**当时的设计、验收与发版记录**。它们不作为当前契约或能力保证，仅用于追溯"为什么变成现在这样"。

当前契约与能力入口见 [docs/INDEX.md](../INDEX.md)。

## 发版说明

[旧发行说明目录](releases) 仅供追溯；已发布预览见 [v0.0.10 文档](../versions/v0.0.10/README.md)，当前开发契约见 [文档入口](../current/README.md)。

| 文档 | 内容 |
| :--- | :--- |
| [RELEASE_NOTES_v0.1.8.md](RELEASE_NOTES_v0.1.8.md) | v0.1.8 发版说明 |
| [RELEASE_0.1.13.md](RELEASE_0.1.13.md) – [RELEASE_0.1.18.md](RELEASE_0.1.18.md) | 0.1.13 – 0.1.18 逐版记录 |
| [RELEASE_NOTES_v0.2.0.md](RELEASE_NOTES_v0.2.0.md) / [RELEASE_0.2.0.md](RELEASE_0.2.0.md) | v0.2.0：传输改为命名端点、SDK 收敛为单层 15 能力 |

## 可靠性审查与验收

- [#98 当前文档全量对齐验收记录](issue-98/README.md)（基线、逐文件清单和双平台实际示例验证）· [最终平台范围补充](issue-98/platform-scope.md)。

| 文档 | 内容 |
| :--- | :--- |
| [#97 真实挂载收尾](issue-97/native-only/README.md) · [#97 WinFsp 验收](issue-97/winfsp/README.md) · [修订记录](issue-97/revised/README.md) · [初版](issue-97/README.md) | Windows WinFsp、Debian 普通 FUSE、WSL 真直通的实测和未解决项 |
| [ADVERSARIAL_AUDIT.md](ADVERSARIAL_AUDIT.md) | 对抗审计发现与修复进展 |
| [FINAL_RELIABILITY_REVIEW.md](FINAL_RELIABILITY_REVIEW.md) | 核心可靠性最终复审（R1–R6） |
| [CORE_RELIABILITY_REIMPLEMENTATION.md](CORE_RELIABILITY_REIMPLEMENTATION.md) | 重实现目标与执行清单 |
| [CORE_RELIABILITY_FIX_PLAN.md](CORE_RELIABILITY_FIX_PLAN.md) | 复审问题修复计划 |
| [CORE_RELIABILITY_ACCEPTANCE.md](CORE_RELIABILITY_ACCEPTANCE.md) | 重实现验收记录 |
| [CORE_RELIABILITY_FIX_ACCEPTANCE.md](CORE_RELIABILITY_FIX_ACCEPTANCE.md) | 六项修复的验收记录 |
| [RELIABILITY_STATUS.md](RELIABILITY_STATUS.md) | 当时的可靠性状态与已知边界 |
| [PROCESS_REAPING_INVESTIGATION.md](PROCESS_REAPING_INVESTIGATION.md) | 进程回收状态提前清空的专项调查 |
| [process-reaping-fix.md](process-reaping-fix.md) | 进程回收可见性的专项修复记录（缺陷证据、实现、回归）；当前契约见 [进程回收](../current/capabilities/process-reaping.md) |
| [process-diagnostics-patch.md](process-diagnostics-patch.md) | 每代际进程诊断的本地补丁记录（基线、部署前置、当时的验证状态）；当前接口见 [进程诊断事件](../current/capabilities/process-diagnostics.md) |

## 重构与迁移方案

| 文档 | 内容 | 结论 |
| :--- | :--- | :--- |
| [KERNEL_CONVERGENCE.md](KERNEL_CONVERGENCE.md) | 内核收敛重构基线（三表一入口） | 已落地 |
| [ledger-core-rewrite.md](ledger-core-rewrite.md) | 账本换骨对照表 | 已终止；§8 记录 C3:54 的落地过程 |
| [named-endpoint-migration.md](named-endpoint-migration.md) | 从 fd/HANDLE 迁移到命名端点 | 已落地，现行机制见 [capabilities/transport.md](../current/capabilities/transport.md) |
| [STORAGE_QUERY_PROJECTION_REVIEW.md](STORAGE_QUERY_PROJECTION_REVIEW.md) | StorageQuery 顶层字段投影契约审查 | 方案记录，未作为已实现能力 |
| [storage-query-aggregates-plan.md](storage-query-aggregates-plan.md) | StorageQuery 精确计数、存在性查询与索引路径改进 | 当时的计划；当前契约见 [StorageQuery](../current/capabilities/storage-query-pagination.md) |

## SDK 分析

| 文档 | 内容 |
| :--- | :--- |
| [SDK_ANATOMY.md](SDK_ANATOMY.md) | 旧 SDK 的能力、结构与耦合分析；"收敛为单层"的当时落地为 15 能力单文件 SDK；现行入口改为 [C ABI 2.0](../current/protocol/CLIENT_ABI.md) |

## 已实施方案与专项审查

- [严格处理器契约](STRICT_HANDLER_CONTRACTS_PLAN.md) · [统一处理器发现](UNIFIED_HANDLER_DISCOVERY_PLAN.md)
- [原生查询分页](storage-query-pagination-plan.md) · [开源交付规范验收](OPEN_SOURCE_READINESS.md)

## 已完成的实现计划与验证

- [原子数据关联计划](ATOMIC_DATA_ASSOCIATION_PLAN.md) · [验收记录](ATOMIC_DATA_ASSOCIATION_VALIDATION.md)
- [SDK AST 检查](complete-sdk-ast-checking.md) · [控制面并发](control-plane-concurrency.md)
