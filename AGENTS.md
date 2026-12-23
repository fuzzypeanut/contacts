# Contacts: agent and contributor instructions

Contacts is a FuzzyPeanut native application: a Rust service that owns its PostgreSQL address books, contacts
and CardDAV state, and a Svelte 5 module mounted by the Shell. The core platform (Identity, Authorization,
Registry, Gateway, Shell, the SDKs and the design system) lives in the
[platform repository](https://github.com/fuzzypeanut/fuzzypeanut). Read the platform's AGENTS.md,
SPECIFICATION.md and docs/security.md before changing behavior. They bind this repository too.

- Never weaken a security property to make a test pass: Authorization checks on every request and CardDAV
  operation, organization and account isolation, the app-owned mutation journal that the runtime role cannot
  delete, content-free journal records, the Shell CSP.
- Public contracts and data ownership do not change in this repository without the matching platform
  change. Calendar and Mail consume the recipient lookup and `contact-actions` contracts. No platform source is
  copied in: the SDK and design system are pinned to the platform commit in `compat/suite.json`, and
  `tests/compat.sh` fetches that platform for the tests.
- This repository is the sole authoritative implementation under PRD 0052. All application changes and application-specific tests land here only; the former internal platform copy is frozen pending removal (R-7). Platform integration consumes signed standalone artifacts through the plugin ecosystem. Do not mirror changes into the platform.
- PRDs for Contacts are in `prds/` ([index](prds/README.md)). PRDs for the platform or several applications, the shared numbering
  and the execution order are in the platform repository.
- Migrations are forward-only and run with the migration role; the runtime role cannot change the schema.
  The retained-data upgrade test migrates a database written by the previous release.
- Everything runs in pinned containers: `docker build .`, `docker build -f Web.Dockerfile .`,
  `bash tests/compat.sh`, `bash tools/licenses.sh`. Never claim a check passed that you did not run.
- Every compatibility bug becomes a regression test under `tests/compat/`, and its counterpart in each
  other repository involved (`compat/README.md`).
- Releases (README, "Releasing"; skill `release`): `plugin.json` is the release manifest and must declare exactly
  what the owner-dev `package.py` builds (`tests/manifest.sh`). `tools/release.sh` holds every release step; the
  Release workflow runs it as a dry run with test-only keys on every change and installs the result on the pinned
  platform through its sources path (`tests/install.sh`, CI only). Nothing is published, tagged or signed with a
  real key before the beta (PRD 0052 D-3). The binary embeds its dependency list (`cargo auditable`) so Trivy scans
  its Rust crates. Only an owner-approved, expiring finding goes in
  `tools/trivy-exceptions.txt`.
- Sign off every commit (`git commit -s`). Apache-2.0; keep `THIRD_PARTY_LICENSES.md` current. Never commit
  secrets, keys, real deployment state or private addresses.
