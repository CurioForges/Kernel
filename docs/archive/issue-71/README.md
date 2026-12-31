# #71 final Agent Skill acceptance (2026-12-31)

Issue [#71](https://github.com/CurioForges/Kernel/issues/71), existing draft [PR82](https://github.com/CurioForges/Kernel/pull/82). Final native runtime baseline: dual mainline `e059bb8b38668f8772172ebe2c4ea3fccf1251dd`. Native executable and library were reused from the #52 tested source `437467c7cf8126d5af2484a34ecb55f2416a8490`; `git diff --stat 437467c7cf8126d5af2484a34ecb55f2416a8490 origin/master -- src client Cargo.toml Cargo.lock` was empty. Actual local packages report 0.0.10 (unreleased development source), not the earlier published preview. This is not a release or deployment.

The previous [candidate report](../issue-71-agent-skill-acceptance.md) describes the obsolete SDK-based implementation and is historical only. This final submission replaces it with one native ABI 2.0 Skill and generated-binding example. Both GitHub and Gitea packaging use the shared distribution stage, which includes the complete Skill. No runtime implementation, ABI or business domain modified.

## Actual execution

Tested from the extracted same-revision development packages, with fresh project, ledger, C4 root and control pipe. Windows x86_64 build 26300, Python 3.11.15, installed WinFsp; native Debian 12 x86_64 Linux 6.1.0-28-amd64, Python 3.11.2, actual FUSE. No production instance touched.

| Validation | Windows | Native Debian |
| --- | --- | --- |
| Archive includes SKILL.md and all three references | Pass | Pass |
| Install into project; Codex app-server skills/list enabled | Pass (0.180.0-alpha.5.1) | Pass (0.179.0) |
| Native C4 initialization and spec self-check | Pass | Pass |
| Identify isolated host, discover sample handler, valid call and invalid schema rejection | Pass | Pass |
| Register new generated-binding domain; same installed Skill discovers and calls it, including real cross-domain request | Pass | Pass |
| Query real causal log by message ID | Pass | Pass |
| Roll v1 → v2, failed startup candidate preserves old v2 PID and result; query actual operation diagnostic log | Pass | Pass |
| Skill content hashes unchanged after domain registration and update | Pass | Pass |
| Test domain detach | Pass | Pass |

Commands from repository root: `python ci/github_distribution.py bundle windows-x86_64` or `python3 ci/github_distribution.py bundle linux-x86_64` (with already verified matching native binaries in target/release). The same package, rather than source checkout, supplies example, Skill and generated bindings to `python docs/archive/issue-71/acceptance.py PACKAGE PACKAGE FRESH_DIR`. The local Codex discovery probe is `python docs/archive/issue-71/discover.py FRESH_DIR CODEX_EXECUTABLE`. Neither uses model inference. Readiness guards prevent a hung test runner; elapsed time is not an acceptance performance threshold.

Package SHA-256 (before attaching this report):
- Windows: `063c256b1bbbd16ac692bafa0b9064fb4ae419df7003fcd40019f520958e3574`
- Debian: `797ddb9c876ba47d3b389a6d2cc9e64f93825f392c0e52c721ac441080f8a7a8`

Raw final acceptance logs SHA-256:
- Windows: `5615f64e876af889cd5795ab3141aef69617f711d085454642d5660af1d0bdd3`
- Debian: `ab52856a186783c02a90f9fa230a2920f3960a5a93bc57945c6ed5bb1ddccd05`

Actual final acceptance script SHA-256: `f1ab37f1c26c273a93a19350e02db9ce7d4b2d76233d6ebbb9b74573068180bf`. First pass against #52 packages also passed; final pass used the newly packaged Skill and actual diagnostic query.

Skill structure was validated using the installed Agent Skill validator with isolated PyYAML (`uv run --no-project --isolated --with pyyaml python quick_validate.py skills/atelier-kernel`); initial portable Python lacked PyYAML, resolved without changing shared dependencies. Actual CLI/ABI help and current source were audited before writing. No separate model-driven Codex behavioral task ran (no quota consumed); other Agent runtimes, Linux ARM64 and unsupported platforms were not tested. The planned comprehensive Kernel integration and stable release gates remain separate.
