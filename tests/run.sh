#!/usr/bin/env bash
# Disposable Contacts verification: the real Authorization service and PostgreSQL over TLS. Synthetic data only.
# Run it through tests/compat.sh, which fetches the platform pinned in compat/suite.json (FP_PLATFORM_DIR:
# Authorization, the PostgreSQL deployment and the Identity sharing stub) and builds the images.
set -euo pipefail
cd "$(dirname "$0")/.."
platform=$(cd "${FP_PLATFORM_DIR:?Set FP_PLATFORM_DIR to a platform checkout, or run bash tests/compat.sh}" && pwd)
root=$(mktemp -d "${TMPDIR:-/tmp}/fp-contacts-test.XXXXXXXX")
project="fp-contacts-$(basename "$root" | cut -d . -f 2 | tr '[:upper:]' '[:lower:]')"
export FP_SECRETS_DIR="$root"
postgres=postgres@sha256:64c8b0d31e4ab6ea665e8426ea406a94bf52de3c05b3a4a8bf713704eefa9328
python=python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
authorization=${FP_TEST_AUTHORIZATION_IMAGE:?Set FP_TEST_AUTHORIZATION_IMAGE, or run bash tests/compat.sh}
contacts=${FP_TEST_CONTACTS_IMAGE:?Set FP_TEST_CONTACTS_IMAGE, or run bash tests/compat.sh}
compose_args=(-p "$project" -f "$platform/components/deploy/compose.yaml" -f "$platform/components/deploy/tests/compose.test.yaml")
# Docker's automatic address pools can be exhausted by many parallel stacks; FP_CONTACTS_TEST_SUBNET pins this run's
# network to a caller-reserved range instead of waiting for a free pool.
if [[ -n "${FP_CONTACTS_TEST_SUBNET:-}" ]]; then
    [[ "$FP_CONTACTS_TEST_SUBNET" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2}$ ]]
    cat >"$root/network.yaml" <<YAML
networks:
  postgres:
    ipam:
      config:
        - subnet: $FP_CONTACTS_TEST_SUBNET
YAML
    compose_args+=(-f "$root/network.yaml")
fi
compose() { docker compose "${compose_args[@]}" "$@"; }
cleanup() {
    docker rm -f "$project-browser-fixture" "$project-contacts" "$project-source" "$project-authorization" "$project-identity" >/dev/null 2>&1 || true
    compose down --volumes >/dev/null 2>&1 || true
    docker run --rm --network none -v "$root:/fixture" --entrypoint sh "$postgres" -ec 'find /fixture -mindepth 1 -delete'
    rmdir "$root"
}
trap cleanup EXIT
docker run --rm --network none -v "$root:/fixtures" -v "$platform/components/deploy/tests:/tests:ro" \
    --entrypoint sh "$postgres" /tests/make-fixtures.sh
fixture() {
    docker run --rm --network "${project}_postgres" --user 999:999 -v "$root/client:/fixture" \
        -v "$PWD/tests:/tests:ro" "$python" python -B /tests/crud.py "$@"
}
compose up -d --wait postgres
fixture prepare
compose exec -T postgres sh -ec 'export PGUSER=postgres PGPASSWORD="$(cat /run/fp/admin-password)"
    sh /etc/fp/provision-db.sh authorization /fixture/first-migration /fixture/first-runtime >/dev/null
    sh /etc/fp/provision-db.sh contacts /fixture/second-migration /fixture/second-runtime application >/dev/null'
