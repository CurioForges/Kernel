# Issue #112: Receipt persistence

Authoritative requirements: https://github.com/CurioForges/Kernel/issues/112 (including owner decisions).
Baseline: 0a1cefc85e9bb8d8d1147af6f66189b112273dc9.

This draft is the construction entry point; implementation and verified acceptance evidence are pending.
Scope: receipt persistence only. Preserve existing four-stage semantics, reliable admission/outbox/recovery and public contracts. Log responsibility and daily storage partitioning belong to separate issues #114 and #113.
