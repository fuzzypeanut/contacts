# Follow-up PRD — Direct Contacts migration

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

Direct imports are unimplemented. The file workflow shipped in Contacts `1.0.0-dev.19`. This follow-up leaves the existing CardDAV server interoperability and mandatory protocol qualification in place. [PRD 0005 evidence gates](../Done/0005-2-contacts-carddav.md#remaining-carddav-work-by-gate)

### Shared import increment — changed sources

| Acceptance | Verification |
|---|---|
| Distinguish changed mapped fields from an unchanged source after local edits. Neither replay changes the destination. | `guided_import` in tests/crud.py, preview and confirmation |
| Compare repeated IDs in one batch with the first row actually imported. A skipped duplicate never sets the baseline. | `guided_import` batch fixtures |
| Preserve pre-upgrade UID handling when no original source comparison is available. Never present a local edit as a changed source. | Nullable migration 0015 and service upgrade fixtures |

The comparison covers normalized vCard import fields, including profile fields outside the preview. No original card or additional contact copy is stored. Provider registration and live connector qualification remain open.

On 2026-12-26 and again on 2026-12-27 with version `1.0.0-dev.29`, `bash tests/compat.sh pinned service` passed with platform `0fc29724d05916240c402831aeb5febcc52110dc`. It covered the retained-data upgrade, mapped input changes, local edits, repeated IDs, and CardDAV rename and cross-book transfer. A rename preserves the comparison and moving to a different book clears it with the source UID. The browser fixture passed the pinned Node syntax check.

With the settings work of PRD 0069 on the same branch, the integrated service suite also passed on platform `4d7febda3425cd5e24d0e1f4605308411d69214f` with migrations 0015 through 0017. Chromium in the isolated Shell verified CSV mapping, the changed-source warning on a repeated vCard UID and export. The package was signed locally with a disposable publisher. Registry installation and live sign-in remain open.
