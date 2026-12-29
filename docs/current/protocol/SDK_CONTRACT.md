# SDK responsibility boundary (Python / Node.js / Rust)

The kernel owns domain lifecycle, registered routes, authenticated source identity,
global receipt state, persistence, and process supervision. `RegisterHandlers`
publishes the domain's declared handler contracts. Rolling updates and managed ports also use the
[startup handshake](#application-startup-handshake).

The SDK is a protocol client: length-prefixed [domain IPC](../capabilities/transport.md#帧格式), handler invocation and protocol
receipts, asynchronous receipt correlation, awaitable kernel storage messages, and
cleanup of its local connection resources. Request timeout or cancellation only
stops local waiting; it does not undo remote work. No automatic business retry.

Business semantics, authorization, error payload shape, concurrency, task queues, and dependency
orchestration belong to domains or product assembly. The kernel checks the declared JSON structure at
the message boundary. `DomainExecutionFailed` passes the domain's error payload through unchanged.

For business facts, use the Constitution’s [producer authority rule](../architecture/CONSTITUTION.md#producer-authority).

## Completed and producer authority

A kernel `Completed` receipt is the authoritative success result for the operation
defined by the processor contract applied to that delivery. Its `data` is the
producer's contracted result. Consume it directly and continue the workflow; do
not reread storage, inspect logs, or call the producer again to confirm the same
fact. The kernel owns the receipt lifecycle and validates declared business
result schemas; the producer owns the meaning and correctness of the result.

- **Execution contract:** the handler returns after completing the work it
  promises. In [the Echo example](../examples/README.md), the caller uses the
  returned echo from `data` and does not read it back from another source.
- **Submission contract:** if a handler promises to queue a job and return its
  ID, `Completed` confirms that submission. Any later job success or failure is
  a separate fact from the job's owner. If the workflow needs that fact, follow
  the producer's documented completion event (or its documented query when no
  event is provided); do not recheck the submission.

`Sent`, `Received` and `Started` are milestones, not terminal states. A message
ID identifies the delivery; use `request` or the wait API for its result.
`request` returns the complete `completed` receipt on success and exposes
failure through the language's error API. Handle a failure or a local wait
ending without a receipt as that distinct outcome; see
[local transport and waiting](#local-transport-safeguards). Diagnostics for an
observed anomaly and explicit acceptance tests are separate from normal
consumption of successful results.

## Business handler contracts

Pass the explicit contract to `handler(name, contract)` in Python, `handler(name, fn, contract)`
in Node.js or `handler(name, contract, f)` in Rust. The SDK attaches `name` and sends the batch as
`params.handlers` on `kernel.registry` / `RegisterHandlers`. The SDK waits for the terminal
registration receipt before running the application startup hook. A rejected batch fails startup.

This is one entry of `params.handlers` for a handler with an empty `params` and no request data.

```json
{
  "name": "health",
  "purpose": "Read the domain's serving state",
  "version": 1,
  "messages": [{
    "message_type": "health",
    "params_schema": {"const": {}},
    "data_schema": {"const": {}},
    "result_schema": {"type": "object", "required": ["ready"], "properties": {"ready": {"type": "boolean"}}},
    "example": {"params": {}, "data": {}, "result": {"ready": true}}
  }]
}
```

- Each batch contains 1–128 unique handler names, each without a dot, and at most 1 MiB of
  serialized declarations per generation. Each handler has a nonblank `purpose`, a positive
  integer producer `version`, and 1–32 message definitions. Names and fixed message types are at most
  128 UTF-8 bytes, with no surrounding whitespace or control characters.
- Declare fixed types with unique `message_type` values. A handler may also declare one
  `message_type_mode: "caller_defined"` definition without `message_type`. The kernel uses the
  fixed definition when it matches and the caller-defined contract for any remaining type. The
  delivered message retains the caller's original `message_type`.
- Each definition has three JSON Schema 2020-12 schemas and one example with all three fields.
  Objects are required for envelope `params`; `data` and successful results can be any JSON value.
  The kernel fixes the dialect to 2020-12; omit `$schema` or use the canonical draft URI. The kernel
  supports document-local JSON Pointer references such as `#/$defs/value`. The schema profile
  rejects nested `$id`, dynamic references, and recursive or over-budget reference expansion.
  Each schema is limited to 16 KiB, 32 levels of schema depth and 512 expanded schema nodes, with
  bounded regex compilation and backtracking. Validation runs offline and uses draft-default format
  annotations.
- [Handler discovery](#handler-discovery) exposes the published contract and its active generation.
  Examples and purpose text are visible to authorized discovery clients. Use example data suitable for sharing.
- `contract_invalid` means registration was rejected or a business message failed admission.
  Admission errors apply per fan-out child and the rejected child is never delivered.
  `response_contract_invalid` means a handler reported success with a result that failed
  validation. The operation may have taken effect. Neither the kernel nor the SDK retries it.
  Error details include `error`, `target`, `message_type`, `field` and `schema_path` without
  embedding request or result values. `execution_failed` still carries original domain failures.

Name-only registration and inferred descriptions are unsupported. Migrate producers and callers
as part of the same deployment. Built-in operations use the same handler admission, delivery and
receipt mechanisms. One-way native frames and events retain their transport protocols.

### Streaming results (development)

A message declaration can set `result_mode` to `stream` and supply `chunk_schema` and
`example.chunk`. The kernel validates increments against the compiled contract bound to
the actual delivery. `result_mode` defaults to `single`.

All business calls use `send` frames and all business deliveries use `deliver` frames. The
single `request` API takes an optional increment consumer. Python uses `on_chunk`, Node.js
uses `onChunk`, and Rust uses `RequestOptions::on_chunk`. The SDK sends `accepts_stream: true`
after it installs a consumer. The registered contract determines the result mode. A streaming
contract without a consumer returns `contract_invalid` with `stream_consumer_required`
before delivery. A single-result contract returns its terminal receipt without invoking
the increment consumer.

The kernel sets `result_mode: "stream"` on a streaming delivery. The handler emits increments
against its kernel-assigned message ID with `emit_stream` or Node.js `emitStream`. A
zero-based index and one outstanding credit per message keep increments ordered and bounded.
The SDK returns credit after the callback finishes. Other calls can continue during backpressure.

Increments travel on the original authenticated generation channels. The four-stage lifecycle
and delivery policy apply to the one message. Success requires consumption of all increments
and returns the declared `result_schema` value. A stream can have zero increments or fail
after partial consumption. Increments are temporary and unavailable for audit replay or resumption.

A caller can abandon streaming and session operations through Python task cancellation, Rust
future drop or Node.js `AbortSignal`. The SDK sends `cancel_invocation` with the submission
`seq`. If cancellation wins, the kernel commits one `execution_failed` terminal and revokes
outstanding delivery. It signals the actual stream producer with a reverse `cancel_invocation`
carrying `message_id` and `cause` on that generation's transport. The SDK releases credit
waiters and exposes the same cooperative signal as Python or Rust `msg.wait_cancelled()`
and Node.js `msg.signal`. Ordinary streams use this mechanism without an event subscription.
The execution domain owns stopping work and cleaning up resources.

### Handler sessions (development)

`interaction_mode` defaults to `ordinary` and is independent of `result_mode`. A session
invocation uses optional `session` metadata in `send`, separate from business `params` and
`data`. The lifecycle operations are `{operation: "open"}`, `{operation: "call", session_id}`
and `{operation: "close", session_id}`. The normal `request` API handles session operations
with or without an increment consumer. Python and Rust provide `open_session` and `close_session`
helpers. Node.js provides `openSession` and `closeSession`.

Both actual participant generations must subscribe to `kernel.events` before opening.
An active or opening session reserves both subscriptions. Open runs the declared business
operation and delivers kernel-issued `session: {session_id, opening}` metadata. The kernel
commits the session when the open succeeds and returns `{session_id, result}`.
Further requests carry the session ID and use their own message identity and receipts.
The resource owner decides admission and handles concurrency.

Close is settled by the kernel in the same receipt lifecycle. It returns `{"closed":true}`
when the session was removed and `{"closed":false}` when it was already absent. The kernel
checks the original caller generation and target against the active record. Successful
rolling cutover, participant exit and explicit close end the session and its in-flight
messages. A failed candidate preserves the original sessions. Sessions are runtime-only,
with no idle expiry or transfer. A failed stream leaves an otherwise active session available.
Session creation, destruction and message cancellation facts use
[directed domain events](../capabilities/domain-events.md).

CLI `call --stream` installs a native ordinary-stream consumer. Each output line is an
increment frame or the terminal receipt. The CLI returns credit after output is flushed,
and its local connection owns cancellation of that call when disconnected.

## Handler discovery

Send `QueryHandlers` to `kernel.registry` using authenticated domain IPC or local `atelier-kernel call` with `--envelope`. The authenticated local control pipe also provides a `handlers` operation. Python `query_handlers`, Node.js `queryHandlers` and Rust `query_handlers` forward the same parameters. All paths default to `view=full` and `scope=business`.

| Parameter | Meaning |
| --- | --- |
| `view` | `directory` returns summary rows with names, purpose, version, message capabilities and business generation metadata. `full` returns the complete contract, including schemas and examples. |
| `scope` | `business`, `builtin` or `all`. Built-ins are compiled into the kernel. |
| `domain`, `target`, `handler` | Exact case-sensitive filters combined with AND. Empty strings are unset. |
| `message_type` | Exact case-sensitive match on a declared literal type, including documented events. Caller-defined types and frames that lack a literal message type do not match this filter. A matching full row retains all messages in the contract. |
| `include_inactive` | Optional boolean, default false. Includes inactive business entries whose contracts are still present. Candidate and draining contracts stay private. |

The body has `count`, `routes`, `handlers` and `description`. Results sort by target; `routes` contains the selected target names and `description` contains the purpose of the sole match or null. An empty match has count zero. Each row has `target`, `domain`, `handler` and `description`. Business rows carry `status` and `instance_id`. Directory and mixed full rows identify `kind`; the full/business response preserves the historical business row shape. A full built-in row has `kind: "builtin"` and carries no generation or process state.

Directory rows keep literal types in `message_types` and report `caller_defined_message_types: true` for a caller-defined contract. Built-in rows report `frame_types` for native frames and preserve `accepts_other_message_types: true` for the observer query fallback. The literal `message_type` filter still matches only `message_types`.
Business directory rows with matched modes also list their types in
`streaming_message_types` and `session_message_types`. Full rows include the declarations,
increment schemas and examples.

Built-in declarations identify their protocol and whether they return a completed receipt. The host registers the `domain_message` declarations with the ordinary compiler and uses their schemas for admission and successful replies. One-way frames and events have no result. Discovery displays examples as data. Local `atelier-kernel call` uses ordinary routing and waits for a terminal receipt.

Invalid view, scope and filter types return `invalid_handler_view`, `invalid_handler_scope` and `invalid_handler_filter`. When a projection exceeds the 3 MiB discovery budget, the kernel returns `handler_discovery_limit`; choose directory or narrow a filter. The existing full business size accounting and transport budgets still apply. No partial result is returned.

For CLI usage and JSON migration see [Control Pipe handler discovery](../operations/control-plane.md#35-handler-discovery).

## Native Infrastructure Facilities

按 [能力索引](../capabilities/INDEX.md#内置设施) 找到内置目标和协议说明，再查 [三语言 API 对照](#api-semantics-and-naming-python-nodejs-and-rust)。这些能力由单层 `AtelierDomain` 与各语言 SDK 的对应方法提供。

### Lifecycle operation diagnostics

`kernel.supervisor` StartDomain, RestartDomain, and UpdateDomain may return an `operation_id` in successful receipt data. A failed call can carry `data.diagnostics` alongside its existing error and reason. Python, Node.js, and Rust expose that payload as `DomainRequestError.data`. StopDomain retains its existing `completed` envelope and can include diagnostics when process cleanup remains incomplete. Use `kernel.logger.QueryLogs` with `operation_id` to retrieve associated lifecycle records and subprocess output through existing Logger access. See [process diagnostics](../capabilities/process-diagnostics.md).

The host owns the `kernel` domain lifecycle. Domain management requests targeting `kernel` are rejected. Ordinary calls to its published handlers use the caller's normal causal context.

## Event Stream Delivery Contract

The SDK identifies each system push by the delivery frame's `target` and `message_type` together. Business handlers may declare these same message types and receive them through the normal four-stage lifecycle.

| Target | System event type |
| --- | --- |
| `kernel.logger` | `LogEvent` |
| `kernel.telemetry` | `TelemetryEvent` |
| `kernel.notify` | `NotifyEvent` |
| `kernel.observer` | `ObservationEvent` (the Rust SDK also recognizes `KernelStats` here) |

System pushes use `DeliveryPolicy::Ephemeral`.
- Zero receipt frames: Domains never report receipt acknowledgements (`received`, `started`, `completed`) for system push events.
- Explicit subscription: `on_log` / `onLog` and the other callbacks only register a **local** handler; they do not subscribe. A domain receives events only after it calls `subscribe_logs` / `subscribe_telemetry` / `subscribe_notify` / `subscribe_observer` (camelCase in Node), and should call the matching `unsubscribe_*` when done. There is no automatic subscription at `run` / `run_async` startup.
- Automatic teardown: When a subscriber domain terminates or faults, the kernel automatically unregisters its subscriptions to prevent stale subscriptions or memory leaks.
- 累计计数和实例切换语义见 [观察计数与速率](../capabilities/observation.md#观察计数与速率)。

## Local Transport Safeguards

SDK 负责命名端点传输、独立信封与载荷编解码、handler 分发、回执上报与关联。SDK 的本地状态不是内核的准入或执行判决。

调用方法见 [三语言 API 对照](#api-semantics-and-naming-python-nodejs-and-rust)。本地时限、初始回执关联和已知 ID 的结果槽见[等待与结果所有权](#result-ownership)。

### 本地限制与内核终态的边界（硬约束）

内核是全系统唯一具备准入判定权的一方：每条真正提交给内核的消息都由内核给出明确终态。SDK 不得替内核判决。下述统计字段使用 Python/Node 实现名；Rust 的传输差异见 [Rust SDK](#rust-sdk-c4-and-language-specific-api-boundary)。

1. **关闭后不许假装提交**。`shutdown()` 之后调用 `send` / `request` 立即以 `local_backpressure`（`data.reason="sdk closed"`、`submitted=false`）拒绝，不再"静默不写然后等超时"；被丢弃的帧计入 `stats().dropped_frames`。
2. **本地断开不证明权威终态**。SDK 在读端点 EOF 或读错误时以本地 `transport_closed` 结束尚未完成的等待。它没有因此取得、代写或证明内核已提交的权威终态，也不能据此断定远端未执行。拿不到已确认的结果时保留原操作身份，通过业务域公开契约恢复或确认，不能仅凭断线自动重发。内核故障收敛见 [宪法](../architecture/CONSTITUTION.md#核心可靠性重实现的内部边界)，重启与业务幂等边界见 [消息身份](MESSAGE_IDENTITY.md)。
3. **一切丢弃都要可观测**。`stats()` 暴露十个计数：`pending` / `results` / `orphans` / `dropped_orphan_receipts` / `local_backpressure` / `unmatched_receipts` / `malformed_frames` / `unknown_statuses` / `dropped_frames` / `transport_closed`。它们只描述 SDK 自己的内存与本地失败，不代表内核状态。

### 回执与本地诊断

- `_dispatch` 在域内**没有该 handler** 时回 `target_invalid`：路由仍在，是**本域自己**对无法处理的消息给出的回执，不是内核的准入裁决。
- handler 抛出的非 `DomainExecutionFailed` 异常由 SDK 兜底上报 `execution_failed`，载荷固定为 `{error:"handler_exception", reason}`。这是 SDK 定义的兜底 schema；业务需要自己的错误结构时应显式抛 `DomainExecutionFailed`。
- Python / Node.js SDK 对 handler 的返回值和 `DomainExecutionFailed` 载荷执行终态回执编码。编码失败时，SDK 用原 `message_id` 和 `target` 上报 `execution_failed`，沿用 `{error:"handler_exception", reason}`，其中 `reason` 描述编码错误。合法业务错误按既有 JSON 语义传递。Python 的终态回执拒绝 `NaN` 和正负无穷。Node.js 继续使用 `JSON.stringify` 的值转换规则，例如对象属性中的 `undefined` 被省略，非有限数编码为 `null`。Rust 的 handler 返回值和错误载荷均为 `serde_json::Value`，应用对象到 `Value` 的转换由 handler 处理。
- SDK 使用内核提供的消息身份和已完成的逐消息契约检查。业务对象转换或打开 C4 文件失败时，用该消息的 `execution_failed` 回执表达实际错误。信封损坏、协议版本不匹配和传输中断沿用[域 IPC 故障路径](../capabilities/transport.md#帧格式)。业务响应按原内容传递，不按编码大小改写终态。
- 内核接受并持久化 Durable 消息的终态，再向调用方发布。SDK 的编码兜底发生在写入 IPC 之前。IPC 写入失败沿用传输故障路径，未完成消息由内核按 [C3 故障收敛规则](../architecture/CONSTITUTION.md#c3--四阶段回执与零盲发契约)处理。
- 回执状态若既不在四阶段（`sent`/`received`/`started`）也不在终态集合内，计入 `stats().unknown_statuses` 并丢弃，绝不静默当作"非终态"永久等待；找不到归属的回执计入 `unmatched_receipts`，无法解析的帧计入 `malformed_frames`。

本地状态与内核状态用词分离：`local_backpressure`（端到端已关闭，帧从未写入）、`transport_closed`（读端点 EOF/错误）、`result_in_use`（`forget_result` 时该结果仍有等待者）、`unknown_message`（此 SDK 实例当前没有该 ID 的可等待结果；不区分从未持有或已释放）——**这四个都不是内核终态**，不会被内核发出，也不代表内核对这些消息的任何判断。

> `local_backpressure` 现在只有一个来源：端到端已关闭（`shutdown()` 或传输断开）。它表示帧**从未交给内核**，与 `completed` / `execution_failed` / `target_invalid` / `contract_invalid` 这些内核状态严格区分，调用方可以据此安全重试。

`shutdown()` 是协作式的：把实例标记为已关闭、结束 `run` / `runAsync` 主循环、销毁端点流并让出事件循环。**它不会中断语言运行时里正在执行的业务函数**；进程停止与重启是内核 supervisor 的职责。SDK 没有独立的入站并发配额，也没有可配置的排空宽限期。

Async storage helpers send existing kernel.storage CRUD messages and return kernel
response data. They do not implement storage, transactions, migration or paging.

**Development branch only, unavailable in v0.0.9 releases.** The existing
`storage_query` / `storageQuery` methods forward `aggregate` (`count` or `exists`)
without a default limit. Explicit paging options reach the kernel for rejection.
See the [StorageQuery contract](../capabilities/storage-query-pagination.md#精确聚合开发分支未发布)
for result shapes, matching and snapshot scope.

The three SDKs submit complete domain declarations and forward association queries
and revision conditions to `kernel.storage`. Any authenticated domain can omit
`group_id` to discover all groups as `{"groups":[...]}` or pass a group ID to read
its committed metadata. The storage transaction owns write authorization, alignment
and synchronized writes. See [atomic data associations](../capabilities/atomic-data-associations.md).

Request context is a read-only snapshot of the current kernel envelope identity:
logical_id, message_id, source_domain, target and message_type. The SDK generates
no tracing identity, does not interpret or inject params._sdk, and does not add
correlation fields to logs. New outbound messages receive their identity from the
kernel. Local Future/Promise receipt correlation remains client plumbing.

Paired tests cover wire receipts, async RPC, large frames, resource bounds,
storage messages, opaque business payloads/errors, startup without a business health gate (port-bound domains require startup completion),
and connection cleanup. Runtime integration is tested with the installed packages.


## 内部执行和观察资源

Python/Node 的现有调用保持不变。SDK **没有独立的入站并发配额**，也不会因为本地容量拒绝内核投递；在途工作量由业务域自己控制。按 B6 避免阻塞 SDK 的传输与分发；执行型处理器异步等待契约承诺的工作完成后返回，提交型处理器在完成契约定义的提交后返回。同步阻塞或不响应取消的业务代码由进程停止隔离，SDK 不承诺能强制终止语言运行时中的任意函数。

观察与实时日志经异步分发进入订阅代际的公共出口。超过内存窗口的普通观察事件进入临时 SQLite，域状态快照保留合并语义。传输关闭会释放代际积压，历史查询仅覆盖既有保留窗口。普通日志的持久接收独立于实时副本，主库写入落后可由独立 WAL 缓冲及游标恢复。详见[出口积压](../capabilities/outbox-overflow.md)。

## Port bindings and domain state

`domain.bindings` exposes the kernel-assigned private endpoint for each configured public port binding. See [端口绑定](../capabilities/port-bindings.md). `probe_handler` is compatibility-only and does not execute a health probe. For how updates without an explicit spec resolve the source, see [UpdateDomain](../operations/control-plane.md).

`on_observation` / `onObservation` also receives DomainStatusChanged and DomainStateSnapshot (after `subscribe_observer` / `subscribeObserver`). The former is best-effort; the latter carries the latest current-state image and coalesces slow delivery. **The SDK keeps no state cache** — there is no `domain.observer` sub-object and no `domain_states` / `domainStates`; a caller that needs the latest image must retain it from the events it receives. No polling, persistent replay, or subscriber queue settings. See [域状态观察](../capabilities/domain-state-observation.md). The snapshot does not make ordinary lifecycle observations lossless.

## Directed domain events

`kernel.events` sends ordered, generation-bound snapshots and changes to explicitly subscribed participants. Set the SDK's domain event callback before subscribing. Subscribe and unsubscribe use standard request receipts. `DomainEvent` is a kernel-to-domain event without a reply. See [directed domain events](../capabilities/domain-events.md) for the three SDK entry points, payload, and lifecycle.

## C4 file objects (`vfs://`)

The kernel storage hub indexes `(domain, virtual_path) → object_id → physical_path`. Physical files are flat unique-id files under `<project_root>/<domain>/<object_id>`; the domain directory tree is virtual and lives in the kernel index. Business domains only see the file object (`owner/virtual_path/size/file_type/physical_path/timestamps`) and the logical path — never `object_id`.

```python
domain.enable_file_interception()
with open("vfs://users/a.png", "wb") as f:   # write mode -> native subclass, staged on disk
    f.write(payload)                          # close() automatically adopts it into the kernel
meta = await domain.get_object("users/a.png")          # file object
other = await domain.get_object("out/x.mp4", "other")  # cross-domain read
await domain.delete_object("users/a.png")              # deletes file + index row (idempotent)
await domain.list_objects()                             # own; list_objects("other") cross-domain
```

```js
domain.enableFileInterception();
await fs.promises.writeFile("vfs://users/a.png", payload);  // adopted on completion
const meta = await domain.getObject("users/a.png");
await domain.deleteObject("users/a.png");
```

Rules:

- Only `vfs://` paths are intercepted; every other path is untouched, so third-party libraries keep native semantics.
- Write mode returns a native file-object subclass (`io.BufferedWriter` / `io.TextIOWrapper` in Python; `FileHandle`/stream in Node) and adopts on close/completion. Business code never calls a non-native operation.
- Staging lives in `<project_root>/.staging/<domain>/` (outside the domain root); the kernel renames it into the flat object path on `put`.
- `put` is index-first: a file never appears in the domain root without an index row. Overwrites reuse the same `object_id` / `physical_path`.
- `get` refreshes `size/file_mtime` with one `stat`; no content reads, no hashes, no implicit index cleanup.
- A failed index write returns an execution failure. If the file has already moved or is already absent, the failure reports that state and the failed index stage. A failed `put` before the move removes only its newly created index entry and reports any rollback failure. A failed metadata write leaves the index at its last persisted values. Python opens resolved incoming references in `rb+` and reports an open error with the object identity, path, access mode and underlying cause.
- Creation is owner-scoped; `get`/`list`/`delete` accept an `owner` argument for cross-domain access. Deleting an object removes the physical file.
- `atelier-kernel --check` flags recognized Python and Node.js file calls with literal paths outside `vfs://`, subject to C4 native asset declarations. See [domain source checks](../operations/cli.md#域源码静态检查开发分支未随-v009-发布) for coverage and the Rust rule.

## API semantics and naming (Python, Node.js, and Rust)

- **发送**：Python/Node.js 的 `send` 接收一个目标字符串或目标列表，相应返回一个 ID 或有序 ID 列表；Rust 分别用 `send` / `send_many`，并显式传入可选 `Duration`。ID 是消息标识，不能据此认定执行成功。显式多目标、代际身份重放及查询故障回执见 [消息身份与扇出](MESSAGE_IDENTITY.md)。重放复用的消息 ID 与原回执是否仍可读取分别受内核身份和结果保留契约约束。
- **请求**：`request` 只支持一个目标，等待完整终态回执；Python/Node.js 成功回包为对象，Rust 返回类型化 `Receipt`，错误为相应语言的 `DomainRequestError`。业务结果见回执的 `data`，它的含义由生产者契约定义；阶段定义以 [宪法 C3](../architecture/CONSTITUTION.md#c3--四阶段回执与零盲发契约) 为准。
- `StorageInsert` 的 `upsert` 缺省为 `true`。相同记录与同一消息 ID 的重放仍是幂等操作；不同消息 ID 默认覆盖，显式 `false` 时拒绝重复记录。提供 `upsert` 时必须是布尔值。Python 和 Node.js 便捷方法缺省为 `true`，Rust 便捷方法显式接收 `bool`。`StorageUpdate` 在记录不存在时返回 `updated_count: 0`，提供关联版本条件时则返回 `association_revision_conflict`。

Naming rules:

- Python uses `snake_case`, Node uses `camelCase`; the same capability maps to the same name after case conversion.
- Operation methods are asynchronous across the three SDKs. Python and Node.js retain their documented run_async / runAsync lifecycle methods; Rust exposes run / run_with.
- All three SDKs follow the same kernel contracts. Language-specific API differences are documented below.

| Capability | Python | Node.js | Rust |
|---|---|---|---|
| Lifecycle and readiness | `run_async(on_start=, on_close=)`; `shutdown` | `runAsync({onStart, onClose})`; `run`; `shutdown` | `run`; `run_with(on_start, on_close)`; `shutdown` |
| Register handler | `handler(name, contract)` decorator | `handler(name, fn, contract)` | `handler(name, contract, f)` |
| Send or request | `send` (one or many); `request` (one target, returns completed receipt) | `send` (one or many); `request` (one target, returns completed receipt) | `send` (one), `send_many` (many); `request` returns a typed completed `Receipt` |
| Wait or forget | `wait_result`, `wait_results`, `forget_result` | `waitResult`, `waitResults`, `forgetResult` | `wait_result`, `wait_results`, `forget_result`; waits take explicit optional `Duration` and `wait_results` returns ordered per-ID results |
| Report and observe | `report_receipt` and `on_receipt/log/notify/observation/telemetry` | `reportReceipt` and `onReceipt/Log/Notify/Observation/Telemetry` | `report_receipt` and `on_receipt/log/notify/observation/telemetry` |
| Domain storage | `storage_insert/update/delete/query` | `storageInsert/Update/Delete/Query` | `storage_insert/update/delete/query`; use JSON values for query parameters |
| Discovery and read-only queries | `query_handlers/logs/progress/runtime/observer` | `queryHandlers/Logs/Progress/Runtime/Observer` | `query_handlers/logs/progress/runtime/observer` |
| Supervision | `supervisor_start/stop/restart/update` | `supervisorStart/Stop/Restart/Update` | `supervisor_start/stop/restart/update` |
| Stream subscriptions | `subscribe_*` / `unsubscribe_*`; register callbacks first | `subscribe*` / `unsubscribe*`; register callbacks first | `subscribe_*` / `unsubscribe_*`; register callbacks first |
| Notify / structured log | `notify` / `logger` | `notify` / `logger` | `notify` / asynchronous `log` |
| C4 objects | `enable_file_interception` and `put_object`, `get_object`, `delete_object`, `list_objects` | `enableFileInterception` and `putObject`, `getObject`, `deleteObject`, `listObjects` | Explicit `write_vfs`, `open_vfs`, `new_staging_file` and `put_object`; no interception or auto-adoption on Drop |
| Managed ports | `bindings` property | `bindings` property | `bindings()` |

### Result ownership

- **本地时限**：不传超时不会设置 SDK 默认时限（Python `timeout=None`、Node.js 不传 `options.timeout`、Rust `Option<Duration>::None`）。普通单次调用和独立结果等待的本地超时只停止等待。会话开启、执行及流式消费通过 `request` 超时时，SDK 会请求内核终止对应在途消息。超时本身不证明业务执行完成或停止，也不授权重发。
- **尚未取得 ID**：已提交的调用停止等待后，SDK 按连接、序号和预期目标保留关联，直到所有目标都取得各自的首个权威回执，或连接关闭。迟到的在途结果可由已知该 ID 的等待者接收。终态到达后释放无等待者的孤立结果槽。已结束的原调用不会收到补交 ID。`dropped_orphan_receipts` 保留用于统计兼容，本实现不按数量淘汰关联。
- **`request` 已取得 ID**：`request` 自己拥有结果槽，调用结束时负责释放，包括超时及支持的本地取消。错误即使带 ID，也不保证该 ID 还能再等。
- **调用方持有 ID**：需要等待迟到结果时，用 `send`（Rust 多目标用 `send_many`）取得 ID，再用独立的 `wait_result`／`waitResult`。仅本地超时不会释放该已知 ID 的未消费结果。观察到终态（含失败）后，待现有等待者退出即消费结果；也可在无等待者时显式 `forget_result`／`forgetResult`。这不提供跨连接或跨代际保留；连接失效参见[本地传输边界](#local-transport-safeguards)。
- **批量等待**：并发等待传入的消息 ID，按输入顺序返回每项结果。Python `wait_results` 每项是完整成功回执或原等待异常。Node.js `waitResults` 使用 `Promise.allSettled` 结构，`fulfilled` 的 `value` 是完整回执，`rejected` 的 `reason` 是原等待错误。Rust `wait_results` 每项为 `Result<Receipt>`。批量中的单项失败或超时保留在该位置，超时后可以用同一 ID 再等。单条等待仍按各语言原有方式报告失败。

## 域侧端点与 SDK 形态

**传输**：内核不向域传递 fd/HANDLE，而是创建两条**单向命名端点**，由域主动连接：

| 环境变量 | 方向 | 域侧打开方式 |
|---|---|---|
| `ATELIER_IPC_IN` | 内核 → 域 | Python：Windows `open(IN, "rb", buffering=0)`；Unix `socket(AF_UNIX).connect(IN)` 后 `makefile("rb", buffering=0)`。Node：`net.createConnection(IN)` |
| `ATELIER_IPC_OUT` | 域 → 内核 | Python：Windows `open(OUT, "wb", buffering=0)`；Unix 同上再 `makefile("wb", buffering=0)`。Node：`net.createConnection(OUT)` |

- Windows 用命名管道（`\\.\pipe\atelier-<domain>-<nonce>-{in,out}`），可以用文件 API 直接开；
- Unix 是 domain socket，**必须 `connect()`**：`open()` 对 socket 文件会失败。自带客户端时别照抄 Windows 的写法；
- 两条端点各自单向——**不要**合成一条双向连接：Windows 上同一句柄的阻塞读会串行化写；
- 域在 `on_start` 完成后发送 `{"frame_type":"ready"}`。内核照常据此处理托管端口和候选就绪。成功 Ready 可用 `storage_associations` 提交自己的 `group_id/record_id/path` 位置。声明在域接任后随存储事务生效，`ready_result` 沿原代管道报告独立的关联结果。详见[原子数据关联](../capabilities/atomic-data-associations.md)。

**SDK**：单层 `AtelierDomain`、全异步、无门面客户端类、无同步 API、无 `_async` 别名。旧版 `domain.registry` / `domain.supervisor` / `attach_stdlib_logging` / `discover_handlers` / `get_handler_description` / `close` 均已移除，对应能力改为上表中的主类方法。


## Rust SDK: C4 and language-specific API boundary

The Rust crate at [sdk/rust](../../../sdk/rust/README.md) uses the same wire protocol and object index, without linking kernel internals. Its single-layer async API uses snake_case; send_many is the multi-target form of send, run_with supplies lifecycle hooks. log and report_receipt await transport writes. Rust callbacks must return promptly. The fixed serialized write buffer waits for IO; no business admission policy, default timeout or automatic retry. An explicit timeout before queue admission reports submitted=false; after enqueue delivery may be uncertain. Local timeout is not a kernel terminal. Results have the same explicit consumption/forget lifetime. wait_results returns per-ID outcomes in input order.

**Rust-specific C4 exception:** the automatic interception and close-adoption rules above apply to Python/Node. Rust std::fs and tokio::fs cannot be transparently monkey-patched and Drop cannot await a fallible IPC receipt. Rust uses explicit write_vfs, open_vfs, new_staging_file + put_object, get_object/list_objects/delete_object, file_reference and open_file_reference. The staged native handle must be flushed/closed before put; successful kernel adoption is the only commit confirmation. After an uncertain put, retain the staging path and reconcile object state before retrying. Dropping a staged handle does not publish or silently adopt it. The JSON wire marker __atelier_file__ is identical across languages; Rust preserves it as JSON and explicitly resolves it into a read-only native handle; no automatic conversion of arbitrary serde_json values to file handles. Existing Python/Node behavior is unchanged. Raw filesystem APIs are not intercepted; the Rust AST checker covers recognised direct literal-path operations but not arbitrary dynamic paths or dependency resolution; this is not an OS sandbox and is not permission to bypass C4 or access SQLite directly. All persistent business file creation still uses the kernel index and staging directory. No kernel protocol or ownership changes.

The Rust SDK is published as a version-matched crate in [v0.0.9](../release/README.md). Published platform archives do not by themselves verify every example; see the release notes and tests for evidence.

The release workflow packages the Rust crate alongside the wheel and tgz, checks version alignment, and runs the same four-platform matrix as the kernel.
## Application startup handshake

The kernel sets `ATELIER_MANAGED_READY=1` for managed assembly and recovery,
rolling-update candidates, and processes with managed ports. After handler registration, the Python, Node.js
and Rust SDKs run the startup hook, if supplied, then send
`{"frame_type":"ready"}` on the domain's IPC output. If the hook fails, the SDK
sends a `ready` frame with an `error` string and returns the startup failure.

Managed assembly requires successful contract registration and the application Ready frame before publication. Custom clients send the same Ready frame after initialization completes. A handler in a domain that is still starting is unavailable to startup hooks. Initial attach and spec-bearing StartDomain report process attachment asynchronously. A successful update waits for durable assembly.
