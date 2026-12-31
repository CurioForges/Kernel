# Release notes

This documentation describes Atelier Kernel 0.1.0. See the release page for published artifacts and checksums; a versioned checkout is not a publication claim. The v0.0.10 preview used an older ABI and remains documented separately. Native platform acceptance is backed by #52 and the [real three-domain integration report](../../archive/v0.1.0-integration/README.md).

## Platform support

The final owner-approved scope (#52, #98 and #71, 2026-12-31) is independent of historical release artifacts and the configured legacy workflows.

| Platform | Status for 0.1.0 | Runtime prerequisite |
| --- | --- | --- |
| Windows x86_64 | Formal native adaptation and mandatory release validation | WinFsp; see [native C4](../capabilities/native-c4.md) |
| Linux x86_64 | Formal native adaptation and mandatory release validation | FUSE (ordinary or actual passthrough where available) |
| Linux ARM64 (AArch64) | Optional supplementary native verification when resources are available; not a release gate or guaranteed supported distribution | FUSE; verify the actual runner and artifact |
| macOS (all architectures), Windows ARM64 | Removed from adaptation, test matrix and release targets | No installation or adaptation commitment |

The two mandatory platforms must have real native execution evidence, not cross-compilation. The responsibility-scoped qualification in #52 validates the two mandatory native platforms. A previous preview archive, conditional compilation path, successful build or excluded platform test does not extend this support scope. Final acceptance and release authorization remain separate.

## Published versions and distribution

- [Published previews and checksums](https://github.com/CurioForges/Kernel/releases) · [v0.0.10 frozen docs](../../versions/v0.0.10/README.md)
- [Change history](../../../CHANGELOG.md)
- [Frozen documentation archives](../../versions/README.md)
- [Build and distribution process](../operations/GITHUB_DISTRIBUTION.md)
