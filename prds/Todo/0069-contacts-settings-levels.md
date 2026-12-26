# PRD 0069 — Contacts: settings levels

Status: **Implementation in progress.** Applies [server, organization and personal settings (0066)](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0066-settings-levels.md) to Contacts. The owner directed implementation of every non-Mail Todo PRD on 2026-12-26. This work treats that instruction as the exemption for 0069 from the PRD 0005 feature freeze.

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

## Out of scope

- Turning off connected devices for an organization. It affects credentials that Identity owns and needs its own design.

## Increment verification

| Criterion | Acceptance | Verification |
| --- | --- | --- |
| C-1 declarations | Both packages declare the same organization-wide sharing override and personal book reference. Neither grants administration rights. | tests/manifest.sh validates both signed manifests using the pinned schema and compares the declared settings. |
| C-4 personal book | Save a writable book, clear it, and fall back visibly if access changes. | tests/crud.py and tests/browser.mjs |

The first increment uses migration 0016. Land after the 0055 import migration 0015 to preserve migration order. The personal setting stores a book ID, including a stale selection until the owner clears or replaces it. The effective endpoint omits unavailable IDs by returning null. The editor falls back to the personal book with a notice. Clearing the choice restores the previous current-book behavior.

`docker build --target test .` passed 29 tests and `docker build -f Web.Dockerfile .` passed with zero Svelte errors or warnings. The live Shell browser workflows have not run.

### Administration and diagnosis

| Criterion | Acceptance | Verification |
| --- | --- | --- |
| C-1, C-5 | The Gateway's administrative delegation plus the applicable settings grant is required on every call. Diagnosis records a view and returns only whether the private book preference is set. | settings_admin checks workspace refusal, member isolation and the exact diagnostic response |
| C-2, C-3 | Existing organization shares stay usable. The SDK override resolver controls new sharing grants and organization writes under a server lock. Earlier organization settings take effect again on unlock. | settings_admin checks direct create, edit, lock, unlock and retained shares |

### Local verification, 2026-12-26

Tested migrations 0016 and 0017 against Contacts main `29eb1e7` and platform `4d7febda3425cd5e24d0e1f4605308411d69214f`. The SDK, design system and compatibility pin moved together for the separately authorized settings operations. The integration branch includes import migration 0015 and settings migrations 0016 and 0017. Both package manifests target 0017.

The combined `bash tests/compat.sh pinned service` run passed 29 Rust tests before Docker lost an intermediate image while packaging the runtime. The following checks passed separately using tagged images and the same platform revision.

- `docker build --target build -t fp-contacts-0069-local-build .` and `docker build -t fp-contacts-0069-local .` built the static service and ran the Rust suite.
- `docker build --target build -f Web.Dockerfile -t fp-contacts-0069-local-web-build .` built the module with zero Svelte errors or warnings.
- `bash tests/manifest.sh` with FP_PLATFORM_DIR and FP_TEST_DIST pointing to the pinned platform and built module validated the signed packages and all five settings operations.
- `bash tests/run.sh` with the pinned platform, candidate Contacts, platform Authorization and previous Contacts images passed the retained-data upgrade and full service suite. This includes the sharing override matrix, authorization and replay checks, stale preference fallback, raw private diagnosis and protected journals.
- On the integrated branch the runtime build passed all 29 Rust tests. With tagged images, `bash tests/manifest.sh` and `bash tests/run.sh` passed again, including the upgrade from main and the optional inherited server override and shared-book count on authorized organization reads. PUT receipts retain their original shape. Diagnosis uses the private setting result and never sends a book name.
- `FP_CONTACTS_SIGNED_BROWSER=1 bash tests/run.sh` passed both Chromium workflows using the [isolated browser setup](../../compat/README.md). The editor saved a preferred book, created a contact there and saw a fallback notice after revocation. The owner could only delete the empty book. The test used the real Shell frontend and signed Contacts module with a synthetic session, catalog and routing fixture. Live Gateway and Registry installation, integrated administrator display and CI remain open.
