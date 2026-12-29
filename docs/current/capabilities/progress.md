# 进度状态

进度是**瞬态日志的一种形态**，不是独立 API：用 `logger` 的多状态字段表达。

调用 `atelier_log(scope, level, message, fields)`，把进度字段放在 `fields`。下列对象展示同一日志的轮询接口输入。以下依次是进度更新、完成和失败示例，后两种终态按实际结果选其一。

```json
{"op":"log","level":"info","message":"正在下载分片 1/2","fields":{"ephemeral":true,"key":"dl_42","frac":0.5}}
{"op":"log","level":"info","message":"分片下载完成","fields":{"ephemeral":true,"key":"dl_42","frac":1.0,"done":true}}
{"op":"log","level":"info","message":"下载失败","fields":{"ephemeral":true,"key":"dl_42","state":"failed"}}
```

## 语义

- `state` 取 `running` / `completed` / `failed` / `cancelled`，**优先于** `done`。
- 缺省或 `null` 时按 `done` 推导：`done=true` → `completed`，否则 `running`。
- 终态会归一化 `done=true`、`waiting=false`，保留 `frac`，并在广播前把该 `(source_domain, key)` 从活动进度表移除。要结束一个进度，必须复用原来的 `key`。
- 非法 `state` 被拒绝，不会静默接受。
- 活动身份是 `(内核绑定的 source_domain, key)`，因此不同域的同名 `key` 互不干扰。
- 每次上报还会由内核记录**所属进程实例**（不序列化给域或前端）。域实例退出、崩溃、滚动更新或重启时，内核按该实例回收它的活动进度；in-process 域停止时按域回收。清理只移除旧实例，不会误删新实例刚写入的同域进度。
- 普通日志不携带 `state`；不影响数据库 schema。

## 边界（不要误解）

- 进度事件是**瞬态且允许丢失**的，不落 `hub_logs`。
- `query_progress` 只返回**当前活动**条目，不是历史结果；某个 `key` 消失了表示"不再活动"，**不代表成功**。
- 不提供订阅队列或重试管理 API。域进程实例退出时的 active progress 由内核自动回收；这不改变“进度事件可能丢失”和“查不到不代表成功”的语义。

## 对应测试

`tests/cases/lifecycle/integration.rs::test_unified_multi_state_logging_and_hub_logs_persistence` 覆盖：终态清理、显式状态优先、旧 `done` 兼容、`frac` 保留、来源隔离、非法值拒绝，以及两语言线上格式一致。
