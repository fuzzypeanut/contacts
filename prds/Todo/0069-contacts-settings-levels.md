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
