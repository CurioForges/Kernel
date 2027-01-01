# Atelier Kernel website

From this directory run `npm ci --ignore-scripts`, `npm run build`, and `node verify.mjs`. The site renders the source checkout with no backend. `node preview.mjs` serves the default `http://127.0.0.1:4173/Kernel/` build. Use `SITE_BASE=/` for a root preview.

The [versioning convention](../docs/versions/README.md) separates checkout docs
under `docs/current/` from frozen historical pages under `docs/versions/vX.Y.Z/`. The
unversioned paths still point to current documentation, not to a release. Each
edition has its own search index and version label; source references point to
the checkout revision or the archived release commit. The latest-download link
follows published GitHub Releases independently. No API calls are needed to
build or load the site; checkout tags are required to show frozen versions.

The verifier checks local files, anchors, cross-page links, repository paths and source anchors, install versions, search, and aliases. Other external URLs are inventoried, not HTTP-probed. The existing preview workflow builds and uploads a site artifact without publishing it.

The separate **Deploy Kernel website** workflow runs after a successful tagged
GitHub release build and confirms that the matching release is published. It
builds the default-branch website, including tagged frozen editions, verifies
it, and deploys using GitHub Pages Actions. To update only the website, run
`gh workflow run kernel-site-publish.yml --ref master --repo CurioForges/Kernel`.
This does not rebuild or republish Kernel artifacts. PR previews remain read-only.
