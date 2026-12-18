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
- Until the platform's `components/contacts-starter` is removed (PRD 0052 R-7), land every change here and
  there in the same form.
- Migrations are forward-only and run with the migration role; the runtime role cannot change the schema.
  The retained-data upgrade test migrates a database written by the previous release.
- Everything runs in pinned containers: `docker build .`, `docker build -f Web.Dockerfile .`,
  `bash tests/compat.sh`, `bash tools/licenses.sh`. Never claim a check passed that you did not run.
- Every compatibility bug becomes a regression test under `tests/compat/`, and its counterpart in each
  other repository involved (`compat/README.md`).
- Sign off every commit (`git commit -s`). Apache-2.0; keep `THIRD_PARTY_LICENSES.md` current. Never commit
  secrets, keys, real deployment state or private addresses.
