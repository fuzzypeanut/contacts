#!/usr/bin/env bash
# Retained-data purge (maintenance/purge.sql). PostgreSQL only; no services.
#   bash tests/purge.sh
# Proves that purging one organization empties every organization-scoped table for it, including tables a later
# migration added and tables keyed by "scope" rather than "organization", while another organization and the
# server-wide singleton are untouched; and that a public table missing from the purge lists stops the purge
# before it deletes anything, so a later migration cannot be forgotten.
set -euo pipefail
cd "$(dirname "$0")/.."
postgres=postgres@sha256:64c8b0d31e4ab6ea665e8426ea406a94bf52de3c05b3a4a8bf713704eefa9328
name="fp-contacts-purge-$(date +%s)-$$"
cleanup() { docker rm -f "$name" >/dev/null 2>&1 || true; }
trap cleanup EXIT
docker run -d --name "$name" --memory 512m --memory-swap 512m --network none -e POSTGRES_PASSWORD=test "$postgres" -c fsync=off >/dev/null
# Connect over TCP, not the socket: the image answers on the socket during its temporary first start, so a socket
# readiness probe can pass before the database is really up. TCP is open only once the real server is listening.
psql() { docker exec -i -e PGPASSWORD=test "$name" psql -X -v ON_ERROR_STOP=1 -h 127.0.0.1 -U postgres "$@"; }
for _ in $(seq 1 180); do psql -q -c 'SELECT 1' >/dev/null 2>&1 && break; sleep 0.5; done
# The runtime role the migrations revoke write access from, and the owned database.
psql -c "CREATE ROLE contacts_r;"
psql -c "CREATE DATABASE contacts;"
for f in migrations/*.sql; do psql -q -d contacts -f - < "$f"; done
psql -q -d contacts -f - < maintenance/purge.sql

seed() {  # $1 = organization
    local org=$1 a=11111111-1111-4111-8111-111111111111
    psql -q -d contacts <<SQL
INSERT INTO contact (organization,actor,id,name,email,telephone) VALUES
    ('$org','$a','22222222-2222-4222-8222-222222222222','Name','e@example.invalid','');
INSERT INTO contact_personal_book (organization,actor,book_id) VALUES ('$org','$a',NULL);
INSERT INTO contact_personal_book_mutation (organization,actor,request_id,revision,book_id)
    VALUES ('$org','$a','33333333-3333-4333-8333-333333333333',1,NULL);
INSERT INTO contact_settings_diagnosis (organization,actor,member) VALUES ('$org','$a','$a');
INSERT INTO contact_source_access (organization,actor,id,provider,destination,operation)
    VALUES ('$org','$a','44444444-4444-4444-8444-444444444444','carddav','https://source.invalid','connect');
INSERT INTO contact_source_outcome (organization,actor,access_id,outcome)
    VALUES ('$org','$a','44444444-4444-4444-8444-444444444444','success');
INSERT INTO contact_sharing_setting (scope,revision,allowed) VALUES ('$org',1,true);
INSERT INTO contact_sharing_mutation (scope,actor,request_id,revision,allowed,locked)
    VALUES ('$org','$a','55555555-5555-4555-8555-555555555555',1,true,false);
SQL
}
scope_grant() {  # $1 = organization  $2 = plan_hash (43 chars)
    psql -q -d contacts <<SQL
INSERT INTO fp_retained.contacts_scope (organization,scope_id) VALUES ('$1','scope-$1');
INSERT INTO fp_retained.contacts_purge_grant (plan_hash,organization,scope_id) VALUES ('$2','$1','scope-$1');
SQL
}
seed org-a
seed org-b
scope_grant org-a AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
scope_grant org-b BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB

receipt=$(psql -t -A -d contacts -c "SELECT fp_retained.purge('AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA','org-a','org.fuzzypeanut.contacts','scope-org-a')")
[[ "$receipt" == fp.retained-purge.v1/deleted/* ]] || { echo "FAIL unexpected receipt: $receipt" >&2; exit 1; }

psql -q -d contacts <<'SQL'
DO $$
DECLARE t text; n bigint;
    org_tables text[] := ARRAY['contact','contact_personal_book','contact_personal_book_mutation',
        'contact_settings_diagnosis','contact_source_access','contact_source_outcome'];
    scope_tables text[] := ARRAY['contact_sharing_setting','contact_sharing_mutation'];
BEGIN
    FOREACH t IN ARRAY org_tables LOOP
        EXECUTE format('SELECT count(*) FROM public.%I WHERE organization=$1', t) INTO n USING 'org-a';
        IF n <> 0 THEN RAISE EXCEPTION 'org-a rows remain in %', t; END IF;
        EXECUTE format('SELECT count(*) FROM public.%I WHERE organization=$1', t) INTO n USING 'org-b';
        IF n = 0 THEN RAISE EXCEPTION 'org-b rows wrongly removed from %', t; END IF;
    END LOOP;
    FOREACH t IN ARRAY scope_tables LOOP
        EXECUTE format('SELECT count(*) FROM public.%I WHERE scope=$1', t) INTO n USING 'org-a';
        IF n <> 0 THEN RAISE EXCEPTION 'org-a rows remain in %', t; END IF;
        EXECUTE format('SELECT count(*) FROM public.%I WHERE scope=$1', t) INTO n USING 'org-b';
        IF n = 0 THEN RAISE EXCEPTION 'org-b rows wrongly removed from %', t; END IF;
    END LOOP;
    IF NOT EXISTS (SELECT 1 FROM contact_sharing_setting WHERE scope='') THEN
        RAISE EXCEPTION 'the server-wide singleton was removed';
    END IF;
END $$;
SQL
echo 'PASS one organization is purged from every organization-scoped table while another and the singleton remain'

# A table missing from the purge lists must stop the purge before it deletes anything.
psql -q -d contacts -c "CREATE TABLE public.surprise (organization text);"
err=$(mktemp)
if psql -d contacts -c "SELECT fp_retained.purge('BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB','org-b','org.fuzzypeanut.contacts','scope-org-b')" 2>"$err"; then
    echo 'FAIL the purge ran with a table missing from its lists' >&2; exit 1
fi
grep -q 'purge list is missing table surprise' "$err" || { echo "FAIL wrong error:" >&2; cat "$err" >&2; exit 1; }
psql -t -A -d contacts -c "SELECT count(*) FROM contact WHERE organization='org-b'" | grep -qx 1 \
    || { echo 'FAIL org-b data changed despite the refusal' >&2; exit 1; }
rm -f "$err"
echo 'PASS a public table missing from the purge lists stops the purge before any delete'

# An empty organization must be refused: with scope = org it would otherwise delete the server-wide singleton.
psql -q -d contacts <<'SQL'
INSERT INTO fp_retained.contacts_scope (organization,scope_id) VALUES ('','scope-empty');
INSERT INTO fp_retained.contacts_purge_grant (plan_hash,organization,scope_id)
    VALUES ('CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC','','scope-empty');
SQL
err=$(mktemp)
if psql -d contacts -c "SELECT fp_retained.purge('CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC','','org.fuzzypeanut.contacts','scope-empty')" 2>"$err"; then
    echo 'FAIL an empty organization was purged' >&2; exit 1
fi
grep -q 'purge organization must not be empty' "$err" || { echo 'FAIL wrong error for empty organization:' >&2; cat "$err" >&2; exit 1; }
psql -t -A -d contacts -c "SELECT count(*) FROM contact_sharing_setting WHERE scope=''" | grep -qx 1     || { echo 'FAIL the server-wide singleton was affected' >&2; exit 1; }
rm -f "$err"
echo 'PASS an empty organization is refused and the server-wide singleton is untouched'

# A new release updates the purge function in place (CREATE OR REPLACE), so an existing install keeps the
# maintenance login's EXECUTE grant instead of losing it to a DROP.
psql -q -d contacts -c "GRANT EXECUTE ON FUNCTION fp_retained.purge(text,text,text,text) TO contacts_r;"
awk '/^CREATE OR REPLACE FUNCTION fp_retained.purge/,/^REVOKE ALL ON FUNCTION fp_retained.purge/' maintenance/purge.sql \
    | psql -q -d contacts -f -
psql -t -A -d contacts -c "SELECT has_function_privilege('contacts_r','fp_retained.purge(text,text,text,text)','EXECUTE')" \
    | grep -qx t || { echo 'FAIL updating the purge function in place dropped the EXECUTE grant' >&2; exit 1; }
echo 'PASS the purge function updates in place and keeps its grant'
