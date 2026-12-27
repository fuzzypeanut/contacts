-- Every use of a direct import source: who, where to and what came of it. No credential, address or contact is stored.
CREATE TABLE contact_source_access (
    organization text NOT NULL,
    actor uuid NOT NULL,
    id uuid NOT NULL,
    provider text NOT NULL CHECK (provider IN ('google','microsoft','carddav')),
    destination text NOT NULL,
    operation text NOT NULL CHECK (operation IN ('connect','read','close')),
    outcome text NOT NULL CHECK (outcome IN ('success','refused','limited','denied','expired','failed')),
    contacts integer NOT NULL DEFAULT 0,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (organization,actor,id)
);
DO $$
DECLARE
    runtime name := coalesce((SELECT rolname FROM pg_roles WHERE rolname = current_database() || '_r'),
                             current_database() || '_runtime');
BEGIN
    EXECUTE format('REVOKE UPDATE, DELETE ON contact_source_access FROM %1$I', runtime);
END $$;
