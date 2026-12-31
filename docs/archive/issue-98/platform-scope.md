# #131 — final incremental documentation alignment (2026-12-31)

Owner finalized the platform scope in [#52](https://github.com/CurioForges/Kernel/issues/52), [#98](https://github.com/CurioForges/Kernel/issues/98) and [#71](https://github.com/CurioForges/Kernel/issues/71). The earlier [documentation evidence](README.md) represents its actual tested revision and is unchanged. Follow-up baseline: GitHub and Gitea master both 037d1a16f92c15a4e24a0968d03fef9e72048200 (merged PR129 / Gitea PR89).

Formal native adaptation and release gate: Windows x86_64 and Linux x86_64. Linux ARM64 is optional supplementary testing, no publication gate or support promise. macOS all architectures and Windows ARM64 are removed from adaptation, testing and release targets. No excluded platform is characterized as pending support.

[Issue #131](https://github.com/CurioForges/Kernel/issues/131) adds the final terminology/contract review to the in-progress platform-scope patch; the existing PR is reused.

Current authority: [platform support](../../current/release/README.md#platform-support). README (both languages), current landing page, quickstart, C4 and ABI guides, process reaping/preflight, variant/distribution guide, contributions and agent entry, generated binding documentation, website landing page and changelog now agree. Existing preview archives and versioned documentation are untouched.

Existing implementation still includes legacy matrices in .github/workflows/build-kernel.yml and native-client.yml, .gitea/workflows/release.yml, and a macOS library entry in the shared distribution builder. The variant guide identifies that entry as legacy rather than a supported artifact; the existing docs check validates actual builder layout. #52 separately owns workflow/platform cleanup and final runtime validation; this PR does not change code or test matrices, dispatch builds or publish anything.

Actual verification:
- python scripts/check_docs.py: passed (113 Markdown, 1014 relative/link assertions, 38 ABI checks, 7 release layout checks).
- python tests/bindings/generation.py: 38 exports × 4 binding output coverage and deterministic generation passed.
- npm run build (site) and node verify.mjs with version tags: 82 docs pages, 120 HTML pages, 6050 local paths, 1086 local anchors, 307 cross-page anchors, 298 revision-bound GitHub paths passed; 14 external URLs inventoried only.
- git diff --check: passed.
- Windows and native Debian public examples already verified in PR129. No runtime or executable examples changed in this follow-up; no duplicate runtime tests or final #52 acceptance claim.

## Incremental final contract and terminology review

| Area | Authoritative source or actual observation | Result |
| --- | --- | --- |
| Delivery intent and per-generation waiting | client/src/delivery.rs; src/core/protocol.rs DeliveryPolicy::for_request; src/router.rs dispatch_domain_target; src/router/waiting.rs; src/services/ledger.rs record_initial_target_state_locked/record_delivery | Explicit durable/volatile independent of message type. Ledger persists AwaitingTarget metadata; per-sender container retains payload only, by target. Sent only after actual Outbox admission; absent assembly and offline volatile rejected. Generation retirement/disconnect settles not_started, target unassembled TargetInvalid; no restart replay. Corrected ambiguous ownership sentence and explicitly distinguished internal state from public receipts. Session close retains its own kernel settlement. |
| C ABI and interaction modes | client/include/atelier.h; client/include/atelier-abi.json; client/src/abi/direct.rs Body, atelier_request, atelier_begin, atelier_fanout; src/handler_contracts.rs | Two independent declared axes (ordinary/session and single/stream) and independent delivery. Request/begin support callbacks and session metadata; ordinary fanout lacks session or chunk handling. CLI invocation Envelope has delivery but no session. Updated public methods, preserved ABI and actual JSON fields. |
| Local transport outcomes | client/src/lib.rs TransportStats, local_backpressure and shutdown; public ABI | Corrected count (nine counters and transport_closed boolean), not-submitted reason and relationship to unknown remote outcome. Keep the literal legacy "sdk closed or not connected" because it is actual error data. |
| AK02 / control plane | client/src/wire.rs, src/frontend/invocation.rs, src/frontend/control.rs, src/supervisor/transport.rs | Independent payload/envelope, no fixed business IPC or management frame size limit, local newline JSON control only. Ready/diagnostic/discovery resource budgets separate; no built-in HTTP service and no manual endpoint handling. Retained #98 corrections. |
| Actual causal logs | src/services/ledger/causal.rs, src/services/logs/causal.rs, src/handler_discovery/builtin.rs; previous exact CLI catalog: four logger operations plus log and LogEvent | Actual log append is the grouping fact, not message submission, stage or period event; parent group fields sufficient for UI, direct source retained. No separate causal query. Current documents unchanged where already correct. |
| Supervisor and app readiness | src/supervisor/mod.rs, assembly.rs, src/router/waiting.rs, native client startup | Successful assembly commits and publishes route; attach pending is not readiness. Waiting delivery is triggered by route publication; source generation retirement terminates its container. Preserved. |
| Observer state snapshot | src/services/outbox.rs DomainStateSnapshot; client/src/abi/direct.rs callbacks | Kernel coalesces newest state; client does not hold a state cache. Corrected old text that attributed revision protection to SDK; receiver compares stream_id/revision. |
| Native C4 | src/services/objects/native.rs, native/tmp.rs, linux.rs, windows.rs, client/src/abi/direct.rs | C4 relative path objects/owner/name, explicit commit, three-day temporary lifecycle and actual mount. Current platform scope corrected, legacy artifact explicitly excluded. No runtime changes. |
| Nine facilities and terminology | Native header, generated binding README, built-in CLI catalog, README/AGENTS/current docs | Replaced current positive SDK references with Rust native client, C ABI or actual method names. Retained historical SDK references, stable filename SDK_CONTRACT.md, source/test filenames and literal diagnostic strings. |

## Separate handoffs (not changes to this PR)

- #52: current legacy build and native-client workflow matrices and Gitea release metadata still mention excluded Mac/Windows ARM platforms. Scope and workflow discrepancy explicitly documented, not hidden. Distribution builder and its layout checker retain a legacy dylib entry until their actual implementation is aligned.
- #71: checked the existing draft PR82 head 9c825953eef74c90537ad5e969a93873873b6627, not merged. Its SKILL.md and references/setup.md still suggest removed sdk install/status/help and three old package assets; references/calls.md still uses request/send, old session helpers and vfs://. It also lacks final platform policy and #125 delivery/staging rules. These require alignment in the existing #71 PR after #52; this doc-only PR does not edit Skill or reopen old SDK methods.
- ABI self-description discrepancy was independently investigated at owner request, then resolved with explicit owner authorization at 18:57: only the one description string in client/src/abi/direct.rs changed. See targeted evidence below.

The earlier #98 actual native examples and compiled trust-help tests apply to unchanged implementation. This incremental review changes no executable example, runtime behavior or Runtime Trust help JSON. The owner subsequently authorized one narrowly scoped source self-description text correction. Current docs and site are revalidated, not a new platform runtime gate.

## Source audit and owner-authorized description correction

Source inspection at master 037d1a16: client/src/lib.rs reject_write (lines 381–384), write_permit (386 onward), submit (line 455 onward), attach (line 815) and close_transport distinguish an operation rejected before submission from a timed-out permit or a previously submitted operation's unconfirmed transport result. A full writer waits for reserve_owned; if a supplied deadline expires before enqueue it returns local_timeout with submitted=false, not local_backpressure. An invalid/released C handle is client_closed in abi.rs. The old literal "local capacity exhausted" was present only in atelier_describe's response.statuses.local_backpressure.

The owner authorized replacing that single description with:

`local operation rejected before submission (client closed, not connected, or already run)`

No status, error reason, path, capacity, timeout, generated ABI signature or result envelope changed. No test fixture changes. The exact updated direct.rs SHA-256 was 8ccdfa45938059646e5467eda2e37efa50fb891f64854108dd1b576b541df0da, matched on the native Debian checkout.

- Before correction: actual live atelier_describe returned "local capacity exhausted"; on Windows a direct request on a never-connected client or after shutdown returned local_backpressure, submitted=false, message_id=null; after handle close, client_closed. The existing EOF and bounded writer tests both passed.
- After correction: `cargo build --locked -p atelier-client` and `cargo test --locked -p atelier-client --lib` passed on Windows x86_64 and native Debian x86_64 (19/19 each, including header and metadata identity). Reused the unchanged kernel release fixture, using the newly built native DLL/SO in an isolated actual registered domain. atelier_describe returned the exact corrected description on both hosts via CLI call. The never-connected and shutdown requests still had exactly the same local_backpressure outcome and stats; closed handle still client_closed. No production processes or data used.
- The source-containing PR now triggers the ordinary Linux x64 quick check, not a full platform matrix. Final #52 remains independent.

## Full live self-description alignment (owner authorization 19:05)

Re-reviewed the 38 exported ABI functions and the nine built-in handler catalogs (39 message/frame/event entries) against the actual client, handler compiler, Router, Ledger, Storage, Logger, Observer and Supervisor. The owner approved correcting and completing the machine-readable descriptions without changing the running mechanism or ABI.

- Corrected error status semantics: ContractInvalid can be a native handler rejection after Started, not just admission rejection. Documented reachable local runtime and filesystem errors, uncertain local outcomes, optional receipt and Ready-result listeners, and log transport-write versus persistence confirmation.
- Corrected telemetry event data semantics and notification acknowledgement; native listener callbacks receive data, not the outer envelope. StorageAssociationQuery selects Ephemeral independently of requested delivery intent.
- Exposed existing storage permanence/default/renewal semantics, actual ordinary limit=0 behavior, and log history retention. Added descriptions for actual causal fields and runtime logging.records_missed; causal field subschemas are deliberately annotation-only so sparse/unverified context and existing validation behavior are unchanged.
- Completed the #125 waiting contract, ordinary single-result fanout with target deduplication, startup storage association declarations, handler registration compiler budgets and C4 schema extension. Registration budget descriptions use existing compiler constants, not a second set of limits. Changed only visibility of two existing constants. No changes to actual handler validation, routing, IPC, file operations, lifecycle, receipt status or public signatures.
- Aligned the corresponding current contract prose, without editing historical preview snapshots. Added live native ABI description assertions to the existing tests/ffi/direct.py consumer.

### Evidence (same updated source on Windows x86_64 and native Debian x86_64)

Rust 1.97.1, locked dependencies; source hashes matched across native hosts for client/src/abi/direct.rs, src/handler_contracts.rs, src/handler_discovery/builtin.rs and tests/ffi/direct.py. No production data or domain was modified.

| Command / evidence | Windows | Native Debian |
| --- | --- | --- |
| cargo test --locked --lib handler_discovery::builtin::tests | 2 passed | 2 passed |
| cargo test --locked -p atelier-client --lib | 19 passed | 19 passed |
| cargo test --locked --test reliability storage_pages_keep_exact_json_matches_and_ties_before_and_after_maintenance | 1 passed | 1 passed |
| cargo test --locked --lib issue113_day_files_renew_only_returned_records_and_preserve_permanent_upserts | 1 passed | 1 passed |
| cargo build --locked -p atelier_kernel -p atelier-client | passed | passed |
| Compare actual CLI handlers --builtin --view full --json from unchanged pre-change executable and new executable, ignoring non-validating annotations only | 39 identical operation keys/validation constraints | 39 identical operation keys/validation constraints |
| Run an isolated real kernel, attach actual Python ctypes domain using new native library, invoke via kernel CLI, check live atelier_describe and behavior | passed | passed |

The isolated live invocation reused the new description assertions from the normal tests/ffi/direct.py consumer (the full multi-language consumer matrix was not rerun). It independently obtained the complete catalog from the registered domain; all nine facility entries matched live registry discovery. It then exercised the actual native APIs and compared real log fields to the returned description.

Identical native results on both platforms:

```json
{
  "abi":{"major":2,"minor":0},
  "facilities":9,
  "association_policies":["ephemeral","ephemeral"],
  "invalid_native_stages":["sent","received","started","contract_invalid"],
  "limit0_count":1,
  "records_missed":0,
  "telemetry":[
    {"metric_name":"Metric","source_domain":"doc_audit","value":1},
    {"data":7,"metric_name":"Metric","params":{"marker":"publisher"},"source_domain":"doc_audit"}
  ],
  "real_causal_field_count":21
}
```

The invalid native operation was QueryHandlers with an unsupported view. A real persisted handler log contained event_id, group_id, parent_group_id, period_id, parent_period_id, source_message_id and all other observed fields, each described by the live catalog. This verifies actual data shape, not a mock. Existing functional storage tests independently establish permanent promotion and read renewal rather than imposing new behavior. Native Debian default Rust 1.92 could not compile current dependencies; the already-installed 1.97.1 toolchain succeeded. An embedded-test preflight diagnostic remained unverified under the existing watchdog; the functional storage assertions completed successfully.

Documentation checks (113 Markdown, existing ABI and links), 38 exports x four generated binding coverage and deterministic generation, and diff check passed. Full release acceptance (#52), additional architecture review and release/deployment are separate tasks, not claimed here.
