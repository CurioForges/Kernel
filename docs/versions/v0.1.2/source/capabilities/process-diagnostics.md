# 域生命周期诊断

控制面的成功回执包含 `data.operation_id`，失败回执保留 `id`、`ok`、`error`、`message` 并附 `diagnostics.operation_id` 和已观察到的故障事实。进程创建前失败时 PID 和代际为空。`attach` 和带规格的 `StartDomain` 返回挂接时的 `assembly_status: "pending"`。使用同一个操作 ID 查询 `assembly_committed`、`assembly_failed`、`assembly_cancelled` 或相应的持久化错误。候选更新失败时旧代际继续服务。已返回的回执保持原样。

用既有 `kernel.logger.QueryLogs` 按 `operation_id` 查询同步与异步证据。例如，通过本机调用端点查询：

```sh
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"operation_id":"OPERATION_UUID"}}' --envelope --db ./data/atelier_kernel.db
```

按域查找后台操作可使用 `source_domain`，并从结果的 `lifecycle.operation_id` 取操作 ID。定向 `control snapshot DOMAIN` 提供当前挂接进程的 `data.operation_id`。Logger 沿用原有权限、持久化与游标分页。域卸载后，已导入的日志仍可查询。详见 [QueryLogs](log-query-pagination.md)。

每条关联日志带 `lifecycle`，其中有 `operation_id`、`operation`、`pid`、`generation` 和 `stage`。同一次更新的候选与旧代际回收共享操作 ID，旧代际条目标记为 `update_retirement` 并携带旧代际。自动重启使用新操作 ID。

- `SUBPROCESS` 的 `stdout` / `stderr` 条目沿用 Logger 的原有文本采集，保留有损 UTF-8 解码和行尾空白处理。日志读取器在回收时继续读取，复用既有有界线程回收。子进程管道仍有 16 MiB 行读取上限。
- `SUPERVISOR` 条目的 `message` 为错误或状态细节的 JSON 文本，可含原始错误链、OS 错误码、退出码或 Unix 信号。应用启动错误仍使用现有 IPC 就绪帧上限，带错误的 `ready` 帧须短于 8192 字节。
- `first_fault` 表示该操作及代际最先观察到的故障。结合阶段、自然退出 `child_exit` 和清理退出 `child_exit_after_cleanup` 判断原因。候选在回滚前区分 `registration_timeout` 和 `application_readiness_timeout`。
- Logger 的历史页受 2 MiB 响应预算约束，实时推送使用代际出口；AK02 不设固定业务帧上限。日志写入失败由 Logger 的持久化健康状态和宿主告警报告，生命周期处理继续使用原有结果。

`kernel.supervisor` 域回执也提供操作身份和必要故障元数据。业务结果仍由目标处理器回执给出。参见 [Runtime Trust Contract](../operations/cli.md#runtime-trust-contract)。
