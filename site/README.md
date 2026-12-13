# Atelier Kernel website

From this directory run `npm ci --ignore-scripts`, `npm run build`, and `node verify.mjs`. The site renders the source checkout with no backend. `node preview.mjs` serves the default `http://127.0.0.1:4173/Kernel/` build. Use `SITE_BASE=/` for a root preview.

The [versioning convention](../docs/versions/README.md) defines the current release pointer and page manifest. The site publishes current docs under `docs/v0.0.9/` and keeps the unversioned links as readable aliases. Search returns only versioned URLs. Source links name the exact checkout revision; the latest-download link follows GitHub’s latest published Release independently of the documentation version. Exact-version download links in versioned docs remain pinned to that version. No GitHub API call is needed when building or loading the site. There is no independent copy of the shared contract or build-time Markdown errata.

The verifier checks local files, anchors, cross-page links, repository paths and source anchors, install versions, search, and aliases. Other external URLs are inventoried, not HTTP-probed. The existing preview workflow builds and uploads a site artifact without publishing it.
