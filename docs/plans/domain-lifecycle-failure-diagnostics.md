# 统一域生命周期失败诊断回执

工单：[#42](https://github.com/CurioForges/Kernel/issues/42)。本文件只建立施工入口，不代表已实现或验收；完整范围以工单和 [PR #47 的正式 Logger 设计决策](https://github.com/CurioForges/Kernel/pull/47#issuecomment-7928478529) 为准。

## 边界

复用 Supervisor、ProcessDiagnostics 与现有日志采集，按单次操作、域和代际关联错误；不改变 attach 的就绪语义，不另建日志系统。

## 施工顺序

1. 以最新主干核对接入、初始化/注册、滚动更新、重启、停止/卸载/回收和 IPC 握手的失败出口；记录先有回执还是先有故障。
2. 复用首故障、退出状态及现有日志证据；只有回执前已确认的故障进入该次失败回执，回执后的故障通过 Logger 的 QueryLogs 与 operation_id 查询。保留旧回执字段，证据缺失明确标识。
3. 在 Windows 与 Linux 验证故障证据、操作和代际隔离、Logger 既有传输、权限与留存、旧回执兼容、旧代际继续服务及资源回收；同步实际受影响的文档和 Help。
