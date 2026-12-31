# Core concepts

## Process boundaries

The kernel is a runtime for a modular application. Each domain is an independent process with its own business handlers. Domains register named handlers and exchange messages through kernel-managed IPC. They do not import each other, share memory or open the kernel database directly.

## Messages and outcomes

A request addresses a qualified handler; fan-out submits multiple qualified targets with a distinct receipt identity per target. Business delivery defaults to durable; explicit volatile is independent of message type. Durable messages addressed to an assembled offline domain can wait in the sending generation’s own staging container, without a Sent receipt until actual target admission. The [receipt stages](CONSTITUTION.md#c3--四阶段回执与零盲发契约) distinguish acceptance at the target outbox from the target receiving and executing the call. `Completed` is the authoritative success result for the operation defined by the processor contract. Use its `data` directly. An execution handler completes its contracted work before returning; a submission handler completes the contracted submission, and the later job outcome is reported separately by its owner. See [Completed and producer authority](../protocol/SDK_CONTRACT.md#completed-and-producer-authority).

Durable records are written before delivery. Do not assume exactly-once side effects or automatic replay after a restart; see [architecture](ARCHITECTURE.md) and the [message identity contract](../protocol/MESSAGE_IDENTITY.md). Record idempotency at the application boundary when an external operation cannot safely be repeated.

## Data and operations

Stores are scoped to domains. Use [indexed queries and pagination](../capabilities/storage-query-pagination.md) and the [C4 file-object contract](../protocol/SDK_CONTRACT.md#c4-file-objects-vfs) instead of opening internal SQLite files. The [control plane](../operations/control-plane.md) supervises and updates domain processes; it is not a business handler API.
