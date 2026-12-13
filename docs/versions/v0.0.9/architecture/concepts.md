# Core concepts

## Process boundaries

The kernel is a runtime for a modular application. Each domain is an independent process with its own business handlers. Domains register named handlers and exchange messages through kernel-managed IPC. They do not import each other, share memory or open the kernel database directly.

## Messages and outcomes

A request addresses one qualified handler. The [receipt stages](CONSTITUTION.md#c3--四阶段回执与零盲发契约) distinguish acceptance at the target outbox from the target receiving and executing the call. Read the [SDK and message contract](../protocol/SDK_CONTRACT.md) before treating receipt completion as business success. A handler that acknowledges asynchronous work can still fail later.

Durable records are written before delivery. Do not assume exactly-once side effects or automatic replay after a restart; see [architecture](ARCHITECTURE.md) and the [message identity contract](../protocol/MESSAGE_IDENTITY.md). Record idempotency at the application boundary when an external operation cannot safely be repeated.

## Data and operations

Stores are scoped to domains. Use [indexed queries and pagination](../capabilities/storage-query-pagination.md) and the SDK's [file API](../protocol/SDK_CONTRACT.md) instead of opening internal SQLite files. The [control plane](../operations/control-plane.md) supervises and updates domain processes; it is not a business handler API.
