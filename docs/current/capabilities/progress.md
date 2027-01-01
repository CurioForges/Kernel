# 进度状态

通过 `atelier_log` 上报进度，使用同一个 Logger 订阅实时更新、查询活动快照和读取终态历史。

调用 `atelier_log(scope, level, message, fields)`，把进度字段放在 `fields`。下列对象展示调用时的三个实参值。以下依次是进度更新、完成和失败示例，后两种终态按实际结果选其一。

```json
{"level":"info","message":"正在下载分片 1/2","fields":{"ephemeral":true,"key":"dl_42","frac":0.5}}
{"level":"info","message":"分片下载完成","fields":{"ephemeral":true,"key":"dl_42","frac":1.0,"done":true}}
{"level":"info","message":"下载失败","fields":{"ephemeral":true,"key":"dl_42","state":"failed"}}
```

## 语义

- `state` 取 `running` / `completed` / `failed` / `cancelled`，**优先于** `done`。
- 缺省或 `null` 时按 `done` 推导：`done=true` → `completed`，否则 `running`。
- 终态会归一化 `done=true`、`waiting=false`，保留 `frac`，并在广播前把该 `(source_domain, key)` 从活动进度表移除。要结束一个进度，必须复用原来的 `key`。
- 非法 `state` 被拒绝，不会静默接受。
- 活动身份是 `(内核绑定的 source_domain, key)`，因此不同域的同名 `key` 互不干扰。
- 每次上报还会由内核记录**所属进程实例**（不序列化给域或前端）。域实例退出、崩溃、滚动更新或重启时，内核按该实例回收它的活动进度；in-process 域停止时按域回收。清理只移除旧实例，不会误删新实例刚写入的同域进度。
## 读取进度

- `SubscribeLogs` 的实时副本允许丢失。运行中的进度更新只进入实时流和活动快照。
- `QueryProgress` 返回当前活动条目。进程退出和终态更新都可能使条目消失，消失本身没有结果含义。
- `QueryLogs` 在普通日志页面中返回真实终态，使用现有日志缓冲、游标和 72 小时保留期。Logger 为每个已验证产生周期及 `key` 保存首个成功接纳的终态。重复上报仍遵循原实时行为。无已验证周期或无 `key` 的进度沿用实时行为。
- 历史终态携带 `ephemeral: true`、`done: true`、原 `key`、`frac` 和实际 `state`，以及 `causal.event: "progress_terminal"`。普通日志的 `ephemeral` 为 `false`，且省略 `state`。
- `causal` 中的 `kernel_instance`、`producer_domain`、`producer_generation` 和 `period_id` 是原生周期身份。已有日志分组时，终态带回该分组及其父级身份。只上报进度的周期可留下真实终态，其记录省略 `group_id`。周期结束、域退出和内核重启本身都不会生成进度终态。

## 对应测试

`tests/cases/sdk/progress.rs` 通过原生 ABI 上报日志和进度，验证活动查询、终态归属、重复上报、读端重连和内核正常关闭重开后的历史恢复。
