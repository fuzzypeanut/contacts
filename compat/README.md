# Platform compatibility

`suite.json` is the pinned suite manifest: the exact platform Contacts is qualified against, and the exact
releases of other components it is qualified together with (`components`, each
`{"id": ..., "repository": ..., "version": ..., "commit": ...}`). The Rust SDK pin in `Cargo.toml` and the
design-system pin in `Web.Dockerfile` name the same platform commit; move all three together, only in a pull
request whose CI passes.

`bash tests/compat.sh` fetches the pinned platform, builds Contacts with that platform's SDK and design system,
builds the platform's Authorization, and runs the `service` suite:

- the Rust unit tests;
- the signed manifest against the platform's manifest schema, including the `contact-actions` extension point
  and the recipient lookup and CardDAV capabilities (`tests/manifest.sh`);
- the service suite (`tests/run.sh`): the real Contacts and Authorization services over TLS against PostgreSQL
  provisioned the way the platform deploys it, with the platform's clearly identified Identity sharing stub.
  It covers CRUD, persistence, data ownership, browsing over 25,000 synthetic contacts, books, bulk actions,
  exchange, import, merge, suggestions, CardDAV conformance and named address-book sharing;
- the retained-data upgrade: the same database migrated first by Contacts from this repository's `main` (the
  previous release until the change under test merges), seeded the way it wrote data, then by the candidate.

CI runs it on every pull request and push on AMD64. `bash tests/compat.sh latest` does the same
against the newest platform (its latest release tag, or `main` until the platform publishes releases); CI runs
it weekly so a platform change that breaks Contacts is reported before a release depends on it.

The Release workflow runs `tests/install-browser.mjs` on disposable AMD64 Compose hosts.
It replaces the installed Contacts with the signed dry-run release through the Administrative Shell and checks
the retained contact and creation receipt through the Gateway. For live runs of `tests/browser.mjs` and
`tests/browser-sharing.mjs`, provision a signed Shell and the accounts described in the scripts.

Run `bash tests/compat.sh pinned browser` for isolated Chromium coverage. This builds the Shell frontend,
Contacts, Authorization and the browser image. A disposable test publisher signs a package and verifies it
before Chromium loads the module. A loopback fixture supplies synthetic accounts, session, catalog,
appearance and route delegation. The administrative Shell's settings pages get the signed declarations and
Contacts' own answers through a stand-in for the administrative Gateway. The direct import workflow
(`tests/browser-source.mjs`) reads synthetic Google and CardDAV sources (`tests/source_fixture.py`). Contacts, Authorization and PostgreSQL process the application requests.
The fixture shares a network namespace with Chromium and publishes no host ports. It does not exercise
Registry admission, real sign-in, Gateway policy enforcement or the optional CardDAV enrollment flow.

Until the platform publishes signed releases (PRD 0040), Authorization and the deployment fixtures are built
from the platform source at the pinned commit. When releases exist, the suite manifest names released images
instead.

## Every compatibility bug becomes a regression test

When Contacts and the platform (or another component, such as Calendar or Mail) turn out to be incompatible:

1. Add a test under `tests/compat/` that fails on the incompatible combination and passes on the fixed
   one, and name the issue it covers.
2. Add the counterpart test to every other repository involved, so each side keeps the pairing working on
   its own CI.
3. Fix the bug, and move `suite.json` to the combination that now passes.

Each `tests/compat/*.sh` runs from the repository root with `FP_PLATFORM_DIR` (the platform checkout),
`FP_PLATFORM_COMMIT`, `FP_COMPAT_MODE` (`pinned` or `latest`), `FP_TEST_CONTACTS_IMAGE`,
`FP_TEST_AUTHORIZATION_IMAGE` and `FP_TEST_DIST` (the built module). It runs its tools in pinned containers
and exits non-zero on failure.
