# PRD 0069 — Contacts: settings levels

Status: **Complete.** Every requirement is met, locally and in hosted CI on 2026-12-28. The [provisional answers](#provisional-answers) still await the owner. Applies [server, organization and personal settings (0066)](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0066-settings-levels.md) to Contacts. See [Status by requirement](#status-by-requirement).

## Current state

Before this PRD, Contacts had no settings at any level. Each address book has its own sharing options ([0017](0017-contacts-address-book-sharing.md)). Those are permissions on that book and don't change.

## Settings

Both are new.

| Setting | Level | Rule |
| --- | --- | --- |
| Members may share an address book with the whole organization | Server, organization | `override` |
| Address book for new contacts | Personal | |

## Requirements

| ID | Measurable acceptance criterion | Verification |
| --- | --- | --- |
| C-1 | Contacts declares the settings above and implements settings v1, including diagnosis. | Shared contract fixtures |
| C-2 | The API checks the effective value of the sharing setting under 0066's `override` rule. A server value of off is a default that an organization can turn on, unless the server locks it. While the effective value is off, the API refuses to create such a book or change one to it. Books already shared that way stay shared, and administrators see how many there are. | Service, calling the API directly, for every row [below](#effective-sharing-value); browser |
| C-3 | Sharing is on by default, so an upgrade changes nothing. | Migration test |
| C-4 | New contacts go to the member's chosen book. If it was deleted or is no longer writable, Contacts uses the current default and says so. | Service and browser |
| C-5 | Diagnosis shows the chosen book's name only if the administrator can already see that book. It shows no contacts. | Service, including the raw response |

## Effective sharing value

| Server | Organization | Creating an organization-wide book |
| --- | --- | --- |
| Not set | Not set | Allowed |
| Off, not locked | Not set | Refused |
| Off, not locked | On | Allowed |
| Off, locked | On (stored before the lock) | Refused |
| Off, locked | Tries to save on | The save is refused; creating a book stays refused |
| On, not locked | Off | Refused |
| On, locked | Off (stored before the lock) | Allowed |

Removing the lock makes the organization's stored value apply again.

## Feature freeze

PRD 0005 records that the owner "accepted `1.0.0-dev.19` as interim product delivery and froze further Contacts feature expansion for PRD 0005" ([PRD 0005](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/0005-conformance-plugin.md)). On 2026-12-27 the owner asked for as many Todo PRDs as possible to be finished across the repositories. This work treats that as lifting the freeze for 0069. The owner did not name the freeze, so this reading is provisional.

## Provisional answers

These were chosen during implementation, not by the owner. Each takes the more restrictive reading and awaits the owner's decision.

- **C-5, book name in diagnosis.** The preference is declared `private`, so diagnosis reports only whether it is set. It never shows the book's name, even to an administrator who can already see that book.
- **C-2, what counts as organization-wide sharing.** Changing an organization-wide book from view to edit widens access, so it is refused while sharing is off. Renaming it, reducing access and named grants stay available.

## Out of scope

- Turning off connected devices for an organization. It affects credentials that Identity owns and needs its own design.

## Status by requirement

| ID | State | Evidence |
| --- | --- | --- |
| C-1 | Met | `tests/manifest.sh` validates the declarations in both signed packages and the settings operations. `tests/settings_wire.py` validates the service's recorded requests and responses on every settings v1 operation against the contract at the pinned platform commit, including the built-in sharing default with a null source. Contacts declares no diagnostic test, so it does not serve that optional route. |
| C-2 | Met | `settings_admin` in `tests/crud.py` calls the API for every row of the table, for creating a book and changing one, and checks retained shares and the count. `tests/browser-sharing.mjs` checks the disabled choices, the reason, the refusal with a dialog already open, retained shares and the organization override. `tests/browser-settings.mjs` opens the platform's real Server and Organization settings pages: administrators see how many books are shared before and after turning sharing off, and a server lock overrides the organization's choice until it is removed. The Gateway is a fixture there. `tests/install-browser.mjs` repeats the count and the off and on steps on an installed platform with the real Gateway. It runs only in hosted CI, where it passed on 2026-12-28. |
| C-3 | Met | `legacy_books` migrates a database written by the previous release. No setting is stored, sharing is reported as on by default, existing books keep their access and a member can still share a book. |
| C-4 | Met | `personal_book` covers saving, clearing, revoked access and deletion. The browser creates a contact in the chosen book and sees the fallback notice after revocation and after deletion. |
| C-5 | Met with the provisional answer above | `settings_admin` compares the complete diagnostic response, which holds only whether the preference is set. `tests/browser-settings.mjs` checks the raw response behind the platform's Member settings page for the book's name and ID. |

### Platform work this depended on (0066)

The administrative Gateway routes ([platform PR 257](https://github.com/fuzzypeanut/fuzzypeanut/pull/257)), the Server, Organization and Member settings pages with the shared-book count ([PR 258](https://github.com/fuzzypeanut/fuzzypeanut/pull/258)) and the built-in default rule ([PR 261](https://github.com/fuzzypeanut/fuzzypeanut/pull/261)) are merged. This PRD was verified against platform `86a06ec2c400fe5d27645208909320ab81c4a02c`, which contains all three. So does every later pin in `compat/suite.json`.

## Behavior

- Migration 0016 stores the personal choice and 0017 the sharing policy. They follow import migration 0015 (PRD 0055).
- The personal setting stores a book ID, including one that is no longer usable, until the member clears or replaces it. The effective endpoint returns null for such a book. The editor then uses the personal book and says so. Clearing the choice restores the previous current-book behavior.
- Manage Contacts says next to the choice that administrators with diagnostic access can see whether a book was chosen, but not which one (0066 S-9). `tests/browser-sharing.mjs` checks the sentence.
- A saved server or personal value applies to the next request. `tests/crud.py` allows five seconds for the save and the changed answer together (0066 S-10).
- A refused organization-wide share returns `ORGANIZATION_SHARING_OFF`. The dialog reloads the policy and explains the refusal.
- Every administrative call needs the Gateway's administrative delegation and the matching settings grant. Each successful diagnosis is recorded without values.

## Verification

Run on 2026-12-27, Linux AMD64, against platform `86a06ec2c400fe5d27645208909320ab81c4a02c`:

- The service suite passed, including the upgrade from `main` at `663051e`. 47 recorded settings exchanges on all eight operations and 10 built-in defaults match the contract. `tests/settings_wire.py` was simplified after that run. The final script passed on the recorded exchanges on 2026-12-28, locally and in hosted CI.
- The isolated browser suite passed with the real Shell frontend, both workspace and administrative, Contacts, Authorization and PostgreSQL. Session, catalog and both Gateways are fixtures (`compat/README.md`).
- `tests/manifest.sh`, the Rust unit tests and `tools/licenses.sh` passed.

Hosted CI on 2026-12-28, at commit `582d391` ([PR 18](https://github.com/fuzzypeanut/contacts/pull/18)): the service, browser, build, licence, release and installation jobs passed. `tests/install.sh` installs a whole platform and runs only there. It now uninstalls Calendar before Contacts, because Calendar requires Contacts and the pinned platform keeps a required plugin installed.
