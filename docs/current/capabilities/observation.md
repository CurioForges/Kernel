# 观察能力

按检测范围与职能分四组：**消息生命周期**（`kernel.observer`）、**执行进度**（`kernel.logger`）、**运行指标**（`kernel.telemetry`）、**通知告警**（`kernel.notify`）。

使用[统一客户端](../protocol/CLIENT_ABI.md)；订阅、回调、查询和通知方法见 [ABI 操作](../protocol/SDK_CONTRACT.md#client-operations)。

## 共同前提：先登记回调，再订阅

使用 `atelier_on` 注册 `observation`、`log`、`telemetry` 或 `notify` 对应的回调。启动钩子调用设施的订阅操作，例如 `atelier_notify(scope, "SubscribeNotify", NULL)`。回调接收事件数据，使用 `UnsubscribeNotify` 结束订阅。

对 `kernel.observer` 尤其关键：内核一收到订阅就**立刻推一条 `DomainStateSnapshot`**，回调没就位就会丢掉这条初始镜像。详见 [域状态观察](domain-state-observation.md)。

订阅生命周期绑定进程代际，进程退出即回收；新代际需要重新订阅。

## 一、消息生命周期：`kernel.observer`

过滤参数（**必须用内核字段名，snake_case**）：`message_id`、`target`、`source_domain`、`limit`（默认 100，上限 1000）。统一客户端将查询参数传给内核，**不做 camelCase 转换**——不要使用 `messageId` / `sourceDomain`，按内核声明字段提交。

事件字段：`event_id`、`timestamp`（Unix 毫秒）、`logical_id`、`message_id`、`source_domain`、`target`、`seq`、`message_type`、`status`、`details`。

阶段与异常终态见[宪法 C3](../architecture/CONSTITUTION.md#c3--四阶段回执与零盲发契约)。`logical_id` 关联一次提交，`message_id` 标识每个目标。调用方直接使用自己那次投递的权威回执；观察流用于观测，不新增或推翻该投递的结果，缺少某一阶段也不产生新的业务事实。

## 二、执行进度：`kernel.logger`

[日志历史和因果关系](log-query-pagination.md#message-and-period-observations)只按实际日志关联周期。消息提交、回执和周期管理不自动产生日志。进度不参与日志父级选择。

进度不另设处理器，复用日志通道，用 `atelier_log` 的 fields.ephemeral 标记；通过 `atelier_logger` 调用 QueryProgress 与 SubscribeLogs。

身份是 `(内核绑定的 source_domain, key)`，不同域的同名 `key` 互不干扰。`frac` 是比例，`waiting` 表示排队，`state` 取 `running` / `completed` / `failed` / `cancelled`。终态更新必须复用原 `key`。`done` 只是终止兼容字段，**不能当成功标志**。详见 [进度状态](progress.md)。

`QueryProgress` 返回当前活动条目，不是完成历史；终态会移出活动集合，**查不到不代表成功**。域进程实例停止、崩溃、滚动更新或重启时，内核会按实例清理它遗留的活动进度，避免旧 `queued/running` 条目永久出现在初始快照中。

实时副本允许丢失。对内核已验证的产生周期，`QueryLogs` 返回按周期与 `key` 保留的真实进度终态，连同原生周期和已有日志分组归属。重连时，可用同一页历史恢复卡片终态。详见[日志历史](log-query-pagination.md#terminal-progress)。

## 三、运行指标：`kernel.telemetry`

域可经 `atelier_telemetry`，以调用者定义的指标消息类型向 `kernel.telemetry` 上报；避免使用其保留的订阅控制消息类型。类型、参数和结果查询见[内置契约发现](../protocol/SDK_CONTRACT.md#handler-discovery)。内核绑定的是事件源域身份；载荷内容不能代替源身份。

内核不提供 GPU/CPU/吞吐量采集或阈值判定，也没有专用历史指标查询、聚合或趋势存储。观察副本允许丢失，消费方如需趋势要自行保留有限展示窗口。

## 四、通知与告警：`kernel.notify`

事件字段：`notification_type`、`source_domain`、`severity`、`message`、`details`、`params`。`details` 包含原发送 `data` 包；业务扩展可能嵌在 `details` 里，不要假定被内核平铺。

内核把通知正文与级别并入日志审计，同时广播实时副本。没有独立通知历史库、已读状态、确认/消警或自动阈值规则。`notify` 返回内核处理结果，不保证每个观察者已收到或用户已读。

## 观察计数与速率

`data.stats` 中的 `sent_total`（新分配目标身份数）、`terminal_total`（进入终态数）、`emitted_total`、`dropped_total` 为单内核实例自启动以来的累计值。计算每项速率时，取同一 `kernel_instance` 下同一计数器相邻采样的增量除以时间差；实例变化时重设基线。`sent_total - terminal_total` 不是速率或精确在途数，收到的观察事件个数也不能当作真实吞吐量。

## 共同边界

- 四组观察流异步进入订阅进程的代际出口。积压超过内存窗口时使用 [临时 SQLite](outbox-overflow.md)，保持普通观察帧的入队顺序。传输故障及代际结束仍可中断实时交付，历史补查只覆盖已保留的记录。
- `dropped_total` 统计生命周期观察事件未能加入已选代际出口的次数。历史窗口淘汰和域状态快照合并不计入该数。
- 队列与积压管理由内核及统一客户端封装，不向业务域暴露容量参数。
- 它们**没有**域状态镜像那种"最终状态收敛"承诺（那是 [域状态观察](domain-state-observation.md) 的语义）。业务结果请使用 `atelier_request` / `atelier_begin` 的终态回执，不要把观察流当结果通道。
