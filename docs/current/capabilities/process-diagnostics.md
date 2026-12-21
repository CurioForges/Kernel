# 域生命周期诊断

控制面保留原有 `id`、`ok`、`error` 和 `message`。`attach`、`update` 和 `detach` 的失败回执可附 `diagnostics`。`attach` 和 `update` 成功时，`data.operation_id` 标识本次操作。配置拒绝、端点绑定失败或进程创建失败可能没有 PID 和代际。

```text
atelier-kernel control snapshot DOMAIN --pipe NAME
```

指定域时，`data.diagnostics.operation_id` 是当前挂接进程的启动操作 ID。`data.diagnostics.failures` 包含该域最近保留的故障。用 `operation_id` 匹配原操作，再用 `domain_id` 和 `generation` 区分进程。滚动更新后的旧进程回收故障沿用该次更新的操作 ID，并标记为 `update_retirement` 和旧代际。自动重启使用自己的操作 ID，即使进程尚未创建。

每个受管域保留最近 8 个失败证据对象，另可查询当前进程已捕获的首故障。卸载或宿主退出后内存证据消失。同步失败以本次回执为准。异步故障在后续快照中出现，已返回的回执保持原样。`attach` 仍在进程挂接后返回，查询结果也可能先出现进程退出证据、随后才更新回收状态。

## 读取证据

- `first_fault` 和 `stage` 标识该操作及代际最先观察到的故障。工作线程调度、管道关闭和进程轮询都会影响观测顺序。结合退出与传输证据判断原因。
- `exit` 是发出清理请求前观测到的退出。 `cleanup_exit` 表示清理请求后的状态，`cleanup_errors` 列出已观察到的清理错误。Unix 的退出信号是单独字段。Windows 的 `signal` 为 `null`。
- `ipc_connected` 分别报告发送、接收端点是否曾被接受。阶段可指向 `ipc_bind`、`tx_accept`、`rx_accept`、`rx_read`、`tx_write`、`registration` 或 `application_startup`。候选就绪超时时，内核在回滚前按注册状态采集 `registration_timeout` 或 `application_readiness_timeout`。连接状态仅覆盖该进程的启动操作。拒绝一次注册仍允许按原协议重试。
- `details` 可带 I/O 错误种类、原始 OS 错误码及有界错误链。Linux `process_group_guard` 的嵌套错误保留失败操作和 OS 错误码。
- `stderr_tail` 最多 8 行，`stdout_tail` 最多 2 行。`*_omitted` 表示淘汰过旧行或丢弃过长行。诊断从现有 stdout/stderr 采集复制内容，使用替换字符处理无效 UTF-8。诊断副本中，超过 1024 字节的行保留截断标记，包含已知敏感环境变量值或常见凭据标记的行整体脱敏。Logger 继续按原有行边界记录子进程输出。
- `output_status` 为 `no_process`、`not_observed` 或 `observed`。快照只收录当时已读取的输出。进程退出、端点关闭和日志采集可并发发生。

内核 stderr 仍输出原有 JSON Lines，每条带 `diagnostic` 和 `first_observed_fault`。事件带操作 ID、域、代际、PID（如已知）、Unix 时间、阶段及细节。一次操作在该代际每个阶段最多记录一次。原有子进程日志仍经 Logger 采集，协议 IPC 继续使用独立端点。长期留存依赖现有日志采集。

控制面按原有握手权限提供日志尾部。`kernel.supervisor` 域回执提供操作身份、阶段和退出元数据，子进程日志尾部通过宿主控制面查看。与 [Runtime Trust Contract](../operations/cli.md#runtime-trust-contract) 的分工是，回执和快照描述内核观察到的生命周期事实，应用就绪仍按现有启动握手判定，业务执行结果仍由目标处理器回执给出。
