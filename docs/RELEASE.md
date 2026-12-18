---
title: Release Checklist
description: Publish order and preflight checks for AideMemo packages.
---

# Release Checklist

This page records the package publish order. It is intentionally conservative:
publish lower-level packages first, then install and smoke the layers above
them.

## 1. Registry and repository setup

Create the repository environments and registry trusted-publisher entries before
the first live publish run. The configured PyPI and npm workflows use OIDC, so
do not add long-lived `PYPI_API_TOKEN` or `NPM_TOKEN` repository secrets for the
normal release path.

GitHub environments:

| Environment | Workflows | Purpose |
|---|---|---|
| `crates-publish` | `.github/workflows/crates-publish.yml` | Approval gate for crates.io trusted publishing |
| `pypi-publish` | `.github/workflows/aidememo-python-publish.yml`, `.github/workflows/aidememo-agent-sdk-publish.yml`, `.github/workflows/hermes-aidememo-publish.yml` | Approval gate for PyPI trusted publishing |
| `npm-publish` | `.github/workflows/aidememo-napi-publish.yml` | Approval gate for npm trusted publishing |
| `github-pages` | `.github/workflows/pages.yml` | OIDC-backed deployment of the validated Docusaurus build |

Publishing a canonical `v<version>` GitHub Release also triggers
`.github/workflows/cli-release-assets.yml`. It builds native CLI archives for
macOS and Linux on x64 and arm64, creates `SHA256SUMS`, and attaches all five
files to the existing GitHub Release. The publish job alone receives
`contents: write`; matrix build jobs remain read-only.

Recommended protection: require a reviewer for the registry environments and
restrict deployment branches/tags to the release branches or tags that the
project uses.

Before the first documentation deployment, open **Settings → Pages**, set the
publishing source to **GitHub Actions**, and restrict the generated
`github-pages` environment to `main`. The Pages workflow keeps repository
contents read-only during the build and grants `pages: write` plus
`id-token: write` only to the deployment job. GitHub Pages content is publicly
reachable independently of repository visibility; do not enable it until the
site is ready for public access.

PyPI trusted publishers:

| Project | GitHub owner/repo | Workflow | Environment | Status |
|---|---|---|---|---|
| `aidememo-python` | `taeyun16/aidememo` | `aidememo-python-publish.yml` | `pypi-publish` | Workflow ready |
| `aidememo-agent-sdk` | `taeyun16/aidememo` | `aidememo-agent-sdk-publish.yml` | `pypi-publish` | Workflow ready |
| `hermes-aidememo` | `taeyun16/aidememo` | `hermes-aidememo-publish.yml` | `pypi-publish` | Workflow ready |

All three projects have public v0.1.0 packages. The status column records the
trusted-publisher workflow configuration separately from package publication.

npm trusted publisher:

Register `aidememo-napi` with GitHub owner/repo `taeyun16/aidememo`, workflow
`aidememo-napi-publish.yml`, and environment `npm-publish`:

1. `aidememo-napi`

Exact npmjs.com steps (required before the first successful OIDC publish, and
again if a pending trusted-publisher config expires):

1. Open `https://www.npmjs.com/package/aidememo-napi/access` (or the package
   **Settings → Trusted Publisher** UI) while signed in as an owner/maintainer.
2. Under **Trusted Publisher**, choose **GitHub Actions**.
3. Set **Organization or user** = `taeyun16`, **Repository** = `aidememo`,
   **Workflow filename** = `aidememo-napi-publish.yml` (filename only),
   **Environment name** = `npm-publish`.
4. Allow direct `npm publish` for that trusted publisher (or staged publish if
   you intentionally use staging). Save.
5. Complete a successful OIDC publish from that workflow within **2 days**. A
   newly created trusted-publisher configuration expires if it is not validated
   by a successful publish in that window; delete the expired entry and recreate
   it before retrying.
