# #96 implementation and migration record

This is work on [draft #102](https://github.com/CurioForges/Kernel/pull/102), starting at `250a32191d7c80f58f71e9b5af730c67af8915a4`. See the [construction decisions](issue-96-construction.md), [public ABI](../current/protocol/CLIENT_ABI.md), [contract](../current/protocol/SDK_CONTRACT.md) and [Windows evidence](issue-96-windows.txt). This change has no release or deployment authority.

## Ownership

The former Rust client becomes the private workspace package `atelier-client`. The kernel imports the existing wire implementation from it. The C exports in [abi.rs](../../client/src/abi.rs) adapt the same domain, wire, context and facility implementations used by the internal Rust tests. Six symbols cover version, open, call, next, close and free. The [build script](../../client/build.rs) derives declarations from exported functions. A unit test compares the shipped header with the generated one. The public contract includes the JSON operation and event shapes, error separation, lifetimes and major version rules.

A live handle keeps its runtime until the last concurrent call returns. Closing removes it from the registry, signals blocked calls and shuts down the client. Caller-owned outputs outlive the handle. Polling lets Python, Node, C, Rust and Go run user code on their own threads. Pending replies carry the client context and the producer cancellation receiver. Completing or dropping a callback removes its entry. An async operation can be cancelled independently. The transport still owns request correlation, credit, orphan results, receipt sequencing and shutdown. No change to AK02, durable admission, routing, persistence schemas, endpoint authentication, domain isolation or the authoritative contract checks.

## Capability map

The first column uses the names and behavior at the [construction head](https://github.com/CurioForges/Kernel/blob/250a32191d7c80f58f71e9b5af730c67af8915a4/docs/current/protocol/SDK_CONTRACT.md). Node's camelCase and Python/Rust snake_case names map to the same ABI operations. Test names retain historical identifiers for continuity.

| Former entry or capability | ABI 1 and owner | Regression coverage |
|---|---|---|
| IPC endpoints, framing, payloads, correlation, stats | `run`, `stats`. Rust wire and reader/writer retain both endpoint directions | transport, payload matrix, large replies, disconnect and restart |
| `handler`, registration, schema and examples, discovery | `atelier_open.handlers`, `run`, `handler` event, `reply`, `query_handlers`. Definitions live with their domain. Registry and compiled schema cache stay in the kernel | strict contracts, invalid candidates, query parity, name collisions |
| `run_async`, `runAsync`, `run_with`, start/close hooks, managed ports | `run` with `start` and `close`, `bindings`, `ready_result`, `shutdown` then `atelier_close` | port readiness, rollback, cutover, drain and lifecycle |
| `send`, `send_many`, `request` | `send.targets` always yields an ID array. `request.target` yields a completed receipt. Use its data directly | round trips, fan-out, nested and concurrent probes |
| `report_receipt`, `onReceipt`, result or exception | `report_receipt`, `receipt` event, `reply.data` or `reply.failure`. Normal four stages stay automatic | terminal encoding, invalid results, ordered stages |
| `waitResult`, `waitResults`, `forgetResult`, timeouts | `wait_result`, `wait_results` with ordered ok/error entries, `forget_result`, `timeout_ms`. IDs and result ownership stay separate | client unit waits, orphan/late receipts, unknown IDs |
| `openSession`, in-session requests, `closeSession` | `open_session`, `request.session_id`, `close_session`, `domain_event` | session isolation, close, abrupt exit, release and three native consumers |
| `onChunk`, `emit_stream`, `wait_cancelled`, abort/future drop | `stream`, `chunk`, `reply`, `emit_stream`, `wait_cancelled`, `cancel`. Acknowledge only after consumption | credit, cancellation, error and terminal ordering |
| `onLog`, `onNotify`, `onObservation`, `onTelemetry`, `onDomainEvent` | select named events on open. Pair `subscribe_*` and `unsubscribe_*` for logs, notify, observer, telemetry, domain_events | initial snapshot, changes, generation loss and business-name collision |
| `queryLogs`, `queryProgress`, `queryRuntime`, `queryObserver` | `query_logs`, `query_progress`, `query_runtime`, `query_observer` with kernel fields in `params` | Python/Node round trips and query suites |
| `logger`, `log`, `notify`, telemetry | `log.fields` and `notify`. Send metric messages through generic submission | log persistence, progress, subscription callbacks |
| context propagation, detached context, periods | `context` on nested calls, `capture_context`, `release_context` and `period` callback | direct edges, period observations and closed scope |
| storage CRUD, filtering, paging, aggregates | `storage_insert`, `storage_update`, `storage_delete`, `storage_query`. Kernel validates write flags and expected revisions | storage tests, cross-language CRUD and invalid options |
| Ready associations and association state | `run.storage_associations`, `ready_result`, `storage_association_query` and `expected_revision` | recovery, atomic binding, conflicts and cross-language round trips |
| `supervisorStart/Stop/Restart/Update` | `supervisor_start`, `supervisor_stop`, `supervisor_restart`, `supervisor_update` | supervision, failed calls, update and recovery |
| `write_vfs`, `open_vfs`, staging, object CRUD | `new_staging_file`, native I/O and explicit `put_object`, `get_object`, `list_objects`, `delete_object` | C4 file, index, storage and multiprocess suites |
| `file_reference`, `open_file_reference`, incoming file handles | `file_reference` and `get_object`. Python/Node retain their file conversion helpers and opt-in interception in `c4/` pending #97 | cross-language adoption and reference reads |
| inspect and install language packages | Retired. Check ABI major and use online handler discovery or the existing built-in CLI. No offline language package installation | generated header, package inventory, init, check and smoke |

## Moving a domain

1. Keep the existing process spec, domain identity, handler declarations and business code. Use the matching library from the runtime. Remove language SDK dependencies. Python uses ctypes, Node uses Koffi, C includes the generated header, Go uses cgo and Rust links the C symbols. See [loading](../current/protocol/CLIENT_ABI.md#loading) and [native compilation examples](../../tests/ffi/build.py).
2. Open the handle with handler contracts and selected event types. Start `run` asynchronously. Dispatch events without blocking the pump. Finish listeners and initial subscriptions before replying to startup. Map callback IDs to host tasks. Pass context on nested work, reply once and translate local exceptions to failures. For explicit staging, publish only after closing the native file. Keep file hooks where used until #97.
3. Use [the two-process example](../current/examples/README.md) to check connection and forwarding. Exercise the domain's published handlers and its existing failure, observation and file behavior before switching the product. Do not replay a timed-out side effect on the basis of a local error.

## Migration and deletion inventory

- Migrated the in-tree order, inventory, risk and sensor hub domains and the generated sample to local event loops. `--init` writes a sample, the Python loop and a spec pointing to the sibling runtime library. Existing files remain untouched. Reconfigure the library path if relocating a generated variant.
- Moved the Rust client and its test examples under `client/`, disabled package publishing and removed language-specific offline description code. Removed the Python/Node SDK packages, parallel production IPC implementations, package metadata, builders, language package tests and installation probes. Kept the file-only Python/Node hooks and ESM loader. The raw frame fixture under `tests/ffi` exists solely for protocol fault injection.
- Removed `src/sdk_cli` and its dispatcher, installer tests and archive/toolchain-only dependencies. Removed SDK registry staging and publishing scripts, associated tests, package workflows and current per-language installation pages. Frozen release docs and already published artifacts remain historical records.
- The distribution scripts stage the platform library, generated header, hooks and example domains with the kernel. The existing release inventories and triggers remain separate from the manually selected six-target validation workflow. The old test imports under `tests/ffi` are regression drivers excluded from runtime packages and never used by product domains.
- No separate Go package, no replacement IPC stack, no #97 mount or interception removal. No external product repository was changed. The in-tree examples provide migration evidence only for those domains. External application migration, the remaining native machines, #71 final skill/document alignment, independent review and release remain separate.

## Verification

See [the run record](issue-96-verification.md) for commands, host, evidence and outstanding checks.
