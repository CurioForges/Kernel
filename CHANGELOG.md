# Changelog

Published entries below refer to repository tags, not to the historical architecture documents' own version numbers. Gitea remains the tag authority.

## [0.1.2](https://github.com/CurioForges/Kernel/releases/tag/v0.1.2)

- Preserve ABI 2.0 and the permanently frozen public contract. Add an optional QueryLogs ungrouped-only filter for original records and terminal progress, with unchanged grouped and ordinary paging (#164).
- Support opt-in Windows WinFsp Mount Manager directory registration without changing default mounts (#162).
- Correct the registry ordering test fixture to lock the actual business database after service sharding.

## [0.1.1](https://github.com/CurioForges/Kernel/releases/tag/v0.1.1)

- Preserve ABI 2.0 and the permanently frozen public contract; extend existing QueryLogs with optional grouped paging and retained terminal progress.
- Group durable fan-out admissions; correct Windows native C4 backing file identity within the accepted WinFsp boundary.
- Initialize the Python example with generated bindings, support CLI attach parameters with explicit precedence, and improve Agent Skill instructions and release website automation.

## [0.1.0](https://github.com/CurioForges/Kernel/releases/tag/v0.1.0)

- In-process kernel domain, native AK02 IPC, strict handler contracts and independent interaction/result modes.
- One Rust client, C ABI 2.0 and generated bindings replace independent language SDKs. Built-in HTTP ingress is removed; the local CLI remains.
- Native C4 mounts, temporary file lifecycle, explicit formal object publication and domain working directories.
- Actual causal logs, generation-scoped staging for durable messages, and UTC-day business/log/receipt retention. Formal release validation is Windows x86_64 and Linux x86_64 only; Linux ARM64 optional supplementary testing. macOS (all architectures) and Windows ARM64 are removed from adaptation, test and release targets. Final platform acceptance and release remain separate.

## [0.0.10 preview](https://github.com/CurioForges/Kernel/releases/tag/v0.0.10)

- Exact StorageQuery count/exists, indexed lookup, AST source checks, atomic data associations, control-plane and SDK reliability fixes.
- Historical release supported its original SDKs and CLI/HTTP invocation; see [frozen documentation](docs/versions/v0.0.10/README.md).

## [0.0.9](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9)

- Unify built-in and business handler discovery; default the discovery CLI to human-readable output.
- Raise the per-generation handler declaration budget to 1 MiB; retain per-schema limits.
- Release the database owner lock after final persistent cleanup and connection release.

## [0.0.8](https://github.com/CurioForges/Kernel/releases/tag/v0.0.8)

- Require explicit business handler contracts and validate requests and successful results against their execution generation.
- Verify readiness and registration by default in smoke tests; support a separate, explicit safe probe.
- Wait for rolling-candidate application readiness and strengthen managed Linux process-group cleanup.

## [0.0.7](https://github.com/CurioForges/Kernel/releases/tag/v0.0.7)

- Add opt-in StorageQuery ordering and keyset pagination, with signed cursors and offline sorting indexes.
- Expose paging through the existing Python, Node.js, and Rust SDK methods.

- Document source and binary setup, SDK usage and community contribution.
- Record the MIT licensing decision and package the license notices with future builds.

## [0.0.6](https://github.com/CurioForges/Kernel/releases/tag/v0.0.6)

- Add the business invocation CLI and optional HTTP ingress, and expose existing control operations through the CLI with built-in handler discovery.
- Align the kernel and three SDK versions and add GitHub distribution support.
- Publish four runtime archives and three SDK artifacts with checksums. The macOS ARM64 archive was mirrored from the same tagged Gitea revision; this GitHub release did not publish an OCI package.

## [0.0.5](https://github.com/CurioForges/Kernel/compare/v0.0.4...v0.0.5)

- Integrate the Rust SDK and four-platform release/CI configuration.
- Add partial expression indexes for declared storage fields and offline index backfill.

## [0.0.4](https://github.com/CurioForges/Kernel/compare/v0.0.3...v0.0.4)

- Fix supervision so stopping a domain also reaps its descendant processes.

## [0.0.3](https://github.com/CurioForges/Kernel/compare/v0.0.2...v0.0.3)

- Add dynamic domain attachment via the control channel.

## [0.0.2](https://github.com/CurioForges/Kernel/compare/v0.0.1...v0.0.2)

- Make child-process log decoding tolerate invalid UTF-8.

## [0.0.1](https://github.com/CurioForges/Kernel/tree/v0.0.1)

- First tag in the current version series.