6. After OIDC works, optionally set **Publishing access** to **Require
   two-factor authentication and disallow tokens** so only Trusted Publishing
   (and interactive 2FA) can publish.

`.github/workflows/aidememo-napi-publish.yml` builds all five native platform
binaries (`darwin-arm64`, `darwin-x64`, `linux-arm64-gnu`, `linux-x64-gnu`, and
`win32-x64-msvc`) on read-only GitHub-hosted runners and bundles them into the
single `aidememo-napi` OIDC publish job. It authenticates only through OIDC
(`id-token: write`, npm CLI ≥ 11.5.1, Node 24, `package-manager-cache: false`);
do not add an `NPM_TOKEN` or reintroduce a token bootstrap path.
Public-repository releases also receive npm provenance from trusted publishing.
A permission-shaped `404 Not Found` on `npm publish` usually means the
trusted-publisher fields do not match the run identity, the config expired, or
npm fell back to empty classic credentials.

Rust crates publish through `.github/workflows/crates-publish.yml` with the
`crates-publish` environment and crates.io OIDC trusted publishers. Register
each crate's trusted publisher against workflow filename
`crates-publish.yml` and environment `crates-publish` (accepted triggers are
`push`, `release`, and `workflow_dispatch` only). The first release was
bootstrapped from an operator machine; normal releases do not use a repository
`CARGO_REGISTRY_TOKEN` secret.

Optional runtime keys such as `OPENAI_API_KEY` are for local feature use
(`aidememo extract --llm`) and are not release secrets.

## 2. Local preflight

Run the local release gate from a clean checkout:

```bash
scripts/release-preflight.sh
```

The same gate is also available as the manual GitHub workflow
`.github/workflows/release-preflight.yml`. Use `profile=local` for the normal
release-candidate pass. Use `profile=full` only when you also want the Rust
package dry-run or Python/npm publish dry-runs, and turn those on explicitly
with the workflow inputs.

This includes the version pins, changelog release gate, registry readiness,
public portability, workflow syntax lint, docs feature coverage, docs-site
build, binding smoke, agent SDK/Hermes wheel smoke, workflow smoke, and SDK
promotion check.

The changelog release gate is offline and should pass after cutting the current
release notes out of `Unreleased`:

```bash
mise run changelog-release-check
python3 scripts/changelog-release-check.py 0.1.0
```

It verifies that `CHANGELOG.md` has an empty `[Unreleased]` section, one dated
current-version section immediately below it, and non-empty release-note
content. Set `AIDEMEMO_RELEASE_PREFLIGHT_CHANGELOG=0` only for focused
non-release debugging.

The registry readiness gate is offline and should pass before creating or
editing registry entries:

```bash
python3 scripts/registry-readiness-check.py
```

It verifies that PyPI trusted-publisher project names, workflow names,
GitHub environments, npm root/platform package names, and this release document
stay aligned. It also rejects first-party publish workflows that drift back to
long-lived publish-token assumptions.

The public onboarding gates should also pass before pushing the release tag:

```bash
python3 scripts/public-portability-check.py
scripts/fresh-checkout-smoke.sh
```

The portability gate rejects developer-specific home paths in first-party
tracked files. The fresh-checkout smoke is also available as
`.github/workflows/fresh-checkout-smoke.yml`; it rebuilds from a copy without
`.git`, `target`, or Node build output and runs the deterministic quickstart.

`maturin` is intentionally run through `uvx` using the pinned spec from
`mise.toml`, not from whichever `maturin` happens to be on `PATH`.

The Python binding uses PyO3 0.29. Release smoke scripts prefer the same
Python 3.13 interpreter used by CI, while accepting PyO3-supported local
interpreters. To force a specific interpreter, set it explicitly:

```bash
AIDEMEMO_PYO3_PYTHON=python3.13 scripts/release-preflight.sh
```

For a full registry dry-run:

```bash
AIDEMEMO_RELEASE_PREFLIGHT_PROFILE=full scripts/release-preflight.sh 0.1.0
```

