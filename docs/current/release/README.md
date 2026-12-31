# Release notes

Current documentation follows the checkout. The 0.1.0 candidate is not yet released; Cargo version changes and the frozen snapshot belong to the separately authorized release. The latest published preview is v0.0.10. Do not infer platform acceptance from a successful compilation or historical preview.

## Platform support

The final owner-approved scope (#52, #98 and #71, 2026-12-31) is independent of historical release artifacts and the configured legacy workflows.

| Platform | Status for 0.1.0 | Runtime prerequisite |
| --- | --- | --- |
| Windows x86_64 | Formal native adaptation and mandatory release validation | WinFsp; see [native C4](../capabilities/native-c4.md) |
| Linux x86_64 | Formal native adaptation and mandatory release validation | FUSE (ordinary or actual passthrough where available) |
| Linux ARM64 (AArch64) | Optional supplementary native verification when resources are available; not a release gate or guaranteed supported distribution | FUSE; verify the actual runner and artifact |
| macOS (all architectures), Windows ARM64 | Removed from adaptation, test matrix and release targets | No installation or adaptation commitment |

The two mandatory platforms must have real native execution evidence, not cross-compilation. The existing workflow definitions still include older build or test targets; #52 owns the separate workflow alignment and final evidence. A previous preview archive, conditional compilation path, successful build or excluded platform test does not extend this support scope. Final acceptance and release authorization remain separate.

## Published versions and distribution

- [Published previews and checksums](https://github.com/CurioForges/Kernel/releases) · [v0.0.10 frozen docs](../../versions/v0.0.10/README.md)
- [Change history](../../../CHANGELOG.md)
- [Frozen documentation archives](../../versions/README.md)
- [Build and distribution process](../operations/GITHUB_DISTRIBUTION.md)
