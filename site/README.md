# Atelier Kernel website

Run `git fetch origin tag v0.0.7` if the published tag is not present, then `npm ci --ignore-scripts && npm run build && node verify.mjs` from this directory. This renders a static site with no CDN, backend or tracking. To preview the default Pages build, run `node preview.mjs` and open http://127.0.0.1:4173/Kernel/. Alternatively, start `python -m http.server 4173 --bind 127.0.0.1 --directory dist` after building with `SITE_BASE=/`, or serve the contents of `dist` under `/Kernel/` for the default Pages build. The generated docs deep links are physical index files.

The build reads the public v0.0.7 tag directly and uses four short site-specific Markdown guides for navigation and the released-package quick start. The docs primarily use the upstream source language; the site navigation and original guides are in English, while some tagged references remain Chinese. The repo already provides the shared kernel SVG; no new brand marks are used.

| Topic | Public source |
|---|---|
| IPC, identity and receipts | `docs/SDK_CONTRACT.md`, `docs/MESSAGE_IDENTITY.md` |
| Durability, message flow and failure boundaries | `docs/ARCHITECTURE.md`, `docs/CONSTITUTION.md` |
| Indexed storage and pagination | `docs/capabilities/storage-indexes.md`, `docs/capabilities/storage-query-pagination.md` |
| Attach/detach/rolling update | `docs/capabilities/control-plane.md` |
| Three SDKs | `docs/sdk/{python,nodejs,rust}.md` |
| Release platforms and changes | public GitHub Release v0.0.7, `docs/releases/RELEASE_0.0.7.md` |

The separate GitHub workflow builds and uploads a static preview artifact only. It has no Pages write permission and does not publish or change repository settings. A future approved Pages deployment can publish that exact directory as a Pages artifact. No links to an unlaunched website were added to the repository homepage.

## Versioned errata and verification

The tag itself stays untouched. Explicit, file-scoped errata are recorded in doc-source.mjs. They correct the SDK installation artifacts, formal release wording and a renamed workflow link, while keeping a link to each original file at the tag. Each replacement must match its expected original text or the build fails.

The offline verifier separately checks local paths, local and cross-page fragments, tagged Git trees/files, and tagged source fragments. It inventories other external URLs without treating them as verified. GitHub-compatible heading IDs are used for all rendered Markdown pages.

The two-domain example was executed on Windows with the public v0.0.7 runtime and Python SDK: direct and forwarded echo returned completed and exit 0; an unregistered target returned target_invalid and exit 1. The Linux and macOS variants were not run for this PR.
