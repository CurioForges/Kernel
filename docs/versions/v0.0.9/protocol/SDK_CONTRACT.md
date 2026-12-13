# SDK responsibility boundary (Python / Node.js / Rust)

The kernel owns domain lifecycle, registered routes, authenticated source identity,
global receipt state, persistence, and process supervision. `RegisterHandlers`
publishes the domain's declared handler contracts. Rolling updates and managed ports also use the
[startup handshake](#application-startup-handshake).

The SDK is a protocol client: JSON-lines transport, handler invocation and protocol
receipts, asynchronous receipt correlation, awaitable kernel storage messages, and
cleanup of its local connection resources. Request timeout or cancellation only
stops local waiting; it does not undo remote work. No automatic business retry.

Business semantics, authorization, error payload shape, concurrency, task queues, and dependency
orchestration belong to domains or product assembly. The kernel checks the declared JSON structure at
the message boundary. `DomainExecutionFailed` passes the domain's own error payload through.

For business facts, use the Constitution’s [producer authority rule](../architecture/CONSTITUTION.md#producer-authority).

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
  integer producer `version`, and 1–32 unique message types. Names and message types are at most
  128 UTF-8 bytes, with no surrounding whitespace or control characters.
- Each message type has three JSON Schema 2020-12 schemas and one example with all three fields.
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
as part of the same deployment. Built-in operations and kernel event subscriptions retain their
own protocols.

## Handler discovery

Send `QueryHandlers` to `kernel.registry` using authenticated domain IPC, or use the `handlers` operation on the authenticated local control pipe. Python `query_handlers`, Node.js `queryHandlers` and Rust `query_handlers` forward the same parameters. All four paths default to `view=full` and `scope=business`.

| Parameter | Meaning |
| --- | --- |
| `view` | `directory` returns summary rows with names, purpose, version, message capabilities and business generation metadata. `full` returns the complete contract, including schemas and examples. |
| `scope` | `business`, `builtin` or `all`. Built-ins are compiled into the kernel. |
| `domain`, `target`, `handler` | Exact case-sensitive filters combined with AND. Empty strings are unset. |
| `message_type` | Exact case-sensitive match on a declared literal type, including documented events. Caller-defined types and frames that lack a literal message type do not match this filter. A matching full row retains all messages in the contract. |
| `include_inactive` | Optional boolean, default false. Includes inactive business entries whose contracts are still present. Candidate and draining contracts stay private. |

The body has `count`, `routes`, `handlers` and `description`. Results sort by target; `routes` contains the selected target names and `description` contains the purpose of the sole match or null. An empty match has count zero. Each row has `target`, `domain`, `handler` and `description`. Business rows carry `status` and `instance_id`. Directory and mixed full rows identify `kind`; the full/business response preserves the historical business row shape. A full built-in row has `kind: "builtin"` and carries no generation or process state.

Directory rows keep literal types in `message_types`. Built-in rows also report `frame_types` when they accept native frames, `caller_defined_message_types: true` when callers can publish under their own type, and `accepts_other_message_types: true` when other types use a dispatcher fallback. These optional fields describe capabilities. The literal `message_type` filter still matches only `message_types`.

Built-in messages identify their native protocol and whether they return a completed receipt. Caller-defined message types are marked explicitly, and one-way frames or events have no result. These schemas describe the native protocol. Business schema admission still applies only to business handlers. Discovery displays examples as data and never invokes them. Built-in names are accepted by their existing domain IPC dispatchers. The business call CLI and HTTP invocation continue to address business routes.

Invalid view, scope and filter types return `invalid_handler_view`, `invalid_handler_scope` and `invalid_handler_filter`. When a projection exceeds the 3 MiB discovery budget, the kernel returns `handler_discovery_limit`; choose directory or narrow a filter. The existing full business size accounting and transport budgets still apply. No partial result is returned.

For CLI usage and JSON migration see [Control Pipe handler discovery](../operations/control-plane.md#35-handler-discovery).

## Native Infrastructure Facilities

8 个内核内置目标（`kernel.*`）全部由**单层 `AtelierDomain` 上的方法**提供，没有 `domain.registry` / `domain.storage` / `domain.supervisor` 之类的门面子对象（见本节末尾的"已移除"清单）。

| 内核目标 | 能力 | Python | Node.js |
| :--- | :--- | :--- | :--- |
| `kernel.registry` | 处理器发现（默认只返回业务契约） | `query_handlers()` | `queryHandlers()` |
| `kernel.storage` | 按域持久化（写严格限本域），支持[可选分页](../capabilities/storage-query-pagination.md) | `storage_insert` / `storage_update` / `storage_delete` / `storage_query` | `storageInsert` / `storageUpdate` / `storageDelete` / `storageQuery` |
| `kernel.logger` | 结构化日志、进度、查询与订阅 | `logger.debug/info/warn/error`、`query_logs`、`query_progress`、`subscribe_logs` / `unsubscribe_logs` | `logger.debug/info/warn/error`、`queryLogs`、`queryProgress`、`subscribeLogs` / `unsubscribeLogs` |
| `kernel.telemetry` | 高频遥测（SDK 提供订阅与回调） | `subscribe_telemetry` / `unsubscribe_telemetry`、`on_telemetry` | `subscribeTelemetry` / `unsubscribeTelemetry`、`onTelemetry` |
| `kernel.notify` | 告警广播 | `notify(level, message, title, details)`、`subscribe_notify` / `unsubscribe_notify` | `notify(...)`、`subscribeNotify` / `unsubscribeNotify` |
| `kernel.runtime` | 运行态拓扑查询 | `query_runtime()` | `queryRuntime()` |
| `kernel.observer` | 生命周期快照与事件流 | `query_observer()`、`subscribe_observer` / `unsubscribe_observer`、`on_observation` | `queryObserver()`、`subscribeObserver` / `unsubscribeObserver`、`onObservation` |
| `kernel.supervisor` | 域进程管控与滚动更新 | `supervisor_start` / `supervisor_stop` / `supervisor_restart` / `supervisor_update` | `supervisorStart` / `supervisorStop` / `supervisorRestart` / `supervisorUpdate` |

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
- 每条 `ObservationEvent` 的 `data.stats` 携带累计计数：`kernel_instance`、`sent_total`、`terminal_total`、`emitted_total`、`dropped_total`。**全部是自启动以来累计值，不是每秒增量**；消费方用相邻事件的差值算真速率，因事件有损而漏掉几条时，下一条携带的累计值会自动校正。没有额外的定时统计帧，也不需要轮询 `QueryRuntime`。`kernel_instance` 变化代表内核重启（累计值归零，须重置基线）。

## Local Transport Safeguards

SDK 只承担协议传输：连接两条命名端点、JSON-Lines 编解码、handler 分发与四阶段回执上报、回执关联。**它不实现任何策略**——没有默认超时、没有提交窗口、没有结果过期：

| 项 | Python | Node.js | 说明 |
| :--- | :--- | :--- | :--- |
| 超时 | `timeout=None`（默认不超时） | `options.timeout` 缺省 = 不超时 | 只有调用方显式传入才生效。超时只放弃本地等待，不取消内核侧执行，**也不丢弃已经写入内核那条消息的回执归属** |
| 结果寿命 | 取走或 `forget_result` | 取走或 `forgetResult` | 终态回执**不会自动过期**；未取走的结果占用的内存由域自己负责 |
| 构造参数 | 无 | 无 | `AtelierDomain(domain)`。历史上的 `max_pending` / `result_ttl` / `max_results` 全部删除——**不要再按它们调优** |

### 本地限制与内核终态的边界（硬约束）

内核是全系统唯一具备准入判定权的一方：每条真正提交给内核的消息都由内核给出明确终态。SDK 不得替内核判决，具体五条：

1. **没有默认超时**。不传 `timeout` 就一直等内核的初始回执与终态；只有调用方显式要求才允许本地放弃等待——这正是"SDK 不替内核决定这条消息失败"。
2. **已经写入就不许忘**。帧写进管道后，即使本地等待超时，SDK 仍保留该提交的回执归属（有界，`ORPHAN_LIMIT=4096`，先进先出），迟到的回执照样能关联到 `message_id` 并进入 `wait_result`。丢弃计入 `stats().dropped_orphan_receipts`，正常为 0。
3. **关闭后不许假装提交**。`shutdown()` 之后调用 `send` / `request` 立即以 `local_backpressure`（`data.reason="sdk closed"`、`submitted=false`）拒绝，不再"静默不写然后等超时"；被丢弃的帧计入 `stats().dropped_frames`。
4. **传输死亡不得沉默**。读端点 EOF 或读错误时，内核已经把该代际的在途消息收敛为 `ExecutionFailed`；SDK 必须以本地 `transport_closed` 立即终结所有等待（在途提交与正在等待的结果），不允许让调用方挂到自己的超时。`stats().transport_closed` 随之为真。
5. **一切丢弃都要可观测**。`stats()` 暴露十个计数：`pending` / `results` / `orphans` / `dropped_orphan_receipts` / `local_backpressure` / `unmatched_receipts` / `malformed_frames` / `unknown_statuses` / `dropped_frames` / `transport_closed`。它们只描述 SDK 自己的内存与本地失败，不代表内核状态。

### 两处"用内核词汇说话"的说明

- `_dispatch` 在域内**没有该 handler** 时回 `target_invalid`：路由仍在，是**本域自己**对无法处理的消息给出的回执，不是内核的准入裁决。
- handler 抛出的非 `DomainExecutionFailed` 异常由 SDK 兜底上报 `execution_failed`，载荷固定为 `{error:"handler_exception", reason}`。这是 SDK 定义的兜底 schema；业务需要自己的错误结构时应显式抛 `DomainExecutionFailed`。
- 回执状态若既不在四阶段（`sent`/`received`/`started`）也不在终态集合内，计入 `stats().unknown_statuses` 并丢弃，绝不静默当作"非终态"永久等待；找不到归属的回执计入 `unmatched_receipts`，无法解析的帧计入 `malformed_frames`。

本地状态与内核状态用词分离：`local_backpressure`（端到端已关闭，帧从未写入）、`transport_closed`（读端点 EOF/错误）、`result_in_use`（`forget_result` 时该结果仍有等待者）、`unknown_message`（id 从未在此 SDK 实例出现过）——**这四个都不是内核终态**，不会被内核发出，也不代表内核对这些消息的任何判断。

> `local_backpressure` 现在只有一个来源：端到端已关闭（`shutdown()` 或传输断开）。它表示帧**从未交给内核**，与 `completed` / `execution_failed` / `target_invalid` / `contract_invalid` 这些内核状态严格区分，调用方可以据此安全重试。孤儿保留上限是模块常量，不是构造参数。

`shutdown()` 是协作式的：把实例标记为已关闭、结束 `run` / `runAsync` 主循环、销毁端点流并让出事件循环。**它不会中断语言运行时里正在执行的业务函数**；进程停止与重启是内核 supervisor 的职责。SDK 没有独立的入站并发配额，也没有可配置的排空宽限期。

Async storage helpers send existing kernel.storage CRUD messages and return kernel
response data. They do not implement storage, transactions, migration or paging.
send returns kernel-assigned ID(s) after initial receipts for all unique targets: a
string target yields one id, a target list yields an id list.
wait_result/wait_results consume results by ID and never trigger a second send.
request combines send/wait for a single target.
Timeout is a caller decision, not an SDK policy: without an explicit timeout the SDK
waits for the kernel's receipt, and a local timeout only stops local waiting while the
receipt correlation is kept (bounded orphan retention). Results do not expire; consume
them with wait_result or release them with forget_result. `stats()` exposes transport
counters only and never represents kernel state.

Request context is a read-only snapshot of the current kernel envelope identity:
logical_id, message_id, source_domain, target and message_type. The SDK generates
no tracing identity, does not interpret or inject params._sdk, and does not add
correlation fields to logs. New outbound messages receive their identity from the
kernel. Local Future/Promise receipt correlation remains client plumbing.

Paired tests cover wire receipts, async RPC, large frames, resource bounds,
storage messages, opaque business payloads/errors, startup without a business health gate (port-bound domains require startup completion),
and connection cleanup. Runtime integration is tested with the installed packages.


## 内部执行和观察资源

Python/Node 的现有调用保持不变。SDK **没有独立的入站并发配额**，也不会因为本地容量拒绝内核投递；在途工作量由业务域自己控制（B6：handler 必须快速返回，长任务丢后台任务或队列）。同步阻塞或不响应取消的业务代码由进程停止隔离，SDK 不承诺能强制终止语言运行时中的任意函数。

观察与实时日志订阅仍为尽力副本，内核历史、每个订阅和进程出口均有内部资源上限。慢订阅、超大事件、订阅资源不足或断开可能产生缺口；不提供持久重放保证，不新增队列/背压/重连参数。普通日志的持久接收独立于这些副本，主库写入落后可由独立 WAL 缓冲及游标恢复。

## Port bindings and domain state

`domain.bindings` exposes the kernel-assigned private endpoint for each configured public port binding. See [端口绑定](../capabilities/port-bindings.md). `probe_handler` is compatibility-only and does not execute a health probe. Updates without explicit spec reread the source boot file.

`on_observation` / `onObservation` also receives DomainStatusChanged and DomainStateSnapshot (after `subscribe_observer` / `subscribeObserver`). The former is best-effort; the latter carries the latest current-state image and coalesces slow delivery. **The SDK keeps no state cache** — there is no `domain.observer` sub-object and no `domain_states` / `domainStates`; a caller that needs the latest image must retain it from the events it receives. No polling, persistent replay, or subscriber queue settings. See [域状态观察](../capabilities/domain-state-observation.md). The snapshot does not make ordinary lifecycle observations lossless.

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
- Creation is owner-scoped; `get`/`list`/`delete` accept an `owner` argument for cross-domain access. Deleting an object removes the physical file.
- `atelier-kernel --check` statically fails file operations whose string-literal path lacks `vfs://`; third-party libraries are not scanned.

## API semantics and naming (Python, Node.js, and Rust)

Two primitives, one rule:

| Primitive | Returns | Use for |
|---|---|---|
| `send(targets, type, params, data)` | message id (string target) or id list (list target) | fire-and-forget, pipelining, callback-driven flows |
| `request(target, type, params, data)` | the **whole terminal receipt** (`{status, data, message_id, …}`) | request/response, business CRUD, queries |

`request` takes a **single** target string, not a list: it forwards to `send` and then waits on the returned id, so a list would hand `wait_result` a list instead of an id and fail with `unknown_message`. To wait on several results, use `send` + `wait_results(ids)`. Read the business payload from `receipt["data"]`; a non-`completed` terminal raises `DomainRequestError` carrying the real status.

Business APIs MUST use `request` semantics and return the terminal receipt's `data`; `send` is the explicit low-level escape hatch. `send`-returning-id variants of business APIs are removed.

Naming rules:

- Python uses `snake_case`, Node uses `camelCase`; the same capability maps to the same name after case conversion.
- Operation methods are asynchronous across the three SDKs. Python and Node.js retain their documented run_async / runAsync lifecycle methods; Rust exposes run / run_with.
- All three SDKs follow the same kernel contracts. Language-specific API differences are documented below.

| Capability | Python | Node.js | Rust |
|---|---|---|---|
| Lifecycle and readiness | `run_async(on_start=, on_close=)`; `shutdown` | `runAsync({onStart, onClose})`; `run`; `shutdown` | `run`; `run_with(on_start, on_close)`; `shutdown` |
| Register handler | `handler(name, contract)` decorator | `handler(name, fn, contract)` | `handler(name, contract, f)` |
| Send or request | `send` (one or many); `request` (one target, terminal receipt) | `send` (one or many); `request` (one target, terminal receipt) | `send` (one), `send_many` (many); `request` returns a typed terminal `Receipt` |
| Wait or forget | `wait_result`, `wait_results`, `forget_result` | `waitResult`, `waitResults`, `forgetResult` | `wait_result`, `wait_results`, `forget_result`; waits take explicit optional `Duration` and `wait_results` returns ordered per-ID results |
| Report and observe | `report_receipt` and `on_receipt/log/notify/observation/telemetry` | `reportReceipt` and `onReceipt/Log/Notify/Observation/Telemetry` | `report_receipt` and `on_receipt/log/notify/observation/telemetry` |
| Domain storage | `storage_insert/update/delete/query` | `storageInsert/Update/Delete/Query` | `storage_insert/update/delete/query`; use JSON values for query parameters |
| Discovery and read-only queries | `query_handlers/logs/progress/runtime/observer` | `queryHandlers/Logs/Progress/Runtime/Observer` | `query_handlers/logs/progress/runtime/observer` |
| Supervision | `supervisor_start/stop/restart/update` | `supervisorStart/Stop/Restart/Update` | `supervisor_start/stop/restart/update` |
| Stream subscriptions | `subscribe_*` / `unsubscribe_*`; register callbacks first | `subscribe*` / `unsubscribe*`; register callbacks first | `subscribe_*` / `unsubscribe_*`; register callbacks first |
| Notify / structured log | `notify` / `logger` | `notify` / `logger` | `notify` / asynchronous `log` |
| C4 objects | `enable_file_interception` and `put_object`, `get_object`, `delete_object`, `list_objects` | `enableFileInterception` and `putObject`, `getObject`, `deleteObject`, `listObjects` | Explicit `write_vfs`, `open_vfs`, `new_staging_file` and `put_object`; no interception or auto-adoption on Drop |
| Managed ports | `bindings` property | `bindings` property | `bindings()` |

An explicit timeout stops the local wait, not an operation already dispatched. Rust's
`Option<Duration>::None` does not add a timeout. See [C4](#c4-file-objects-vfs)
and the [Rust-specific boundary](#rust-sdk-c4-and-language-specific-api-boundary)
for explicit adoption and file-reference behavior.

## 域侧端点与 SDK 形态

**传输**：内核不向域传递 fd/HANDLE，而是创建两条**单向命名端点**，由域主动连接：

| 环境变量 | 方向 | 域侧打开方式 |
|---|---|---|
| `ATELIER_IPC_IN` | 内核 → 域 | Python：Windows `open(IN, "rb", buffering=0)`；Unix `socket(AF_UNIX).connect(IN)` 后 `makefile("rb", buffering=0)`。Node：`net.createConnection(IN)` |
| `ATELIER_IPC_OUT` | 域 → 内核 | Python：Windows `open(OUT, "wb", buffering=0)`；Unix 同上再 `makefile("wb", buffering=0)`。Node：`net.createConnection(OUT)` |

- Windows 用命名管道（`\\.\pipe\atelier-<domain>-<nonce>-{in,out}`），可以用文件 API 直接开；
- Unix 是 domain socket，**必须 `connect()`**：`open()` 对 socket 文件会失败。自带客户端时别照抄 Windows 的写法；
- 两条端点各自单向——**不要**合成一条双向连接：Windows 上同一句柄的阻塞读会串行化写；
- 域在 `on_start` 完成后，若带 `ATELIER_MANAGED_READY=1`，必须发 `{"frame_type":"ready"}` 帧，内核据此激活端口转发。

**SDK**：单层 `AtelierDomain`、全异步、无门面客户端类、无同步 API、无 `_async` 别名。旧版 `domain.registry` / `domain.supervisor` / `attach_stdlib_logging` / `discover_handlers` / `get_handler_description` / `close` 均已移除，对应能力改为上表中的主类方法。


## Rust SDK: C4 and language-specific API boundary

The Rust crate at [sdk/rust](../../../../sdk/rust/README.md) uses the same wire protocol and object index, without linking kernel internals. Its single-layer async API uses snake_case; send_many is the multi-target form of send, run_with supplies lifecycle hooks. log and report_receipt await transport writes. Rust callbacks must return promptly. The fixed serialized write buffer waits for IO; no business admission policy, default timeout or automatic retry. An explicit timeout before queue admission reports submitted=false; after enqueue delivery may be uncertain. Local timeout is not a kernel terminal. Results have the same explicit consumption/forget lifetime. wait_results returns per-ID outcomes in input order.

**Rust-specific C4 exception:** the automatic interception and close-adoption rules above apply to Python/Node. Rust std::fs and tokio::fs cannot be transparently monkey-patched and Drop cannot await a fallible IPC receipt. Rust uses explicit write_vfs, open_vfs, new_staging_file + put_object, get_object/list_objects/delete_object, file_reference and open_file_reference. The staged native handle must be flushed/closed before put; successful kernel adoption is the only commit confirmation. After an uncertain put, retain the staging path and reconcile object state before retrying. Dropping a staged handle does not publish or silently adopt it. The JSON wire marker __atelier_file__ is identical across languages; Rust preserves it as JSON and explicitly resolves it into a read-only native handle; no automatic conversion of arbitrary serde_json values to file handles. Existing Python/Node behavior is unchanged. Raw filesystem APIs are not intercepted; the Rust AST checker covers recognised direct literal-path operations but not arbitrary dynamic paths or dependency resolution; this is not an OS sandbox and is not permission to bypass C4 or access SQLite directly. All persistent business file creation still uses the kernel index and staging directory. No kernel protocol or ownership changes.

The Rust SDK is published as a version-matched crate in [v0.0.9](../release/README.md). Published platform archives do not by themselves verify every example; see the release notes and tests for evidence.

Rust static checking includes .rs domain source using syn AST: explicit database/kernel imports/paths, literal IPC names, source inclusion outside domain, recognised native file APIs with literal paths (even vfs://). Native exemptions never waive Rust M4/M5. Not whole-program analysis or Cargo dependency resolution. The release workflow packages the Rust crate alongside wheel/tgz, checks version alignment, and runs the same four-platform matrix as the kernel.
## Application startup handshake

The kernel sets `ATELIER_MANAGED_READY=1` for rolling-update candidates and
processes with managed ports. After handler registration, the Python, Node.js
and Rust SDKs run the startup hook, if supplied, then send
`{"frame_type":"ready"}` on the domain's IPC output. If the hook fails, the SDK
sends a `ready` frame with an `error` string and returns the startup failure.

Rolling candidates must register handlers and finish the handshake. SDKs or
custom clients that only register handlers can still start as ordinary domains
without managed ports. As rolling candidates they time out and the previous
generation continues serving. Custom clients can send the same frame after
initialization completes.