run_authority() {
    docker run --rm --network "${project}_postgres" --user 999:999 -v "$root/client:/fixture:ro" \
        -e FP_DATABASE_URL_FILE=/fixture/authorization-migration "$authorization" "$@"
}
run_authority migrate
run_authority workload-key admit contacts-test fixture-issuer /fixture/issuer.pub
# The Contacts workload signs recipient-directory requests with its readiness key.
run_authority workload-key admit contacts-test "fp.workload.$(printf '%064d' 0)" /fixture/readiness.pub
for org in org-first org-second org-legacy; do run_authority install-policy contacts-test "$org" 0 "/fixture/policy-$org"; done
source "$platform/components/deploy/tests/sharing-identity-stub.sh"
# The stub mounts its script from the platform checkout ($PWD-relative), so start it from there.
(cd "$platform" && start_sharing_identity "$root" "$project" "${project}_postgres" "$postgres" "$python")
docker run -d --name "$project-authorization" --network "${project}_postgres" --network-alias fp-client \
    --user 999:999 -v "$root/client:/run/fp:ro" -v "$root/client:/fixture:ro" -e FP_DATABASE_URL_FILE=/run/fp/authorization-runtime \
    -e FP_SHARING_DIRECTORY_ADMISSION_FILE=/run/fp/sharing-admission.json -e FP_SHARING_IDENTITY_ORIGIN=https://identity:8443 \
    -e FP_SHARING_IDENTITY_CA_FILE=/run/fp/ca.crt -e FP_SHARING_IDENTITY_KEY_FILE=/run/fp/sharing-identity.key \
    -e FP_SHARING_CURSOR_KEY_FILE=/run/fp/sharing-cursor.key -e FP_GROUP_CHECK_POLICY_FILE=/run/fp/group-admission.json \
    -e FP_DELEGATION_ISSUER=fixture-issuer -e FP_SETTINGS_GATEWAY_ISSUER=admin-gateway -e FP_SETTINGS_ADMIN_ORGANIZATION=org-first \
    -e FP_WORKLOAD_TRUST_FILE=/run/fp/trust -e FP_INSTALLATION_CEILING_FILE=/run/fp/ceiling "$authorization" >/dev/null
migrate_contacts() {
    docker run --rm --network "${project}_postgres" -v "$root/client:/fixture:ro" \
        -e FP_DATABASE_URL_FILE=/fixture/contacts-migration "$1" migrate
}
# Retained-data upgrade: migrate with the previous release, store books, contacts and DAV state the way it wrote
# them, then migrate the same database with the candidate.
upgrade=${FP_TEST_CONTACTS_UPGRADE_IMAGE:-}
if [[ -n "$upgrade" ]]; then
    migrate_contacts "$upgrade"
    compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_m PGPASSWORD="$(cat /fixture/second-migration)"
        psql -Xq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL'
INSERT INTO address_book (organization,id,owner,name,access) VALUES
    ('org-legacy','10000000-0000-4000-8000-000000000001','bffffa2f-48e8-4113-9d7c-d0c24c34b64e','Legacy private','private'),
    ('org-legacy','10000000-0000-4000-8000-000000000002','bffffa2f-48e8-4113-9d7c-d0c24c34b64e','Legacy readers','view'),
    ('org-legacy','10000000-0000-4000-8000-000000000003','bffffa2f-48e8-4113-9d7c-d0c24c34b64e','Legacy editors','edit');
INSERT INTO contact (organization,actor,id,name,email,telephone,book_id) VALUES
    ('org-legacy','bffffa2f-48e8-4113-9d7c-d0c24c34b64e','20000000-0000-4000-8000-000000000001','Legacy Private Card','private@example.invalid','','10000000-0000-4000-8000-000000000001'),
    ('org-legacy','bffffa2f-48e8-4113-9d7c-d0c24c34b64e','20000000-0000-4000-8000-000000000002','Legacy Reader Card','reader@example.invalid','','10000000-0000-4000-8000-000000000002'),
    ('org-legacy','bffffa2f-48e8-4113-9d7c-d0c24c34b64e','20000000-0000-4000-8000-000000000003','Legacy Editor Card','editor@example.invalid','','10000000-0000-4000-8000-000000000003');
