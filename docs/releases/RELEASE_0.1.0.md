# Atelier Kernel 0.1.0

The first stable release of the single-machine multi-domain Kernel. It is a new native ABI and runtime architecture; v0.0.10 remains a historical preview. Upgrade business domains to the current contracts rather than mixing old SDKs with the new runtime.

## Highlights

- In-process Kernel domain; unified AK02 IPC and orthogonal processor modes (single/streaming, independent/session).
- Native C ABI 2.0 and generated C, Rust, Python, Node.js and Go access; nine Kernel facilities. Business domains own external network communication.
- Native C4 virtual filesystem, formal objects and temporary lifecycle; stable domain working roots.
- Source-generation temporary staging for durable messages to offline assembled domains; Ledger remains the lifecycle authority.
- Real causal logs from business log records, atomic associations, automatic indexing, daily temporary/history partitions, and independently managed domain lifecycle and ports.
- Unified Agent Skill and authoritative self-description, with mature language-specific AST checks.

## Platforms and validation

Formal release platforms: Windows x86_64 (WinFsp) and Linux x86_64 (FUSE). Linux ARM64 is optional supplemental validation; macOS and Windows ARM64 are outside release scope. The responsibility-scoped native qualification and real multi-domain integration passed on Windows and native Debian; the final versioned archives require the release gate.

## Distribution

Use the complete matching runtime archive (kernel, native library, generated bindings, docs and Skill). Validate the checksums from the chosen release host. The Gitea release is the version authority; GitHub distribution uses the same tag commit. Downstream domain rebuild is a separate explicit action. See the repository's current documentation and integration report.
