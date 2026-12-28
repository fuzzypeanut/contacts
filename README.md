# Contacts Starter

[The pre-1.0 architecture pause](https://github.com/fuzzypeanut/fuzzypeanut/issues/246) limits new builds
and release checks to Linux AMD64. The release workflow sets `FP_RELEASE_ARCHITECTURES=amd64`.
The default release tools still require both architectures. After stable 1.0, restore the ARM64
runner and required checks, remove the override, and qualify both architectures before advertising ARM64.
Single-architecture staging accepts only development and CI versions. Stable releases still require both archives.

Contacts is a signed native FuzzyPeanut application. The first increment owns a personal address book with contact names, email addresses and telephone numbers. The browse increment adds server-side search across names, emails and phone numbers, both alphabetical directions, and 50-row continuation pages. Its API and PostgreSQL schema are independently versioned.

Contacts supports structured profiles and photos, recently edited sorting, personal and organization-shared address books, groups, labels, bulk actions, CSV/vCard transfer and explicit duplicate merging. Book sharing is available to current Contacts-authorized organization members as viewers or editors. Guided file imports are bounded to 100 contacts per file. Direct read-only imports from Google, Microsoft 365 and remote CardDAV are implemented but wait for platform support of their operator inputs. vCard export includes only the primary photo. [Migration guide](migration.md) The [recipient lookup contract](contact-suggestions.openapi.json) provides a minimal scoped result for future Mail and Calendar consumers. CardDAV serves WebDAV Class 1 and 3 without locking, with ACL reporting, COPY and MOVE, addressbook-query filters with both required collations, and vCard 3.0 and 4.0 stored as submitted. Unmodeled properties, parameters and groups are preserved. Client interoperability remains open. The private storage key includes both the organization and canonical user.

This repository owns Contacts for [FuzzyPeanut](https://github.com/fuzzypeanut/fuzzypeanut). Submit Contacts code, tests and application PRDs here only. The platform installer builds Contacts at the revision in its [suite manifest](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/compat/suite.json). For local integration, set `FP_COMPONENT_DIR_CONTACTS` to the absolute path of this checkout when running the platform installer. The installer still signs the package and submits it to the Registry.

## Address book settings

Choose **Manage Contacts → Address book for new contacts** to set a preferred writable destination. **Current address book** clears it. If the preferred book disappears or becomes read-only, opening a new contact switches to the personal book and displays a notice. An administrator who may diagnose settings can see whether you chose a book, but not which one.

Organization-wide sharing is allowed by default. A server lock takes precedence over the stored organization choice. Disabling sharing blocks new organization-wide grants and view-to-edit upgrades. A refused change returns `ORGANIZATION_SHARING_OFF`. Existing sharing, renames, reductions and named grants remain available.

The [settings endpoints](contacts.openapi.json) require distinct administrative Gateway permissions for server management, organization management and diagnosis. Organization administrators can query `GET /books/organization-count` under the Contacts route prefix. The count excludes named grants. On an authorized organization settings GET, the Gateway can request the same count as `existingSharedBooks` with `X-FP-Include-Shared-Books: count` and the server layer as `inherited` with `X-FP-Include-Inherited: server`. Neither field appears in write receipts. Diagnosis records the actor, member, organization and time, and reveals only whether the private preference is set.

## Develop and test

You need Docker (with Compose), bash, git and tar. Everything else runs in pinned containers.

```bash
docker build -t fp-contacts:dev .                        # backend: static musl binary in a scratch image
docker build -t fp-contacts-web:dev -f Web.Dockerfile .  # frontend: svelte-check, then /dist/main.js in a scratch image
bash tests/compat.sh                 # unit, manifest, service and retained-data upgrade suites against the pinned platform
bash tests/compat.sh latest          # the same against the latest platform
bash tools/licenses.sh               # license policy; regenerates THIRD_PARTY_LICENSES.md
```

The Rust SDK (`Cargo.toml`) and the design system (`Web.Dockerfile`) come from the platform repository at the exact commit pinned in [compat/suite.json](compat/suite.json), until they are published at the beta (PRD 0052 D-3). `tests/compat.sh` fails if the three pins differ. CI builds both images on AMD64 with an image-contents check, runs the license policy, DCO and public-history checks, and runs the service suite against the pinned platform on Linux AMD64 on every pull request, and against the latest platform weekly. Every compatibility bug becomes a regression test under `tests/compat/` here and in each other repository involved.

The service suite uses disposable PostgreSQL, the real Authorization service, synthetic Ed25519 proofs and the Contacts runtime image. It verifies CRUD, optimistic revisions, idempotency, account and organization isolation, the app-owned mutation journal and database persistence after restart. It also seeds 25,000 disposable contacts and measures application requests through TLS and the real Authorization service.

Run this repository’s [Contacts](tests/browser.mjs) and [sharing](tests/browser-sharing.mjs) browser workflows through the Shell against a signed Contacts installation. For a disposable signed module with synthetic sessions, run `bash tests/compat.sh pinned browser` as described in the [compatibility guide](compat/README.md).

The owner-dev package uses the private development publisher under `org.fuzzypeanut` and the exact local OCI digest. No application, database or signing key is published. Build a fresh exact artifact for each new development version. The persistent install procedure uses the controlled Compose path, projects the workload credentials for the exact fence and activates only after a successful authenticated readiness check.

Contacts rechecks the Gateway's delegated request through the official Rust Authorization SDK. PostgreSQL credentials are app-scoped. The runtime role has no platform table access and cannot alter the migration schema or delete mutation journal records. The journal records identifiers and request digests rather than contact contents. Contacts and mutation records persist independently of the workload.

[API contract](contacts.openapi.json) · [Owner-dev access](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/components/deploy/owner-dev.md) · [PRDs](prds/README.md) · [PRD 0005](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/0005-conformance-plugin.md)

Use the existing signed bundle and Registry operator workflow for package verification. [Retained-data maintenance](maintenance/README.md)

## Releasing

A release is a signed package plus a signed source tree (`index.json` and `blobs/sha256/`) that installations add
to install Contacts from (platform contract
[sources v1](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/contracts/sources/v1.md)). `plugin.json` is the
manifest; `tools/package.py` fills its digests and signs it, and `tests/manifest.sh` checks that it declares
exactly what the owner-dev `package.py` builds. All steps are in `tools/release.sh`, run by
`.github/workflows/release.yml`:

- On every pull request and push to `main`, a dry run: the workload image is built natively for linux/amd64 (static musl, scratch) with SBOM and provenance, and Trivy fails on any HIGH or CRITICAL finding
  except owner-approved, unexpired entries in `tools/trivy-exceptions.txt` (the log lists suppressed findings).
  The binary is built with `cargo auditable`, so it embeds its dependency list and Trivy scans its Rust crates;
  the scan fails if it finds none.
  Then, with test-only keys made in the job and a throwaway local registry, the native image and attestations form one
  image index with notice and Trivy referrers, the module is built (`Web.Dockerfile`), and two releases are
  signed, verified and written as a source tree, the second carrying the first forward. The result is kept as a
  workflow artifact.
- The `install` job, on AMD64, installs the platform pinned in `compat/suite.json` with its own
  installer, which installs its own build of Contacts. In the Shells it stores a contact, uninstalls that Contacts
  with its data retained, adds the dry-run source and publisher and installs Contacts from it through PRD 0031's
  sources path. The released Contacts must return the original creation receipt when the Gateway retries
  the same request, reject a changed request with that key, retain one contact with the same fields and revision,
  and mount in the workspace (`tests/install.sh`, `tests/install-browser.mjs`).

**This repository publishes nothing.** The platform repository builds Contacts from the commit pinned in its [compat/suite.json](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/compat/suite.json), signs it and publishes it with the rest of the suite (platform [PRD 0095](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0095-stable-releases.md#one-release-path), R-1). A tag here starts no release, and this repository needs no release keys, secrets or Pages site.