The full profile also runs the Rust publish dry-run readiness gate. Standalone
use is:

```bash
scripts/cargo-package-readiness.sh
```

CI also runs the same gate in the `cargo-package-readiness` job. That PR guard
enforces `aidememo-core` `cargo publish --dry-run` while keeping dependent Rust
crates as the documented publish-order skip until `aidememo-core` exists on
crates.io.

## 3. Release cut, tag, and asset automation

To bump every lockstep manifest (`Cargo.toml`, internal `aidememo-core`
dependency pins, `Cargo.lock`, Python, npm, `aidememo-agent-sdk`, and
`hermes-aidememo`) and cut `CHANGELOG.md` from `Unreleased` into a dated section
on a release branch:

```bash
python3 scripts/cut-release.py minor   # or patch | major | X.Y.Z
# Or via mise: mise run release-cut minor
```

You can also dispatch `.github/workflows/release-cut.yml` (choose `minor`,
`patch`, `major`, or `custom` + `version`, with optional `dry_run=true`) to push
`release/v<version>` and prepare the release PR against `main`.

Once the release PR passes remote CI and merges to `main`,
`.github/workflows/auto-release.yml` checks whether `v<version>` exists:

1. If `v<version>` is absent, it re-verifies lockstep pins and
   `scripts/changelog-release-check.py`, extracts that version's notes via
   `scripts/cut-release.py --extract-notes`, pushes the annotated `v<version>` tag,
   and publishes the GitHub Release.
2. It then invokes `.github/workflows/cli-release-assets.yml` via `workflow_call`
   to build the four native CLI archives plus `SHA256SUMS` and attach them to
   the GitHub Release.
3. It then runs `gh workflow run` to dispatch the five OIDC trusted-publisher
   workflows (`.github/workflows/crates-publish.yml`,
   `.github/workflows/aidememo-python-publish.yml`,
   `.github/workflows/aidememo-agent-sdk-publish.yml`,
   `.github/workflows/hermes-aidememo-publish.yml`, and
   `.github/workflows/aidememo-napi-publish.yml`) with the exact version and
   live-publish inputs. Each publisher skips versions already present on its
   registry. `aidememo-python` builds `manylinux_2_34` Linux wheels.
   `hermes-aidememo` still polls until `aidememo-agent-sdk` is visible on PyPI
   so dependency order holds when the dispatches run in parallel.
4. On normal non-release merges where `v<version>` already exists, the job exits
   immediately as a no-op.

Why `workflow_dispatch` instead of `workflow_run` / `push` tags / `release`
events:

- Tags and GitHub Releases created with `GITHUB_TOKEN` do **not** retrigger
  sibling `push` / `release` workflows, so auto-release must dispatch publishers
  explicitly (`gh workflow run`).
- crates.io Trusted Publishing rejects the `workflow_run` event trigger. A
  reusable `workflow_call` publisher would inherit the caller's `event_name`, so
  OIDC publish jobs must be standalone `workflow_dispatch` workflows.
- Keep every registry publisher on the same accepted trigger set (`push`,
  `release`, or `workflow_dispatch`) so Trusted Publishing stays consistent.

The canonical source release tag is `v<version>`, so the first public release
uses `v0.1.0`. Manual bootstrap or fallback tagging follows the same contract
only after remote CI and the full release preflight pass on the exact commit:

```bash
git tag -a v0.1.0 -m "AideMemo 0.1.0"
git push origin v0.1.0
```

Package-specific tags such as `aidememo-python-v0.1.0` and
`aidememo-napi-v0.1.0` are optional artifact or dry-run triggers. They do not
replace the canonical `v0.1.0` source tag. After a tag exists, retry or dry-run
any publisher with its `workflow_dispatch` inputs (exact `version`, and
`dry_run=false` / `publish=true` only for a live retry).

To rebuild or backfill assets for an existing release, dispatch **CLI release
assets** with its exact tag, for example `v0.1.0`. Uploads use `--clobber`, so a
retry replaces assets with the same names only after every matrix build passes.

