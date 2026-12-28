# Import contacts from another application

In Contacts, open **Manage Contacts**, then **Import or export**. Choose a source guide and a writable destination address book. Select a CSV or vCard file. For CSV, match the destination fields to columns. A display name or at least one name component is required. Review the contact details and possible duplicates, then choose whether to skip those matches or import them separately. Contacts applies changes after you confirm.

Imports accept up to 100 contacts and 512 KiB per file. For larger books, export smaller sets. Existing destination records stay intact. A repeated vCard UID within the destination book is skipped, even when its source name changed. The preview checks the destination book and earlier rows in the file. A repeated source UID is skipped even if you choose to import possible duplicates separately. When a repeated UID has different mapped details, the preview flags the change. Compare the file with your saved contact and apply any desired changes manually. Imports from before migration 0015 have no original comparison data and show only a repeated ID. Possible duplicates match by display name or nonempty primary email, ignoring case. When skipping duplicates, a skipped row cannot cause a later row to be skipped. Contacts checks write access and duplicates again when you confirm. Manage photographs in the contact editor.

- Use a vCard from iCloud Contacts or the iPhone Contacts list export. [iCloud export](https://support.apple.com/guide/icloud/import-export-and-print-contacts-mmfba748b2/icloud) · [iPhone export](https://support.apple.com/en-gb/guide/iphone/iph075ddebf2/ios)
- Use the VCF file export on Android or export CSV or vCard in Google Contacts on a computer. [Android export](https://support.google.com/contacts/answer/7199294?co=GENIE.Platform%3DAndroid&hl=en) · [Google Contacts export](https://support.google.com/contacts/answer/7199294/export-back-up-or-restore-contacts-android)
- Use the Contacts CSV export in Outlook or Microsoft 365. Individual Outlook versions have their own export workflow. [Outlook export](https://support.microsoft.com/en-us/outlook/people/import-or-export-contacts-in-outlook-using-a-csv-file)
- For another CardDAV service, export the address book as vCard from that service or a client already configured for it.

## Direct imports

Contacts can also read a source account once, without a file: Google Contacts, Microsoft 365 or Outlook.com contacts, and a remote CardDAV address book. They appear in the import source list only when the operator has configured them. The operator approves the sources with `suite.sh contacts-migration` and opens the network path with `suite.sh contacts-migration-access on`, on a platform that has both commands ([PRD 0055](prds/Todo/0055-contacts-provider-migration.md#platform-work)). They have been tested only with synthetic sources, not with real accounts.

Choose the source and connect. Google and Microsoft ask for your consent on their own page. For CardDAV, enter the approved server address, your user name and an app password if the provider offers one. Choose a source address book, load a page, clear any contact you do not want, then preview and import as with a file. Repeat for the next page. If a connection ends or a page fails, connect or try again: contacts already imported are recognized and skipped.

- Contacts only reads. It asks for read-only access and sends no change to the source.
- A page holds up to 50 contacts, fewer if a CardDAV server sends more than 4 MiB for them or takes longer than 8 seconds, and one source address book up to 10,000.
- A CardDAV server that lists only part of a large book is asked for the rest with a `sync-collection` report (RFC 6578). FuzzyPeanut's own CardDAV server supports this, so its books of more than 1,000 contacts import completely. If the server does not support it, or the book has more than 10,000 contacts, Contacts says that the listing is incomplete and imports nothing from that book. Use a file export instead.
- The sign-in or password is kept only in the memory of the Contacts service, for at most 30 minutes. Closing the window, a refusal by the source or a restart ends it earlier. No refresh token is requested.
- Names, email addresses, telephone numbers, postal addresses, organization, job title and notes are imported. Outlook categories and CardDAV categories become groups. Photographs, birthdays, other fields, Google labels and nested Outlook folders are not imported.
- A contact without any name, email address, telephone number or organization, or with a value longer than Contacts allows, is listed and left out. So is a Google or Microsoft record over 64 KiB, an entry a CardDAV server lists outside the chosen book, and a CardDAV card that cannot be read, that the server does not send within 8 seconds in two attempts, or, on a server that sends photographs although they are not requested, a card over 256 KiB.
- One person can use one source at a time, in all their organizations together, two people in one organization and six in the whole service. The lists of source contacts that Contacts holds while people import are limited too, for each organization and in total. If Contacts says that it is busy with other imports, try again in a few minutes.
- Contacts records who connected, read or closed which source origin before it does so, and then the outcome, without the account name, credential or contacts.

### Operator inputs

`/run/fp/application/egress/contacts-migration.json` lists every origin Contacts may reach. Nothing else is contacted, and no redirect or continuation link leaves its origin.

```json
{"destinations": [
  {"origin": "https://oauth2.googleapis.com"},
  {"origin": "https://people.googleapis.com"},
  {"origin": "https://login.microsoftonline.com"},
  {"origin": "https://graph.microsoft.com"},
  {"origin": "https://dav.example.com", "carddav": true},
  {"origin": "https://dav.example.internal", "carddav": true, "address": "192.0.2.10", "ca": "-----BEGIN CERTIFICATE-----\n..."}
]}
```

- `origin`: HTTPS, a host name (not an address) and an optional port. At most 32.
- `carddav`: people may connect to it with a user name and password. Default false.
- `address`: pins the connection to one address, which may be private but not loopback or link-local. Without it, every DNS answer must be a public address.
- `ca`: PEM text of an additional certificate authority.

`/run/fp/application/secrets/contacts-migration-oauth` holds the OAuth clients. `{}` turns both providers off.

```json
{"redirectUri": "https://APP-HOST/apps/ORGANIZATION/org.fuzzypeanut.contacts",
 "google": {"clientId": "...", "clientSecret": "..."},
 "microsoft": {"clientId": "...", "clientSecret": "...", "tenant": "TENANT-ID"}}
```

A provider is offered only if its client and both of its origins are configured. If either file is invalid, all direct imports are off, the service log says which file, and the rest of Contacts keeps working. Restart Contacts after a change.

## Direct provider qualification

Recurring synchronization is separate work. Before a direct import is advertised as supported, it must pass against real accounts:

| Direct import | Registration and applicable boundary |
|---|---|
| Google People | A Google Cloud OAuth client of type "Web application" with the exact redirect URI above, the People API enabled and the scope `https://www.googleapis.com/auth/contacts.readonly`. [People API](https://developers.google.com/people/api/rest/v1/people.connections/list/) |
| Microsoft Graph | A Microsoft Entra app registration with a client secret, the exact redirect URI above on the "Web" platform, and delegated `Contacts.Read`. Contacts also requests `openid`, only to tell source accounts apart. `tenant` is the tenant ID, `common`, `organizations` or `consumers`, as the registration allows. [Graph contacts](https://learn.microsoft.com/en-us/graph/api/user-list-contacts?view=graph-rest-1.0) |
| Remote CardDAV | An HTTPS server with source-scoped credentials whose principal, home and address books share one origin. Providers that move an account to another host need that host as the address. [CardDAV contract](https://www.rfc-editor.org/rfc/rfc6352.html) |

Sign-in provider credentials remain scoped to authentication and are never used for an import. [FuzzyPeanut egress requirements](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/docs/security.md)
