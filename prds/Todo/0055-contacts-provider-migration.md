# Follow-up PRD — Direct Contacts migration

Status: **Open.** All three direct imports are implemented and tested with synthetic sources. A CardDAV import has also run on installed platforms with Compose and Helm. What is missing are [the checks with real accounts](#owner-checks-still-open), which only the owner can do, and [two smaller points](#still-open) that are left for after 1.0.

The owner froze Contacts feature expansion at `1.0.0-dev.19` for PRD 0005 and assigned direct Google People API, Microsoft Graph and remote CardDAV imports to this follow-up. The deployed file wizard remains the baseline. [Owner usability and migration scope](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/prd-dependencies.md#contacts-owner-usability-and-migration-review)

## Feature freeze

PRD 0005 froze further Contacts feature expansion for its own scope at `1.0.0-dev.19` ([PRD 0005](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/0005-conformance-plugin.md)). Provisional decision, 2026-12-27: the freeze does not hold back this PRD, because the owner asked for all Todo PRDs to be finished.

## Scope and dependencies

Provide one-time, read-only migration from an explicitly selected source account or remote address book into a writable Contacts address book. Reuse the existing preview, field mapping, duplicate handling, source-identifier tracking, revision and audit controls. Preserve CSV and vCard migration, including the existing iCloud, iPhone and Android file guidance. Recurring synchronization and any writes to source accounts are separate scope. Select implementations and verification fixtures after confirming the relevant provider registration and allowed destinations.

Direct connectors require the existing platform egress and credential boundaries. Approve each HTTPS destination, constrain redirects and continuation URLs, enforce TLS and DNS/IP rules and keep tokens scoped to the authorized account and operation. A sign-in identity token cannot serve as a Contacts import credential. Use bounded pages, retry rules and credential lifetimes. Record actor, destination and outcomes without storing secrets in the journal. [Security controls](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/security.md) · [Registration requirements](../../migration.md#direct-provider-qualification)

## Acceptance and verification

| Requirement | Required demonstration |
|---|---|
| Google People API | Use a registered OAuth client and the read-only Contacts scope. Consent as a real fixture user, read multiple pages and import the selected contacts. Verify token denial, cancellation, rate limiting and a retry without duplicate records. |
| Microsoft Graph | Use a registered Entra application and delegated `Contacts.Read`. Exercise default and selected folders, pagination and consent denial with real accounts supported by the application registration. Ensure continuation stays within the approved Graph boundary. |
| Remote CardDAV | Connect to a real HTTPS CardDAV source using source-scoped credentials. Discover readable books, select one, list and retrieve cards, and verify denial for foreign redirects and addresses outside the approved network policy. |
| Safe, explicit migration | Preview mappings and possible duplicates, apply only after confirmation, verify destination write access at commit, and retain stable provider-account/source identifiers scoped to the destination book. Repeat the same import twice and reconcile the changed-source case without silently overwriting user changes. Verify no source mutation. |
| Failures, isolation and operations | Test license or consent failure, expired or revoked credentials, interrupted pagination, partial data, tenant isolation, audit attribution, secret redaction and safe replay on Compose and Helm. Publish exact setup, limits and verified account and server compatibility. |

The shared file import path checks duplicate names, primary emails and repeated vCard UIDs within the pending batch. The `guided_import` service test in `tests/crud.py` covers previews under both duplicate policies, changed-source replay after a local edit, destination isolation and a revoked editor's confirmation and retry. These checks exercise the existing file path only.

The file workflow shipped in Contacts `1.0.0-dev.19`. This follow-up leaves the existing CardDAV server interoperability and mandatory protocol qualification in place. [PRD 0005 evidence gates](../Done/0005-2-contacts-carddav.md#remaining-carddav-work-by-gate)

### Shared import increment — changed sources

| Acceptance | Verification |
|---|---|
| Distinguish changed mapped fields from an unchanged source after local edits. Neither replay changes the destination. | `guided_import` in tests/crud.py, preview and confirmation |
| Compare repeated IDs in one batch with the first row actually imported. A skipped duplicate never sets the baseline. | `guided_import` batch fixtures |
| Preserve pre-upgrade UID handling when no original source comparison is available. Never present a local edit as a changed source. | Nullable migration 0015 and service upgrade fixtures |

The comparison covers normalized vCard import fields, including profile fields outside the preview. No original card or additional contact copy is stored. Provider registration and live connector qualification remain open.

On 2026-12-26 and again on 2026-12-27 with version `1.0.0-dev.29`, `bash tests/compat.sh pinned service` passed with platform `0fc29724d05916240c402831aeb5febcc52110dc`. It covered the retained-data upgrade, mapped input changes, local edits, repeated IDs, and CardDAV rename and cross-book transfer. A rename preserves the comparison and moving to a different book clears it with the source UID. The browser fixture passed the pinned Node syntax check. The signed Shell browser suite and Registry install have not run.

With the settings work of PRD 0069 on the same branch, the integrated service suite also passed on platform `4d7febda3425cd5e24d0e1f4605308411d69214f` with migrations 0015 through 0017. Chromium in the isolated Shell verified CSV mapping, the changed-source warning on a repeated vCard UID and export. The package was signed locally with a disposable publisher. Registry installation and live sign-in remain open.

### Direct imports

`src/source.rs` implements all three direct imports. This repository tests them only against `tests/source_fixture.py`, a local HTTPS server that follows the published reply formats under the providers' real host names. No real provider was contacted. The [migration guide](../../migration.md#direct-imports) documents the behavior, limits and operator inputs. A source page becomes vCards for the existing import, so preview, confirmation, duplicate handling, access checks, source identifiers and receipts are the same code.

| Requirement | Evidence with synthetic sources (the `direct_import` tests in tests/crud.py, unit tests in src/source.rs) | Open |
|---|---|---|
| Google People API | PKCE sign-in, read-only scope, two pages, selected contacts, refused and withheld consent, throttling, interrupted page, retry without duplicates | Real OAuth client, consent and account |
| Microsoft Graph | Default and selected folder, pagination, refused consent, continuation to a foreign origin denied | Entra registration and real accounts |
| Remote CardDAV | Discovery, book selection, list and multiget, foreign redirect and home denied, private DNS answer denied, wrong password, cut listings, 1,500 contacts from Contacts' own server | A real HTTPS CardDAV server |
| Safe, explicit migration | No write before confirmation, repeated import adds nothing, changed source flagged without touching a local edit, identifiers scoped to provider, account, record and destination book; the source saw only reads | Real sources |
| Failures, isolation and operations | Licence refusal, expired and revoked credentials, interrupted pages, partial data, isolation between people and organizations, restart, access journal, no credential in the database or logs. On installed platforms, Compose and Helm: approval of the new inputs, network access on and off, restart, restore and rollback, and [an import with its failures](#import-on-an-installed-platform) | Verified compatibility list |

On 2026-12-27, at commit `a42c6c4` with version `1.0.0-dev.31` on AMD64, `bash tests/compat.sh pinned service` passed. This commit includes the fixes from an independent review and its follow-up. `bash tests/scaffold.sh HEAD` passed at `29c1700`. At the earlier commit `95aed08`, `bash tools/licenses.sh` passed, and `tests/source-browser.mjs` passed in Chromium against the built module with a stubbed Shell context: selection, paging, retry, sign-in return, refusal and a narrow screen. The dependencies and web files have not changed since. At that point the signed Shell browser suites, Registry installation and Helm had not run with the direct imports.

On 2026-12-28, with the settings of PRD 0069 merged in, both operator inputs declared and the platform pinned at `737a55d2c72b38569c6296bdb7b89c7b46520be1`, `bash tests/compat.sh pinned service` and `bash tests/compat.sh pinned browser` passed on AMD64. `tests/browser-source.mjs` runs the signed module in the real Shell frontend against the real Contacts service: a CardDAV source and a Google sign-in, both synthetic, with refusal, two pages and a repeated import. The browser suite found that the Manage Contacts panel closed whenever the page updated, and the panel now keeps its state. The service run came before that change, which touches only `web/Contacts.svelte`. Installation through the Registry runs in hosted CI (`tests/install.sh`), where an administrator enters the OAuth input in the install dialog, and the Compose and Helm access commands in platform PR 268.

The hosted Compose upgrade of that PR passed on 2026-12-28: the approval of the new inputs, access on and off, restart, restore and rollback. Its Helm run found that the cluster's admission policy refused the import network policy, so access could not be switched on there. Commit `5d52606` fixes the chart. The platform changes after `737a55d` touch only the chart, installer tests and their workflow, so the results above still apply to the new pin. With the fix, the hosted Helm and Compose jobs of PR 268 passed at `8250f10` on 2026-12-28.

An independent review on 2026-12-28 found two defects, both fixed:

- **Silent loss.** A card the server failed to describe, a path with another percent-encoding, and a listing cut short with 507 were dropped without a word. Contacts' own server cuts a listing after 1,000 cards. Paths are now compared in one spelling, every unusable entry is reported, and a cut listing is read again with `sync-collection`. If that is not possible the read fails with `IMPORT_SOURCE_INCOMPLETE`. `direct_import_complete` in tests/crud.py imports 1,500 contacts from Contacts' own server. The limit stays 10,000 cards for one book.
- **Memory.** Six small nested replies at once ended the service at the package's 128 MiB. A multistatus reply is now read one response at a time, a provider's JSON one record at a time, only one reply is parsed at any moment, and all listings held between requests share 20 MiB. The service suite runs Contacts with 128 MiB and sends six hostile or very large replies at once.

The same parser reads requests to Contacts' own CardDAV server, where the limits are smaller and the database pool of 8 bounds how many requests are held. 48 hostile requests at once did not end the service, before or after this change. A request may now have at most 2,000 attributes. With these fixes and platform `8250f10bafd58a64722a66952474b5c44505719a`, `bash tests/compat.sh pinned service` and `pinned browser` passed on AMD64 on 2026-12-28.

Provisional decisions, 2026-12-27, each the restrictive choice:

- Credentials stay in service memory for at most 30 minutes, one connection for each person, with no refresh token. A restart means connecting again.
- Operators list every origin. A private address must be pinned explicitly.
- A CardDAV account must stay on one origin.
- One person has one source operation at a time in all organizations together, one organization two and the service six. An operation ends after 45 seconds.
- Listings held between requests share 20 MiB, and one organization gets at most a third of it: two books of the largest size. Three organizations together can still use up either limit, because the package has 128 MiB.
- Each use of a source is recorded before the source is contacted, and its outcome after. A use without an outcome was interrupted.
- A contact that does not fit Contacts' limits is reported and left out, never shortened.

#### Platform work

[Platform PR 268](https://github.com/fuzzypeanut/fuzzypeanut/pull/268) delivers the operator inputs. It merged on 2026-12-28. `compat/suite.json` pins its head, `8250f10bafd58a64722a66952474b5c44505719a`. Contacts declares both inputs in `plugin.json` and `package.py`:

| Item | Value |
|---|---|
| Egress profile | `contacts-migration`, delivered as `egress.contacts-migration.json`; default document `{"destinations": []}` |
| Secret reference | `contacts-migration-oauth`, source `operator`, delivered as `secret.contacts-migration-oauth`; default value `{}` |
| Formats | [Operator inputs](../../migration.md#operator-inputs) |

- `suite.sh contacts-migration FILE` checks and stores the approved sources and OAuth clients. Its rules are at least as strict as `Sources::configured` and `Sources::admit` in `src/source.rs`.
- `suite.sh contacts-migration-access on|off` opens or closes the network path on Compose and Helm. It is off by default.
- An installed Contacts was approved without these inputs. `suite.sh update` stops before it retires anything and prints the command that approves exactly the new inputs. This is provisional until the owner decides.

One Shell limit affects Microsoft: the Shell opens an application address of at most 1800 characters, and a longer authorization code would not reach Contacts. Check this with a real Entra account.

#### Hosted results

All on 2026-12-28, Linux AMD64:

- [Contacts PR 19](https://github.com/fuzzypeanut/contacts/pull/19) with the direct imports, at `4c4758c`: every job passed, including the service and browser suites and [the installation](https://github.com/fuzzypeanut/contacts/actions/runs/52326351284/job/161855922713). There an administrator installed the signed release through the Registry and entered the OAuth input as `{}`. The installed release offered no direct import, because no source was approved.
- [Platform PR 268](https://github.com/fuzzypeanut/fuzzypeanut/pull/268) at `8250f10`: [the Compose upgrade](https://github.com/fuzzypeanut/fuzzypeanut/actions/runs/52313448468/job/161789554251) and [Helm](https://github.com/fuzzypeanut/fuzzypeanut/actions/runs/52313448468/job/161813053570) passed. The Contacts there is an earlier release that only declares the inputs. The tests measure whether its workload can reach a source. They do not import anything.
- [Contacts PR 23](https://github.com/fuzzypeanut/contacts/pull/23) limits how much of the service one organization can use and drops a connection whose outcome could not be recorded. It is merged.

#### Import on an installed platform

The platform test `tools/installer/tests/contacts-migration-update.sh` installs the suite, updates to a Contacts release with new inputs and imports from a synthetic CardDAV server outside the installation, in the Shell and as a real member. All results are from 2026-12-28 and 2026-12-29, Linux AMD64.

| Shown | Compose | Kubernetes (Helm on K3s) |
|---|---|---|
| Preview, import with groups, and a repeat that adds nothing. The source saw only reads | [Hosted](https://github.com/fuzzypeanut/fuzzypeanut/actions/runs/52409519280/job/162117791313) | [Hosted](https://github.com/fuzzypeanut/fuzzypeanut/actions/runs/52409519280/job/162129690304) |
| Refused without an approved source or without network access. Access survives stop and start and a restore, and `off` closes it. Rollback returns the earlier release and approval | Same job | Same job |
| Contacts' journal names the member, the source and the outcome of every use, without a credential or a contact | Same job | Same job |
| Addresses that are not approved get 403 and receive no request, with the network open | Local | Local. A port that is not approved is closed by the network policy as well |
| A second member can neither use nor close a connection, and sees neither private address book | Local | Local |
| A page that breaks off imports nothing. A card the source leaves out is named. A password withdrawn at the source ends the connection | Local | Local |
| After a restart of Contacts during a read, repeating the import completes it without duplicates | Local | Local |
| The password of the source is in neither Contacts' log nor a dump of its database, and no photograph was stored | Local | Local |

"Hosted" are the jobs of [platform PR 309](https://github.com/fuzzypeanut/fuzzypeanut/pull/309), with Contacts built from `466465883e95de7032812449f3f4ee2c1de22a02`. "Local" are runs on one machine with the suite's pin moved to Contacts `6802825bba`; the failure tests are not in the platform's main yet.

The Kubernetes job is red: after all import steps had passed, a later step without imports failed at a fault of the platform's Registry (an update while Contacts is disabled). The local Compose results come from runs that stopped at faults of the test driver and of one new check, and were resumed there. The local Kubernetes run went through the import steps without interruption.

Two properties are by design. A direct import leaves photographs out. Uses of a source are recorded in Contacts' own journal (`contact_source_access` and `contact_source_outcome`), not in the platform's Audit service.

#### Still open

For after 1.0, provisional:

- An installed platform has imported only from CardDAV. Google and Microsoft ran in the test suites against synthetic providers. An installation can do the same without a change to Contacts: the approved list can pin the providers' real host names to a test server on port 443 with its own certificate authority. That test does not exist yet.
- While the access is on, the network on Compose allows Contacts every outbound connection, and only Contacts itself keeps to the approved list. On Kubernetes the network policy admits public IPv4 addresses on port 443 and each pinned address on its own port. The platform's installation guide says so.

#### Owner checks still open

These need accounts and registrations that only the owner can provide. The PRD stays in `Todo` until they are done.

1. A Google OAuth client with the People API and the read-only Contacts scope, and a real account with more than 50 contacts.
2. A Microsoft Entra registration with delegated `Contacts.Read`, and a real account with contacts in the default folder and one other folder.
3. A real HTTPS CardDAV server and an app password.
4. The list of verified accounts and servers in the migration guide, from the results of 1 to 3.
