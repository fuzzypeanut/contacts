-- Every use of a direct import source: who and where to, written before the source is contacted, then what came of it.
-- A use without an outcome was interrupted. No credential, account name or contact is stored.
CREATE TABLE contact_source_access (
    organization text NOT NULL,
    actor uuid NOT NULL,
    id uuid NOT NULL,
    provider text NOT NULL CHECK (provider IN ('google','microsoft','carddav')),
    destination text NOT NULL,
    operation text NOT NULL CHECK (operation IN ('connect','read','close')),
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (organization,actor,id)
);
CREATE TABLE contact_source_outcome (
    organization text NOT NULL,
    actor uuid NOT NULL,
    access_id uuid NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('success','refused','limited','denied','failed')),
    contacts integer NOT NULL DEFAULT 0,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (organization,actor,access_id),
    FOREIGN KEY (organization,actor,access_id) REFERENCES contact_source_access
);
DO $$
DECLARE
    runtime name := coalesce((SELECT rolname FROM pg_roles WHERE rolname = current_database() || '_r'),
                             current_database() || '_runtime');
BEGIN
    EXECUTE format('REVOKE UPDATE, DELETE ON contact_source_access, contact_source_outcome FROM %1$I', runtime);
END $$;