## 4. Rust crates

Publish in dependency order:

1. `aidememo-core`
2. `aidememo-cli`
3. `aidememo-napi`, `aidememo-python`

`aidememo-cli` and all native bindings depend on `aidememo-core`, so their
`cargo publish --dry-run` checks will fail against crates.io until
`aidememo-core` is published at the matching version.

The readiness script runs `cargo publish --dry-run` for `aidememo-core` by
default and records dependent Rust crates as a deliberate skip until that first
publish-order blocker is removed. After `aidememo-core` is visible on crates.io
at the matching version, run the full dependent check:

```bash
AIDEMEMO_CARGO_PACKAGE_CHECK_DEPENDENTS=1 scripts/cargo-package-readiness.sh
```

## 5. Python packages

Publish native bindings before composition packages:

1. `aidememo-python`
2. `aidememo-agent-sdk`
3. `hermes-aidememo`

`aidememo-python` Linux wheels must be **manylinux** (this repo uses
`manylinux_2_34` via `PyO3/maturin-action`). A host build on modern
`ubuntu-latest` emits `linux_x86_64`, which PyPI rejects. The publish and
publish-dry-run workflows share that manylinux build; the local dry-run script
uses the same `manylinux_2_34` Docker image when run on Linux.

Local Python payload checks:

```bash
mise run python-pack-smoke
mise run python-publish-dry-run
mise run agent-sdk-publish-dry-run
mise run hermes-publish-dry-run
```

Public v0.1.0 packages are installed from PyPI:

```bash
python -m pip install aidememo-agent-sdk
python -m pip install "aidememo-agent-sdk[binding]"
python -m pip install hermes-aidememo
```

Features added under the current
[`Unreleased`](https://github.com/taeyun16/aidememo/blob/main/CHANGELOG.md#unreleased)
section must
continue to show checkout installs until the next version is published. This
currently includes handoff, agent profiles, and the worker lane:

```bash
python -m pip install -e packages/aidememo-agent-sdk
python -m pip install -e plugins/hermes
```

## 6. Node package

`aidememo-napi` publishes as a single npm package bundling all five prebuilt
`.node` binaries (`darwin-arm64`, `darwin-x64`, `linux-arm64-gnu`,
`linux-x64-gnu`, and `win32-x64-msvc`) from native build jobs. Set the manual
workflow inputs to the exact version and `dry_run=false`. The workflow
authenticates through the `aidememo-napi` npm trusted-publisher registration and
skips versions already visible on npm.

Use each trusted-publisher workflow with the exact version input. The default
workflow mode is dry-run:

1. `.github/workflows/aidememo-python-publish.yml`
2. `.github/workflows/aidememo-agent-sdk-publish.yml`
3. `.github/workflows/hermes-aidememo-publish.yml`

## 7. Post-release checks

Before the registries are live, the post-release smoke can run in plan mode and
print the exact install checks it will perform:

```bash
scripts/public-registry-smoke.sh
```

After each registry publish, run verify mode:

```bash
AIDEMEMO_PUBLIC_REGISTRY_SMOKE_MODE=verify scripts/public-registry-smoke.sh
```

The same check is available as the manual GitHub workflow
`.github/workflows/public-registry-smoke.yml`. Keep `mode=plan` before the
registries are live, then run the exact released version with `mode=verify`
after publishing. The workflow exposes per-registry toggles so a partial
publish can verify only the registry that changed.

This installs `aidememo-cli`, `aidememo-agent-sdk`,
`aidememo-agent-sdk[binding]`, `hermes-aidememo`, and `aidememo-napi` from
public registries into temporary environments and imports / runs the installed
packages. Use `AIDEMEMO_PUBLIC_REGISTRY_SMOKE_*` toggles to narrow the check when
only one registry was published.

Then update README and docs to remove "from checkout until release" caveats for
the packages that are actually available from public registries.
