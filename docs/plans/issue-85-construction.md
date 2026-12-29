# Issue #85 — Unified in-process kernel domain

Construction baseline: `a1a7a316a7dcf7e74eae382ae789d3fea383cdc7` (identical GitHub and Gitea master when dispatched).

Authoritative requirements: [Issue #85](https://github.com/CurioForges/Kernel/issues/85), the five preceding owner-approved decision comments, and the [final D01–D07 construction task](https://github.com/CurioForges/Kernel/issues/85#issuecomment-8134484873). Read the full issue and all current decisions; this pointer does not duplicate or supersede them. Use actual latest source and existing architecture and contracts, not historical line numbers, as the implementation baseline.

Construction is a single coherent task. Implementation layout, execution runtime, and migration order are not prescribed. Keep the existing draft PR throughout construction; commit and normally push verifiable increments. Before marking ready, provide the actual final commit, implementation and module/responsibility report, transaction reuse/extension inventory, public-contract and SDK compatibility evidence, native Windows and Debian tests and commands, and explicit unverified items. No unrelated #86 or #84 remediation, release, or deployment. Dot independently reviews before Ready and the single Linux quick check; merge requires separate owner authorization.
