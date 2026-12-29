# Atelier client ABI 1.0

The domain is an independent OS process. Load the library from the matching runtime archive. Only the Rust client connects to the two authenticated endpoints. The C boundary carries local calls, never AK02 frames. The kernel owns registration, validation, routing, ordering and durable outcomes. See [handler contracts](SDK_CONTRACT.md#business-handler-contracts), [message identity](MESSAGE_IDENTITY.md) and [the capability index](../capabilities/INDEX.md).

## Loading

The archive contains `include/atelier.h`, `atelier_client.dll` and its MSVC import library on Windows, `libatelier_client.dylib` on macOS or `libatelier_client.so` on Linux. Keep the library loaded through completion of all calls and frees. Use C calling convention. The high 16 bits of `atelier_version()` are the major, the low 16 the minor. Require major 1 before calling other exports. Minor versions may add optional fields and operations. Changing existing signatures, ownership or required semantics requires a new major. Pass `"abi":1` when opening.

| Runtime | Local interface |
|---|---|
| Python | `ctypes.CDLL`, `c_uint64` handles, `c_char_p` inputs, `c_void_p` outputs. Copy with `string_at` and free the original pointer. Run blocking waits off the asyncio thread. See `domains/demo.py` and `domains/sample.py`. |
| Node.js | Install the generic FFI dependency with `npm install --ignore-scripts koffi@2.16.4`. Use `void *` results, decode then free. Use `next.async` and release the client on exit to unblock worker threads. See `domains/demo.js`. |
| C | Include the header, link against the library and make it visible to the loader. Use a JSON implementation that preserves integer IDs. |
| Go | Enable cgo with a native C compiler. Include `atelier.h` in the cgo preamble. Free `C.CString` inputs with `C.free` and library outputs with `C.atelier_free`. |
| Rust | Use `extern "C"` declarations or a general header generator. Keep `CString` inputs live, copy `CStr` outputs before freeing them. Execute blocking calls on ordinary host threads. |

For source builds run `cargo build --locked --release` from the repository root. The demo variable `ATELIER_CLIENT` selects an absolute library path. `--init` writes that path into the sample spec. Update it when moving a runtime. For C, Go and Rust, `tests/ffi/build.py` shows native compile and link commands. The fixed input probes under `tests/ffi` are test programs only.

## Ownership and execution

All input strings are borrowed NUL-terminated UTF-8 JSON objects. Pass a valid readable buffer through return. Escaped NUL is valid JSON content. Every non-null `char *` output is a distinct owned allocation, including errors and close results. Copy before calling `atelier_free` exactly once. Never modify, pass to the system allocator, or access after release. Null free is harmless. Null output denotes an internal panic. Invalid addresses and double free violate the C contract.

| Function | Meaning |
|---|---|
| `atelier_version` | Returns `0x00010000` as `uint32_t`. |
| `atelier_open` | Takes `{"abi":1,"domain":"sample_py","handlers":[…],"events":[…]}`. Optional arrays. Returns a process-local `uint64_t` handle. Each handler includes its `name` and complete contract. Registration occurs during `run`. |
| `atelier_call` | Handle and command object. Default waits for completion. Add `"async":true` to return an operation ID and receive one `result` event. `reply` and `cancel` are immediate. |
| `atelier_next` | Blocks until one queued event or client close. Use one event pump per domain. Dispatch work independently so nested calls and callbacks continue to run. |
| `atelier_close` | Invalidates the handle, wakes waits and tears down the transport. Outstanding work can end without a result event. Use `shutdown` and wait for the `run` result first for cooperative cleanup. Concurrent callers keep their own references. Stale IDs yield `client_closed`. |
| `atelier_free` | Releases one output, even after the client has closed. |

The result is `{"ok":value}` (including null) or `{"error":{"status":string,"message_id":string-or-null,"data":value}}`. Local errors include `invalid_request`, `runtime_error`, `client_closed`, `local_timeout`, `local_backpressure`, `transport_closed`, `unknown_message`, `result_in_use` and `invocation_abandoned`. Kernel failures retain their status, data and message ID. A failed call, lost connection or cancellation cannot establish the absence of a remote effect. Never blindly resubmit. A completed receipt's `data` comes from the producer.

## Event pump

1. Open with declarations and desired event names, then submit `{"op":"run","async":true,"start":true,"close":true}`. Store the returned operation ID. The two flags are optional. `storage_associations` takes the [declarations](../capabilities/atomic-data-associations.md) to send on Ready. The client retains local definitions and callback dispatch by name for that lifetime. Registry queries always use the authoritative generation. Compiled schema caching and binding remain with the kernel.
2. `atelier_next` returns an event in `ok`. A completion is `{"event":"result","id":operation,"data":{"ok":…}}` or the equivalent error. End the loop after the `run` result. Hook events `start` and `close` require replies. A failed start reports startup failure. Await port listeners and initialization before accepting start.
3. `handler`, `chunk`, `period` and hook events carry `id` (callback), `operation` (originating async call, zero for incoming handlers or synchronous calls), and `data`. Reply once with `{"op":"reply","id":callback,"data":value}` or `{"op":"reply","id":callback,"failure":payload}`. A failure may be null. Catch language exceptions and serialization errors locally and reply with `failure` containing `{"error":"handler_exception","reason":"…"}`. A late reply to an inactive callback fails locally. The client owns Received, Started and terminal receipts. Never issue an extra receipt for a normal handler.
4. Handler data carries `message_id`, `logical_id`, `source_domain`, `target`, `message_type`, `params`, `data`, optional `session` and stream mode. Pass `context` equal to the callback ID on nested calls and logs. No Rust thread enters foreign code. Concurrent operations on a live handle are allowed. The event queue is in memory and must be drained promptly.
5. One-way event names are `receipt`, `ready_result`, `log`, `telemetry`, `notify`, `observation` and `domain_event`. Select them at open before subscribing. These carry `data` and require no reply. Transport pushes are distinct from business messages with similar names. Registering a listener alone does not subscribe.

## Operation reference

Use the exact `op` values below. Missing `params` and `data` default to empty objects. Explicit JSON including null is preserved. `timeout_ms` is an optional nonnegative integer for submission and terminal waits separately. No default timeout. Facility operations return receipt data. `request` and single waits return the complete successful receipt.

| Operations | Fields and results |
|---|---|
| `run`, `shutdown`, `bindings`, `stats` | See lifecycle above. Bindings are keyed by port name. Counters are local transport diagnostics. |
| `send` | `targets` string array, `message_type`, `params`, `data`. Returns deduplicated IDs in target order. |
| `request`, `open_session` | `target`, `message_type`, `params`, `data`, optional `stream:true`. For a session call pass `session_id` on request. Both generations subscribe to domain events before opening. |
| `close_session` | `target` and `session_id`. Returns a receipt. An absent session can close successfully. |
| `wait_result`, `wait_results`, `forget_result` | `message_id` or ordered `message_ids` for batch. Batch returns one ok/error object per input. Forget returns a boolean. See [result ownership](SDK_CONTRACT.md#result-ownership). |
| `emit_stream`, `wait_cancelled` | Emit with `message_id` and `data`. Wait with `id` of the producer callback. Returns cancellation details or null when unavailable. Acknowledge a `chunk` only after consumption. Failure or cancellation abandons that interaction without granting another credit. |
| `cancel` | `id` of an async operation. Boolean indicates local cancellation signal delivery. The operation result decides the race. Dropping a live stream or session invocation invokes the ordinary cancellation path. Outstanding callbacks may become inactive. |
| `report_receipt` | Explicit low-level `message_id`, `target`, `status`, `data`. Waits for transport write. |
| `period`, `capture_context`, `release_context` | Submit period with active handler `context` and `name`, execute work under the period callback ID and reply. Cancel the operation to cancel a period. Capture returns a token or null. Pass it as `context` across threads, release with `id`. A capture never prolongs handler authority. |
| `query_handlers`, `query_logs`, `query_runtime`, `query_observer`, `query_progress` | Native query fields in `params`. Progress needs no arguments. |
| `storage_insert`, `storage_update` | `record_id`, `data`, optional `expected_revision`. Insert takes `category` and optional `upsert`. Update takes optional `patch`. Both flags default true. |
| `storage_query`, `storage_delete`, `storage_association_query` | Query and delete take `params` unchanged, including [pagination](../capabilities/storage-query-pagination.md) or aggregation. Association query takes optional `group_id`. |
| `supervisor_start`, `supervisor_update`, `supervisor_stop`, `supervisor_restart` | Start and update take `params` with domain and optional spec. Stop and restart take `domain`. |
| `subscribe_logs`, `unsubscribe_logs`, `subscribe_notify`, `unsubscribe_notify`, `subscribe_telemetry`, `unsubscribe_telemetry`, `subscribe_observer`, `unsubscribe_observer`, `subscribe_domain_events`, `unsubscribe_domain_events` | No arguments. The kernel owns delivery and unsubscribe semantics. |
| `notify`, `log` | `level` and `message`. Notify accepts `title` and `details`. Log accepts `fields` for attributes and progress. Log success confirms transport write only. |
| `new_staging_file`, `put_object`, `get_object`, `list_objects`, `delete_object`, `file_reference` | See C4 below. |

## C4

Allocate with `new_staging_file`, write via the returned local path using native APIs, flush and close, then `put_object` with `path` (logical) and `staging` (local). The successful adoption receipt confirms publication. For reads call `get_object` with `path` and optional `owner` and open its local `physical_path`. `delete_object` uses the same keys. `list_objects` takes optional `owner`. Send only the marker returned by `file_reference` with `path` and optional `owner` to another domain. It resolves `__atelier_file__.virtual_path` and `owner` via `get_object`. No media bytes or physical paths in business IPC.

Until [#97](https://github.com/CurioForges/Kernel/issues/97) is verified, `c4/files.py` and `c4/files.cjs` preserve the opt-in `vfs://` file hooks. Supply the application's ABI call functions to `Files`. Python needs synchronous `call(op, **fields)` and asynchronous `request(target, message_type, params)` returning an unwrapped receipt. Node needs `{domain, request, logger}` with asynchronous request and a logger exposing `error`. Enable with `enable_file_interception()` or `enableFileInterception()`. For ESM named imports use `node --import ./c4/vfs-loader.mjs`. Preserve the [existing hook and file object rules](SDK_CONTRACT.md#c4-file-objects-vfs). C, Go and Rust use explicit staging. This build does not mount a filesystem.
