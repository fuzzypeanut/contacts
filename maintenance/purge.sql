-- Apply transactionally as fp_contacts_migration. The shared data-owner
-- worker signs the Registry receipt only after this operation commits.
BEGIN;
CREATE SCHEMA fp_retained;
REVOKE ALL ON SCHEMA fp_retained FROM PUBLIC;

CREATE TABLE fp_retained.contacts_scope (
    organization text NOT NULL,
    scope_id text NOT NULL,
    held boolean NOT NULL DEFAULT false,
    retired_at timestamptz,
    PRIMARY KEY (organization, scope_id)
);
CREATE UNIQUE INDEX contacts_one_live_scope
    ON fp_retained.contacts_scope (organization) WHERE retired_at IS NULL;

CREATE TABLE fp_retained.contacts_purge_grant (
    plan_hash text PRIMARY KEY CHECK (plan_hash ~ '^[A-Za-z0-9_-]{43}$'),
    organization text NOT NULL,
    scope_id text NOT NULL,
    approved_by name NOT NULL DEFAULT session_user,
    approved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    completed_at timestamptz,
    completed_by name,
    FOREIGN KEY (organization, scope_id) REFERENCES fp_retained.contacts_scope
);
REVOKE ALL ON ALL TABLES IN SCHEMA fp_retained FROM PUBLIC;

