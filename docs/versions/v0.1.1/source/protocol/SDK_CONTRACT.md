# Domain client and message contract

The public interface is [C ABI 2.0](CLIENT_ABI.md). One Rust native client owns IPC and callback/receipt handling. Python, Node.js, Go and Rust use generated bindings; C uses the generated header. Historical SDK method names are not current APIs or installable packages. The existing filename is retained for stable documentation links.

The kernel owns domain lifecycle, registered routes, authenticated source identity,
global receipt state, persistence, and process supervision. `RegisterHandlers`
publishes the domain's declared handler contracts. Rolling updates and managed ports also use the
[startup handshake](#application-startup-handshake).

The Rust native client is a protocol client: length-prefixed [domain IPC](../capabilities/transport.md#帧格式), handler invocation and protocol
receipts, asynchronous receipt correlation, awaitable kernel storage messages, and
cleanup of its local connection resources. Request timeout or cancellation only
stops local waiting; it does not undo remote work. No automatic business retry.

Business semantics, authorization, error payload shape, concurrency, task queues, and dependency
orchestration belong to domains or product assembly. The kernel checks the declared JSON structure at
the message boundary. `DomainExecutionFailed` passes the domain's error payload through unchanged.

For business facts, use the Constitution’s [producer authority rule](../architecture/CONSTITUTION.md#producer-authority).

![Messages and processors: registration and admission, durable waiting or volatile rejection, four-stage receipts, independent interaction and result modes.](../figures/messages-en.svg)

Solid arrows show the execution path; the amber box denotes passive waiting, not a receipt. Source: [Router](../../../src/router.rs), [source-generation waiting](../../../src/router/waiting.rs), [Ledger](../../../src/services/ledger.rs), [sessions](../../../src/router/sessions.rs), and [native client](../../../client/src/lib.rs).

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
ID identifies the delivery; use `atelier_request` or the completion callback of `atelier_begin` for its result.
`atelier_request` returns the complete `completed` receipt on success and exposes
failure through the language's error API. Handle a failure or a local wait
ending without a receipt as that distinct outcome; see
[local transport and waiting](#local-transport-safeguards). Diagnostics for an
observed anomaly and explicit acceptance tests are separate from normal
consumption of successful results.

## Business handler contracts

Supply each complete contract including `name` to [`atelier_handler`](CLIENT_ABI.md#direct-callbacks) before `atelier_run`. The client sends the batch as
`params.handlers` on `kernel.registry` / `RegisterHandlers`. The native client waits for the terminal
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
  A built-in handler may also return this status during native input processing after Started
  (for example, an invalid discovery view). Only admission rejections prove the rejected child
  was never delivered; inspect the receipt stages and details.
  `response_contract_invalid` means a handler reported success with a result that failed
  validation. The operation may have taken effect. Neither the kernel nor the native client retries it.
  Error details include `error`, `target`, `message_type`, `field` and `schema_path` without
  embedding request or result values. `execution_failed` still carries original domain failures.

Name-only registration and inferred descriptions are unsupported. Migrate producers and callers
as part of the same deployment. Built-in operations use the same handler admission, delivery and
receipt mechanisms. One-way native frames and events retain their transport protocols.

### Streaming results

A message declaration can set `result_mode` to `stream` and supply `chunk_schema` and
`example.chunk`. The kernel validates increments against the compiled contract bound to
the actual delivery. `result_mode` defaults to `single`.

All business calls use `send` frames and all business deliveries use `deliver` frames. A request via
`atelier_request` or `atelier_begin` with a non-null chunk callback sends `accepts_stream: true`
after it installs a consumer. The registered contract determines the result mode. A streaming
contract without a consumer returns `contract_invalid` with `stream_consumer_required`
before delivery. A single-result contract returns its terminal receipt without invoking
the increment consumer.

The kernel sets `result_mode: "stream"` on a streaming delivery. The handler emits increments
against its kernel-assigned message ID through `atelier_emit(scope, value)`. A
zero-based index and one outstanding credit per message keep increments ordered and bounded.
The client returns credit after a successful chunk reply. Other calls can continue during backpressure.

Increments travel on the original authenticated generation channels. The four-stage lifecycle
and delivery policy apply to the one message. Success requires consumption of all increments
and returns the declared `result_schema` value. A stream can have zero increments or fail
after partial consumption. Increments are temporary and unavailable for audit replay or resumption.

A caller can abandon an asynchronous streaming or session operation with `atelier_cancel`. The native client sends `cancel_invocation` with the submission
`seq`. If cancellation wins, the kernel commits one `execution_failed` terminal and revokes
outstanding delivery. It signals the actual stream producer with a reverse `cancel_invocation`
carrying `message_id` and `cause` on that generation's transport. The native client releases credit
waiters and exposes cancellation via `atelier_wait_cancelled`. Ordinary streams use this mechanism without an event subscription.
The execution domain owns stopping work and cleaning up resources.

### Handler sessions

`interaction_mode` defaults to `ordinary` and is independent of `result_mode`. A session
invocation uses optional `session` metadata in `send`, separate from business `params` and
`data`. The lifecycle operations are `{operation: "open"}`, `{operation: "call", session_id}`
and `{operation: "close", session_id}`. Use `atelier_request` or `atelier_begin` with the session object in the request body and an optional chunk callback. Open uses operation "open"; subsequent calls use operation "call" with the session_id; close uses message type SessionClose and operation "close" with that session_id.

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

Local CLI call is for ordinary invocation (single or streaming); the envelope accepts optional delivery, not a session argument. CLI `call --stream` installs a native ordinary-stream consumer. Each output line is an
increment frame or the terminal receipt. The CLI returns credit after output is flushed,
and its local connection owns cancellation of that call when disconnected.

## Handler discovery

Send `QueryHandlers` to `kernel.registry` using authenticated domain IPC or local `atelier-kernel call` with `--envelope`. The authenticated local control pipe also provides a `handlers` operation. `atelier_registry(scope, "QueryHandlers", input)` forwards the same parameters. All paths default to `view=full` and `scope=business`.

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

Invalid view, scope and filter types return `invalid_handler_view`, `invalid_handler_scope` and `invalid_handler_filter`. When a projection exceeds the 3 MiB discovery budget, the kernel returns `handler_discovery_limit`; choose directory or narrow a filter. The discovery response budget is independent of the AK02 transport, which has no fixed business frame byte cap. No partial result is returned.

For CLI usage and JSON migration see [Control Pipe handler discovery](../operations/control-plane.md#35-handler-discovery).

## Native Infrastructure Facilities

按 [能力索引](../capabilities/INDEX.md#内置设施) 找到内置目标和协议说明，再查 [C ABI 操作](CLIENT_ABI.md#operation-reference)。

### Lifecycle operation diagnostics

`kernel.supervisor` StartDomain, RestartDomain, and UpdateDomain may return an `operation_id` in successful receipt data. A failed call can carry `data.diagnostics` alongside its existing error and reason. The client returns that payload in `error.data`. StopDomain retains its existing `completed` envelope and can include diagnostics when process cleanup remains incomplete. Use `kernel.logger.QueryLogs` with `operation_id` to retrieve associated lifecycle records and subprocess output through existing Logger access. See [process diagnostics](../capabilities/process-diagnostics.md).

`kernel.logger.QueryLogs` returns retained terminal progress in the existing log page, with its progress key, state, value and verified producing-period identity. Use `QueryProgress` for the current active snapshot. See [progress state](../capabilities/progress.md).

Use QueryLogs with `parent_group_id` for a single level of retained log groups or `group_id` for the raw history of one group. The same client method forwards both views. See [log groups and cursors](../capabilities/log-query-pagination.md#browse-log-groups).

The host owns the `kernel` domain lifecycle. Domain management requests targeting `kernel` are rejected. Ordinary calls to its published handlers use the caller's normal causal context.

## Business message delivery

Business callers can choose durable delivery or temporary delivery. Omit `delivery`
for the default `durable`, or set it to `volatile` for temporary delivery.
`message_type` selects the handler contract. Both choices use the same [submission
identity and deduplication](MESSAGE_IDENTITY.md). Volatile requests and results stay
out of the persistent message ledger. Kernel facilities choose their own policy; the business field never requests Ephemeral.

| Target domain | Durable | Volatile |
| --- | --- | --- |
| Online | Normal routing and contract validation | Normal routing and contract validation |
| Assembled and offline | Wait on the source generation until the target publishes its ready route | Immediate `TargetInvalid` |
| Unassembled | Immediate `TargetInvalid` | Immediate `TargetInvalid` |

An online target with a missing handler returns `TargetInvalid`. A contract
mismatch returns `ContractInvalid`. While a message waits for a target, callers
receive their first receipt when the target accepts it (`Sent`) or when the
kernel settles it with a terminal failure. The original IDs, payload, and causal
context carry through to dispatch. Ledger alone records the internal awaiting_target state; the source-generation container is a passive waiting location with no separate lifecycle state. It holds the payload in memory, not in the target Outbox. There is no public fifth receipt or observed waiting phase, and no Sent during the wait. Local wait deadlines continue to apply. Existing session close is settled by the kernel under the session contract; session identity is never transferred to a replacement generation.

Source retirement or disconnect settles that generation's waiting messages with
`ExecutionFailed` (source_generation_retired or source_generation_disconnected, execution_outcome: not_started). Target removal settles waiting messages for that target with
`TargetInvalid` (target_unassembled). Each new source generation starts with an empty waiting
container. Already delivered work follows the established drain rules. A kernel
restart settles old durable work through ledger recovery without replay.

In the internal Rust client, use `RequestOptions.delivery` or `send_with_delivery` /
`send_many_with_delivery` with `MessageDelivery::Volatile`. The [unified ABI and
generated bindings](CLIENT_ABI.md#requests-and-delivery) accept the same intent
in the existing JSON body.

## Event Stream Delivery Contract

The native client identifies each system push by the delivery frame's `target` and `message_type` together. Business handlers may declare these same message types and receive them through the normal four-stage lifecycle.

| Target | System event type |
| --- | --- |
| `kernel.logger` | `LogEvent` |
| `kernel.telemetry` | `TelemetryEvent` |
| `kernel.notify` | `NotifyEvent` |
| `kernel.observer` | `ObservationEvent` (the client also recognizes `KernelStats` here) |

System pushes use `DeliveryPolicy::Ephemeral`.
- Zero receipt frames: Domains never report receipt acknowledgements (`received`, `started`, `completed`) for system push events.
- Explicit subscription: `atelier_on` only registers **local** listeners; they do not subscribe. Register listeners with `atelier_on`; call SubscribeLogs / SubscribeTelemetry / SubscribeNotify / SubscribeObserver on their matching facility method, and the matching Unsubscribe operation when done. There is no automatic subscription at `run` startup.
- Automatic teardown: When a subscriber domain terminates or faults, the kernel automatically unregisters its subscriptions to prevent stale subscriptions or memory leaks.
- 累计计数和实例切换语义见 [观察计数与速率](../capabilities/observation.md#观察计数与速率)。

## Local Transport Safeguards

统一 Rust 原生客户端负责命名端点传输、独立信封与载荷编解码、handler 分发、回执上报与关联。客户端的本地状态不是内核的准入或执行判决。

调用方法见 [ABI 操作](#client-operations)。本地时限、初始回执关联和已知 ID 的结果槽见[等待与结果所有权](#result-ownership)。

### 本地限制与内核终态的边界（硬约束）

内核是全系统唯一具备准入判定权的一方：每条真正提交给内核的消息都由内核给出明确终态。客户端不得替内核判决。使用 `atelier_stats` 查询客户端计数。

1. **关闭后不许假装提交**。`atelier_shutdown` 之后从客户端提交新请求立即以 `local_backpressure`（`data.reason="sdk closed or not connected"`、`submitted=false`）拒绝，不再"静默不写然后等超时"；被丢弃的帧计入 `atelier_stats` 返回的 dropped_frames。
2. **本地断开不证明权威终态**。客户端在读端点 EOF 或读错误时以本地 `transport_closed` 结束尚未完成的等待。它没有因此取得、代写或证明内核已提交的权威终态，也不能据此断定远端未执行。拿不到已确认的结果时保留原操作身份，通过业务域公开契约恢复或确认，不能仅凭断线自动重发。内核故障收敛见 [宪法](../architecture/CONSTITUTION.md#核心可靠性重实现的内部边界)，重启与业务幂等边界见 [消息身份](MESSAGE_IDENTITY.md)。
3. **一切丢弃都要可观测**。`atelier_stats` 暴露九个计数与 transport_closed 布尔状态：`pending` / `results` / `orphans` / `dropped_orphan_receipts` / `local_backpressure` / `unmatched_receipts` / `malformed_frames` / `unknown_statuses` / `dropped_frames` / `transport_closed`。它们只描述客户端自身的内存与本地失败，不代表内核状态。

### 回执与本地诊断

- 统一客户端在域内**没有该 handler** 时回 `target_invalid`：路由仍在，是**本域自己**对无法处理的消息给出的回执，不是内核的准入裁决。
- 域的语言运行时捕获业务异常和无法编码的结果，使用 `atelier_fail` 返回 `{"error":"handler_exception","reason":"…"}`。显式业务失败直接返回原始失败载荷。回执身份由 Rust 客户端持有。
- 客户端使用内核提供的消息身份和已完成的逐消息契约检查。业务对象转换或打开 C4 文件失败时，用该消息的 `execution_failed` 回执表达实际错误。信封损坏、协议版本不匹配和传输中断沿用[域 IPC 故障路径](../capabilities/transport.md#帧格式)。业务响应按原内容传递，不按编码大小改写终态。
- 内核接受并持久化 Durable 消息的终态，再向调用方发布。客户端的编码兜底发生在写入 IPC 之前。IPC 写入失败沿用传输故障路径，未完成消息由内核按 [C3 故障收敛规则](../architecture/CONSTITUTION.md#c3--四阶段回执与零盲发契约)处理。
- 回执状态若既不在四阶段（`sent`/`received`/`started`）也不在终态集合内，计入客户端 unknown_statuses 并丢弃，绝不静默当作"非终态"永久等待；找不到归属的回执计入 `unmatched_receipts`，无法解析的帧计入 `malformed_frames`。

`local_backpressure` 表示提交前本地不可写，`transport_closed` 表示传输连接关闭。它们都是客户端状态，不能据此推断内核终态。

> `local_backpressure` 带 submitted=false 表示本次未交给内核（例如客户端未连接、已关闭或已运行过）。该本地错误不是内核终态。只有明确未提交且请求仍符合业务意图时才可重新发起；不能由其他断连或超时推断未提交。

`atelier_shutdown` 是协作式的：把实例标记为已关闭、结束 `run` 主循环、销毁端点流并让出事件循环。**它不会中断语言运行时里正在执行的业务函数**；进程停止与重启是内核 supervisor 的职责。客户端没有独立的入站并发配额，也没有可配置的排空宽限期。

Async storage helpers send existing kernel.storage CRUD messages and return kernel
response data. They do not implement storage, transactions, migration or paging.

The current `atelier_storage` / StorageQuery operation forwards `aggregate` (`count` or `exists`) within params without inserting a default limit. Explicit paging options reach the kernel for rejection.
See the [StorageQuery contract](../capabilities/storage-query-pagination.md#精确聚合)
for result shapes, matching and snapshot scope.

The client submits complete domain declarations and forwards association queries
and revision conditions to `kernel.storage`. Any authenticated domain can omit
`group_id` to discover all groups as `{"groups":[...]}` or pass a group ID to read
its committed metadata. StorageAssociationQuery always uses Ephemeral infrastructure delivery,
regardless of the caller's business delivery intent. The storage transaction owns write authorization, alignment
and synchronized writes. See [atomic data associations](../capabilities/atomic-data-associations.md).

Request context is a read-only snapshot of the current kernel envelope identity:
logical_id, message_id, source_domain, target and message_type. The client does not create a tracing identity or require hand-written params._sdk. It automatically propagates the active callback scope on nested calls and log frames; kernel-verified context and actual log append determine the causal fields. See [actual log grouping](../capabilities/log-query-pagination.md#message-and-period-observations). New outbound messages receive their identity from the
kernel. Local Future/Promise receipt correlation remains client plumbing.

Paired tests cover wire receipts, async RPC, large frames, resource bounds,
storage messages, opaque business payloads/errors, startup without a business health probe (managed assembly requires handler registration and the application Ready handshake),
and connection cleanup. Runtime integration is tested with the native library.


## 内部执行和观察资源

客户端 **没有独立的入站并发配额**，也不会因为本地容量拒绝内核投递；在途工作量由业务域自己控制。 ABI 同步外语回调共享客户端的阻塞线程池；超过可用工作线程的调用会等待调度，并不构成内核按处理器串行执行或固定入站数量拒绝。异步延迟完成可释放工作线程。参见 [C ABI](CLIENT_ABI.md#direct-callbacks)。按 B6 避免阻塞客户端的传输与分发；执行型处理器异步等待契约承诺的工作完成后返回，提交型处理器在完成契约定义的提交后返回。同步阻塞或不响应取消的业务代码由进程停止隔离，客户端不承诺能强制终止语言运行时中的任意函数。

观察与实时日志经异步分发进入订阅代际的公共出口。超过内存窗口的普通观察事件进入临时 SQLite，域状态快照保留合并语义。传输关闭会释放代际积压，历史查询仅覆盖既有保留窗口。普通日志的持久接收独立于实时副本，主库写入落后可由独立 WAL 缓冲及游标恢复。详见[出口积压](../capabilities/outbox-overflow.md)。

## Port bindings and domain state

`atelier_bindings` exposes the kernel-assigned private endpoint for each configured public port binding. See [端口绑定](../capabilities/port-bindings.md). `probe_handler` is compatibility-only and does not execute a health probe. For how updates without an explicit spec resolve the source, see [UpdateDomain](../operations/control-plane.md).

The `observation` event listener also receives DomainStatusChanged and DomainStateSnapshot (after SubscribeObserver via atelier_observer). The former is best-effort; the latter carries the latest current-state image and coalesces slow delivery. **The native client keeps no state cache**; a caller that needs the latest image must retain it from the events it receives. No polling, persistent replay, or subscriber queue settings. See [域状态观察](../capabilities/domain-state-observation.md). The snapshot does not make ordinary lifecycle observations lossless.

## Directed domain events

`kernel.events` sends ordered, generation-bound snapshots and changes to explicitly subscribed participants. Register the domain_event callback using atelier_on before SubscribeDomainEvents. Subscribe and unsubscribe use standard request receipts. `DomainEvent` is a kernel-to-domain event without a reply. See [directed domain events](../capabilities/domain-events.md) for subscription semantics, payload, and lifecycle.

## C4 file objects (VFS)

ObjectHub returns a JSON object containing `owner`, `virtual_path`, `access_path`, `size`, `file_type`, `created_at` and `updated_at`. Pass that object unchanged. Open its relative `access_path` with ordinary APIs in the supervised working directory. Physical paths and internal IDs stay in the kernel. External assets and the runtime remain under application control.

Declare a file slot with `{"x-atelier-c4":true}` in the handler JSON Schema, for example `{"properties":{"clip":{"x-atelier-c4":true}}}`. The existing validator checks the logical key, published index entry and matching access path there. Registration examples require a valid shape, without a live object. A physical path in that slot fails the individual contract. Unmarked business strings, external file names and prose receive no C4 inspection. No automatic handle conversion occurs.

Write a relative TMP, close writers and request `StorageObjectPut` with `virtual_path` and relative `staging_path`. A new object belongs to the caller. Set `owner` to replace another domain’s existing object. Any domain can get, list, read, edit or delete existing objects. Editing an open file is visible in place. Use a separate TMP and put for atomic replacement. Closing a file never publishes it. Delete through `StorageObjectDelete` for consistent index removal across platforms.

Put indexes new names before moving data, reuses the object ID on replacement and reports the failed stage and rollback outcome. Get refreshes size and modification time without reading contents. List returns indexed metadata. A missing file does not silently remove its record. Resolve uncertain outcomes before retrying. See [C4 deployment and limitations](../capabilities/native-c4.md) and [ABI](CLIENT_ABI.md#c4).

## Client operations

[Native operation reference](CLIENT_ABI.md#operation-reference) covers all languages. `atelier_request` returns the completed receipt. `atelier_begin` delivers the outcome by callback and supplies an operation ID for cancellation. `atelier_fanout` returns one envelope per target in order. Facility methods return completed data. The kernel applies the declared schema, including boolean `upsert` with default true.

### Result ownership

客户端负责请求关联、等待、回执分发与结果释放。省略 `timeout_ms` 或传 null 时无本地超时。普通调用的本地超时只结束等待。会话开启、执行和流式消费超时会请求内核终止对应在途消息。操作 ID 仅用于取消，回执中的消息 ID 可用于追踪。已提交但未取得 ID 时，客户端仍按连接、序号和预期目标保留关联，直到各目标收到首个权威回执或连接关闭。孤立结果在终态释放。单个目标失败保持在扇出结果的原位置。超时、取消和断连均不授权自动重发。

## Domain endpoints

The native client connects both unidirectional named endpoints on Windows and Unix. Domains never read endpoint variables, open pipes or send frames. [Transport](../capabilities/transport.md) documents the envelope. [Ready declarations](../capabilities/atomic-data-associations.md) and their independent `ready_result` remain generation-bound.

## Application startup handshake

The kernel sets `ATELIER_MANAGED_READY=1` for managed assembly and recovery,
rolling-update candidates, and processes with managed ports. After handler registration, the native client runs the startup hook, if supplied, then sends
`{"frame_type":"ready"}` on the domain's IPC output. If the hook fails, the native client
sends a `ready` frame with an `error` string and returns the startup failure.

Managed assembly requires successful contract registration and the application Ready frame before publication. The unified client sends Ready after initialization completes; applications use the C ABI rather than constructing IPC frames. A handler in a domain that is still starting is unavailable to startup hooks. Initial attach and spec-bearing StartDomain report process attachment asynchronously. A successful update waits for durable assembly.
