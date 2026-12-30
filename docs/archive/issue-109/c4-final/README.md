# Issue #109: final C4-aligned native binding acceptance

## Final implementation and review

- GitHub/Gitea master: `620685c7bd307c0d1a34f5397e4784c20cd11941`, #97 merged. Original #109 draft branch retained. Actual tested merge: `eb836ba7f585954add9106206365d98cba5a9f45` (tree `be565bcd983729c57e30e5a95d880a680937c34b`), parents `90ae1987acd9ee93f460450faf9d6788d8367ebe` and `620685c7bd307c0d1a34f5397e4784c20cd11941`.
- Reconciled three conflicts: native-client workflow retains the real FUSE prerequisite and libffi tools; distribution keeps WinFsp MSI, generated header/metadata and four-language bindings, drops retired C4 language hooks; distribution and ABI documentation retain real native-mount and relative-path contracts. No business-domain source changes. No changes to Kernel message routing, ObjectHub authority, C ABI signature or generation-specific working directories from merged #97.
- Regenerated from the actual Rust C exports; both platforms confirm C header and machine-readable metadata match actual exports, 38 exports × 4 languages covered, deterministic output. Both archives contain 18 generated binding source files; neither archive contains retired `c4/` language hooks. The native generation workflow is independent of the successful master push quick check and uses that exact SHA, not a draft branch.
- Checked current ABI/SDK protocol documentation against actual native execution: the synchronous blocking worker pool is shared per native client, not an admission cap per handler. Independent and session invocations can overlap; deferred callback execution releases its blocking worker. An execution handler waits for the result promised by its contract. No requirement for an arbitrary fast business return. These are documentation clarifications, not new runtime mechanisms.

## Actual dual-native tests

| Stage | Windows x64 native | Debian 12 x64 native |
| --- | --- | --- |
| Rust | 1.97.1 | 1.97.1 |
| Kernel workspace | 330 passed, 0 failed, 29 ignored | 347 passed, 0 failed, 30 ignored |
| Native generated + raw clients in actual release archive | 4/4 | 4/4 |
| Rust SDK contract supplementary tests in package acceptance | 12/12 | 12/12 |
| C4 init | real WinFsp read/write/delete | real ordinary FUSE read/write/delete |
| Native ABI generation/equality | 38 exports × four; 2/2 distribution | 38 exports × four; 2/2 distribution |

Each generated Python, Node, Go and Rust peer registered its own direct callback, used the live nine facilities, four processor combinations, period/causal/log/event/stream cancellation, exact maximum unsigned 64-bit value, language exception boundary and continuing operation, and 64 nested four-stage messages across four generations. Each generated peer specifically allocated relative TMP, wrote real bytes through ordinary language file operations, committed via native ABI, retrieved the authoritative relative `access_path` (no physical path), read the exact bytes, deleted through storage and verified absence, using its own C4 working directory. No mocked IPC. All peers' cooperative close and callback ownership assertions passed.

The Windows first workspace attempt had 9 fixture failures because the external Cargo cache put the DLL outside the tests' known relative `target/debug` location. See [initial failure](windows-initial-fixture-failure.txt). Copied the actual same-source debug DLL and built domain example to that location, set ATELIER_CLIENT to the same DLL, reran the entire workspace with no test or product source change; 330/0 results above. This was a local test assembly problem, not a kernel regression. Debian reused a separate build cache with the actual same-source debug library/example placed in its expected fixture location before tests. The final Linux command wrapper returned nonzero only on an extra trailing carriage return in its post-test grep filename; the package command itself reached that grep after success under `set -e`, and both complete test summaries and package log were read back directly.

- [Windows workspace](windows-workspace.txt), [Windows package](windows-package.txt)
- [Debian generation](debian-generation.txt), [Debian workspace](debian-workspace.txt), [Debian package](debian-package.txt)

Commands on each actual native host (fixture paths set as above; HUR used installed WinFsp with libclang + MinGW + libffi; Debian used ordinary FUSE in a private mount namespace and native libffi development files):

```sh
ATELIER_GENERATE_HEADER=1 cargo build --locked --offline -p atelier-client
python tests/bindings/generation.py
cargo test --locked --offline -p atelier-client distributed_
cargo build --locked --offline -p atelier-client --example domain
cargo test --locked --offline --workspace --no-fail-fast -- --test-threads=4
cargo build --locked --offline --release
python ci/github_distribution.py bundle <native-platform>
python tests/ffi/distribution.py <native-platform>
python scripts/check_docs.py
```

Archive identity (local, not released):
- Windows: `af1da468edef41329489b7ec51cc4a93c78110109b1e8288d4f98fa2f4868c93`.
- Debian: `b393419ac667af19ef09307ca5474f3fb2517eb2446a4bbe47e61a2362a95607`.

The archive build uses the tested product source above; the Windows bundle includes the subsequent ABI documentation clarification, the Debian archive was generated from the exact tested merge. The final evidence and documentation-only commit does not modify tested code, metadata, templates, dependency declarations or test predicates. Formal #52 broader OS acceptance remains separate: macOS has no C4 mount backend and cannot be counted as full native managed-domain acceptance; ARM not exercised here. The separate generation CI has not yet run on the merged #109 commit. No publication, deployment, or migration.
