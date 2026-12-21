# Native contract verification (Issue #52)

This workflow tests the Kernel checkout; it neither publishes artifacts to a registry nor deploys a runtime.

- A plain PR runs native Linux and Windows x64. Apply the `native-matrix` label to run all six full jobs. This construction PR opts in automatically while the workflow is being built.
- The full matrix also runs on weekly schedules and version tags. After the workflow lands on the default branch, manual dispatch can select a profile and a lane. The stable job name for branch protection is **Native kernel contract gate**; this PR does not edit repository rules or release publishing.
- Each job checks the process OS/CPU, native Rust target, native Node architecture and exact Git revision, then builds and actually starts the release binary. The artifact contains those facts, raw logs, the release executable's SHA-256 and the individual results. A failed, timed-out, cancelled, unavailable or missing required job cannot turn green. Hosts that never start are shown as missing evidence, not passed.
- Coverage is separate from the profile gate: `ci/native_contract_coverage.tsv` is the 72-point inventory. It maps checked cases to specific test output, marks partial evidence explicitly, and keeps unmapped cases visible. A green profile does **not** mean six-platform qualification of still-unimplemented or partially sampled requirements. Shared-memory evidence is intentionally open until #35 supplies the native integration cases.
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
