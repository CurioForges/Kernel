# Issue #109: generated native binding implementation and pre-C4 acceptance

Historical stage: implementation and local pre-C4 acceptance, draft PR #111. **[Final C4-aligned dual-native acceptance](c4-final/README.md)** supersedes this stage's outstanding rebase requirement. Do not treat this as the final release or merge approval. Issue #97 must be merged first; regenerate from the resulting native ABI, re-run the actual checks and review the final diff. No business repository was migrated.

## Source and architecture

- Development baseline: GitHub and Gitea master `8879d036dcad0e7932fe63cd612f54b0ead32f34`.
- Tested native binding source: `1ac9eb7d04f53500af2f9dc06a87ad5312b5231a` (tree `01c76290c7fbb6a5969d8c1a70ad17da31f7693d`). Workspace regressions ran at `7235e9e76e398037f27b945417343daee572d727` with the same runtime source/ABI; later commits adjusted only bindings, examples, packaging and documentation.
- The C header is unchanged relative to the baseline. The same Rust export parser produces the C header and machine-readable metadata. The generator creates the four direct binding modules without a secondary protocol implementation.
- 38 actual public exports × four languages were covered by the generated method inventory. The nine facility methods forward directly to the corresponding native exports. Business schemas are read from the live native describe facility, not copied into adapters.
- Python uses ctypes, callback pins, exception translation and asyncio scheduling of deferred completion. Node uses Koffi callback pins, precise large integer JSON conversion, Promise deferral and async native waits. Rust uses generated extern declarations, owned RAII results, a direct callback/panic boundary and optional Tokio blocking adaptor. Go uses a generic libffi closure plus runtime/cgo.Handle per callback; the ABI and kernel router are unchanged. Callbacks are retained through native handle teardown and completion of outstanding calls.
- Hand-maintained generator and language templates: 785 lines (excluding examples). Generated source inventory includes Python 454 lines, Node 197, Rust 388, Go 504 (including language-specific examples/manifest/header); line counts are descriptive, not gates. There are 18 deterministic package source files; CRLF input generation matches LF input generation byte-for-byte.
- CI: an independent workflow follows successful merged-master quick checks, checks out the exact tested commit and generates commit-identified binding artifacts. Runtime packaging generates the same bindings alongside the matching native library. This does not publish, deploy, or trigger a full release. Native acceptance prepares the Go libffi development dependency on the existing platform matrix.

## Local validation evidence

| Environment | Windows x64 native | Debian 12 x64 native |
|---|---|---|
| Rust | 1.97.1 | 1.97.1 |
| Python | 3.13.14 | 3.11.2 |
| Node | 24.13.0 | 22.22.1 |
| Go | 1.27.5 | 1.19.8 |
| libffi | MSYS2 3.8.3, isolated verified package | Debian 3.4.4-1, isolated extracted development package |
| Native workspace tests | 329 passed, 0 failed, 25 ignored | 347 passed, 0 failed, 25 ignored |
| Generated client real IPC tests | PASS | PASS |
| Actual release archive generated peers | PASS | PASS |

Commands:
- `ATELIER_GENERATE_HEADER=1 cargo build --locked -p atelier-client` and `cargo test --locked -p atelier-client distributed_` (header and metadata equality).
- `python tests/bindings/generation.py` (exact export count and deterministic binary/text output).
- `cargo test --locked --no-fail-fast -- --test-threads=4` (native workspace; no ignored results relabeled).
- `python tests/bindings/build.py <native-library-directory>` compiles generated Rust and Go peers and minimal examples, checks Python and Node syntax.
- `PROBE_LIB=<native-library-directory> cargo test --locked --test sdk_e2e generated_clients -- --ignored --nocapture --test-threads=1` (real independent OS processes).
- `cargo build --locked --release`, `python ci/github_distribution.py bundle <platform>`, extract the archive, `python tests/bindings/build.py <extracted-runtime> --package`, repeat generated_clients against its actual release library. Windows release construction was moved to a separate build directory when the original drive filled; this is an environmental interruption, not a product failure.

Actual runtime assertions for each generated language: direct handler registration, live nine-method catalog equality, all four ordinary/session × single/stream combinations, nested request and causal ancestors, event snapshot, periodic work and log, asynchronous begin/completion, cancellation of a running stream, native failure on a language exception/panic, continued normal operation, exact max-u64 JSON payload, 16 native allocation/close-race cycles per process (one successful close, one closed error), and 64 nested four-stage deliveries over four real generations. Cooperative shutdown and close-hook marker verified. The panic in the Rust negative case is intentional and caught; subsequent messages pass. No mocked communication or business domain migration.

Release archive checksums (local evidence, not published):
- Windows x64: `d6613272b7248315376e9f2f59416e8546ac730ec214fe83e83573d83dc642f5`.
- Linux x64: `9474add69691ea80802960406dfe2dc3ab1ebdc1f1ea45a526fc92939784d094`.
- Local Windows extracted package has 18 binding files byte-identical to current deterministic generation. Linux was generated from the exact tracked source archive at the tested commit.

## Remaining and limitations

- The final #97 C4 source may remove the old staging/file-reference exports. Reconcile with that merged master, regenerate **all** language declarations and package, repeat local Windows/native Linux and the applicable formal #52 matrix before review. Do not reintroduce old file hooks or link mode.
- macOS and ARM are not counted as verified by these runs. The formal three-OS matrix and optional available ARM belong to #52; #97 unsupported VFS behavior must remain explicit. No additional platform implementations or release authorization.
- Release package test proves generated peers against the packaged native library; it is not a long-duration memory leak soak or validation of every possible business operation. Each method's signature is covered; native behavioral coverage is the tested contracts above.
- No merge, release, deployment, or production business-domain source changes.
