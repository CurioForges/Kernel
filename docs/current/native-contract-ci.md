# Native contract verification (Issue #52)

This workflow tests the Kernel checkout; it neither publishes artifacts to a registry nor deploys a runtime.

- Before a release, open a PR to `master` from a branch in this repository named `release/v<version>` (for example, `release/v0.1.0`). That PR runs all six native jobs in full mode. Ordinary PRs, including the workflow construction PR, do not start native jobs; there is no scheduled, tag, or manual workflow trigger.
- Fix any failure on the release PR and push the fix so the matrix runs against the new candidate. Require **Native kernel contract gate** to pass on the current candidate before merging the release PR and creating the release tag. If the base changes, update the release branch and verify the new result; publish only the source tree the gate tested. The release workflow remains a separate step: this test workflow does not create tags, start a release, or change repository rules.
- Each job checks the process OS/CPU, native Rust target, native Node architecture and exact Git revision, then builds and actually starts the release binary. The artifact contains those facts, raw logs, the release executable's SHA-256 and the individual results. A failed, timed-out, cancelled, unavailable or missing required job cannot turn green. Hosts that never start are shown as missing evidence, not passed.
- Coverage is separate from the profile gate: `ci/native_contract_coverage.tsv` is the 72-point inventory. It maps checked cases to specific test output, marks partial evidence explicitly, and keeps unmapped cases visible. A green profile does **not** mean six-platform qualification of still-unimplemented or partially sampled requirements. Shared-memory evidence is intentionally open until #35 supplies the native integration cases.
- The release-binary smoke check uses UTF-8/LF for `--check` and UTF-8/CRLF for a real boot. The report also reconciles the Kernel's E20 preflight diagnostics with the filesystem: at least one scratch directory must have been reported, and every reported scratch directory must already be gone before the test harness deletes its isolated fixture. This tests clean exit, not scratch recovery after a crash.
- The isolated failure profile executes real candidate start rejection, managed TCP update rejection, owner exit/recovery, persistent ledger recovery, and SQLite contention. Linux additionally verifies native parent-death behavior. It reuses Kernel-Lab acceptance predicates (B271 candidate rejection preserves old generation; B297 rejected TCP candidate leaves service available), with the current Kernel checkout rather than the Lab's frozen binary. It does not write into production service state and does not relabel historic Lab evidence as results for current sources.

## Runner hosting

GitHub's native labels cover both architectures on Linux, Windows and macOS. The formal Gitea release workflow currently declares `linux-x64`, `linux-arm64` and `windows-x64`; no equivalent Windows ARM64 or macOS labels were added to Gitea. The shared runner script can run on any provisioned native host without GitHub-specific dependencies. Do not place PR code on unverified self-hosted runners.

## Local execution

From an unchanged checkout, with native Rust, Python 3.11+ and Node on PATH:

```text
python ci/native_contracts.py run --lane linux-x64 --profile full --output /tmp/native-linux-x64
python -m unittest discover -s ci -p test_native_contracts.py
```

Do not run 72-hour/30-day reliability tests here. This workflow checks bounded regression and fault recovery, not long-duration stability.

The full profile also packs the checked-out Node SDK with npm and installs the resulting tarball into a fresh consumer in offline mode, with lifecycle scripts disabled. It checks the bundled files and resolves the SDK from that consumer, not from the checkout. This does not publish a package or qualify registry access. The focused local command is `python ci/native_contracts.py npm-package`.

On the four platforms with a published runtime archive, full mode also builds the three SDK packages and calls the same runtime bundler as release. It unpacks the executable and launches it from an isolated directory, checks the Unix execute bit where applicable, and reconciles the executable, SDKs, and boot template bytes with their inputs. Windows Arm64 and macOS Intel still run the native release-binary smoke check but do not manufacture a distribution archive. No registry publication is attempted. To run just this check after a release build: `python ci/native_runtime_bundle.py linux-x64 target/release/atelier-kernel`.
