# GitHub distribution

## Windows C4 runtime

Windows development packages include the original signed installer for [WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp). Both distribution workflows use the URL and SHA-256 pinned in [ci/winfsp.json](../../../ci/winfsp.json) and check the signature before packaging. See [one-time initialization](../capabilities/native-c4.md). Earlier releases are unchanged.

## Release entry points

Gitea is the version authority. Merging a PR or pushing a branch does not
start a formal release.

- **Gitea:** Merge the version updates and documentation snapshot through a PR.
  The version commit on the first-parent history of `master` must be titled
  `release: vX.Y.Z` without a CI-skip marker, which can suppress the GitHub
  tag-push workflow. Gitea still recognizes the historical
  `release: vX.Y.Z [skip ci]` title for retries. Run **Kernel release** from
  `master` with `release_tag=vX.Y.Z`. Use the same tag to retry a failed release;
  the workflow never bumps versions or pushes to `master`. Formal releases
  verify the committed documentation snapshot and release notes before tagging.
  Publishing the Kernel does not rebuild downstream domains. Run the independent
  manual `notify_tag=vX.Y.Z` entry point to notify domain repositories about an
  already published release; this does not build or publish the Kernel.
- **GitHub:** When a new `vX.Y.Z` tag reaches GitHub, **Build Kernel and native client**
  builds and tests that tag, then publishes its artifacts to GitHub Packages
  (GHCR) and the matching GitHub Release. To retry on the same tag, run
  `gh workflow run build-kernel.yml --ref vX.Y.Z --repo CurioForges/Kernel`.
  Historical tags retain their original workflow definitions. The tag, kernel
  and native client must agree on the version. GitHub creates neither version
  commits nor tags.
  After the successful build and matching published Release, **Deploy Kernel website**
  independently builds and verifies the default-branch website and deploys it to
  GitHub Pages. Run `gh workflow run kernel-site-publish.yml --ref master --repo CurioForges/Kernel`
  to update documentation alone without rebuilding or publishing Kernel artifacts.
- **CI and mirrors:** Ordinary PRs do not start the full distribution build.
  Manual GitHub branch builds produce CI artifacts only. Website previews
  are unchanged. The CNB/GitLab mirror job copies already published Gitea
  releases; it does not choose or increment a new Kernel version.
- **Binding generation:** After a successful quick check for a code merge on
  GitHub master, the separate Native language bindings workflow checks out the
  exact successful commit, verifies ABI metadata and deterministic generation,
  and uploads the commit-identified source bindings. A release packages the
  same generated bindings with its matching native library; this workflow does
  not publish or deploy a runtime.

The [final platform scope](../release/README.md#platform-support) is Windows x86_64 and Linux x86_64 only as mandatory native adaptation and release gates. Linux ARM64 (AArch64) is an optional native supplement, not a release blocker or guaranteed published artifact. macOS (all architectures) and Windows ARM64 are removed from adaptation, test and release targets.

The formal GitHub and Gitea release workflows use the two-platform inventory. A successful historical build or a prior release asset is not current support. Linux forced passthrough requires actual kernel capability; ordinary FUSE is supported on the formal Linux target.

The runtime archive names and root layout match Gitea. Each runtime archive
contains the executable, the [native library and generated header](../protocol/CLIENT_ABI.md), generated Rust/Python/Node.js/Go bindings under `bindings/`, demos, docs and the unified Skill under `skills/atelier-kernel/`. Each runtime archive has a SHA-256 sidecar; GitHub also publishes a combined
`SHA256SUMS.txt`.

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
