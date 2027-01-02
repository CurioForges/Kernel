# QueryLogs cursor pages

The existing `kernel.logger` / `QueryLogs` request remains in use. No new handler, session table or cursor owner is introduced. Use `atelier_logger(scope, "QueryLogs", input)` with the cursor in input.params; generated language bindings forward the same ABI.

## Query parameters (input.params)

```json
{"limit": 200, "before_id": 12345, "domain_id": "engines", "operation_id": "OPERATION_UUID"}
```

Omit `before_id` (or use null) for the newest page. It must otherwise be a positive signed 64-bit integer. `limit` defaults to 200, must be positive, and is capped at 2000. Existing `level`, `layer`, `component`, `phase`, `since_ts`, `until_ts`, keyword/query and domain aliases remain available. Use the live QueryLogs description for every parameter, including logical_id, message_id and period_instance. Optional `operation_id` matches the kernel-assigned `lifecycle.operation_id` exactly. The optional `lifecycle` object also carries the operation, PID, generation and stage. Existing rows without association metadata remain available through the other filters. Cursor IDs belong to the same database and unchanged filters; begin at the newest page after changing filters.

## Completed data

```json
{"logs": [], "total": 0, "has_more": false, "next_before_id": null}
```

`total` remains the number of records returned in this page, not the database total. If `has_more` is true, pass `next_before_id` unchanged to read older records. Records are ordered by decreasing database ID. A limit+1 lookahead identifies the last page without a COUNT scan or OFFSET. Concurrent appends cannot duplicate rows in older pages; after a host restart, the same database IDs remain usable.

## Browse log groups

Use the same QueryLogs handler and `input.params` for each view.

| Params | Result |
| --- | --- |
| Omit `parent_group_id` and `group_id` | Ordinary raw history, including ungrouped logs |
| `{"ungrouped_only":true}` | Raw history without a group ID (including ungrouped retained terminal progress); use the original row cursor |
| `{"parent_group_id":null}` | True roots and separately marked groups whose recorded parent has no retained records |
| `{"parent_group_id":"GROUP_ID"}` | Direct child groups of the specified ID, including when that parent is missing |
| `{"group_id":"GROUP_ID"}` | Raw history for the specified group's own records, with the original row cursor |

Omit `ungrouped_only` (or use false) for existing behavior. Null `group_id` continues to mean ordinary raw history. Do not combine true with a non-null `group_id`, any `parent_group_id`, or `before_group_id`. Other history filters and row-cursor pagination apply before returning the ungrouped page.

A group page returns `groups`, `total`, `has_more` and `next_before_group_id`. Each group has `group_id`, its recorded `parent_group_id`, `parent_missing`, `summary`, `log_count` and `child_group_count`. A true root has a null parent ID. A missing-parent group retains its non-null parent ID and has `parent_missing: true`. Parent presence is determined across the retained history, independently of the request filters.

`summary` is the newest matching original record by database ID, with the same fields as a raw history record. `log_count` counts matching records in the group, including retained terminal progress. `child_group_count` counts distinct direct child groups with at least one matching record. History filters apply to both counts. Matching records across UTC days form a single group. A terminal with a group ID participates in that group's history even after its earlier ordinary records expire. Terminals without a group ID and other ungrouped records remain available in ordinary history.

Group pages use descending lexical group ID order. This key stays fixed as records are appended to a group or expire. Pass `next_before_group_id` as `before_group_id` while `has_more` is true, keeping the parent selector and other filters. Retention and newly imported records can change page membership. Use `before_id` on raw pages and `before_group_id` on group pages. Supply just one of `group_id` or `parent_group_id`. The item and byte limits also apply to group pages.

## 客户端

向 `atelier_logger` 传入 `QueryLogs` 和 `{"params":{"limit":200}}`。读取 `ok` 中的页。若 `has_more` 为真，把该页的 `next_before_id` 作为下一次查询的 `params.before_id`。

