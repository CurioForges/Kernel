# Release notes

[Atelier Kernel v0.1.0](https://github.com/CurioForges/Kernel/releases/tag/v0.1.0) was published on 2027-01-01 as the first stable release. The public contract is permanently frozen. The GitHub release contains Windows x86_64 and Linux x86_64 runtime archives with per-archive SHA-256 files and a combined checksum manifest. The v0.0.10 preview used an older ABI and remains documented separately. Native platform acceptance is backed by #52 and the [real three-domain integration report](../../archive/v0.1.0-integration/README.md).

## v0.1.2 maintenance release

[v0.1.2 release](https://github.com/CurioForges/Kernel/releases/tag/v0.1.2) and [frozen documentation](../../versions/v0.1.2/README.md). ABI 2.0 and existing public contracts remain permanently frozen. QueryLogs adds the optional ungrouped-only history filter (#164); Windows WinFsp Mount Manager registration is opt-in (#162). See [release notes](../../releases/RELEASE_0.1.2.md). Published assets and checksums on each release host are authoritative for availability.

## v0.1.1 maintenance release

[v0.1.1 release](https://github.com/CurioForges/Kernel/releases/tag/v0.1.1) and [frozen documentation](../../versions/v0.1.1/README.md). The published assets and checksums on each release host are authoritative for availability. The public ABI and existing contracts remain permanently frozen; the optional QueryLogs dimensions preserve existing requests. See [release notes](../../releases/RELEASE_0.1.1.md).

## Platform support

The final owner-approved scope (#52, #98 and #71, 2026-12-31) is independent of historical release artifacts and the configured legacy workflows.

| Platform | Stable release scope | Runtime prerequisite |
| --- | --- | --- |
| Windows x86_64 | Formal native adaptation and mandatory release validation | WinFsp; see [native C4](../capabilities/native-c4.md) |
| Linux x86_64 | Formal native adaptation and mandatory release validation | FUSE (ordinary or actual passthrough where available) |
| Linux ARM64 (AArch64) | Optional supplementary native verification when resources are available; not a release gate or guaranteed supported distribution | FUSE; verify the actual runner and artifact |
| macOS (all architectures), Windows ARM64 | Removed from adaptation, test matrix and release targets | No installation or adaptation commitment |

The two mandatory platforms must have real native execution evidence, not cross-compilation. The responsibility-scoped qualification in #52 validates the two mandatory native platforms. A previous preview archive, conditional compilation path, successful build or excluded platform test does not extend this support scope. Final acceptance and release authorization remain separate.

## Published versions and distribution

- [v0.1.0 release and checksums](https://github.com/CurioForges/Kernel/releases/tag/v0.1.0) · [v0.1.0 frozen docs](../../versions/v0.1.0/README.md) · [v0.0.10 frozen docs](../../versions/v0.0.10/README.md)
- [Change history](../../../CHANGELOG.md)
- [Frozen documentation archives](../../versions/README.md)
- [Build and distribution process](../operations/GITHUB_DISTRIBUTION.md)

## v0.1.0 documentation errata and later master changes

The published tag and its frozen documentation remain unchanged. These corrections distinguish the already released contract from old labels in that snapshot.

| Frozen document | Correction verified against v0.1.0 |
| --- | --- |
| [StorageQuery aggregation](../../versions/v0.1.0/source/capabilities/storage-query-pagination.md) | The “development branch, unreleased” heading is stale. `aggregate=count/exists` is released in v0.1.0. The [current contract](../capabilities/storage-query-pagination.md#精确聚合) already describes the same behavior. |
| [Message and processor contract](../../versions/v0.1.0/source/protocol/SDK_CONTRACT.md) | Streaming results and handler sessions are released features, not development-only. Their ordinary/session and single/stream modes are independent. |
| [Native client ABI](../../versions/v0.1.0/source/protocol/CLIENT_ABI.md) | ABI 2.0 is the stable public ABI; the “pre-release revision” wording was left before publication. |
| [Constitution](../../versions/v0.1.0/source/architecture/CONSTITUTION.md) | Four receipt stages and nine built-in facilities are the current mechanism. The old “three-level ledger” label can be confused with the four receipt stages; “10 types” is stale. The contract body lists the nine facilities and actual stages. Static checking is only one part of enforcement. |

Changes included in v0.1.1, **not in the published v0.1.0 binaries**:

- [#142](https://github.com/CurioForges/Kernel/pull/142): the initialized Python example uses the matching generated binding instead of generating its own ctypes helper. v0.1.0 itself uses the original generated example and ABI 2.0.
- [#147](https://github.com/CurioForges/Kernel/pull/147): `control attach` accepts explicit process parameters as an alternative to a file, with explicit parameters taking priority. The v0.1.0 CLI requires `--spec FILE` for first attachment. Both versions persist the effective spec in the instance database after successful assembly; neither rereads the original file on restart.

The current documentation and website follow master. Use the frozen documentation and actual binary help for the installed release.
