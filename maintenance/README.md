# Contacts retained-data maintenance

The adapter uses the existing Registry purge protocol and shared data-owner
worker. A retained uninstall preserves data. Install `purge.sql` once as the
Contacts database migrator. To update an existing installation to a newer
`purge.sql`, apply only its `CREATE OR REPLACE FUNCTION fp_retained.purge(...)`
statement as the migrator: re-running the whole file fails because the schema
and tables already exist, and `CREATE OR REPLACE` keeps the function's existing
`EXECUTE` grant, which dropping and recreating the function would lose. Grant a separately provisioned maintenance login
database access, `USAGE` on `fp_retained` and `EXECUTE` on
`fp_retained.purge(text,text,text,text)`. Give it no table privileges. The
runtime role must have no access to this schema.

The independent data owner registers exactly one live scope for the
organization's retained Contacts data and binds a dedicated receipt public
key to that scope in Registry. Carry the same scope across retained
reinstalls. Use the protected Registry flow to prepare and explicitly confirm
purge after the organization's uninstall and cleanup. The data owner checks
the confirmed plan, including the organization, plugin, retained scope and
uninstall, and records its exact hash in `fp_retained.contacts_purge_grant`.
A held scope remains unavailable for purge.

Run the platform's existing `components/deploy/data-owner/purge.sh` using the maintenance
login over verified PostgreSQL TLS and the protected receipt signing key.
Submit the resulting receipt to Registry. A failed signing step can safely
retry the worker. A subsequent installation after completed purge uses a new
scope and owner binding. The old plan never deletes from the new installation.

The worker purges the selected organization's live Contacts records, books,
idempotency data, merges, import records and DAV history. It leaves platform
audit and other owners' data in their respective services. Backup retention
and credential retirement are separate release responsibilities.

The empty scope is the server-wide singleton: its setting and its change
journal (`contact_sharing_mutation` under the empty scope) are not an
organization's data and are not removed by an organization purge. That change
journal records the account that made each server-wide change, which may be an
administrator who also belongs to a purged organization; that account identifier
is retained here as a server-wide administrative record, not as organization data.
