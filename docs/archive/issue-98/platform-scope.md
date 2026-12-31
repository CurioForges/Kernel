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
