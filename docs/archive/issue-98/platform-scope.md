# #98 follow-up: final platform support (2026-12-31)

Owner finalized the platform scope in [#52](https://github.com/CurioForges/Kernel/issues/52), [#98](https://github.com/CurioForges/Kernel/issues/98) and [#71](https://github.com/CurioForges/Kernel/issues/71). The earlier [documentation evidence](README.md) represents its actual tested revision and is unchanged. Follow-up baseline: GitHub and Gitea master both 037d1a16f92c15a4e24a0968d03fef9e72048200 (merged PR129 / Gitea PR89).

Formal native adaptation and release gate: Windows x86_64 and Linux x86_64. Linux ARM64 is optional supplementary testing, no publication gate or support promise. macOS all architectures and Windows ARM64 are removed from adaptation, testing and release targets. No excluded platform is characterized as pending support.

Current authority: [platform support](../../current/release/README.md#platform-support). README (both languages), current landing page, quickstart, C4 and ABI guides, process reaping/preflight, variant/distribution guide, contributions and agent entry, generated binding documentation, website landing page and changelog now agree. Existing preview archives and versioned documentation are untouched.

Existing implementation still includes legacy matrices in .github/workflows/build-kernel.yml and native-client.yml, .gitea/workflows/release.yml, and a macOS library entry in the shared distribution builder. The variant guide identifies that entry as legacy rather than a supported artifact; the existing docs check validates actual builder layout. #52 separately owns workflow/platform cleanup and final runtime validation; this PR does not change code or test matrices, dispatch builds or publish anything.

Actual verification:
- python scripts/check_docs.py: passed (113 Markdown, 1014 relative/link assertions, 38 ABI checks, 7 release layout checks).
- python tests/bindings/generation.py: 38 exports × 4 binding output coverage and deterministic generation passed.
- npm run build (site) and node verify.mjs with version tags: 82 docs pages, 120 HTML pages, 6050 local paths, 1086 local anchors, 307 cross-page anchors, 298 revision-bound GitHub paths passed; 14 external URLs inventoried only.
- git diff --check: passed.
- Windows and native Debian public examples already verified in PR129. No runtime or executable examples changed in this follow-up; no duplicate runtime tests or final #52 acceptance claim.
