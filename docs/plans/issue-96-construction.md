# Issue #96 — Unified Rust client and C ABI

> See the [ABI 2.0 implementation and acceptance record](issue-96-abi2.md) for the current public interface and platform results. The [final scope correction](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194626093) excludes product domain migration from both implementation and acceptance.


Construction baseline: `2b9210fd0e5182132421c30b323e78f2e011d67a` (GitHub and Gitea master).

Authoritative specification: [Issue #96](https://github.com/CurioForges/Kernel/issues/96), [owner sequencing and C4 boundary](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8173795037), [Go FFI decision](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8173870858). The issue and owner decisions govern implementation and acceptance. The #95 feasibility results are preliminary evidence, not completed acceptance.

Deliver one Rust client, one stable C ABI dynamic library, generated header and documented public contract, replacing language-specific protocol implementations. Preserve existing public behavior and domain process isolation. C4 file access remains functional until the coordinated #97 transition is verified. Go uses cgo or standard FFI, not a separate official SDK. Provide the complete capability mapping, real native acceptance evidence, migration/deletion inventory, and explicit unperformed checks with the implementation report.
