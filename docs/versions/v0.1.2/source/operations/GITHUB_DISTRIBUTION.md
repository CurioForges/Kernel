# GitHub distribution

## Windows C4 runtime

Windows development packages include the original signed installer for [WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp). Both distribution workflows use the URL and SHA-256 pinned in [ci/winfsp.json](../../../ci/winfsp.json) and check the signature before packaging. See [one-time initialization](../capabilities/native-c4.md). Earlier releases are unchanged.

## Release entry points

**GitHub release PRs are the formal release entry point.** An ordinary PR never
publishes a release. Prepare the version, release notes and documentation
snapshot on `release/vX.Y.Z`, and keep it draft until ready for review.

- **Release gate:** On a ready, same-repository version PR, the Native client
  acceptance workflow checks the branch against the committed version, runs
  the full Windows x86_64 and Linux x86_64 native qualification, builds the
  release binaries, bundles the generated bindings, and verifies those exact
  archives, their checksums and the OCI round trip. Linux release qualification
  uses Ubuntu 22.04 to preserve the distribution baseline. A candidate is bound
  to the exact PR head, source tree, workflow run/attempt and archive digests.
- **Publish automatically:** Merging that release PR authorizes publication,
  not downstream deployment. Publish Kernel release verifies the merged source
  tree against the accepted candidate, creates the version tag at the merge
  commit, and publishes the original verified bytes to GitHub Packages (GHCR)
  and GitHub Releases. It does not compile or run the suite again. No tag-push
  build is triggered. The OCI revision records the actual built PR head; the
  tagged merge tree is verified identical. A retry uses
  `gh workflow run build-kernel.yml --ref master -f pr_number=NUMBER --repo CurioForges/Kernel`
  and the retained successful candidate, never a rebuild or replacement of
  published assets.
- **Gitea:** After the existing source sync, run Kernel release manually from
  `master` with `release_tag=vX.Y.Z` to import the published GitHub tag and
  byte-verified archives/checksums. No cross-repository credential is required
  on GitHub, no Gitea recompile takes place, and no tag is moved. Independent
  `notify_tag=vX.Y.Z` remains an explicit downstream-rebuild operation.
- **Website:** Deploy Kernel website runs after successful automatic
  publication and verifies the matching published tag and Release. The manual
  documentation-only deployment and website preview remain independent.
- **Other CI:** Ordinary ready code PRs use the single Linux x64 quick check;
  draft and documentation-only PRs do not run that check. The separate Native
  language bindings workflow follows successful ordinary code merges.
  Manual Native client acceptance profiles remain available for diagnostics
  without publication. CNB/GitLab continue to mirror published Gitea releases.

The [final platform scope](../release/README.md#platform-support) is Windows x86_64 and Linux x86_64 only as mandatory native adaptation and release gates. Linux ARM64 (AArch64) is an optional native supplement, not a release blocker or guaranteed published artifact. macOS (all architectures) and Windows ARM64 are removed from adaptation, test and release targets.

The formal GitHub release and Gitea import use the same two-platform inventory and identical archives. A successful historical build or a prior release asset is not current support. Linux forced passthrough requires actual kernel capability; ordinary FUSE is supported on the formal Linux target.

The runtime archive names and root layout match Gitea. Each runtime archive
contains the executable, the [native library and generated header](../protocol/CLIENT_ABI.md), generated Rust/Python/Node.js/Go bindings under `bindings/`, demos, docs and the unified Skill under `skills/atelier-kernel/`. Each runtime archive has a SHA-256 sidecar and the release has a combined
`SHA256SUMS.txt`; Gitea imports those same bytes.

The historical preview [v0.0.10](https://github.com/CurioForges/Kernel/releases/tag/v0.0.10) has four runtime archives and three old SDK artifacts; use its [versioned reference](../../versions/v0.0.10/README.md), not ABI 2.0 instructions.

Historical [GitHub Release v0.0.9](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) provides all four runtime archives, all three SDK packages and checksums. Gitea v0.0.9 publishes Windows and both Linux runtimes, but not the macOS runtime. The historical macOS ARM64 asset is available on that GitHub release only; it is not a current release target. Verify artifacts against the checksums from the same release host; independent builds do not have to be byte-identical. See the [v0.0.9 reference](../../versions/v0.0.9/README.md) for behavior and compatibility notes.

Historical note: [GitHub Release v0.0.6](https://github.com/CurioForges/Kernel/releases/tag/v0.0.6) has all four runtime archives, the three SDK packages and the checksum files. It is anonymously downloadable. Windows and Linux builds came from GitHub Actions; macOS ARM64 was mirrored from Gitea after verifying the same tagged commit and package checksum. No GHCR package was published for v0.0.6. The license payloads added by the open-source readiness change apply to future builds from this source; existing v0.0.6 artifacts were not rewritten.

The publish workflow also supports distributing a full build as a versioned OCI package in GitHub Packages. Only run the following when the selected version is published there:

```sh
oras pull ghcr.io/curioforges/atelier-kernel:vX.Y.Z --output atelier-kernel
cd atelier-kernel
sha256sum -c SHA256SUMS.txt
```

Extract the runtime matching the domain architecture. Use the native library shipped in that archive.

GitHub initially makes newly published GHCR packages private by default.
An owner can set the package to public after the first publish to allow
anonymous ORAS pulls. Until then, use GitHub Releases or authenticate with a
credential that has read access to the package. The workflow uses its repository
`GITHUB_TOKEN`; no new PAT or Gitea secret is required. A rerun of a published
version reuses the OCI artifact for the same commit and verifies Release assets
against it, without overwriting them.
