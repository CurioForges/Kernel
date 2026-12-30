# #96 historical verification at `59ae376` (ABI 1.0)

> See the [ABI 2.0 implementation and acceptance record](issue-96-abi2.md) for the current public interface and platform results. The [final scope correction](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194626093) excludes product domain migration from both implementation and acceptance.


[Capability and migration inventory](issue-96-migration.md) · [Raw output excerpts](issue-96-windows.txt) · [Workflow](../../.github/workflows/native-client.yml)

## Scope and host

Local run on 2026-12-29. Windows build 26300, AMD64, Rust 1.97.1 x86_64-pc-windows-msvc, Python 3.11.15, Node 24.13.0, Koffi 2.16.4, MinGW GCC 15.2.0, Go 1.27.5 windows/amd64 with cgo. Test-only Go tools and build caches were outside the shipped payload. The archive carries the workspace version 0.0.10. It was created locally before adding the run evidence and was never published.

## Commands

Run in the repository root with those tools on PATH. The Windows process and hard-link suite ran outside the restricted process sandbox. The scripts use isolated storage and domain processes. Start the bundle step with a fresh platform staging directory.

```sh
npm install --no-save --ignore-scripts koffi@2.16.4
cargo build --locked --offline --all-targets
cargo test --locked --offline --no-fail-fast -- --test-threads=4
cargo build --locked --offline --release
target/release/atelier-kernel.exe --check domains
python ci/github_distribution.py bundle windows-x86_64
python tests/ffi/distribution.py windows-x86_64
python -m unittest discover -s ci/tests -v
python scripts/check_docs.py
```

The [distribution test](../../tests/ffi/distribution.py) checks architecture, archive contents and header identity, unpacks into a temporary directory, prints archive and DLL hashes, and runs the following steps. Paths in angle brackets are supplied by the script. It passes `ATELIER_CLIENT` for the unpacked library and `PROBE_LIB` for native probing. The two Cargo suites instantiate the actual kernel from this checkout. The smoke test runs the unpacked release executable.

```sh
python tests/ffi/ownership.py <dll>
python scripts/smoke_runtime.py <exe>
python tests/ffi/build.py <directory> <directory>/include
cargo test --locked --test sdk_e2e -- --include-ignored --test-threads=1 --nocapture
cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1
```

## Observed results

- Default workspace tests passed 327 with no failures and 24 ignored. The nested child output with 51 filtered tests is excluded from the total. Thirteen opt-in integration cases are exercised below. The other eleven include six subprocess helpers for parent tests and five optional payload/storage measurements. The measurements were not requested or run.
- Native ABI ownership passed invalid UTF-8, malformed input, wrong major, invalid operation, async result, null free, retained result after close, stale handle, 32 lifetimes and 256 waits racing closure. No allocator instrumentation or long-duration soak was performed.
- Packaged init, check, attach, recovery, sample registration, four receipt stages and persisted logs passed. The host teardown log includes endpoint disconnects, a partial child traceback and supervisor process cleanup. It does not establish graceful application shutdown on forced termination.
- `sdk_e2e` passed three cases. Python and Node use the unpacked library and transition hooks. Three additional standalone executables link the same library from C, cgo and Rust, with no client package. Each sends 16 calls through each of four in-tree domains. The harness verifies 192 nested results and exact outer receipt order. It also checks discovery parity, storage write/read across updates, event subscription, opening a session, consuming 7 then 9 with separate acknowledgements, terminal completion and explicit close, file listing, logging and an unknown-ID error. Each probe goes through eleven updates.
- The twelve opt-in `rust_sdk_e2e` cases exercise real Python/Node FFI hosts and the internal Rust client example. Coverage includes causal periods, generation events, managed ports, cross-language file references, failure encoding, disconnect, large payloads, sessions, cancellation, stream credit, strict schemas and reserved event names. The Rust example tests the implementation directly. The separately compiled Rust probe tests the ABI.
- `--check domains` found zero violations in seven files. The two scripts and specs in the [published example](../current/examples/README.md) were extracted into a temporary directory with Windows Python and a unique pipe. Both `worker.echo` and `client.forward` returned the documented completed payload. Five local release-download regression tests passed. Python compilation, Node syntax checks and rustfmt checks on new Rust sources passed.
- During package testing the Node entry path initially failed on a Windows extended-length path. The harness now uses an absolute path without canonicalizing into that syntax. A session fixture also treated the snapshot marker like a change. The fixture now processes destruction events only. Both fixes are covered in the final package run.

## Limits and next acceptance

- Only Windows x86_64 was exercised natively. Windows ARM64, Linux x86_64 and ARM64, macOS x86_64 and ARM64 have no native results here. A local WSL tool lookup did not complete. No WSL, cross-build, #95 prototype or CI configuration is counted as acceptance. The manual matrix needs native runners, matching Python/Node/Go/Rust and a working native cgo toolchain. No workflow, publication or release was dispatched.
- The focused C, Go and external Rust programs cover the scenarios above. The full negative, cancellation, C4 and lifecycle matrices have not been repeated separately through every language or on every target. The four migrated repository domains are examples. No downstream product checkout or live installation was migrated or accepted.
- `cargo fmt --all --check` still reports repository formatting differences starting with the moved Rust example. No general reformat was applied. `python scripts/check_release.py` reports the missing baseline `docs/releases/RELEASE_0.0.10.md`. No release notes or tags were created. Current docs checks do not constitute #71 final acceptance.
- The evidence file contains selected unmodified result lines, normalized to LF, and the SHA-256 of each original local log. Local logs include machine paths and temporary IPC information. The manual workflow retains full per-run logs and packages for separate platform review.