CREATE OR REPLACE FUNCTION fp_retained.purge(plan text, org text, plugin text, scope text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    approved fp_retained.contacts_purge_grant%ROWTYPE;
    target fp_retained.contacts_scope%ROWTYPE;
    relation name;
    remains boolean;
    -- Every base table of the public schema belongs to exactly one list below.
    -- A table in neither stops the purge before it deletes anything, so a later
    -- migration cannot be forgotten: its rows would otherwise remain while the
    -- receipt reports a complete deletion. Keep these lists in step with the
    -- migrations, including a table that an organization reaches through a
    -- column other than "organization".
    organization_tables constant text[] := ARRAY[
        'address_book', 'address_book_grant', 'address_book_group_grant',
        'address_book_mutation', 'contact', 'contact_bulk_mutation',
        'contact_cursor', 'contact_import', 'contact_merge', 'contact_mutation',
        'contact_personal_book', 'contact_personal_book_mutation',
        'contact_settings_diagnosis', 'contact_source_access',
        'contact_source_outcome', 'dav_book_clock', 'dav_change', 'dav_mutation'];
    -- Keyed by "scope", which holds the organization. The empty scope is the
    -- server-wide singleton and is kept.
    scope_tables constant text[] := ARRAY['contact_sharing_setting', 'contact_sharing_mutation'];
    -- Server-wide, not any one organization's data; kept with the reason.
    kept_tables constant text[] := ARRAY['_sqlx_migrations'];
BEGIN
    IF plugin IS DISTINCT FROM 'org.fuzzypeanut.contacts' THEN
        RAISE EXCEPTION 'purge application denied';
    END IF;
    -- An empty organization would match the server-wide singleton through a
    -- scope-keyed table; it is never a real organization and is refused here.
    IF org = '' THEN
        RAISE EXCEPTION 'purge organization must not be empty';
    END IF;

    SELECT * INTO approved FROM fp_retained.contacts_purge_grant
        WHERE plan_hash = plan FOR UPDATE;
    IF NOT FOUND OR (approved.organization, approved.scope_id) IS DISTINCT FROM (org, scope) THEN
        RAISE EXCEPTION 'purge scope or owner authorization denied';
    END IF;

    SELECT * INTO STRICT target FROM fp_retained.contacts_scope
        WHERE organization = org AND scope_id = scope FOR UPDATE;
    IF approved.completed_at IS NOT NULL THEN
        -- A receipt lost after commit can be recovered without touching any
        -- data created under a later, independently authorized scope.
        RETURN 'fp.retained-purge.v1/deleted/' || plan;
    END IF;
    IF target.held OR target.retired_at IS NOT NULL THEN
        RAISE EXCEPTION 'scope held or already retired';
    END IF;

    -- Before deleting anything, every public base table must be accounted for.
    FOR relation IN
        SELECT table_name FROM information_schema.tables
        WHERE table_schema = 'public' AND table_type = 'BASE TABLE'
    LOOP
        IF NOT (relation = ANY (organization_tables)
                OR relation = ANY (scope_tables)
                OR relation = ANY (kept_tables)) THEN
            RAISE EXCEPTION 'purge list is missing table %', relation;
        END IF;
    END LOOP;

    -- Registry withdrawal and fenced cleanup precede owner authorization.
    -- Fail and retry if another transaction is writing these tables. Hold
    -- the locks through commit so every Contacts-owned table is consistent.
    LOCK TABLE public.address_book, public.address_book_grant,
        public.address_book_group_grant, public.address_book_mutation,
        public.contact, public.contact_bulk_mutation, public.contact_cursor,
        public.contact_import, public.contact_merge, public.contact_mutation,
        public.contact_personal_book, public.contact_personal_book_mutation,
        public.contact_settings_diagnosis, public.contact_sharing_setting,
        public.contact_sharing_mutation, public.contact_source_access,
        public.contact_source_outcome, public.dav_book_clock, public.dav_change,
        public.dav_mutation IN SHARE ROW EXCLUSIVE MODE NOWAIT;

    -- Organization-keyed tables. A table whose foreign key would otherwise
    -- refuse the delete comes before the table it references.
    DELETE FROM public.contact_source_outcome WHERE organization = org;
    DELETE FROM public.contact_source_access WHERE organization = org;
    DELETE FROM public.address_book_grant WHERE organization = org;
    DELETE FROM public.address_book_group_grant WHERE organization = org;
    DELETE FROM public.contact WHERE organization = org;
    DELETE FROM public.address_book WHERE organization = org;
    DELETE FROM public.address_book_mutation WHERE organization = org;
    DELETE FROM public.contact_bulk_mutation WHERE organization = org;
    DELETE FROM public.contact_cursor WHERE organization = org;
    DELETE FROM public.contact_import WHERE organization = org;
    DELETE FROM public.contact_merge WHERE organization = org;
    DELETE FROM public.contact_mutation WHERE organization = org;
    DELETE FROM public.contact_personal_book WHERE organization = org;
    DELETE FROM public.contact_personal_book_mutation WHERE organization = org;
    DELETE FROM public.contact_settings_diagnosis WHERE organization = org;
    -- Remove tombstones generated by contact deletion as well as old DAV history.
    DELETE FROM public.dav_change WHERE organization = org;
    DELETE FROM public.dav_book_clock WHERE organization = org;
    DELETE FROM public.dav_mutation WHERE organization = org;

    -- Scope-keyed tables. The organization's scope is its own identifier; the
    -- empty scope is the server-wide singleton and must remain.
    DELETE FROM public.contact_sharing_setting WHERE contact_sharing_setting.scope = org;
    DELETE FROM public.contact_sharing_mutation WHERE contact_sharing_mutation.scope = org;

    -- Nothing of the organization may remain in any purged table.
    FOREACH relation IN ARRAY organization_tables LOOP
        EXECUTE format('SELECT EXISTS (SELECT 1 FROM public.%I WHERE organization = $1)', relation)
            INTO remains USING org;
        IF remains THEN RAISE EXCEPTION 'purge did not remove the complete scope'; END IF;
    END LOOP;
    FOREACH relation IN ARRAY scope_tables LOOP
        EXECUTE format('SELECT EXISTS (SELECT 1 FROM public.%I WHERE scope = $1)', relation)
            INTO remains USING org;
        IF remains THEN RAISE EXCEPTION 'purge did not remove the complete scope'; END IF;
    END LOOP;

    UPDATE fp_retained.contacts_scope SET retired_at = clock_timestamp()
        WHERE organization = org AND scope_id = scope;
    UPDATE fp_retained.contacts_purge_grant SET completed_at = clock_timestamp(), completed_by = session_user
        WHERE plan_hash = plan;
    RETURN 'fp.retained-purge.v1/deleted/' || plan;
END;
$$;
REVOKE ALL ON FUNCTION fp_retained.purge(text,text,text,text) FROM PUBLIC;
COMMIT;
