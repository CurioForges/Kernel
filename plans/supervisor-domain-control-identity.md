# Supervisor lifecycle identity

Merge gate: #21 and #22 must merge first; synchronize latest master before implementation and final validation. Preserve their changes.

Validate suspected stale DomainControl Arc identity race during detach and concurrent attach/update/stop/restart. First reproduce deterministically; distinguish proven defects from hypotheses. Inspect registry membership and lock identity, monitor and shutdown interactions, spec reads before locking, and update-to-spawn lock handoff. Fix only confirmed consistency defects, preserving per-domain serialization, cross-domain concurrency, bounded registry and short state locks. No global lifecycle lock or protocol changes. Add deterministic regressions for detach/re-attach, concurrent same-ID operations, independent domains and cleanup; run Linux and Windows tests. Document evidence and results. Do not merge until reviewed.
