# Diagnose and maintain

For a failed invocation, follow [trace a failed request and verify a repair](troubleshooting.md) for the executable CLI sequence from receipt through causal logs, process diagnostics and rolling update.

Use the selected instance's `control snapshot [DOMAIN] --pipe NAME` and installed help. Discover `kernel.observer` and `kernel.logger` before use.

- For a known business invocation start from the authoritative receipt's message_id; logical_id groups one submission. Observer/receipt history describe message phases; Logger returns actual logs only. The four receipt stages are not automatically written as business logs.
- QueryLogs accepts message_id and operation_id as applicable. A lifecycle failure can carry diagnostics.operation_id. Use the live schema and returned continuation cursor, with unchanged filters. Reconstruct causal cards directly from real log records' causal.group_id and causal.parent_group_id; preserve causal.source_message_id as true source. Silent ancestors may be skipped. No separate recursive causal-tree query; a missing log does not prove a failed message.
- Attach is asynchronous; inspect snapshot for active readiness. For an authorized update use `control update DOMAIN --pipe NAME --spec NEW_SPEC`. The healthy old generation stays active until candidate registration and application readiness. On candidate startup failure the old generation remains. Verify via snapshot and a declared safe call; revert a successful update with a new authorized update using the prior good spec. A storage-commit uncertainty requires the documented recovery path, not an assumed rollback.
- Detach stops and unloads a managed domain and removes its saved assembly. Restarting the isolated host with its unchanged ledger/root restores previously assembled domains. Use the native client or public control CLI; never edit private storage directly for routine operation.

Read matching [control plane](https://github.com/CurioForges/Kernel/blob/master/docs/current/operations/control-plane.md), [log query](https://github.com/CurioForges/Kernel/blob/master/docs/current/capabilities/log-query-pagination.md) and [diagnostics](https://github.com/CurioForges/Kernel/blob/master/docs/current/capabilities/process-diagnostics.md) references for current detail. Keep elapsed time diagnostic, not a proof of outcome.
