-- Keep the choice after deletion so a member can distinguish fallback from an unset choice.
CREATE TABLE contact_personal_book (
    organization text NOT NULL,
    actor uuid NOT NULL,
    revision bigint NOT NULL DEFAULT 0 CHECK (revision BETWEEN 0 AND 9007199254740991),
    book_id uuid,
    PRIMARY KEY (organization, actor)
);
CREATE TABLE contact_personal_book_mutation (
    organization text NOT NULL,
    actor uuid NOT NULL,
    request_id uuid NOT NULL,
    revision bigint NOT NULL,
    book_id uuid,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (organization, actor, request_id)
);
DO $$
DECLARE
    runtime name := coalesce((SELECT rolname FROM pg_roles WHERE rolname = current_database() || '_r'),
                             current_database() || '_runtime');
BEGIN
    EXECUTE format('REVOKE UPDATE, DELETE ON contact_personal_book_mutation FROM %1$I', runtime);
END $$;
