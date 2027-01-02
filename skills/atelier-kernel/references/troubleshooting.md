# Trace a failed request and verify a repair

Use this workflow to investigate a failed business invocation from the CLI or native binding, without an application UI. It works for an installed v0.1.2 instance; select the installed version's docs and live contracts on other versions.

## 1. Identify the serving instance and contract

Obtain the executable, ledger path and bare control pipe name from the application's launcher. In the examples below, replace `NAME`, `DATABASE`, `DOMAIN.HANDLER` and capitalized IDs with the actual values. Quote JSON as one shell argument. Use `atelier-kernel.exe` on Windows. The CLI's `call` uses the ledger path to select the instance; control commands use the pipe. Keep them on the same instance.

```sh
atelier-kernel --version
atelier-kernel control hello --pipe NAME
atelier-kernel control snapshot --pipe NAME
atelier-kernel control snapshot DOMAIN --pipe NAME
atelier-kernel control handlers --pipe NAME --scope all --target DOMAIN.HANDLER --view full --json
atelier-kernel control handlers --pipe NAME --scope all --target kernel.observer --view full --json
atelier-kernel control handlers --pipe NAME --scope all --target kernel.logger --view full --json
```

Save the executable version and `hello.data.kernel_version` (local executable versus running host), domain PID/status, and handler `instance_id`, `contract.version`, declared message types, modes and schemas. The domain process generation and the declared contract version answer different questions; a domain repair may keep its contract version unchanged. Use the application's deployment/build metadata when identifying its actual code version.

## 2. Start with the original request result

Save its target, original input, result and exit code. For an ordinary single-result processor, reproduce only when a call is safe to execute again:

```sh
atelier-kernel call DOMAIN.HANDLER '{"message_type":"TYPE","params":{},"data":{"text":"hello"}}' --envelope --db DATABASE
```

The CLI prints the terminal receipt JSON, including `message_id`, `logical_id`, `status`, `target`, `data`, `timestamp` and delivery policy. The generated native binding returns the result in `ok` on completion; its structured `error` carries `status`, diagnostic `data` and `message_id` when known. Save both successful and failed results. A transport or local CLI error may have no receipt: inspect stderr or the native error, verify the instance, and use the existing business record before deciding whether another invocation is appropriate.

The business application associates its own task ID with the actual message IDs returned by its invocations (including downstream calls). Keep this association in the business task record or in explicit business log content. `logical_id` groups the targets of one submission; it is not a cross-call task ID. Start from the recorded invocation instead of asking the kernel to infer task membership.

## 3. Read message activity and interpret the terminal status

```sh
atelier-kernel call kernel.observer '{"message_type":"QueryObserver","params":{"message_id":"MESSAGE_ID","limit":100}}' --envelope --db DATABASE
```

Read `data.events` from this query's Completed receipt. Order by `event_id` within the current instance, and inspect each event's `status` and `details`. The four stages describe the actual message path:

| Status | What to inspect next |
| --- | --- |
| `sent` | Target outbox accepted the message (or the kernel accepted its direct handling). Inspect target availability and delivery if there is no later evidence. |
| `received` | Target acknowledged delivery. Inspect its subsequent execution evidence. |
| `started` | Target began the matched handler. Inspect that invocation's business logs and terminal result. |
| `completed` | The successful result satisfied the result contract. Inspect returned business data, not merely exit code, for the requested outcome. |
| `target_invalid` | Verify the destination against live handler discovery and domain snapshot; check whether the caller selected the intended target. |
| `contract_invalid` | Compare the submitted message type, params and data against the serving handler's contract and receipt diagnostics. Correct the caller or the incorrect declared contract at its owner. |
| `response_contract_invalid` | Compare the producer's returned result with its declared result schema; investigate the serving processor. |
| `execution_failed` | Inspect failure data, the producer's actual logs and process state. Determine whether the provider reported an error, crashed, or another documented condition occurred. |

A failed invocation can terminate before all four stages; for a durable message waiting for an assembled offline target, `sent` is not generated until actual dispatch. QueryObserver is a recent observation window, not a durable history lookup. Use the original terminal result even if the observer window no longer contains all events. Missing observations are not a new outcome. The events are message activity, not business logs.

## 4. Follow actual business logs across domains

```sh
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"message_id":"MESSAGE_ID","limit":20}}' --envelope --db DATABASE
```

