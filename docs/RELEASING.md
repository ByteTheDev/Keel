# Releasing

Two commands and a tag, in this order.

```sh
npm run release -- 0.6.0            # bump every version, regenerate docs, commit chore(release): 0.6.0
git tag -a v0.6.0 -m v0.6.0         # on the release commit
git push origin main --follow-tags   # the tag starts .github/workflows/release.yml
```

`npm run release -- minor` works too (`major`/`minor`/`patch`, or an explicit version).
The script refuses a version that is not newer than the current one.

## What the script does

The current version lives in **twenty-six** tokens across twelve files. Missing one is what makes a
release silently inconsistent, so the script owns all of them and refuses to run if any token
has disappeared:

| File | Token |
|---|---|
| `package.json` | root `version` |
| `packages/cli/package.json` | published CLI `version` (this is the one the tag must match) |
| `packages/types/package.json` | types package `version` |
| `packages/runtime-*/package.json` | five platform runtime package versions |
| `packages/cli/package.json` | five runtime `optionalDependencies` versions |
| `engine/Cargo.toml` | `[workspace.package] version` — all nine crates inherit it via `version.workspace = true` |
| `engine/Cargo.lock` | one `version` per `rendrix-*` package (nine entries) |
| `engine/crates/rendrix-js/src/prelude/web.js` | `rendrix.version` in the frozen public API |
| `bun.lock` | the `packages/cli` and `packages/types` workspace entries |

Then it runs `node website/build-docs.mjs` and verifies the result with `--check`, so the
generated documentation page, `website/reference/` and `llms.txt` cannot drift from `docs/`.
Finally it stages only those files and commits `chore(release): X.Y.Z`. Nothing else in a dirty
tree is staged; unrelated changes are listed and left alone.

It does **not** commit `CHANGELOG.md` edits for you. Move `## Unreleased` content into a new
`## X.Y.Z` section first — the changelog prose is the part a human writes.

## Dry run

```sh
npm run release -- 0.6.0 --dry-run
```

Prints every token that would change, the files that would be regenerated, the commit it would
make, and any line that still mentions the old version (a stale "0.5.4 or newer" note in prose,
for example). It writes nothing, regenerates nothing, commits nothing, and touches no remote.
This is the check to run before a release, and what `npm run release -- --check` verifies
non-destructively anywhere (it exits non-zero and names the disagreeing file).

`--no-commit` writes the bump and regenerates docs without committing. `--skip-docs` skips
doc regeneration, for a tree where `website/` is not present.

## The tag workflow

`.github/workflows/release.yml` runs on `push: tags: ['v*']`, in this order. A failure stops everything after it.

1. **verify**: version tokens agree, the tag equals the CLI version, generated docs are current, tooling tests.
2. **build**: one release binary per platform. `scripts/check-portability.mjs` rejects a binary that needs a newer
   glibc than 2.35, the Visual C++ redistributable, or a newer macOS than 11. Then the size budget.
3. **install**: on each platform, the packed packages are installed on a `PATH` without Cargo and used
   (`scripts/smoke-install.mjs`), and the CLI tests run against that binary.
4. **clean-linux**: the same in a Debian 12 container that has only Node.
5. **publish**: `scripts/stage-runtime.mjs` puts each tested binary and its SHA-256 into its package; runtime
   packages are published, then the CLI, then the published CLI is installed from npm and run.

Versions already on the registry are skipped, so a release that stopped half way can be re-run.

A manual **workflow_dispatch** run does all of this with `npm publish --dry-run`. **Run it before the first tag
after a change to the workflow or the native dependencies.**

## The npm half needs the `NPM_TOKEN` secret

**Nothing publishes until `NPM_TOKEN` exists as a repository secret.** Without it step 5 fails
with `ENEEDAUTH` and the release stops — the tag itself is already pushed, so the fix is to add
the secret and re-run the job from the Actions tab (no new tag needed).

To create it: in npm, make a **granular access token** for the `@renasine-studios` scope with
read/write access and **bypass 2FA** enabled (classic automation tokens are deprecated;
a personal token from `npm login` expires and cannot be renewed in CI). Add it under
Repository → Settings → Secrets and variables → Actions → `NPM_TOKEN`.

Provenance additionally needs `id-token: write`, which the workflow requests for the runtime and CLI
publish jobs. The first publish from CI must come from this repository and this workflow file;
npm records the attestation alongside the tarball and `npm audit signatures` verifies it.

Prefer **trusted publishing** once the package is linked to this repository on npmjs.com: it
mints a short-lived token over OIDC and removes the long-lived secret. The workflow's
`NPM_TOKEN` environment variable is harmless when trusted publishing is on; delete it then.

## Runtime packages

`packages/runtime-<platform>-<arch>` hold one binary each. The CLI lists them as `optionalDependencies` at its own
exact version, and refuses a binary whose version, size or SHA-256 differs from its `runtime.json`. Neither
`bin/` nor `runtime.json` is committed. To try the packages locally:

```sh
npm run runtime
node scripts/smoke-install.mjs            # --manager npm|npx|pnpm|yarn|bun
```

Other targets need an explicit runtime (`RENDRIX_RUNTIME`, `RENDRIX_HOME` or `--runtime`).
