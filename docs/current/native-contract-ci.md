# Native contract verification (Issue #52)

This workflow tests the Kernel checkout; it neither publishes artifacts to a registry nor deploys a runtime.

- Before a release, open a PR to `master` from a branch in this repository named `release/v<version>` (for example, `release/v0.1.0`). That PR runs all six native jobs in full mode. Ordinary PRs, including the workflow construction PR, do not start native jobs; there is no scheduled, tag, or manual workflow trigger.
- Fix any failure on the release PR and push the fix so the matrix runs against the new candidate. Require **Native kernel contract gate** to pass on the current candidate before merging the release PR and creating the release tag. If the base changes, update the release branch and verify the new result; publish only the source tree the gate tested. The release workflow remains a separate step: this test workflow does not create tags, start a release, or change repository rules.
- Each job checks the process OS/CPU, native Rust target, native Node architecture and exact Git revision, then builds and actually starts the release binary. The artifact contains those facts, raw logs, the release executable's SHA-256 and the individual results. The gate independently expects all six full-profile reports for that revision; a smaller matrix cannot pass by reporting fewer lanes. A failed, timed-out, cancelled, unavailable or missing required job cannot turn green. Hosts that never start are shown as missing evidence, not passed.
- Coverage is separate from the profile gate: `ci/native_contract_coverage.tsv` is the 72-point inventory. It maps checked cases to specific test output, marks partial evidence explicitly, and keeps unmapped cases visible. A green profile does **not** mean six-platform qualification of still-unimplemented or partially sampled requirements.
- Shared-memory entries reuse the native #35 publisher/reader and rolling-cutover cases from the normal kernel test suite. The layout case checks the actual mapping in the owner and a separate reader process. The inventory keeps native access modes (M02) unmapped and separates successful same-build observations from untested layout rejection, interoperability and slot reuse. A forced owner-exit fixture is not acceptance of production orphan cleanup (#54).
- The release-binary smoke check uses UTF-8/LF for `--check` and UTF-8/CRLF for a real boot. The report also reconciles the Kernel's E20 preflight diagnostics with the filesystem: at least one scratch directory must have been reported, and every reported scratch directory must already be gone before the test harness deletes its isolated fixture. This tests clean exit, not scratch recovery after a crash.
- A second release-binary smoke boot deliberately uses bare python3. The actual SDK child records its executable, arguments and working directory. These must match the provisioned native interpreter and the fixture (Kernel maps python3 to python on Windows). This is process launch through PATH, not SDK-installer discovery or fallback selection.
- The isolated failure profile executes real candidate start rejection, managed TCP update rejection, owner exit/recovery, persistent ledger recovery, and SQLite contention. Linux additionally verifies native parent-death behavior. It reuses Kernel-Lab acceptance predicates (B271 candidate rejection preserves old generation; B297 rejected TCP candidate leaves service available), with the current Kernel checkout rather than the Lab's frozen binary. It does not write into production service state and does not relabel historic Lab evidence as results for current sources.

- Native elapsed-time checks exercise real outbox deadlines (0/1/10/40 ms), reject early expiry, and check that the same channel remains usable. Recorded duration is a sample, not a timing SLA. Wall-clock changes and suspend/resume require separate isolated native environments; this workflow does not perform them.
- The ledger and log spool tests inspect journal and synchronization settings on the actual disk-backed SQLite writer connections: WAL and FULL. This records the requested SQLite durability policy, not physical flush completion or power-loss survival.

