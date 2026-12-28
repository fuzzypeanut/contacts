-- Empty scope is the singleton server row. Verified organizations are nonempty.
CREATE TABLE contact_sharing_setting (
    scope text PRIMARY KEY,
    revision bigint NOT NULL DEFAULT 0 CHECK (revision BETWEEN 0 AND 9007199254740991),
    allowed boolean,
    locked boolean NOT NULL DEFAULT false CHECK (NOT locked OR (scope='' AND allowed IS NOT NULL))
);
INSERT INTO contact_sharing_setting (scope) VALUES ('');

CREATE TABLE contact_sharing_mutation (
    scope text NOT NULL,
    actor uuid NOT NULL,
    request_id uuid NOT NULL,
    revision bigint NOT NULL,
    allowed boolean,
    locked boolean NOT NULL,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (scope,actor,request_id)
);
CREATE TABLE contact_settings_diagnosis (
    organization text NOT NULL,
    actor uuid NOT NULL,
    member uuid NOT NULL,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
DO $$
DECLARE
    runtime name := coalesce((SELECT rolname FROM pg_roles WHERE rolname = current_database() || '_r'),
                             current_database() || '_runtime');
BEGIN
    EXECUTE format('REVOKE UPDATE, DELETE ON contact_sharing_mutation, contact_settings_diagnosis FROM %1$I', runtime);
END $$;
