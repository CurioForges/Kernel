# QueryLogs cursor pages

The existing `kernel.logger` / `QueryLogs` request remains in use. No new handler, session table or cursor owner is introduced. Python and Node query methods preserve existing positional arguments and add an optional cursor.

## Wire request

```json
{"limit": 200, "before_id": 12345, "domain_id": "engines", "operation_id": "OPERATION_UUID"}
```

Omit `before_id` (or use null) for the newest page. It must otherwise be a positive signed 64-bit integer. `limit` defaults to 200, must be positive, and is capped at 2000. Existing `level`, `layer`, `component`, `phase`, `since_ts`, and domain aliases remain available. Optional `operation_id` matches the kernel-assigned `lifecycle.operation_id` exactly. The optional `lifecycle` object also carries the operation, PID, generation and stage. Existing rows without association metadata remain available through the other filters. Cursor IDs belong to the same database and unchanged filters; begin at the newest page after changing filters.

## Wire response

```json
{"logs": [], "total": 0, "has_more": false, "next_before_id": null}
```

`total` remains the number of records returned in this page, not the database total. If `has_more` is true, pass `next_before_id` unchanged to read older records. Records are ordered by decreasing database ID. A limit+1 lookahead identifies the last page without a COUNT scan or OFFSET. Concurrent appends cannot duplicate rows in older pages; after a host restart, the same database IDs remain usable.

## 客户端

向 `atelier_logger` 传入 `QueryLogs` 和 `{"params":{"limit":200}}`。读取 `ok` 中的页。若 `has_more` 为真，把该页的 `next_before_id` 作为下一次查询的 `params.before_id`。

**参数名必须用内核字段名（snake_case）**：`before_id`、`limit`、`since_ts`、`level`、`layer`、`component`、`phase`、`domain_id`、`operation_id`。SDK 把 params 原样转给内核，不做 camelCase 转换 —— 传 `beforeId` 会被内核当成未知字段**静默忽略**，返回的是最新一页而不是游标页。`query_observer` 的 `message_id` / `source_domain` 同理。

返回值就是内核响应的 `data`：`{logs, total, has_more, next_before_id}`。

## Consistency and resource ownership

History reads only imported `hub_logs` rows. It never mixes pending journal or live-buffer records without database IDs, never deduplicates legitimate equal text/timestamps, and never forces a flush while holding a query lock. Accepted logs pending normal journal import become visible later; live subscriptions retain their existing behavior. The bounded `recent_logs()` snapshot used by the built-in Rust console remains compatible but does not participate in history selection.

Page JSON has a 2 MiB budget including space for metadata. Reaching the byte budget can end a page before the row limit and returns a continuation cursor. A first record too large for the budget explicitly fails with its ID; it is never silently skipped. An invalid cursor or limit returns ContractInvalid; storage/resource failures return ExecutionFailed. Persistent log acceptance/import and real-time event loss policies are unchanged.

## Validation

- Five Rust regression groups cover traversal beyond 2000 rows, identical text/timestamps, filters, concurrent append, restart continuation, empty/exact-last pages, invalid input, byte-budget continuation, oversized records and journal backlog.
- A real-kernel Python/Node integration verifies the query methods, page metadata and invalid-cursor errors.
- The native integration is included in the existing three-platform main CI SDK step.
- Web integration and deployment are intentionally outside this change. Existing Web-only history window limits remain until its owner connects the new SDK fields.

## Message and period observations

Use `message_id` to read the imported logs of one invocation, including its direct periods. Add `period_instance` to select one explicit period. Message submission (including rejection), receipts, handler entry/exit, period management and restart settlement do not emit logs. A silent invocation has no log row. Use receipts for outcomes and the [observer](observation.md) for message activity.

### What a log records

The authenticated endpoint supplies the domain and generation. The kernel verifies the live handler, channel and active period. It preserves ordinary log content, including repeated identical messages. A scoped log carries the following fields inside `causal`.

| Fields | Meaning |
| --- | --- |
| `message_id`, `logical_id`, `target`, `producer_route`, generations and `attempt` | Invocation and producer context |
| `attribution`, `source_message_id`, `source_route`, `source_period_instance` | Direct submission context. An explicit root has attribution `root`. Absent or expired evidence can be `unverified`. |
| `period_id` | Handler message ID or that ID followed by `/` and the explicit period instance. Period names can repeat. |
| `parent_period_id` | Nearest ancestor with a successful journal append at this output, or null for a log root. Can differ from the direct sender. |
| `event_id`, `sequence`, `kernel_instance` | Output identity and ordering within a kernel instance |
| `group_id`, `parent_group_id` | First event ID of this period under the current parent group, and the selected ancestor's group ID or null |

The independent journal serializes parent selection and publication. Only a successful append makes a period eligible. Progress, console-only records and failed appends do not qualify. An accepted child retains lightweight ancestry even if the caller exits. The last dependent release frees it. Real-time subscribers receive the accepted metadata. A failure reported by `records_missed` can leave a gap.

For example, in A → B → C → D, if only A and D log, D records A as parent and C as direct sender. If B logs later, the next D output records B. Repeated D outputs under the same parent group share one relation node. The previous group remains attached to A. No historical row is rewritten.

### Reading relations

Supply `relation` as `parent`, `children`, `ancestors` or `subtree`. Anchor the handler period with `message_id` or a direct period with both `message_id` and `period_instance`. A handler can be silent even when its explicit period logs. Use the message history to discover those instances.

Each node represents the earliest retained log of a group. The query follows the group recorded at output, so a period with multiple groups can yield multiple parent paths. The response includes `nodes`, `total`, `has_more`, `next_relation_cursor`, `anchor_missing` and `evidence_incomplete`. Continue with the same anchor and relation and pass the returned cursor as `relation_cursor`. The cursor fixes the imported upper row bound. Traversal can return an empty continuation page while moving back up a deep branch.

A missing anchor means there is no retained group for that period. When a referenced group is missing, the query reports missing evidence and preserves the recorded parent identity. A null parent alone is a normal log root. No lifecycle receipt is required for completeness. Old records remain available through history filters, including `status`, `execution_generation` and legacy `period_ends_unknown` evidence. Historical records without group identities do not create inferred relations. Start a fresh relation query after upgrading.
