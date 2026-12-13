# Strict business handler contracts (implementation and acceptance)

## Goal
A caller can discover how to invoke a live business handler from its explicit, machine-readable registration. Missing contracts are a breaking registration error by design. This is a Kernel + Python/Node.js/Rust SDK change, not a rollout to existing installations.

## Required behavior
- Every business handler explicitly declares a nonblank purpose and a versioned contract. Each supported message_type declares JSON Schema 2020-12 for params, data and the successful result, plus a valid example request and successful result. Explicitly declare empty inputs where appropriate. Do not infer or fall back to docstrings, comments, signatures, or name-only registration. Old SDK/raw frames lacking contracts must fail startup/attach predictably; no compatibility flag.
- Use one authoritative Kernel validator and a stable Schema implementation; no hand-written Schema engine, no remote reference resolution. Use bounded sizes/complexity, compile at registration and cache by generation. Report stable errors with target, message type, and field/schema path without echoing secret values. New SDKs expose explicit definitions and surface negative registration receipts before reporting readiness.
- Validate complete batches atomically before publishing any routes. Reject invalid contracts, inconsistent examples, duplicate names/types and invalid names without partial changes. Candidate contracts remain private until cutover; preserve the old serving generation on rejection. QueryHandlers returns producer-declared contracts with live routes, not candidate metadata. Provide read-only operator/AI discovery from the binary using existing authorized control/discovery mechanisms, not an access-control bypass.
- Validate accepted message_type, params and data of business calls against the actual receiving generation before delivery or execution, including CLI/internal callers and fan-out. Check successful return data against the contract of the generation that handled that call. Separate response-contract violations from pre-dispatch rejection and from domain-declared failures; never auto-retry a call that may already have had effects. Maintain existing routing, receipt and readiness semantics, and distinguish built-in Kernel operations and non-call events from business invocations.
- Update first-party examples, fixtures and docs inside this repository. Inventory external domains requiring a hard cutover; do not modify them or real running instances in this PR.

## Acceptance
- Shared conformance cases across Python, Node.js and Rust: valid registration, query and call, old registration rejected, bad Schema/example rejected, batch atomicity, invalid input never invokes a handler, invalid success result not reported as success and no automatic retry, no-input declaration, and correct failure receipts.
- A true Kernel rolling update with incompatible candidate and in-flight old calls: failed candidate leaves the old handler live; successful cutover switches route and contract together; an old in-flight response uses its original contract. Include CLI discovery and a normal call from a package or real executable.
- Test on isolated Windows/Linux when available; state what could not be tested. No merging, releasing, syncing or deployment as part of this proposal.

## External cutover inventory

The repository's [showcase](../../SHOWCASE.md) identifies two external applications. Their deployments
need a coordinated Kernel, SDK, provider and caller cutover. Derive the exact process IDs and
entry points from each deployment's boot specs and control attachments before scheduling it.

| Application | Registrations to audit and migrate | Calls to verify |
| --- | --- | --- |
| RunnerMeld | Cluster, Web and each attached provider domain, including Provider Base integrations | Cluster-to-provider operations, provider-to-Cluster or Web delivery, and operator invocations |
| Atelier App | Registered production domains for pipeline stages, scheduling and publishing, including publisher domains packaged or attached separately | Stage-to-stage operations, scheduling and publishing calls, and desktop invocation paths |
| Other Kernel consumers | Every managed process that registers business handlers, including custom IPC clients and locally attached development variants | Each caller's message types, params, data and expected results, including CLI/HTTP callers and fan-out |

Upgrade every producer's registrations with explicit contracts and replace old SDKs and name-only wire
frames. Exercise one declared example per message type in staging and update callers to handle
`response_contract_invalid` as a possibly executed operation. The inventory describes known
integration surfaces. Deployment-specific lists and production acceptance require a separate audit.