**参数名必须用内核字段名（snake_case）**：`before_id`、`limit`、`since_ts`、`level`、`layer`、`component`、`phase`、`domain_id`、`operation_id`。统一客户端把 params 原样转给内核，不做 camelCase 转换 —— 不要使用 `beforeId`；按实际公开 Schema 提交 snake_case。QueryObserver 的 `message_id` / `source_domain` 同理。

返回值就是内核响应的 `data`：`{logs, total, has_more, next_before_id}`。

## Consistency and resource ownership

Persistent hosts place imported logs in the UTC day file for the log timestamp.
Global cursor IDs continue across these files. Reads leave retention unchanged.
Logs expire 72 hours after their timestamps, and a day file is collected after its last retained log expires.

History reads only imported `hub_logs` rows. It never mixes pending journal or live-buffer records without database IDs, never deduplicates legitimate equal text/timestamps, and never forces a flush while holding a query lock. Accepted logs pending normal journal import become visible later; live subscriptions retain their existing behavior. The bounded `recent_logs()` snapshot used by the built-in Rust console remains compatible but does not participate in history selection.

Page JSON has a 2 MiB budget including space for metadata. Reaching the byte budget can end a page before the row limit and returns a continuation cursor. A first record too large for the budget explicitly fails with its ID; it is never silently skipped. An invalid cursor or limit returns ContractInvalid; storage/resource failures return ExecutionFailed. Persistent log acceptance/import and real-time event loss policies are unchanged.

## Validation

- Five Rust regression groups cover traversal beyond 2000 rows, identical text/timestamps, filters, concurrent append, restart continuation, empty/exact-last pages, invalid input, byte-budget continuation, oversized records and journal backlog.
- The current native client accesses the same operation via `atelier_logger`. Historical Python/Node SDK evidence belongs to its tested revision.
- Current acceptance is recorded for exact candidate commits; this document does not assert final #52 platform acceptance or Web deployment.

## Message and period observations

Use `message_id` to read the imported logs of one invocation, including its direct periods. Add `period_instance` to select one explicit period. Message submission (including rejection), receipts, handler entry/exit, period management and restart settlement do not emit logs. A silent invocation has no log row. Use receipts for outcomes and the [observer](observation.md) for message activity.

![Causal logs: A calls B, B calls C, C calls D; only A and D log, so D has A as its visible parent and C as its direct source. Ledger receipts are separate.](../figures/causal-en.svg)

Solid arrows depict calls or log output; the dashed line depicts the visible log parent. Source: [ledger causal context](../../../src/services/ledger/causal.rs), [log causal grouping](../../../src/services/logs/causal.rs), [log journal](../../../src/services/logs/logging.rs), and [native client context](../../../client/src/causal.rs).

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

For example, in A → B → C → D, if only A and D log, D records A as parent and C as direct sender. If B logs later, the next D output records B. Earlier D outputs keep their original parent and group IDs. Consecutive outputs from the same period under the same parent group share a group ID. Consumers can display the roots and expand each group through QueryLogs using the recorded group IDs. The summary and raw records retain the true `source_message_id`. Use the original message receipt for outcomes.

Historical records remain available through history filters, including `status` and `execution_generation`. History filtered by causal context also reports `coverage`, `records_missed` and `period_ends_unknown` evidence for legacy period records.

### Terminal progress

The same `logs` array includes retained progress with `ephemeral: true`, `done: true`, and `causal.event: "progress_terminal"`. The record preserves the submitted key and fraction, the normalized terminal state and the verified producing period. Its `id` follows the same cursor ordering and retention as ordinary logs. Ordinary log records retain their existing fields.

Each verified producing period and key has one retained terminal. A terminal can refer to the period's existing `group_id` and parent fields. For a period with only progress, the record provides the period identity and omits the group identity. Progress never establishes a parent group for later logs. See [progress state](progress.md) for the record fields and activity semantics.