The fixed 51 open construction IDs and the completion rule are tracked in [the Issue #52 backlog](native-contract-construction.md). This is separate from matrix execution on the release PR.

## Release handoff: test the exact tree selected by Gitea

- The release PR head must not contain a [GitHub Actions skip directive](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/skip-workflow-runs). In particular, do not open or update it with `release: v<version> [skip ci]` as its head: GitHub skips the `pull_request` workflow in that case.
- The current Gitea release workflow looks for the exact subject `release: v<version> [skip ci]` on the first-parent history of `master`. For a fast-forward release, place an empty commit with a normal subject (for example, `ci: qualify release v0.1.0`) immediately after that version commit **before** pushing the release PR. The two commits have the same tree. Keep the version commit on the first-parent path when synchronizing to Gitea. If a candidate needs fixes, reestablish that same-tree pair on the release branch and rerun the gate.
- Before any tag or release, require all six successful lane results and the gate for the current GitHub-tested revision. Compare its `git rev-parse <tested-revision>^{tree}` with `git rev-parse <Gitea-version-commit>^{tree}` after Gitea synchronization. Use the SHA selected by the release workflow on formal Gitea, not the PR title or a local branch. If either SHA cannot be identified or the trees differ, do not tag or release.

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

The full profile builds the Python SDK with the release wheel builder, creates a clean native virtual environment, and installs only that wheel with pip (no index, dependencies, or cache). It checks package identity and version, confirms the import comes from the virtual environment, and compares installed module bytes to the wheel. This tests the wheel, not `atelier-kernel sdk install` or registry access. Run locally with `python ci/native_python_wheel.py`.

On the two Linux full lanes, the loader check records the release ELF interpreter, direct dependencies and the actual resolved files, with inherited LD overrides cleared. Run it alone after the release build with `python ci/native_linux_libraries.py target/release/atelier-kernel`. This checks the native test host, not a clean install or an older Linux distribution.

On the four platforms with a published runtime archive, full mode also builds the three SDK packages and calls the same runtime bundler as release. It unpacks the executable and launches it from an isolated directory, checks the Unix execute bit where applicable, and reconciles the executable, SDKs, and boot template bytes with their inputs. Windows Arm64 and macOS Intel still run the native release-binary smoke check but do not manufacture a distribution archive. No registry publication is attempted. To run just this check after a release build: `python ci/native_runtime_bundle.py linux-x64 target/release/atelier-kernel`.

### Native library and archive evidence

- `native-libraries` runs on all six release lanes. The exact hashed release binary starts from an isolated zero-domain configuration and creates a fresh SQLite database; the probe requires its ledger schema and a successful read-only integrity check. Linux additionally records the ELF interpreter and resolutions from the native loader, Windows records the live process's loaded DLLs, and macOS records Mach-O install names plus successful native startup (system libraries may come from the dyld shared cache). None of the three probes assumes a system SQLite shared library. This is native dependency compatibility on the release runners, not a minimum-OS or plugin qualification.
- `runtime-bundle` uses the production bundler and validates an actual archive, byte-for-byte inputs, executable mode where applicable, and launch of the extracted binary. Windows ARM64 and macOS x64 run the native artifact, but the production bundler publishes no runtime archive for those lanes. B03 explicitly reports `not-applicable` on those two lanes rather than a pass or a missing test.

### Resource permission evidence

The full-profile `native-resource-permissions` step exercises two separate writable prerequisites: the C4 root and the parent of the SQLite database. Each denial affects only the fixture's new directory. Windows tests a real DACL for the current SID; Linux and macOS use Unix mode bits and require a non-root test identity. Each variant first witnesses native create-file and create-directory denial, then requires the release binary to report E02 for the correct path and exit before creating a ledger. Restoring the permission allows the unchanged configuration to start; unrelated bytes and the C4 directory contents remain unchanged. These checks do not assert privileges of unrelated users or administrator-only operations.

### SQLite WAL and sync evidence

The kernel suite checks a blocked and then released checkpoint with a pinned reader. Its forced-exit fixture confirms a real Durable receipt is still only in the WAL, kills the writer without graceful shutdown, and reopens the same database. It requires the exact receipt, one completed audit row, and a clean SQLite integrity check. The ledger and persistent log-spool tests also verify WAL/FULL on the actual writer connections; normal business storage uses the separate NORMAL policy checked by preflight. This is process-crash recovery, not a host power-loss or storage-controller qualification.

### Native filename and database alias evidence

The Unicode-and-spaces startup smoke test exercises the released CLI. The Rust config loader additionally reads a real non-Unicode native filename (an invalid UTF-8 byte on Unix or an unpaired UTF-16 code unit on Windows), with a different valid configuration at the lossy replacement name as a control. It also rejects an invalid UTF-8 config body. Where a macOS filesystem itself refuses creation with EINVAL/EILSEQ, only the filename variant is not applicable. This does not imply that CLI arguments or JSON string fields support non-Unicode values.

The kernel suite uses an actual file symlink on Windows and Unix. The original path and its alias must canonicalize to the same database, refuse a second owner in either order, and leave no sidecars under the alias. Windows runner symlink privilege is a fixture prerequisite; inability to create the link is a test failure, not a pass or a substitution with a hard link. The separate hard-link refusal test is unchanged.

### Native waiting and elapsed deadlines

The kernel unit suite exercises real outbox waits. Enqueue and explicit close wake an already parked receiver; dropping an intermediate sender keeps the receive pending, while dropping the final sender wakes it with a disconnect. A condition-variable notification with no queue change neither completes the receive early nor resets its original elapsed deadline. The zero and short timeout sweep checks native timer granularity as observed at the outbox API (0/1/10/40 ms), including successful channel reuse after expiry. The test watchdog bounds execution; it is not a latency SLA, a platform clock-resolution floor, or a substitute for the separate wall-clock-change and suspend/resume cases.

### Cross-volume commits and scratch ownership

The full-profile cross-volume fixture checks the OS's cross-device rename error before exercising C4. It requires failed create and overwrite to leave the staged bytes, original object, and SQLite index unchanged; retrying on one volume must commit normally. Linux uses a second native mount (/dev/shm by default), macOS mounts a disposable disk image, and Windows requires a second writable volume. An explicit fixture location can be passed using `python ci/native_c4_cross_volume.py --second-volume DIRECTORY`. Missing volume or link permissions fail the test rather than count it as passed; a different drive letter does not replace the native rename control.

The restart test kills a dedicated scratch fixture after writing a marker and then opens a real kernel in the same project. Normal boot clears its own new scratch directories and does not take ownership of the surviving directory belonging to the killed process. The blocked-I/O test separately checks deferred cleanup when that worker resumes. The kernel does not promise to sweep another process's scratch after forced termination.
