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

## SDK

```python
page = await domain.query_logs(limit=200)
while page['has_more']:
    page = await domain.query_logs(limit=200, before_id=page['next_before_id'])
```

```javascript
let page = await domain.queryLogs({ limit: 200 });
while (page.has_more) {
  page = await domain.queryLogs({ before_id: page.next_before_id, limit: 200 });
}
```

两个 SDK 都只有 `query_logs` / `queryLogs`，没有 `logger.query_logs_async` 这类门面，也没有 `queryLogsAsync`。

**参数名必须用内核字段名（snake_case）**：`before_id`、`limit`、`since_ts`、`level`、`layer`、`component`、`phase`、`domain_id`、`operation_id`。SDK 把 params 原样转给内核，不做 camelCase 转换 —— 传 `beforeId` 会被内核当成未知字段**静默忽略**，返回的是最新一页而不是游标页。`queryObserver` 的 `message_id` / `source_domain` 同理。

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

Pass `message_id` to read the evidence associated with one message.

    {"message_id":"MSG_ID","limit":200}

This view returns persisted observations for the message, including committed stages, actual handler entry and exit, direct periods, and correlated ordinary logs. Supply `period_instance` to select a period within that message. `logical_id`, `source_route`, `producer_route`, `status`, `source_generation`, `producer_generation`, `execution_generation`, `since_ts` and `until_ts` also select causal observations. The ordinary history view continues to include normal logs, including ordinary logs with verified context. It omits the additional structured lifecycle rows unless a causal selector is supplied.

To page relationships, use the same handler with `relation` set to `parent`, `children`, `ancestors` or `subtree` and a `message_id` anchor. Each page returns `nodes`, `total`, `has_more`, `next_relation_cursor`, `anchor_missing` and `evidence_incomplete`. Pass `next_relation_cursor` as `relation_cursor` to continue with identical relation and anchor. The cursor fixes an imported row upper bound. Traversal can return an empty page with a continuation when it is moving back up a deep branch. Select each node's `message_id` separately for its detailed timeline. A verified edge can point to a missing parent. An imported `submission_rejected` fact is visible as a known node with its recorded status and cause. Its correlation ID has no accepted parent edge or delivery stages. The relation “root” is evidence from an explicit unscoped sender, while “unverified” includes absent SDK metadata and expired scope.

Stable row IDs control history paging. The causal object also contains the internal observation sequence and event ID for ordering facts from one kernel instance, plus their observed timestamps. Outbox Sent, application handler entry and an actual terminal receipt are separate facts. A terminal receipt can precede the exit of an already running handler or the completion of its already accepted child. A new kernel instance reports old period starts without closing evidence in `period_ends_unknown`. The old scope has no inferred execution outcome or exact end time.

The persistence boundary is the independent journal commit. The Logger refreshes an estimate of available memory on its acceptance worker during use and after pressure. The non-waiting causal handoff accounts for its pending records against that capacity. Windows uses physical, process commit and virtual address headroom. Linux uses `/proc/meminfo` `MemAvailable`, finite process address-space limits, and readable hard memory limits on the conventional cgroup v2 mount. macOS uses Mach free pages. These snapshots can change between samples and do not reserve memory for the application. On Linux, cgroup v1 and remapped cgroup mounts are outside the cgroup estimate.

Insufficient sampled headroom or a Logger facility failure can leave gaps before the journal accepts a record. The Logger reports known misses through `records_missed` and reports the cause independently of the journal. A process exit can also leave logs that were never durably accepted. Business results continue to come from their regular receipts. A completed page describes the imported evidence available within its cursor bound.
