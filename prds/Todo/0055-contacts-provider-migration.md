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

The file workflow shipped in Contacts `1.0.0-dev.19`. This follow-up leaves the existing CardDAV server interoperability and mandatory protocol qualification in place. [PRD 0005 evidence gates](../Done/0005-2-contacts-carddav.md#remaining-carddav-work-by-gate)

### Shared import increment — changed sources

| Acceptance | Verification |
|---|---|
| Distinguish changed mapped fields from an unchanged source after local edits. Neither replay changes the destination. | `guided_import` in tests/crud.py, preview and confirmation |
| Compare repeated IDs in one batch with the first row actually imported. A skipped duplicate never sets the baseline. | `guided_import` batch fixtures |
| Preserve pre-upgrade UID handling when no original source comparison is available. Never present a local edit as a changed source. | Nullable migration 0015 and service upgrade fixtures |

The comparison covers normalized vCard import fields, including profile fields outside the preview. No original card or additional contact copy is stored. Provider registration and live connector qualification remain open.

On 2026-12-26 and again on 2026-12-27 with version `1.0.0-dev.29`, `bash tests/compat.sh pinned service` passed with platform `0fc29724d05916240c402831aeb5febcc52110dc`. It covered the retained-data upgrade, mapped input changes, local edits, repeated IDs, and CardDAV rename and cross-book transfer. A rename preserves the comparison and moving to a different book clears it with the source UID. The browser fixture passed the pinned Node syntax check. The signed Shell browser suite and Registry install have not run.

### Direct imports

`src/source.rs` implements all three direct imports, tested only against `tests/source_fixture.py`, a local HTTPS server that follows the published reply formats under the providers' real host names. No real provider was contacted. The [migration guide](../../migration.md#direct-imports) documents the behavior, limits and operator inputs. A source page becomes vCards for the existing import, so preview, confirmation, duplicate handling, access checks, source identifiers and receipts are the same code.

| Requirement | Evidence with synthetic sources (`direct_import` in tests/crud.py, unit tests in src/source.rs) | Open |
|---|---|---|
| Google People API | PKCE sign-in, read-only scope, two pages, selected contacts, refused and withheld consent, throttling, interrupted page, retry without duplicates | Real OAuth client, consent and account |
| Microsoft Graph | Default and selected folder, pagination, refused consent, continuation to a foreign origin denied | Entra registration and real accounts |
| Remote CardDAV | Discovery, book selection, list and multiget, foreign redirect and home denied, private DNS answer denied, wrong password | A real HTTPS CardDAV server |
| Safe, explicit migration | No write before confirmation, repeated import adds nothing, changed source flagged without touching a local edit, identifiers scoped to provider, account, record and destination book; the source saw only reads | Real sources |
| Failures, isolation and operations | Licence refusal, expired and revoked credentials, partial data, isolation between people and organizations, restart, access journal, no credential in the database or logs | Compose and Helm installation, signed Shell browser run, verified compatibility list |

On 2026-12-27, at commit `29c1700` with version `1.0.0-dev.31` on AMD64, `bash tests/compat.sh pinned service` and `bash tests/scaffold.sh HEAD` passed. This commit includes the fixes from an independent review. At the earlier commit `95aed08`, `bash tools/licenses.sh` passed, and `tests/source-browser.mjs` passed in Chromium against the built module with a stubbed Shell context: selection, paging, retry, sign-in return, refusal and a narrow screen. The dependencies and web files have not changed since. The signed Shell browser suites, Registry installation and Helm have not run with the direct imports.

Provisional decisions, 2026-12-27, each the restrictive choice:

- Credentials stay in service memory for at most 30 minutes, one connection for each person, with no refresh token. A restart means connecting again.
- Operators list every origin. A private address must be pinned explicitly.
- A CardDAV account must stay on one origin.
- One person has one source operation at a time and the service at most six. An operation ends after 45 seconds.
- Each use of a source is recorded before the source is contacted, and its outcome after. A use without an outcome was interrupted.
- A contact that does not fit Contacts' limits is reported and left out, never shortened.

#### Platform work

The Contacts manifest does not declare these inputs yet. Declaring them first would stop every installation with `EGRESS_BINDING_REQUIRED` or `INPUT_REQUIRED`. The names follow Files' external storage, which already works this way:

| Item | Exact value |
|---|---|
| Egress profile | `contacts-migration`, delivered as `egress.contacts-migration.json`; default document `{"destinations": []}` |
| Secret reference | `contacts-migration-oauth`, source `operator`, delivered as `secret.contacts-migration-oauth`; default value `{}` |
| Formats | [Operator inputs](../../migration.md#operator-inputs) |

In the [platform repository](https://github.com/fuzzypeanut/fuzzypeanut):

1. `tools/installer/configure.py`
   - `inputs()`: accept `contacts`, on Compose too. Write `secret.contacts-migration-oauth` as `{}` only if absent. On Kubernetes also write `egress.contacts-migration.json` as `{"destinations": []}` only if absent.
   - `destinations()`: add `contacts-migration`, keeping an existing document, as `files-external-storage` does.
   - `approvals()`: add the profile and its network argument.
   - New command `contacts-migration SCOPE UID`, described below.
2. `tools/installer/suite.sh`
   - New setting `FP_CONTACTS_MIGRATION=1` (default 0), saved with the other settings.
   - Network `${project}_contacts-migration`, internal unless the setting is 1, with an optional `FP_CONTACTS_MIGRATION_SUBNET`, passed in `approve_inputs` and removed with the others.
   - `operator_inputs`: include `contacts` on both targets.
   - New command `contacts-migration FILE`, described below.
   - `update`: the approval of new inputs, described below.
3. Helm suite
   - `values.yaml`: `contactsMigration: {enabled: false, pinned: []}`.
   - `templates/access.yaml`: when enabled, NetworkPolicy `fp-egress-profile-contacts-migration` selecting `egress.fuzzypeanut.io/contacts-migration: approved`. It admits DNS to kube-dns, public IPv4 on TCP 443 with the same exceptions as `files-external-storage`, and each entry of `pinned` on its own ports.
   - `tools/installer/kubernetes.sh`, `chart_values`: set `contactsMigration.enabled` from `FP_CONTACTS_MIGRATION` and `contactsMigration.pinned` from `$state/contacts-migration-egress.json`, as `mailPrivateServers` is set from `$state/mail-egress.json`.
4. `INSTALL.md`: the setting, the command, the update approval and the redirect URI to register.

**Command `suite.sh contacts-migration FILE`.** The file is one JSON object with `destinations` and optionally `redirectUri`, `google` and `microsoft`, in the formats of the [operator inputs](../../migration.md#operator-inputs).

- Refuse if Contacts is not installed, or if `secret.contacts-migration-oauth` or the delivered `egress.contacts-migration.json` does not exist in its application scope: "Contacts has no approved import inputs yet". Refuse before writing anything.
- `configure.py` validates the whole file first, then replaces three files: `application-inputs/SCOPE/egress.contacts-migration.json`, `application-inputs/SCOPE/secret.contacts-migration-oauth` (mode 0440) and, where it exists, `controller/egress/contacts-migration.json`. Without the last one, the next provisioning would bring the old destinations back.
- The secret goes only into the secret file. Read the operator's file from standard input. Print counts and field names, never a value, and do not put a value in an error message.
- On Helm, write `$state/contacts-migration-egress.json` from the validated file, one `{"cidr": ADDRESS/32 or /128, "ports": [PORT]}` for each entry with an `address`, and apply the chart with `release true`, as `mail-servers` does.
- Restart Contacts as `files-external-storage` restarts Files. Warn if `FP_CONTACTS_MIGRATION` is not 1.

**Validation**, at least as strict as `Sources::configured` and `Sources::admit` in `src/source.rs`, so that a file the command accepts never disables the feature:

| Field | Rule |
|---|---|
| Any object | No unknown field |
| `destinations` | At most 32 entries, no two with the same scheme, host and port (443 is the default) |
| `origin` | At most 2048 characters. `https`, a host name and not an IP address, optional port 1 to 65535, path empty or `/`, no user, password, query or fragment |
| `address` | Optional IPv4 or IPv6 address. Private is allowed. Unspecified, loopback, link-local, multicast and broadcast are refused, also as IPv4-mapped IPv6 |
| `ca` | Optional PEM certificate that `openssl x509` reads |
| `carddav` | Optional boolean, default false. Refuse true for the four Google and Microsoft origins |
| `redirectUri` | Required if `google` or `microsoft` is present. HTTPS with a host name, no user, password, query or fragment. Must equal `https://APP-HOST[:PORT]/apps/ORGANIZATION/org.fuzzypeanut.contacts` of this installation |
| `google` | Exactly `clientId` and `clientSecret`, both non-empty text |
| `microsoft` | Exactly `clientId`, `clientSecret` and `tenant`. `tenant` holds letters, digits, `.` and `-` and does not start with `.` |
| Provider origins | `google` needs `https://oauth2.googleapis.com` and `https://people.googleapis.com`; `microsoft` needs `https://login.microsoftonline.com` and `https://graph.microsoft.com`. Refuse the file if one is missing |
| Helm only | An entry without `address` must use port 443, because the chart admits no other public port. Public IPv6 is not admitted; pin an IPv6 address |

**Update of an existing installation (owner decision).** `check_replacement` in `components/registry/src/source_install.rs` requires the inputs of the current approval to equal everything the new manifest declares. An installed Contacts was approved without these two inputs, so `suite.sh update` to a release that declares them stops with `APPROVAL_REQUIRED` and rolls back. The recommended change, provisional until the owner decides:

- The Registry compares the declared inputs with the approved ones. Inputs approved before must still match exactly, otherwise `APPROVAL_REQUIRED` as today. Inputs that are only new give a separate refusal, `INPUTS_UNAPPROVED`, with the plugin, kind and name of each.
- `suite.sh update` prints that list and stops before any application is retired. It never approves by itself, also not when it runs unattended.
- The operator repeats the update with the exact list, `--approve-input org.fuzzypeanut.contacts:egress:contacts-migration --approve-input org.fuzzypeanut.contacts:secret:contacts-migration-oauth`. A missing, extra or unknown entry is refused.
- `check-replacement` and `source-install --replacement` both receive the list and check it against the staged candidate, so nothing else can be approved between them. Today `source-install` binds every declared input without looking at the earlier approval.
- `operator_inputs` then writes the empty defaults. The imports stay off until the operator runs `suite.sh contacts-migration`.
- An administrator who replaces Contacts in the Shell reviews the new inputs there, as with any installation.

Tests: in `tools/installer/tests/upgrade.sh`, start from an installation whose Contacts release declares no inputs. An update without the approval changes nothing and names both inputs. With the exact list it succeeds, keeps contacts, and Contacts reports no import source. A wrong list is refused. A rollback returns to the earlier release and approval. Add unit tests for `check_replacement` with only new inputs, a changed earlier binding and a surplus approval, and run the update on Compose and Helm.

After all of that is in the pinned platform, Contacts moves its platform pin and adds `"egressProfiles": ["contacts-migration"]` and `"secretRefs": ["contacts-migration-oauth"]` to the service in `plugin.json` and `package.py`.

One Shell limit affects Microsoft: the Shell opens an application address of at most 1800 characters, and a longer authorization code would not reach Contacts. Check this with a real Entra account.