Read `data.logs`, newest first. The original log message and severity identify what was actually emitted. In each scoped log, `causal.message_id`, `producer_route`, `producer_generation`, `period_id` and `group_id` identify its producing invocation, generation, period and visible group; `causal.source_message_id` and `source_route` identify the actual direct caller. The root's `parent_group_id` is null. A child may have a visible parent different from the direct caller when intermediate domains do not emit logs. Use the recorded IDs, not a guessed hierarchy.

For a root or parent group found in those records, read its own logs and direct child groups using the same handler:

```sh
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"group_id":"GROUP_ID","limit":20}}' --envelope --db DATABASE
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"parent_group_id":"GROUP_ID","limit":20}}' --envelope --db DATABASE
```

The first returns `data.logs`; the second returns `data.groups`. Each child group provides its `summary` original log, `group_id`, `parent_group_id`, `parent_missing`, `log_count` and `child_group_count`. Inspect its summary's causal message ID, query its own records and query that invocation with QueryObserver. Repeat only for relevant children. When following descendants omit the root's `message_id` filter, since children have their own IDs. Use the known child receipt directly when a producer emits no log. For browsing from scratch `parent_group_id:null` returns true roots plus separately marked groups whose historical parent is missing. Raw ungrouped logs remain accessible by `ungrouped_only:true`.

For raw pages follow `next_before_id` as `before_id`; for group pages follow `next_before_group_id` as `before_group_id` while `has_more` is true, preserving filters. A page's `total` is its returned count. QueryLogs reads imported history; an accepted log may become visible later. Inspect `records_missed` and `coverage` when provided, and use the original receipt when logs are absent or retention has expired. A silent handler is still an invocation; logs have no synthetic receipt stages.

## 5. Determine which component owns the defect

Combine the evidence rather than treating a failed parent as the cause:

- A rejected input with the actual violated schema path identifies a contract/data mismatch. Compare the producer and consumer against the declared contract; repair its owner.
- A started child with a producer-emitted error and `execution_failed` establishes the child's reported failure. Use that domain's local implementation and actual dependencies to find the root cause. A propagated parent error is not an independent kernel failure.
- If the target is unavailable or a candidate cannot become active, use the control diagnostic and process evidence below. An application initialization failure belongs to that application; a child exit alone does not establish the cause.
- If the public kernel contract itself appears violated, retain the actual requests/receipts, live contract, versions, generation, logs and reproducible sequence. Compare to the version's documented behavior in an isolated instance to distinguish a kernel defect from business, environment or dependency failure. Correct the responsible implementation, not a consumer's workaround.

Record the observed facts, responsible component, evidence gaps and the smallest justified repair. Use the same public contracts to verify the repair.

## 6. Update the repaired domain and verify service

Use the application's authorized deployment procedure to build the fixed domain and prepare its new process spec. Save the previous working spec. Select the domain identified by the evidence, then:

```sh
atelier-kernel --check NEW_SPEC
atelier-kernel control update DOMAIN --pipe NAME --spec NEW_SPEC
atelier-kernel control snapshot DOMAIN --pipe NAME
atelier-kernel control handlers --pipe NAME --scope all --target DOMAIN.HANDLER --view full --json
```

A successful update supplies `data.operation_id`, `old_pid`, `new_pid`, and `instance_id`. Verify the serving domain is active, and its instance and declared contract match the intended implementation. Replay the original failing scenario with approved test input and check the new authoritative terminal receipt and data, then inspect its distinct message IDs and logs. If the caller depends on the corrected processor, run that caller as well. This proves the repair through its real contract, rather than inferring success from process status.

A failed candidate returns `diagnostics.operation_id` when available, with `first_fault` and observed stage. Read the corresponding lifecycle evidence:

```sh
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"operation_id":"OPERATION_ID","limit":30}}' --envelope --db DATABASE
```

For a successful operation the same query uses `data.operation_id`. Inspect `lifecycle.operation`, `generation`, `pid`, `stage`, and the original process/supervisor message. `first_fault` can identify startup failure before later exit or cleanup entries. A candidate application-startup failure leaves the previous healthy generation serving; verify its actual PID and handler using snapshot and discovery, and a safe invocation. A subsequent corrected update can replace it. To revert a successfully deployed regression, perform an authorized new update with the prior good spec. If a storage commit is reported uncertain, use the matching version's documented recovery path before changing assembly again.

For a reproducible two-domain exercise using the actual native binding, see the [troubleshooting exercise](https://github.com/CurioForges/Kernel/blob/master/docs/current/operations/agent-skill.md#trace-a-failed-request-and-roll-forward). It shows the complete sequence, including a rejected caller input, a valid invocation with a downstream defect, a broken update candidate and a successful repair.
