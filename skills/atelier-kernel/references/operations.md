# Diagnose and maintain an instance

Use the installed `control --help`, `control update --help`, and `handlers --runtime-trust` when present. Use the instance's `control snapshot [DOMAIN] --pipe NAME` to identify state and the current lifecycle operation. Scope reads to the user's instance and authorized data.

## Trace the right identity

- For a business call, start with the terminal receipt's `message_id`. A submission's `logical_id` can group separate fan-out deliveries. Use Observer for message phases and Logger for persisted diagnostics and verified causal observations. Discover the installed `kernel.observer` and `kernel.logger` declarations to select the operation and exact parameters.
- With a lifecycle operation ID from `data.operation_id` on success or `diagnostics.operation_id` on failure, invoke `kernel.logger` with `{"message_type":"QueryLogs","params":{"operation_id":"OPERATION_ID"},"data":{}}` via `call --envelope --db DATABASE`. Inspect lifecycle stage, generation and first fault together. Follow the contract's cursor if more entries are needed.
- Logs, streams and observation events help explain failures. The business receipt remains authoritative. Respect observation gaps and their documented recovery paths. An event or missing log cannot settle an unknown side effect.

## Manage assembly

- `attach` starts a process from a spec and returns an operation ID with assembly pending. Let the SDK complete registration and application startup. Use the snapshot and runtime's assembly evidence to distinguish readiness and failure. `detach` stops and unloads a domain and removes its saved assembly.
- For an authorized rolling replacement, run `control update DOMAIN --pipe NAME --spec NEW_SPEC`. Omit the spec only to reuse the saved one. Use the existing readiness deadline option if needed. The candidate must register and report application readiness before cutover. On success, use the returned generation and rediscover its contract.
- On a candidate startup failure, report the failure and operation ID. The healthy old generation continues serving. To revert a successful cutover, use a new authorized update with the previous known-good spec. If the runtime reports that assembly commit is uncertain or that it committed and failed to publish, follow the documented recovery for that error instead of assuming the original generation still serves.

Use the matching control-plane, process-diagnostics and log-query references under `docs/current` for details. Control and invocation use local IPC. Use the provided authentication and domain boundaries. Do not open a network listener or read the instance's private SQLite tables to perform these tasks.
