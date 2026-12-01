# Atelier Rust SDK — initial implementation (unverified)
Independent crate; no dependency on atelier_kernel. Wire reference: ../.. /docs/SDK_CONTRACT.md and Python/Node SDKs at the base commit. Rust exposes a single cloneable AtelierDomain, snake_case, Tokio async IO. Use cargo test --manifest-path sdk/rust/Cargo.toml. Example: cargo build --manifest-path sdk/rust/Cargo.toml --example domain.
 
Current scope: lifecycle, two endpoints, handler dispatch, receipts, single and multi-target sends, waits, timeout/orphan correlation, events, storage, supervisor, notification, logs, ports and explicit C4 object operations.
 
Known acceptance gaps:
- Compile and test on Linux AND Windows, then run against real kernel, including mixed language domains and managed port startup.
- Rust std::fs cannot be monkey-patched. C4 uses explicit staged-file/put_object and open_vfs APIs; file_reference preserves the wire marker but automatic decoding to native handles is not yet equivalent to Python/Node. Rust language-specific C4 contract needs review; no kernel protocol change proposed.
- Shutdown during blocked IO, startup-failure ready frame flush, transport memory/backpressure, malformed frames, late terminal receipts and result lifetime require additional adversarial tests. request cleans up its known message result on timeout/cancellation; use send + wait_result to retain late results.
- Callback bodies should return promptly. No automatic business retry or default timeout. Transport closure and local timeout do not imply remote effects have been undone.
- This is a draft, not an official release or parity claim.

Real kernel integration: CI builds the SDK example, then runs cargo test --locked --test rust_sdk_e2e -- --ignored with Python and Node installed.
