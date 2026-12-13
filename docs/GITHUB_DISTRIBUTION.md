# GitHub distribution

Gitea remains the version authority. GitHub does not bump versions, write tags or
dispatch domain rebuilds. Pull requests and manual branch builds produce CI
artifacts only. To publish, push an existing release tag that contains this
workflow (for example, via the Gitea mirror), or run
`gh workflow run build-kernel.yml --ref vX.Y.Z --repo CurioForges/Kernel`
if the mirrored tag did not trigger a build. The tag, kernel and all three SDKs
must agree on the version.

GitHub builds Linux x86_64 and AArch64, Windows x86_64, and macOS ARM64.
The runtime archive names and root layout match Gitea. Each runtime archive
contains the executable, boot template, docs and all three SDKs. The Python
wheel, Node.js tarball and Rust crate are also available separately next to
the runtime archives. Each file has a SHA-256 sidecar, plus a combined
`SHA256SUMS.txt`.

[GitHub Release v0.0.9](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) provides all four runtime archives, all three SDK packages and checksums. Gitea v0.0.9 publishes Windows and both Linux runtimes, but not the macOS runtime. Download macOS ARM64 from the GitHub release. Verify artifacts against the checksums from the same release host; independent builds do not have to be byte-identical. See the [v0.0.9 reference](versions/v0.0.9/README.md) for behavior and compatibility notes.

Historical note: [GitHub Release v0.0.6](https://github.com/CurioForges/Kernel/releases/tag/v0.0.6) has all four runtime archives, the three SDK packages and the checksum files. It is anonymously downloadable. Windows and Linux builds came from GitHub Actions; macOS ARM64 was mirrored from Gitea after verifying the same tagged commit and package checksum. No GHCR package was published for v0.0.6. The license payloads added by the open-source readiness change apply to future builds from this source; existing v0.0.6 artifacts were not rewritten.

The publish workflow also supports distributing a full build as a versioned OCI package in GitHub Packages. Only run the following when the selected version is published there:

```sh
oras pull ghcr.io/curioforges/atelier-kernel:vX.Y.Z --output atelier-kernel
cd atelier-kernel
sha256sum -c SHA256SUMS.txt
```

This OCI package preserves the original SDK filenames and unscoped Node
package name. It is not a PyPI or Cargo index, or an npm registry entry.
Install the wheel with `pip install ./atelier_sdk-X.Y.Z-py3-none-any.whl`,
the tarball with `npm install ./atelier-sdk-X.Y.Z.tgz`, or extract the crate
and point Cargo at its extracted directory as a path dependency.

GitHub initially makes newly published GHCR packages private by default.
An owner can set the package to public after the first publish to allow
anonymous ORAS pulls. Until then, use GitHub Releases or authenticate with a
credential that has read access to the package. The workflow uses its repository
`GITHUB_TOKEN`; no new PAT or Gitea secret is required. A rerun of a published
version reuses the OCI artifact for the same commit and verifies Release assets
against it, without overwriting them.
