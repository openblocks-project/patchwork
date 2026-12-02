# Patchwork Marketplace Catalogue

This branch, `catalogue`, is the public catalogue of custom nodes for
Patchwork. It lives in the Patchwork repository as an orphan branch: it
shares no history with the application, and the application's branches
never merge into it or out of it. Patchwork reads `index.json` from here
(marketplace source `<owner>/<repo>`, branch `catalogue`) and installs
exact, reviewed package versions into the user's Library.

There is no server: everything is a file on this branch, reviewed in pull
requests that target `catalogue` and published by automation.

| Path | What it is | Who changes it |
|---|---|---|
| `publishers/<namespace>.json` | a namespace claim: GitHub login and numeric account id | the account itself, once (then maintainers) |
| `packages/<namespace>/<name>/package.meta.json` | listing: name, description, author, tags, license, documentation link | the namespace owner |
| `packages/<namespace>/<name>/<version>/` | one immutable version: `package.json`, the `.pwnode` entry, bundled `deps/`, optional `preview.png/jpg/jpeg/webp` | the namespace owner, once |
| `artifacts/<id>/<version>/<id>-<version>.pwpkg` | the downloadable artifact | **generated** by the publish workflow |
| `index.json` | the catalogue Patchwork reads | **generated** by the publish workflow |
| `moderation.json` | withdrawn (yanked) versions | maintainers |

**Published versions never change.** A version folder, once merged, is never
modified; its artifact is generated once and pinned by commit hash in
`index.json`. Fixes are new versions.

**Nothing here is run.** Validation and publication only read the files.
Patchwork itself verifies every download (size, SHA-256, layout, checksums,
capabilities) before installing, and asks the user before a package runs.

## Licensing

- **Catalogue infrastructure:** the workflows, documentation, moderation
  data and generated index on this branch are licensed under the GNU General
  Public License v3.0 ([LICENSE](LICENSE)), the same as the Patchwork
  application.
- **Community packages:** everything under `packages/` and the artifacts
  built from them (`artifacts/`) remain the work of their authors under the
  licence each package declares in its listing (`license` in
  `package.meta.json`, an SPDX expression, also shown in `index.json`). They
  are **not** covered by this branch's GPL-3.0 licence just by being listed
  here. A package that declares no licence is offered under no licence from
  this catalogue; ask its author.

- Publishing a package: [CONTRIBUTING.md](CONTRIBUTING.md)
- Reporting a problem package: [SECURITY.md](SECURITY.md)
- Running this repository: [MAINTAINERS.md](MAINTAINERS.md)

<!-- gate test: fail-closed without the guard; do not merge -->
