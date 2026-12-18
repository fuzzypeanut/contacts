# Contacts Starter

Contacts is a signed native FuzzyPeanut application. The first increment owns a personal address book with contact names, email addresses and telephone numbers. The browse increment adds server-side search across names, emails and phone numbers, both alphabetical directions, and 50-row continuation pages. Its API and PostgreSQL schema are independently versioned.

Contacts supports structured profiles and photos, recently edited sorting, personal and organization-shared address books, groups, labels, bulk actions, CSV/vCard transfer and explicit duplicate merging. Book sharing is available to current Contacts-authorized organization members as viewers or editors. Guided file imports are bounded to 100 contacts per file. vCard export includes only the primary photo. [Migration guide](migration.md) The [recipient lookup contract](contact-suggestions.openapi.json) provides a minimal scoped result for future Mail and Calendar consumers. CardDAV serves WebDAV Class 1 and 3 without locking, with ACL reporting, COPY and MOVE, addressbook-query filters with both required collations, and vCard 3.0 and 4.0 stored as submitted. Unmodeled properties, parameters and groups are preserved. Client interoperability remains open. The private storage key includes both the organization and canonical user.

This is a native application of [FuzzyPeanut](https://github.com/fuzzypeanut/fuzzypeanut). It was split from `components/contacts-starter` of the platform repository with its history (PRD 0052, step 4) and follows the layout of the [plugin template](https://github.com/fuzzypeanut/plugin-template-rust) (application option), keeping its existing source layout. During the transition the platform repository still builds and installs its own copy, so a change to Contacts lands in both repositories in the same form. The platform switches to this repository's signed releases once those exist (PRD 0052 R-5 to R-7).

## Develop and test

You need Docker (with Compose), bash, git and tar. Everything else runs in pinned containers.

```bash
docker build -t fp-contacts:dev .                        # backend: static musl binary in a scratch image
docker build -t fp-contacts-web:dev -f Web.Dockerfile .  # frontend: svelte-check, then /dist/main.js in a scratch image
bash tests/compat.sh                 # unit, manifest, service and retained-data upgrade suites against the pinned platform
bash tests/compat.sh latest          # the same against the latest platform
bash tools/licenses.sh               # license policy; regenerates THIRD_PARTY_LICENSES.md
```

The Rust SDK (`Cargo.toml`) and the design system (`Web.Dockerfile`) come from the platform repository at the exact commit pinned in [compat/suite.json](compat/suite.json), until they are published at the beta (PRD 0052 D-3). `tests/compat.sh` fails if the three pins differ. CI builds both images on AMD64 and ARM64 with an image-contents check, runs the license policy, DCO and public-history checks, and runs the service suite against the pinned platform on both architectures on every pull request, and against the latest platform weekly. Every compatibility bug becomes a regression test under `tests/compat/` here and in each other repository involved.

The service suite uses disposable PostgreSQL, the real Authorization service, synthetic Ed25519 proofs and the Contacts runtime image. It verifies CRUD, optimistic revisions, idempotency, account and organization isolation, the app-owned mutation journal and database persistence after restart. It also seeds 25,000 disposable contacts and measures application requests through TLS and the real Authorization service.

The browser workflows `tests/browser.mjs` and `tests/browser-sharing.mjs` drive an installed, signed Contacts through the Shell (owner-dev or signed Compose). They still run from the platform repository's `components/contacts-starter` until Contacts installs from its own releases (PRD 0052 R-6).

The owner-dev package uses the private development publisher under `org.fuzzypeanut` and the exact local OCI digest. No application, database or signing key is published. Build a fresh exact artifact for each new development version. The persistent install procedure uses the controlled Compose path, projects the workload credentials for the exact fence and activates only after a successful authenticated readiness check.

Contacts rechecks the Gateway's delegated request through the official Rust Authorization SDK. PostgreSQL credentials are app-scoped. The runtime role has no platform table access and cannot alter the migration schema or delete mutation journal records. The journal records identifiers and request digests rather than contact contents. Contacts and mutation records persist independently of the workload.

[API contract](contacts.openapi.json) · [Owner-dev access](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/components/deploy/owner-dev.md) · [PRD 0005](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/0005-conformance-plugin.md)

Use the existing signed bundle and Registry operator workflow for package verification. [Retained-data maintenance](maintenance/README.md)
