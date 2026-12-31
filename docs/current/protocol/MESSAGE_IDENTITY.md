# Kernel message identity and fan-out

One accepted submission has one kernel-generated logical_id. The kernel deduplicates
targets in first-seen order and allocates one distinct message_id per remaining
target, including invalid targets. All children retain logical_id, authenticated
source_domain, original targets, parameters and data. Single-target submissions also
have both IDs. IDs include a kernel-instance UUID to avoid collisions across restarts.

Submission identity is (authenticated source domain, physical process generation, seq)
within the source process session; generation remains internal to the kernel. The kernel
allocates the complete split before dispatching the first child.

The submission needs at least one target. Fan-out and active identities have no
separate count admission limit. Each child has its own envelope with the complete
deduplicated target list. All children reference one immutable encoded request
payload in memory. Each delivery still transfers the payload bytes, and each
durable delivery persists them with its own identity.

For a positive `seq`, the ledger first looks up the active submission and its
generation history. Active identity includes the entire ordered child list from
allocation until every child reaches a terminal state, including children
waiting for their first dispatch. A match reuses the original logical and child
IDs without dispatching again. Replayed receipts remain subject to each child's
result retention. A known ID does not imply the original result remains available.

Once every child is terminal, the ledger releases the identity of a pure
`Ephemeral` submission. A later submission with the same sequence can start a
new transient delivery. If any child is `Durable` or `Volatile`, the ledger
moves the entire identity to temporary SQLite storage for the source generation,
with no count or time window. If that write fails, the ledger reports the
storage error in the kernel log and keeps the identity in memory until
generation retirement. Established business outcomes keep their original receipts.

Once both lookups confirm absence, a submission requiring deduplication is rejected
at or below the generation's high-water mark with `ContractInvalid` and
`stale_submission`. Pure `Ephemeral` submissions skip the stale check.
A history read failure returns an explicit `ExecutionFailed` rejection with
`kernel_persistence_failed` and phase `submission_identity_lookup`. Rejection
IDs correlate the receipts to the caller. The ledger accepts no submission,
advances no high-water mark, and dispatches no children for this rejection.

`seq=0` opts out of sequence deduplication entirely. Generation retirement
clears the in-memory identity, temporary history, and high-water mark for that
source generation.

The ledger keys each independent delivery by message_id. Target ownership is still
checked for every receipt. Repeated or regressing stages are absorbed; terminal
results cannot be overwritten. Duplicate target addresses execute once.

The kernel receipt for each original message ID is authoritative for that
delivery. Use `Completed` data directly under the
[producer's contract](SDK_CONTRACT.md#completed-and-producer-authority).
Observation records are a separate view, not a second source for the result.

Delivery, caller receipt, observation and ledger records expose logical_id and
message_id. Target receipts only need to report message_id; the kernel obtains
logical_id from its authoritative ledger. Domain implementations cannot choose it.
The internal Rust client returns allocated child IDs in target order; the public C ABI fanout returns ordered per-target outcomes.

A durable child submitted while its assembled target is offline keeps its
assigned identity and verified causal edge while it waits in the sending generation’s own target-indexed container. The Ledger persists the internal awaiting_target metadata; the container keeps the original payload until actual dispatch or settlement. Repeating the same submission during that wait cannot create
another delivery. The first receipt is the normal `Sent` or a terminal
rejection. See [business message delivery](SDK_CONTRACT.md#business-message-delivery).

This is session-scoped transport idempotency, not durable exactly-once execution:
Durable facts and completed results are retained in SQLite and read on demand;
Volatile/Ephemeral keep their nonpersistent policies. On kernel restart, every old
nonterminal Durable delivery becomes an explicit failure with possibly unknown
execution outcome, without automatic replay. Sequence deduplication resets with
the sender process generation. Business side effects still need domain-owned idempotency.

Persistent hosts archive terminal receipts by the UTC day of settlement. The
history window runs for 72 hours from settlement. History lookups leave that
window unchanged. Pending and in-flight messages remain governed by the delivery
and recovery contract.

Current reliability and compatibility evidence is recorded in
[核心可靠性验收记录](../../archive/CORE_RELIABILITY_ACCEPTANCE.md).
The internal Rust client associates sends and waits by kernel child ID. The public ABI exposes request, begin and fanout, not separate send/wait functions. It learns identities from kernel receipts and retains results according to [client result ownership](SDK_CONTRACT.md#result-ownership).

## Causal observations

A new submission can carry a direct parent context belonging to the handler currently executing on the authenticated source generation and channel. The kernel fixes the verified edge after allocating the submission identities and before routing its children. This runtime link carries the source period to accepted children. Neither the link nor Sent creates a log record. Fan-out shares the verified source context and each target keeps its own message ID. Receipt replays do not allocate another edge or execution attempt. A handler exit, authoritative terminal message status or generation loss closes eligibility for new verified edges. On actual log output the kernel selects the nearest ancestor that has already logged. See [QueryLogs](../capabilities/log-query-pagination.md#message-and-period-observations) for evidence and paging.
