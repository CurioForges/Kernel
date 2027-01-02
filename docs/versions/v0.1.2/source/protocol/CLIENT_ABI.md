# Atelier client ABI 2.0

The domain is an independent OS process. Load the library from the matching runtime archive. Only the Rust client connects to the two authenticated endpoints. The C boundary carries local calls, never AK02 frames. The kernel owns registration, validation, routing, ordering and durable outcomes. See [handler contracts](SDK_CONTRACT.md#business-handler-contracts), [message identity](MESSAGE_IDENTITY.md) and [the capability index](../capabilities/INDEX.md).

## Loading

The current formal target archive contains `include/atelier.h`, `atelier_client.dll` and its MSVC import library on Windows x86_64, or `libatelier_client.so` on Linux x86_64. Linux ARM64 is an optional supplementary verification target only. macOS (all architectures) and Windows ARM64 are excluded from adaptation, test and release targets. See [platform support](../release/README.md#platform-support). Keep the library loaded through completion of all calls and frees. Use C calling convention. The high 16 bits of `atelier_version()` are the major, the low 16 the minor. Require major 2 before calling other exports. The version encoding describes compatibility; v0.1.0 permanently freezes the public contract, including existing signatures, ownership and required semantics. Pass `"abi":2` when opening.

Use the official generated bindings in the runtime archive's `bindings/` directory.
The generator reads `include/atelier-abi.json` from the same Rust exports as
`include/atelier.h`. Language bindings expose every native export and the nine
facility methods without duplicating IPC or business contracts.

| Runtime | Local interface |
|---|---|
| Python | Import `Binding` from `bindings/python/atelier.py`. It loads the matching library, converts JSON, owns native results and supports asyncio callbacks and waits. |
| Node.js | Use `bindings/node/index.cjs` with the declared Koffi dependency. Use the Async methods for waits requiring the JS event loop; preserve large integers with BigInt. Node requestAsync and periodAsync await the native begin completion without occupying a host worker for the full wait. The one-shot begin/period completion callback is released by the generated binding after its invocation returns (or native start rejection); other callback lifetimes remain unchanged. |
| C | Include `include/atelier.h`, link against the matching native library and keep it alive. Use a JSON implementation that preserves integer IDs. |
| Go | Use the `bindings/go` module with cgo, a native compiler and libffi. Create direct callback closures with `NewCallback` and release them after handle close and all calls complete. |
| Rust | Use `bindings/rust` as a path dependency and the matching library. Direct generated declarations, owned results, callback panic boundary and optional Tokio blocking adapter are included. |

For native builds run `cargo build --locked --release` from the repository root
and generate the bindings with `python client/bindings/generate.py <output>`.
Set `ATELIER_CLIENT` to the absolute matching library path where applicable;
see the generated binding README and four minimal runnable domain examples.
The C ABI below remains the authoritative low-level interface. The bindings
only perform language conversion and lifetimes; use `atelier_describe` for
current facility and operation contracts. Raw native acceptance consumers remain
in `tests/ffi`; generated-consumer acceptance is in `tests/bindings`.

## Direct callbacks

Use `atelier_open` with `{"abi":2,"domain":"worker"}`. Check `atelier_version() >= 0x00020000` within major 2. The client implements dispatch, receipt correlation, stream credit, callback scheduling and causal scope. A domain can run using the following sequence.

1. Register each complete [handler definition](SDK_CONTRACT.md#business-handler-contracts) with `atelier_handler(handle, definition, fn)`. Register listeners with `atelier_on(handle, event, fn)`. Definitions go to the registry at startup. Use one callback per registration.
2. Call `atelier_run(handle, options, start, close)`. Pass NULL for unused options or hooks. Options accept `storage_associations`. The startup hook can call `atelier_bindings(scope)`, finish port setup and subscribe. Returning success releases the startup handshake. The close hook runs on exit from the running phase. `atelier_shutdown(scope)` requests cooperative shutdown. From the owner thread, wait for run and outstanding calls, then use `atelier_close(handle)` once. Never close or unload the runtime from inside its own callback.
3. A callback receives a borrowed `uint64_t scope` and a borrowed UTF-8 JSON string. A handler gets message IDs, source, target, type, params, data, optional session information and stream mode. A hook gets JSON null. A listener gets the event payload. The scope is the client argument during this call. Use it for nested work, including `atelier_log` and `atelier_period(scope, name, work)`. The client applies causal context without a parent ID or a thread-local variable in the host. A synchronous scope expires on return. A deferred scope lasts through completion or cancellation.
4. Return `atelier_ok(json)` for a value, NULL for success with null, or `atelier_fail(json)` with the original failure. A callback may transfer an owned call result directly. Rust consumes the returned pointer exactly once. Catch host exceptions before returning across C. An exception may be encoded as `{"error":"handler_exception","reason":"…"}`. Listener return values are discarded after release.
5. Callbacks may overlap and may run on foreign threads. The transport reader does not enter host code. Keep callable objects and their runtime alive until all calls and `atelier_close` finish. A synchronous host may call back into the client. An event-loop host must use its FFI's asynchronous calling convention for waits that require its own loop, including streaming and self-calls. A cancelled operation can leave already executing foreign code running. The native client dispatches separate invocations independently, including invocations in the same session. Synchronous foreign callbacks execute on the client's blocking thread pool (Tokio's default maximum of 512 in the current runtime), shared by that client's handlers, not by all domains. This is a worker resource limit, not a handler admission limit. Deferred callbacks release the blocking worker while awaiting their completion. A handler that waits for its contractual result need not return prematurely.

A nested request can transfer its native outcome directly to Rust when the outer handler contract declares the entire receipt as its result. If the outer contract declares only the business result, consume the inner receipt and return its data with atelier_ok (or propagate its failure).

```c
static char *forward(uint64_t scope, const char *message) {
    return atelier_request(scope, "order.echo", "echo", NULL, NULL);
}
```

See [two runnable Python domains](../examples/README.md) and the five standalone consumers in `tests/ffi/direct.*`. The latter use the same test declaration provided by the kernel integration harness.

## Requests and delivery

`atelier_request(scope, target, message_type, body, chunk)` returns a completed receipt. Pass NULL for an empty body. The body groups `params` and `data` (each defaults to an empty object), optional `timeout_ms`, optional `session`, and optional `delivery`. For an ordinary single-result batch use `atelier_fanout` with a JSON array of targets. It has no chunk callback or session argument and returns ordered per-target outcomes after one submission; use request/begin for stream or session operations. Result correlation and retention belong to the client. Receipt IDs remain available for logs and identity.

`atelier_request`, `atelier_begin` and `atelier_fanout` accept `"delivery":"durable"` (the default) or `"delivery":"volatile"` in the existing JSON body. The generated bindings use that same body. Both intents preserve deduplication. A durable submission to an assembled offline domain waits for target readiness. See [business message delivery](SDK_CONTRACT.md#business-message-delivery).

The two axes are independent of each other and of the delivery intent. Register both per message. The kernel binds the declared combination at delivery.

| `interaction_mode` | `result_mode` | Caller |
|---|---|---|
| `ordinary` (default) | `single` (default) | Omit session, NULL chunk |
| `ordinary` | `stream` | Omit session, supply chunk callback |
| `session` | `single` | Include session, NULL chunk |
| `session` | `stream` | Include session, supply chunk callback |

For streams declare `chunk_schema` and `example.chunk`. Producers call `atelier_emit(scope, value)`. A successful chunk callback grants one credit. On a producer scope `atelier_wait_cancelled(scope)` blocks until cancellation, returning the kernel details or null if the stream is unavailable. A failed callback aborts consumption. Both session participants first subscribe to domain events. Open with `{"session":{"operation":"open"}}` and use the resulting `data.session_id` for `{"session":{"operation":"call","session_id":"…"}}`. Close with message type `SessionClose` and operation `close` on the same target.

`atelier_begin` takes the same arguments and a final completion callback. It copies inputs, returns a local operation ID, and passes the outcome envelope to that callback. `atelier_cancel(scope, operation)` returns whether the signal was delivered. Completion decides the race. A blocked foreign callback cannot be forcibly unwound. Keep callbacks alive through client teardown.

## Live capability discovery

Call `atelier_describe(scope)` from startup or a running handler. Its `ok` object contains ABI version, C declarations, callback and ownership rules, mode defaults, request layout, errors and `facilities`. The delivery enum and default appear under `request.delivery` and `fanout.delivery`, as well as on the three exports in the bundled ABI metadata. Each facility entry carries its exported `method` and the live full `contract` from `QueryHandlers` scoped to built-ins. No offline copy of those schemas is used. For offline kernel inspection use `atelier-kernel handlers --builtin --view full --json`.

Exactly nine facility exports (distinct from the 38 total ABI exports, including lifecycle, callback and ownership functions) take `(scope, operation, input)`. Use the selected `domain_message` entry's `message_type`, or a caller-defined name where allowed. Pass NULL or JSON containing `params`, `data` and optional `timeout_ms`. Use the entry's parameter and data schemas and example. Successful `ok` is the completed data matching `result_schema`. For `kernel_to_domain_event` entries register the corresponding listener before the subscription. Native listeners receive the event data only. Telemetry with nonempty object data fills missing metric_name/source_domain but does not inject the publisher's params; other telemetry values are wrapped with params/data. Native frames such as structured log writes have their own transport semantics.

| Method | Target | Example operation | Local event |
|---|---|---|---|
| `atelier_registry` | kernel.registry | QueryHandlers | Registration is automatic |
| `atelier_storage` | kernel.storage | StorageQuery | ready_result for associations |
| `atelier_logger` | kernel.logger | QueryProgress | log |
| `atelier_telemetry` | kernel.telemetry | SubscribeTelemetry | telemetry |
| `atelier_notify` | kernel.notify | SubscribeNotify | notify |
| `atelier_runtime` | kernel.runtime | QueryRuntime | — |
| `atelier_observer` | kernel.observer | SubscribeObserver | observation |
| `atelier_events` | kernel.events | SubscribeDomainEvents | domain_event |
| `atelier_supervisor` | kernel.supervisor | StopDomain with `params.domain` | — |

`atelier_logger` also serves `QueryLogs`, which can return terminal progress
alongside ordinary logs in `ok.logs`. The record's existing progress fields
carry the terminal state and value. See [progress state](../capabilities/progress.md).
With `input.params.parent_group_id`, QueryLogs returns `ok.groups` and a group
cursor. Use `input.params.group_id` to retrieve a group's own raw records.
See [log groups and cursors](../capabilities/log-query-pagination.md#browse-log-groups).

For `StorageInsert` and `StorageUpdate`, `params.permanent: true` registers
the record permanently in the same transaction as the write. The existing
`atelier_storage` function forwards this parameter with the write request.

## Ownership and execution

Strings are borrowed NUL-terminated UTF-8. Names, targets, levels and log messages are plain strings. Bodies and callback values are JSON. Pass a valid readable buffer through return. Escaped NUL is valid JSON content. Every non-null `char *` output is a distinct owned allocation, including errors and close results. Copy before calling `atelier_free` exactly once. Never modify, pass to the system allocator, or access after release. Null free is harmless. Null output denotes an internal panic. Invalid addresses and double free violate the C contract.

## Operation reference

- `atelier_version` returns `0x00020000`. ABI 2.0 shipped in the first stable v0.1.0 release and has no legacy polling interface. Upgrade the library, declarations and callers together. `atelier_open` takes the major version and domain name. Register handlers and listeners with the methods above.
- `atelier_begin` starts a request, copies all inputs, and invokes the completion callback with a result envelope. `atelier_cancel` accepts the initiating client and operation ID. Operation IDs identify local cancellation only. Normal results and failures are delivered once, including `invocation_abandoned` if cancellation wins. Disconnecting or closing before completion can end outstanding work. A local failure does not authorize replay of a durable side effect.
- A promise or coroutine callback may return the owned marker from `atelier_defer`. Retain its scope to call `atelier_finish(scope, output)` once with an owned value or failure, or NULL for null success. The client consumes the output even if the scope has expired. The returned boolean indicates acceptance. Copy and free that boolean envelope. Synchronous callbacks can return results directly. Keep host callback references live through shutdown.
- `atelier_capture(scope)` returns an owned causal reference for work transferred to a different task. Pass it as the scope for nested requests. `atelier_release(capture)` ends the reference. Capture never extends the active lifetime of a handler or a period and does not grant stream production. `atelier_period` runs work in a named period under an active handler. `atelier_begin_period` adds asynchronous completion and cancellation by operation ID. A period cannot nest inside another period.
- `atelier_stats(scope)` returns local transport counters. `atelier_bindings` reads managed port assignments. `atelier_shutdown` signals the running client. After `atelier_run` returns and concurrent calls finish, `atelier_close` invalidates the handle. Any outstanding owned outputs still need `atelier_free`.
- Ordinary output is `{"ok":value}` or `{"error":{"status":string,"message_id":string-or-null,"data":value}}`. The domain owns the original failure data. A request returns a full receipt. A facility returns completed data. A fanout returns ordered individual envelopes. `timeout_ms` defaults to no local deadline and applies separately to submission and the terminal wait. For stream and session work, cancellation also requests abandonment through the existing kernel protocol. A closed transport does not resolve an uncertain business outcome.

## C4

Use the [native working directory](../capabilities/native-c4.md). Write a relative file directly or allocate a closed TMP with `atelier_new_staging_file(scope)`. Finish writing and close the file before `atelier_put_object(scope, logical_path, staging_path)`. Both names are relative. Put returns the [file object](SDK_CONTRACT.md#c4-file-objects-vfs). Pass its JSON to the next handler. Its `access_path` is ready for the recipient’s file API.

`atelier_file_reference(scope, logical_path, owner)` now performs a lookup and can fail. NULL selects the caller. It returns the same JSON object as `StorageObjectGet`. The C signatures are unchanged. Update clients that used local marker construction, automatic handle conversion, loader hooks or physical paths. Rebuild and distribute the kernel and client together.

Use `atelier_storage` with `StorageObjectGet`, `StorageObjectList`, `StorageObjectDelete` or `StorageObjectPut`. For cross-domain replacement supply the existing object’s `owner` and `virtual_path` plus the caller's relative `staging_path`. An absent target can only be created by the named domain.
