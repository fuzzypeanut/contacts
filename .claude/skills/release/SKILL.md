---
name: release
description: Cut a signed Contacts release by tagging a version, including first-time key and Pages setup, version rules, release notes and post-release checks. Use when the user asks to release, publish, tag or ship a version.
---

# Release

Nothing is published before the official beta (PRD 0052 D-3): no tag pushed as a release, no GHCR push, no keys,
secrets or Pages. Until then the Release workflow only runs its dry run. Stop and ask the owner before any step
below that publishes.

Releases are built and signed by `.github/workflows/release.yml` on GitHub-hosted runners, never on a laptop.
Every step is in `tools/release.sh`; pull requests run the same steps as a dry run with test-only keys and install
the result on the pinned platform (`tests/install.sh`), replacing the platform's own build of Contacts. Pushing a
tag publishes the image to GHCR, the source tree to GitHub Pages and a public GitHub release, so confirm with the
owner before pushing the tag.

## First time only (owner)

1. The publisher key is the official `org.fuzzypeanut` release key (`integrity.keyId` in `plugin.json`,
   `org.fuzzypeanut.release-1`; platform `docs/release-keys.md`). Never generate another key under that key ID.
   The owner stores it as the repository secret `FP_PUBLISHER_KEY`, and an index key for this source as
   `FP_INDEX_KEY` (`bash tools/package.sh keygen --key index.key --public-key index.pub`, then
   `gh secret set FP_INDEX_KEY < index.key`). Never paste a private key into chat, issues or logs.
2. Repository settings: Pages deploys from GitHub Actions (or set the variable `FP_SOURCE_URL` to another HTTPS
   address that will serve the workflow's Pages artifact).

## Each release

1. Choose the version (SemVer 2.0.0, `-dev.N` pre-releases under PRD 0040 D-B). A version can never be reused;
   the release refuses it.
2. Check `plugin.json` `upgrade.from` covers the versions users may have installed, `migration.targetRevision`
   names the newest file in `migrations/`, and `bash tests/compat.sh` passes (it checks that `plugin.json` declares
   exactly what `package.py` builds).
3. Make sure `main` is green, including the Release workflow's `install` jobs, then tag the exact commit:
   `git tag -s vX.Y.Z -m "vX.Y.Z" && git push origin vX.Y.Z` (after the owner confirms).
4. Watch the Release workflow (`gh run watch`). It publishes the image with its referrers, signs the package and
   the source (earlier versions stay listed), deploys Pages and creates the GitHub release with the operator
   values (`operator.json`) in its notes.
5. First release only: make the GHCR package public and set the repository variable `FP_RELEASE_ENABLED` to
   `true`, so the weekly run re-signs the index before it expires.
6. Edit the release notes: new permissions (operators must re-approve), migrations, upgrade strategy, known issues.

## If the release workflow fails

Fix the cause on `main`, then release a new version. Do not move or reuse a tag that has published artifacts.
Delete a tag only if nothing was published from it. A Trivy finding is fixed by updating the dependency; only an
owner-approved finding with no fix goes in `tools/trivy-exceptions.txt`, with an `exp:` date.
