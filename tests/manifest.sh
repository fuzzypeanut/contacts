#!/usr/bin/env bash
# Build a throwaway signed Contacts manifest from the current sources, validate it against the platform schema and
# check that Contacts provides recipient lookup and CardDAV through its personal route. The schema comes from
# FP_PLATFORM_DIR, the platform checkout tests/compat.sh fetches.
set -euo pipefail
python=python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
cd "$(dirname "$0")/.."
platform=$(cd "${FP_PLATFORM_DIR:?Set FP_PLATFORM_DIR to a platform checkout, or run bash tests/compat.sh}" && pwd)
dist=${FP_TEST_DIST:?Set FP_TEST_DIST to the built module}
docker run --rm --network bridge -v "$PWD:/contacts:ro" -v "$platform/contracts:/contracts:ro" \
    -v "$dist:/dist:ro" "$python" sh -ec '
    pip install -q --disable-pip-version-check --no-cache-dir --require-hashes -r /contacts/tests/manifest-requirements.lock >/dev/null
    work=$(mktemp -d); mkdir -p "$work/operator" "$work/ca" "$work/packages"
    openssl genpkey -algorithm ED25519 -out "$work/ca/calendar-publisher.key"
    public=$(openssl pkey -in "$work/ca/calendar-publisher.key" -pubout -outform DER | tail -c 32 | base64 | tr "+/" "-_" | tr -d "=")
    printf "{\"org.fuzzypeanut.fixture-key\":{\"publisher\":\"org.fuzzypeanut\",\"namespace\":\"org.fuzzypeanut\",\"status\":\"active\",\"public_key\":\"%s\"}}" "$public" > "$work/trust.json"
    printf "fixture-oci-manifest" > "$work/image"; digest=$(sha256sum "$work/image" | cut -d" " -f1); cp "$work/image" "$work/packages/$digest"
    python -B /contacts/package.py "$work" "localhost/fuzzypeanut-contacts@sha256:$digest" /dist/main.js "$work/trust.json"
    # The release manifest (plugin.json, signed by tools/package.py) must declare exactly what the owner-dev
    # package.py builds; only the image repository and the signature differ.
    python -B /contacts/tools/package.py package --image "ghcr.io/fuzzypeanut/contacts@sha256:$digest" \
        --frontend /dist/main.js --version 1.0.0-dev.30 --key "$work/ca/calendar-publisher.key" \
        --key-id org.fuzzypeanut.fixture-key --out "$work/release"
    openssl pkey -in "$work/ca/calendar-publisher.key" -pubout -out "$work/publisher.pem"
    python -B /contacts/tools/package.py verify --package "$work/release" --public-key "$work/publisher.pem"
    python -B - "$work/operator/contacts-manifest.json" "$work/release/manifest.json" <<PY
import json, sys
from jsonschema import Draft202012Validator
schema = json.load(open("/contracts/plugin-manifest.schema.json"))
manifest = json.load(open(sys.argv[1]))
release = json.load(open(sys.argv[2]))
def comparable(value):
    value = json.loads(json.dumps(value))
    value["integrity"].pop("signature")
    value["services"][0]["image"].pop("repository")
    return value
assert comparable(release) == comparable(manifest), "plugin.json differs from package.py"
print("PASS plugin.json, signed by tools/package.py, declares exactly what package.py builds")
for candidate in (manifest, release):
    errors = sorted(Draft202012Validator(schema, format_checker=Draft202012Validator.FORMAT_CHECKER).iter_errors(candidate), key=lambda e: e.path)
    for error in errors: print("SCHEMA", list(error.path), error.message[:200])
    assert not errors
assert manifest["publisher"] == "org.fuzzypeanut" and manifest["id"].startswith("org.fuzzypeanut.") \
    and "org.example" not in json.dumps(manifest), (manifest["publisher"], manifest["id"])  # PRD 0040 R-12
print("PASS both signed Contacts manifests validate against the platform manifest schema")
assert [(s["id"], s["levels"], s["type"], s.get("rule"), s.get("private", False)) for s in manifest["settings"]] == [
    ("org.fuzzypeanut.contacts.organization-sharing", ["server", "organization"], "boolean", "override", False),
    ("org.fuzzypeanut.contacts.new-contact-book", ["personal"], "text", None, True),
]
assert manifest["settings"][1]["referenceType"] == "org.fuzzypeanut.contacts.address-book"
settings = json.load(open("/contracts/settings/v1.openapi.json"))
paths = json.load(open("/contacts/contacts.openapi.json"))["paths"]
prefix = manifest["registrations"]["routes"][0]["prefix"].rstrip("/")
for path, operations in settings["paths"].items():
    # The diagnostic test route exists only for a setting that declares a test. Contacts declares none.
    if path.startswith("/settings/diagnosis/{member}/test/"):
        assert not any("test" in setting for setting in manifest["settings"])
        continue
    assert set(paths[prefix + path]) == set(operations)
    for verb, operation in operations.items():
        assert operation["operationId"] == paths[prefix + path][verb]["operationId"]
print("PASS Contacts declares organization sharing and the private personal book in both packages")
assert manifest["dependencies"] == [], manifest["dependencies"]
route = manifest["registrations"]["routes"][0]
provided = {c["id"]: c for c in manifest["capabilities"]["provided"]}
assert set(provided) == {manifest["id"] + ".lookup", manifest["id"] + ".carddav"}, provided
carddav = provided[manifest["id"] + ".carddav"]
assert carddav["version"] == "1.0.0" and carddav["route"] == route["id"] and carddav["contract"] == route["contract"], carddav
print("PASS Contacts provides recipient lookup and CardDAV through its personal route and depends on nothing")
# PRD 0042: Contacts owns the contact-actions point and contributes nothing, so it carries no Calendar or Mail code.
points = manifest["registrations"]["extensionPoints"]
assert [(p["id"], p["version"], p["contract"]["path"]) for p in points] == \
    [(manifest["id"] + ".contact-actions", "1.0.0", "/contact-actions.schema.json")], points
contract = json.load(open("/contacts/contact-actions.schema.json"))
assert sorted(contract["properties"]) == ["displayName", "email", "id"] and contract["additionalProperties"] is False
assert not manifest["registrations"].get("contributions"), manifest["registrations"]
print("PASS Contacts declares contact-actions 1.0.0 with its signed contract and contributes no action")
PY'