UPDATE contact SET import_uid='legacy-source' WHERE organization='org-legacy' AND id='20000000-0000-4000-8000-000000000001';
SQL
    echo "PASS previous release $upgrade migrated and seeded retained books and contacts"
fi
migrate_contacts "$contacts"
# Synthetic Google, Microsoft and CardDAV sources (PRD 0055). The container waits for its certificate, which needs
# the operator inputs that pin the providers' host names to this address.
docker run -d --name "$project-source" --network "${project}_postgres" --network-alias unpinned.source.test --user 999:999 \
    -v "$root/client:/fixture" -v "$PWD/tests:/tests:ro" "$python" \
    sh -c 'until [ -s /fixture/source-ready ]; do sleep 0.2; done; exec python -B /tests/source_fixture.py' >/dev/null
# The browser suite follows a sign-in back to its own Shell origin.
source_origin=()
if [[ "${FP_CONTACTS_SIGNED_BROWSER:-0}" == 1 ]]; then source_origin=(https://localhost:18443); fi
fixture source_prepare "$(docker inspect "$project-source" --format "{{(index .NetworkSettings.Networks \"${project}_postgres\").IPAddress}}")" "${source_origin[@]}"
# With the memory the package declares.
docker run -d --memory 128m --memory-swap 128m --name "$project-contacts" --network "${project}_postgres" --network-alias client \
    --read-only --cap-drop ALL --security-opt no-new-privileges -v "$root/client:/run/fp/workload:ro" -v "$root/client:/fixture:ro" \
    -v "$root/client/contacts-migration.json:/run/fp/application/egress/contacts-migration.json:ro" \
    -v "$root/client/contacts-migration-oauth:/run/fp/application/secrets/contacts-migration-oauth:ro" "$contacts" >/dev/null
logs() { docker logs "$project-contacts"; docker logs "$project-authorization"; docker logs "$project-identity"; exit 1; }
if [[ "${FP_CONTACTS_SIGNED_BROWSER:-0}" == 1 ]]; then
    source tests/signed-browser.sh
    exit 0
fi
fixture crud || { docker logs "$project-contacts"; docker logs "$project-authorization"; exit 1; }
docker restart "$project-contacts" >/dev/null
fixture persisted
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_r PGPASSWORD="$(cat /fixture/second-runtime)"
    psql -X -Atq -v ON_ERROR_STOP=1 -d fp_contacts         -c "SELECT count(*) FROM contact_mutation" | grep -qx 4
    if psql -X -v ON_ERROR_STOP=1 -d fp_contacts -c "DELETE FROM contact_mutation" >/dev/null 2>&1; then exit 1; fi
    if psql -X -v ON_ERROR_STOP=1 -d fp_authorization -c "SELECT 1" >/dev/null 2>&1; then exit 1; fi'
echo 'PASS independent PostgreSQL ownership and protected mutation journal'
if [[ -n "$upgrade" ]]; then fixture legacy_books || logs; fi
fixture gallery
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_m PGPASSWORD="$(cat /fixture/second-migration)"
    psql -Xq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL'
INSERT INTO contact (organization, actor, id, name, email, telephone)
SELECT 'org-first','bffffa2f-48e8-4113-9d7c-d0c24c34b64e',gen_random_uuid(),
    'Synthetic Person '||lpad(i::text,5,'0'), 'member'||i||'@example.invalid', '550'||lpad(i::text,5,'0')
FROM generate_series(1,25000) i;
ANALYZE contact;
SQL
fixture browsing

fixture books
fixture bulk
fixture exchange
fixture personal_book
fixture settings_admin
docker run --rm --network bridge -v "$root/client/settings-wire.jsonl:/wire.jsonl:ro" -v "$PWD/tests:/tests:ro" \
    -v "$platform/contracts:/contracts:ro" "$python" sh -ec '
    pip install -q --disable-pip-version-check --no-cache-dir --require-hashes -r /tests/manifest-requirements.lock >/dev/null
    python -B /tests/settings_wire.py /contracts/settings/v1.openapi.json /wire.jsonl'
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_r PGPASSWORD="$(cat /fixture/second-runtime)"
    psql -X -Atq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL' | grep -qx t
SELECT count(*)=4 AND bool_and(
    actor='bffffa2f-48e8-4113-9d7c-d0c24c34b64e'
    AND member='5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a51'
    AND organization='org-first')
    AND NOT has_table_privilege(current_user,'contact_settings_diagnosis','UPDATE, DELETE')
    AND NOT has_table_privilege(current_user,'contact_sharing_mutation','UPDATE, DELETE')
    AND NOT has_table_privilege(current_user,'contact_personal_book_mutation','UPDATE, DELETE')
FROM contact_settings_diagnosis;
SQL
echo 'PASS only successful diagnosis reads are journaled and the runtime cannot change journal records'
fixture guided_import
# Only the original import and the changed-source no-op should create receipts.
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_r PGPASSWORD="$(cat /fixture/second-runtime)"
    psql -X -Atq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL' | grep -qx t
SELECT count(*)=2 AND sum(i.affected)=1 AND bool_and(
    i.actor='5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a51' AND octet_length(i.request_digest)=32)
FROM contact_import i JOIN address_book b ON (i.organization,i.book_id)=(b.organization,b.id)
WHERE b.organization='org-first' AND b.name='Second migration';
SQL
echo 'PASS import receipts bind the editor, destination and outcome without recording rejected attempts as imports'
fixture direct_import || logs
docker restart "$project-contacts" >/dev/null
fixture direct_import_restart || logs
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_r PGPASSWORD="$(cat /fixture/second-runtime)"
    for table in contact_source_outcome contact_source_access; do
        if psql -X -v ON_ERROR_STOP=1 -d fp_contacts -c "DELETE FROM $table" >/dev/null 2>&1; then exit 1; fi
    done
    psql -X -Atq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL' | grep -qx t
SELECT bool_and(a.actor IN ('bffffa2f-48e8-4113-9d7c-d0c24c34b64e','46de3c9a-04d8-41ce-a54e-dde67e4dcbac') AND a.organization='org-first' AND destination ~ '^https://[a-z0-9.:]+$')
    AND count(DISTINCT provider)=3 AND count(DISTINCT operation)=3
    AND array_agg(DISTINCT outcome ORDER BY outcome) FILTER (WHERE outcome IS NOT NULL)=ARRAY['denied','failed','limited','refused','success']
    AND count(*) FILTER (WHERE outcome IS NULL)=1
FROM contact_source_access a LEFT JOIN contact_source_outcome o ON (o.organization,o.actor,o.access_id)=(a.organization,a.actor,a.id);
SQL
# No credential reaches the database or a log. Collect both first, so a failed command cannot look like a clean search.
evidence=$(mktemp -d "${TMPDIR:-/tmp}/fp-contacts-evidence.XXXXXXXX")
docker logs "$project-contacts" >"$evidence/contacts.log" 2>&1
compose exec -T postgres sh -ec 'export PGUSER=postgres PGPASSWORD="$(cat /run/fp/admin-password)"
    pg_dump --data-only --inserts fp_contacts' >"$evidence/contacts.sql"
grep -q 'INSERT INTO public.contact_source_access .*https://people.googleapis.com' "$evidence/contacts.sql"
grep -q 'INSERT INTO public.contact_source_outcome ' "$evidence/contacts.sql"
grep -q 'INSERT INTO public.contact .*Google One' "$evidence/contacts.sql"
if grep -E 'fixture-secret|granted\.' "$evidence/contacts.log" "$evidence/contacts.sql"; then
    echo 'FAIL a source credential was stored or logged'; exit 1
fi
rm -r -- "$evidence"
echo 'PASS source access is journaled by person, destination and outcome, without credentials'
fixture merge
fixture suggestions
fixture carddav
# PRD 0005 CardDAV protocol conformance.
for case in options properties conditions preconditions vcard query copy_move expand acl adversarial; do
    fixture "carddav_$case" || logs
done
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_m PGPASSWORD="$(cat /fixture/second-migration)"
    psql -X -Atq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL' | grep -qx 3
SELECT count(DISTINCT operation) FROM dav_mutation WHERE operation IN ('copy','move-from','move-to');
SQL
echo 'PASS CardDAV COPY and MOVE are journaled in each affected book'

# PRD 0055: complete imports and bounded memory. Only org-second gets the large book, so the suites below keep their data.
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_m PGPASSWORD="$(cat /fixture/second-migration)"
    psql -Xq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL'
INSERT INTO address_book (organization,id,owner,name,access) VALUES
    ('org-second','10000000-0000-4000-8000-00000000000a','bffffa2f-48e8-4113-9d7c-d0c24c34b64e','Large source','private');
INSERT INTO contact (organization,actor,id,name,email,telephone,book_id)
SELECT 'org-second','bffffa2f-48e8-4113-9d7c-d0c24c34b64e',gen_random_uuid(),'Large '||lpad(i::text,4,'0'),
    'large'||i||'@example.invalid','','10000000-0000-4000-8000-00000000000a' FROM generate_series(1,1500) i;
SQL
contacts_alive() {
    [[ "$(docker inspect "$project-contacts" --format '{{.State.Running}} {{.State.OOMKilled}} {{.RestartCount}}')" == "true false 0" ]] || logs
    docker stats --no-stream --format 'Contacts holds {{.MemUsage}} after these imports' "$project-contacts"
}
fixture direct_import_complete || logs
contacts_alive
# Without the connections and listings of the tests above.
docker restart "$project-contacts" >/dev/null
fixture direct_import_fair || logs
# A connection refused because the organization holds too much is recorded as limited, not as a success.
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_r PGPASSWORD="$(cat /fixture/second-runtime)"
    psql -X -Atq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL' | grep -qx limited
SELECT outcome FROM contact_source_access a JOIN contact_source_outcome o ON (o.organization,o.actor,o.access_id)=(a.organization,a.actor,a.id)
WHERE a.organization='org-first' AND a.actor='5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a52' AND a.operation='connect';
SQL
echo 'PASS a connection refused as busy is recorded as limited'
fixture carddav_hostile || logs
contacts_alive

# I-2: large cards near the 200 KiB limit, read with their data by many devices at once, must not exhaust the 128 MiB.
compose exec -T postgres sh -ec 'export PGUSER=fp_contacts_m PGPASSWORD="$(cat /fixture/second-migration)"
    psql -Xq -v ON_ERROR_STOP=1 -d fp_contacts' <<'SQL'
INSERT INTO address_book (organization,id,owner,name,access) VALUES
    ('org-second','10000000-0000-4000-8000-0000000000aa','bffffa2f-48e8-4113-9d7c-d0c24c34b64e','Large cards','private');
INSERT INTO contact (organization,actor,id,name,email,telephone,book_id,profile)
SELECT 'org-second','bffffa2f-48e8-4113-9d7c-d0c24c34b64e',gen_random_uuid(),'Huge '||lpad(i::text,4,'0'),
    'huge'||i||'@example.invalid','','10000000-0000-4000-8000-0000000000aa',
    jsonb_build_object('notes', repeat('n', 190000)) FROM generate_series(1,600) i;
SQL
fixture carddav_memory || logs
fixture carddav_memory_shapes || logs
contacts_alive

# PRD 0017 named address-book sharing.
fixture sharing_manage || logs
fixture sharing_roles || logs
fixture book_delete || logs
fixture sharing_before || logs
# Policy revision 1 removes the group member from the granted group and suspends one grantee's membership.
run_authority install-policy contacts-test org-first 1 /fixture/policy-withdrawn
fixture sharing_after || logs
