# Native contract qualification (issue #52)

The authoritative scope is the current Kernel contract, not a generic operating-system or network benchmark.
The [executable coverage map](../../../ci/native_contract_coverage.tsv) contains only applicable Kernel contract tests (63 items); unrelated original candidates were removed.
The previous six-platform PR #53 is historical and closed. Reuse current native tests and applicable test
fixtures; the frozen Kernel-Lab evidence remains historical evidence of its own revision, not evidence
that the current Kernel passed.

| Lane | Role |
|---|---|
| Windows x86_64 (WinFsp) | Required |
| Linux x86_64 (FUSE, ordinary mode or actual negotiated passthrough) | Required |
| Linux ARM64 | Optional supplementary run |
| macOS and Windows ARM64 | Not release targets |

Managed ports are tested for binding, routing to the currently committed generation, successful and
failed rolling replacement, and release. TCP-specific dual-stack, half-close, and application/network
timeout behavior are **not** independent Kernel contracts; these are excluded from the test suite and acceptance requirements. Ordinary business network communication belongs to the business domain. Numeric PID recycling and multiple OS user roles are not qualification requirements; process-generation identity, owned-process cleanup, resource refusal and initialization are tested directly.
No runtime behavior is modified by this work.

## Execute

The existing normal PR quick check stays single Linux x64. The separate Native client acceptance
workflow runs periodically, on request, or on a ready same-repository release branch PR; a draft
or regular PR does not run the formal matrix. The Gitea entry uses the existing linux-x64 and
windows-x64 labels, without provisioning additional vendors. Use a native host and its actual native
Rust, Python, Node, Go/C FFI tools, installed WinFsp or FUSE, and FFmpeg for the actual C4 media fixture.
Set the documented dependency paths if the toolchain is not already on PATH. Missing resources are an
incomplete lane, not a pass.

```sh
npm install --no-save --ignore-scripts koffi@2.16.4
python ci/native_contracts.py run linux-x86_64 --profile full --out evidence/linux
# On the native Windows host use windows-x86_64 instead.
python ci/native_contracts.py gate --revision <same-exact-commit> --out evidence/gate.json evidence/linux/report.json evidence/windows/report.json
python -m unittest ci.tests.test_native_contracts
```

The runner records checked-out revision, native OS/CPU and Rust toolchain, package and executable
SHA-256, phase logs with digests and real elapsed time, exact Rust test names, and one status per
candidate. Core or package-only diagnostic runs never satisfy the full matrix. The independent gate
checks both platforms, tested revision and its coverage file identity (independent of CRLF/LF), expected phases and exit codes, logs and exact
witness names. The gate recomputes the current coverage map from the verified original logs and records both map identities; a mapping-only correction can be evaluated against the actual tested revision without relabeling evidence. A missing, failed, skipped, unavailable or not-implemented required witness blocks the
gate; the optional ARM lane cannot substitute for either required platform. A CI job cancelled or
stopped by its runner may leave no completed report, which also blocks qualification. No duration
threshold defines successful product behavior; time is a recorded metric.

The real package lane invokes the same distribution packager used by release, unpacks the result,
loads the ABI, builds C/Go/Rust peers and generated clients, calls real Python/Node/C/Go/Rust domains,
and tests the packaged host. Native C4 functional fixtures are selected separately; the previous
standalone media performance benchmark is not a formal pass/fail requirement.

The approval of this quality workflow is not release or deployment approval.
