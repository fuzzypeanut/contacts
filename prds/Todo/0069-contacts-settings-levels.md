# PRD 0069 — Contacts: settings levels

Status: **Not started; proposed 2026-12-22.** Applies [server, organization and personal settings (0066)](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Todo/0066-settings-levels.md) to Contacts. The owner froze Contacts feature expansion for PRD 0005 ([0055](0055-contacts-provider-migration.md)), so this needs the owner's exemption before it starts.

## Current state

Contacts has no settings at any level. Each address book has its own sharing options ([0017](../Done/0017-contacts-address-book-sharing.md)). Those are permissions on that book and don't change.

## Settings

Both are new and *proposed*.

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
