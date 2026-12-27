# PRD 0069 — Contacts: settings levels

Status: **Implemented in this repository. C-2 is open until the platform shows the shared-book count, and C-1 must be rechecked when the platform pin moves.** Applies [server, organization and personal settings (0066)](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0066-settings-levels.md) to Contacts. See [Status by requirement](#status-by-requirement).

## Current state

Contacts has no settings at any level. Each address book has its own sharing options ([0017](../Done/0017-contacts-address-book-sharing.md)). Those are permissions on that book and don't change.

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
| C-1 | Met against the pinned platform, except the built-in default | `tests/manifest.sh` validates the declarations in both signed packages and the settings operations. `tests/settings_wire.py` validates the service's recorded requests and responses on every settings v1 operation against the contract at the pinned platform commit. While no level sets sharing, Contacts returns `{"value":true,"source":null,"locked":false}`, as the newer contract requires ("Built-in defaults", platform branch `finish/0066-diagnostic-test`). The pinned contract cannot express a null source, so the pinned run reports that value as not checked. Recheck C-1 when the pin moves to a platform with that rule. |
| C-2 | **Open: display to administrators** | `settings_admin` in `tests/crud.py` calls the API for every row of the table, for creating a book and changing one, and checks retained shares and the count. `tests/browser-sharing.mjs` checks the disabled choices, the reason, the refusal with a dialog already open, retained shares and the organization override. No released administration page shows the count yet, see below. |
| C-3 | Met | `legacy_books` migrates a database written by the previous release. No setting is stored, sharing is reported as on by default, existing books keep their access and a member can still share a book. |
| C-4 | Met | `personal_book` covers saving, clearing, revoked access and deletion. The browser creates a contact in the chosen book and sees the fallback notice after revocation and after deletion. |
| C-5 | Met with the provisional answer above | `settings_admin` compares the complete diagnostic response, which holds only whether the preference is set. |

### Platform work this depends on (0066)

The administrative Gateway routes for application settings are merged ([platform PR 257](https://github.com/fuzzypeanut/fuzzypeanut/pull/257)). Still open on 2026-12-27:

- [Platform PR 258](https://github.com/fuzzypeanut/fuzzypeanut/pull/258) adds the Server and Organization settings pages, member diagnosis and the number of books already shared with the organization, shown beside the setting. It reads `existingSharedBooks` from the organization settings route, which Contacts already returns. **C-2 closes when it is merged and checked against Contacts.** Until then administrators have no page for these settings.

## Behavior

- Migration 0016 stores the personal choice and 0017 the sharing policy. They follow import migration 0015 (PRD 0055).
- The personal setting stores a book ID, including one that is no longer usable, until the member clears or replaces it. The effective endpoint returns null for such a book. The editor then uses the personal book and says so. Clearing the choice restores the previous current-book behavior.
- A refused organization-wide share returns `ORGANIZATION_SHARING_OFF`. The dialog reloads the policy and explains the refusal.
- Every administrative call needs the Gateway's administrative delegation and the matching settings grant. Each successful diagnosis is recorded without values.

## Verification

Run on 2026-12-27, Linux AMD64, against platform `4d7febda3425cd5e24d0e1f4605308411d69214f`:

- `bash tests/compat.sh pinned service` passed: unit tests, both signed manifests, the upgrade from `main`, the full service suite and 44 recorded settings exchanges on all eight settings v1 operations.
- The isolated browser suite passed with the real Shell frontend, Contacts, Authorization and PostgreSQL. Session, catalog and Gateway are fixtures (`compat/README.md`). Its first run failed in the older bulk-label step, because `tests/browser.mjs` did not wait for a delayed list refresh. The test now waits for it.
- After sharing's built-in default was given a null source, `tests/manifest.sh`, `tests/run.sh` with the upgrade from `main` at `663051e`, and the isolated browser suite passed again on tagged images. 47 settings exchanges matched the pinned contract, and 10 built-in defaults were reported as not checked by it. The effective and diagnostic responses for an unset installation were validated separately against the contract on platform branch `finish/0066-diagnostic-test`.
- `bash tools/licenses.sh` passed with no change to the license file.

Not run: installation through Registry admission, the real administrative Gateway and Shell pages, and hosted CI. The compatibility workflow now also runs the browser suite.
