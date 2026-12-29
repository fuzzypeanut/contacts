"""Use a disposable real Authorization service and PostgreSQL with synthetic actor proofs."""
import base64
import json
from contextlib import closing
from http.client import HTTPSConnection
from pathlib import Path
import ssl
import subprocess
import sys
import time
from urllib.parse import urlencode, urlsplit
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen
from uuid import uuid4

root = Path("/fixture")
action = "org.fuzzypeanut.contacts.personal"
actor = "bffffa2f-48e8-4113-9d7c-d0c24c34b64e"
other = "46de3c9a-04d8-41ce-a54e-dde67e4dcbac"
# PRD 0017 sharing accounts. `other` stays the unrelated account.
editor = "5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a51"
viewer = "5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a52"
member = "5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a53"
twin_one = "5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a54"
twin_two = "5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a55"
suspended = "5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a56"
foreign = "5b0a6f8e-1c2d-4e3f-8a9b-0c1d2e3f4a57"
team = "contacts-team"
first_org = (actor, other, editor, viewer, member, twin_one, twin_two, suspended)
url = "https://client:8080/api/v1/plugins/org.fuzzypeanut.contacts/contacts"

PRIVILEGES = ('<propfind xmlns="DAV:"><prop><current-user-privilege-set/></prop></propfind>')

def props(inner):
    return ('<propfind xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav" xmlns:A="http://calendarserver.org/ns/">'
            f'<prop>{inner}</prop></propfind>')

def resource(org):
    return dict(organizationId=org, owner="org.fuzzypeanut.contacts", type="platform.route", id="personal",
                capabilityVersion="1.0.0")

def write(name, value):
    (root/name).write_text(value if isinstance(value, str) else json.dumps(value))

def run(*args):
    return subprocess.check_output(args, cwd=root)

# The application's roles are named as the deployment controller names a plugin's: <database>_m and <database>_r.
def role_name(service, role):
    return {"migration": "m", "runtime": "r"}[role] if service == "contacts" else role


def prepare():
    for service, position in (("authorization","first"), ("contacts","second")):
        for role in ("migration", "runtime"):
            password = (root/f"{position}-{role}").read_text().strip()
            write(f"{service}-{role}", f"postgresql://fp_{service}_{role_name(service, role)}:{password}@postgres/fp_{service}?sslrootcert=/fixture/ca.crt")
    run("openssl", "genpkey", "-algorithm", "ED25519", "-out", "issuer.pem")
    run("openssl", "pkey", "-in", "issuer.pem", "-pubout", "-out", "issuer.pub")
    run("openssl", "genpkey", "-algorithm", "ED25519", "-outform", "DER", "-out", "readiness.pk8")
    run("openssl", "pkey", "-inform", "DER", "-in", "readiness.pk8", "-pubout", "-out", "readiness.pub")
    run("openssl", "genpkey", "-algorithm", "ED25519", "-out", "sharing-identity.key")
    (root/"sharing-cursor.key").write_bytes(__import__("os").urandom(32))
    workload = "fp.workload." + "0"*64
    write("trust", {"fixture-issuer": {"public_key_file":"/run/fp/issuer.pub","scopes":["authorization:check"]},
        workload: {"public_key_file":"/run/fp/readiness.pub","scopes":["authorization:sharing-directory"]}})
    admin_actions = ["platform.settings.server.manage","platform.settings.organization.manage","platform.settings.diagnose"]
    write("ceiling", {"allow":[action,*admin_actions]})
    # The same actor has the same route permission in every organization. Only org-first has the sharing accounts.
    def policy(org, accounts):
        return dict(organization={"allow":[action]}, groups={},
            members={who:{"scopes":{"allow":[action]}} for who in accounts},
            entitlements=[dict(actorId=who, action=action, effect="allow", resource=resource(org)) for who in accounts])
    write("policy-org-second", policy("org-second", (actor, other, editor, foreign)))
    write("policy-org-legacy", policy("org-legacy", (actor, other)))
    first = policy("org-first", first_org)
    first["organization"]["allow"].extend(admin_actions)
    first["members"][actor]["scopes"]["allow"].extend(admin_actions)
    org_resource = dict(organizationId="org-first", owner="fp.authorization", type="platform.organization",
                        id="org-first", capabilityVersion="1.0.0")
    first["entitlements"].extend(dict(actorId=actor,action=name,effect="allow",resource=org_resource)
                                 for name in admin_actions)
    first["groups"][team] = {}
    first["members"][member]["groupIds"] = [team]
    first["sharing_directory"] = {"visibleAccounts": list(first_org), "visibleGroups": {team: "Contacts team"}}
    write("policy-org-first", first)
    # Revision 1: the member leaves the group and the suspended account loses organization membership.
    first["members"][member]["groupIds"] = []
    del first["members"][suspended]
    first["entitlements"] = [e for e in first["entitlements"] if e["actorId"] != suspended]
    first["sharing_directory"]["visibleAccounts"].remove(suspended)
    write("policy-withdrawn", first)
    write("identity-names.json", {actor:"Contacts owner", other:"Unrelated person", editor:"Erin Editor",
        viewer:"Victor Viewer", member:"Morgan Member", twin_one:"Sam Fixture", twin_two:"Sam Fixture",
        suspended:"Suspended Person", foreign:"Foreign Fixture"})
    route = resource("org-first")
    write("group-admission.json", [dict(organizationId="org-first", action=action, resource=route, groupIds=[team])])
    write("sharing-admission.json", [dict(issuer=workload, route=route, action=action, resourceType="address-book",
        groupIds=[team])])
    write("gateway-ca.crt", (root/"ca.crt").read_text())
    write("application.json", dict(databaseUrl=(root/"contacts-runtime").read_text(),
            authorizationOrigin="https://fp-client:8443", workloadIdentity="fp.workload."+"0"*64))
    return

def encoded(value):
    return base64.urlsafe_b64encode(value).decode().rstrip("=")

def token(org, who, **extra):
    now = int(time.time())
    header = encoded(b'{"alg":"EdDSA","typ":"JWT"}')
    claims = encoded(json.dumps(dict(iss="fixture-issuer", aud="fp.authorization", sub=who, scope="authorization:check",
        iat=now, nbf=now, exp=now+5, jti=str(uuid4()), organization_id=org, action=action,
        resource_owner="org.fuzzypeanut.contacts",resource_type="platform.route",resource_id="personal",
        capability_version="1.0.0", **extra)).encode())
    payload = f"{header}.{claims}"
    from tempfile import NamedTemporaryFile
    with NamedTemporaryFile(dir=root) as message:
        message.write(payload.encode())
        message.flush()
        signed = run("openssl","pkeyutl","-sign","-rawin","-inkey","issuer.pem","-in",message.name)
    return payload + "." + encoded(signed)

def request(method="GET", id=None, fields=None, revision=None, key=None, org="org-first", who=actor, expected=200, params=None, path="contacts", bearer=None, started=None, extra_headers=None, timeout=5):
    tls = ssl.create_default_context(cafile=root/"ca.crt")
    tls.load_cert_chain(root/"tls.crt",root/"tls.key")
    headers = {"Authorization":"Bearer "+(bearer or token(org, who)),"Content-Type":"application/json"}
    headers.update(extra_headers or {})
    if method != "GET":
        headers["Idempotency-Key"] = key or str(uuid4())
    if revision is not None:
        headers["If-Match"] = f'"{revision}"'
    query = dict(params or {})
    if id: query["id"] = id
    target = url.rsplit("/",1)[0] + "/" + path + ("?"+urlencode(query) if query else "")
    if started is not None:
        started.append(time.monotonic())
    try:
        answer = urlopen(Request(target, method=method, headers=headers,
                                 data=json.dumps(fields).encode() if fields else None), context=tls, timeout=timeout)
    except HTTPError as error:
        answer = error
    with answer:
        assert answer.status == expected, (method, answer.status, expected)
        body = json.load(answer)
    # tests/settings_wire.py checks these exchanges against the platform's settings v1 contract. The optional
    # projections requested by header are not part of the pinned contract.
    if path.startswith("settings/") and expected in (200, 409) and not extra_headers:
        with open(root/"settings-wire.jsonl","a") as wire:
            wire.write(json.dumps(dict(method=method.lower(), path=path, status=expected, request=fields, response=body))+"\n")
    return body

def wait_for_contacts():
    for _ in range(30):
        try:
            return request()
        except (URLError, AssertionError):
            time.sleep(1)
    raise AssertionError("Contacts did not become ready")

def test():
    assert wait_for_contacts()["items"] == []
    fields = dict(name="Sample Person",email="sample@example.invalid",telephone="+1 555 0100")
    profile = dict(givenName="Sample", familyName="Person", organization="Fixture Cooperative",
        title="Researcher", notes="First line\nSecond line",
        emails=[dict(label="work",value="extra@example.invalid")],
        phones=[dict(label="mobile",value="+1 555 0109")],
        addresses=[dict(label="home",value="10 Fixture Road\nSample City")],
        photo=base64.b64encode(bytes([15,30,60])*(128*128)).decode())
    request("POST", fields={**fields,"profile":{**profile,"emails":[{"label":"invalid","value":"x@example.invalid"}]}}, expected=400)
    request("POST", fields={**fields,"profile":{**profile,"photo":"AAAA"}}, expected=400)
    key = str(uuid4())
    created = request("POST", fields={**fields,"profile":profile}, key=key, expected=201)
    id = created["id"]
    assert request("POST", fields={**fields,"profile":profile}, key=key, expected=201) == created
    request("POST", fields={**fields,"name":"Changed replay"}, key=key, expected=409)
    assert request(id=id)["email"] == fields["email"]
    assert request(id=id)["profile"] == profile
    assert [row["id"] for row in request(params={"q":"extra@example.invalid"})["items"]] == [id]
    assert [row["id"] for row in request(params={"q":"Fixture Cooperative"})["items"]] == [id]
    assert request(params={"q":"Fixture Cooperative"}, org="org-second")["items"] == []
    assert request(org="org-second")["items"] == []
    request(id=id, org="org-second", expected=404)
    request(id=id, who=other, expected=404)
    request("PUT", id, fields, 1, org="org-second", expected=404)
    request("DELETE", id, revision=1, who=other, expected=404)
    edited = request("PUT", id, {**fields,"telephone":"+1 555 0101"}, 1)
    assert edited["revision"] == 2
    assert request(id=id)["profile"] == profile
    request("PUT", id, fields, 1, expected=412)
    request("DELETE", id, revision=2)
    request(id=id, expected=404)
    replacement = request("POST", fields=fields, expected=201)
    write("persistent-id", replacement["id"])
    print("PASS Contacts CRUD, exact retry, altered retry, optimistic concurrency and tenant and actor isolation")

def browsing():
    query = {"q":"synthetic person", "sort":"name"}
    first = request(params=query)
    assert len(first["items"]) == 50 and first["nextCursor"]
    cursor = first["nextCursor"]
    second = request(params={**query,"cursor":cursor})
    assert first["items"][-1]["name"] < second["items"][0]["name"]
    assert len({row["id"] for row in first["items"] + second["items"]}) == 100
    request(params={**query,"cursor":cursor}, who=other, expected=400)
    request(params={**query,"cursor":cursor}, org="org-second", expected=400)
    request(params={**query,"cursor":cursor,"sort":"name-desc"}, expected=400)
    request(params={"q":"other","cursor":cursor}, expected=400)
    assert request(params={"q":"%_"})["items"] == []
    assert [row["email"] for row in request(params={"q":"member25000@example.invalid"})["items"]] == ["member25000@example.invalid"]
    assert [row["telephone"] for row in request(params={"q":"55025000"})["items"]] == ["55025000"]
    recent = request(params={**query,"sort":"recent"})
    assert len(recent["items"]) == 50 and recent["nextCursor"]
    recent_next = request(params={**query,"sort":"recent","cursor":recent["nextCursor"]})
    assert not {r["id"] for r in recent["items"]} & {r["id"] for r in recent_next["items"]}
    reverse = request(params={**query,"sort":"name-desc"})
    assert reverse["items"][0]["name"] == "Synthetic Person 25000"

    from concurrent.futures import ThreadPoolExecutor
    from http.client import HTTPSConnection
    from threading import Barrier
    contacts_tls = ssl.create_default_context(cafile=root/"ca.crt")
    contacts_tls.load_cert_chain(root/"tls.crt", root/"tls.key")
    authority_tls = ssl.create_default_context(cafile=root/"ca.crt")
    rounds, width = 5, 8
    barrier = Barrier(width)

    def timed(host, port, context, method, path, headers, body=None):
        # One fresh connection per request: TCP and TLS setup, then the server's full response.
        started = time.monotonic()
        connection = HTTPSConnection(host, port, context=context, timeout=5)
        connection.connect()
        connected = time.monotonic()
        connection.request(method, path, body=body, headers=headers)
        response = connection.getresponse()
        data = response.read()
        finished = time.monotonic()
        connection.close()
        assert response.status == 200, (path, response.status, data[:200])
        return (finished - started) * 1000, (connected - started) * 1000, (finished - connected) * 1000, data

    def probe(index):
        # Sign the synthetic proof (an openssl subprocess) and wait for the whole round before timing,
        # so no signing runs inside any timed interval and every round is exactly eight concurrent requests.
        query = {"q":"member25000@example.invalid"} if index % 2 else {"sort":"name-desc"}
        proof = token("org-first", actor)
        barrier.wait()
        total, setup, server, data = timed("client", 8080, contacts_tls, "GET",
            "/api/v1/plugins/org.fuzzypeanut.contacts/contacts?" + urlencode(query), {"Authorization":"Bearer " + proof})
        assert json.loads(data)["items"]
        return total, setup, server

    def authority(index):
        proof = token("org-first", actor)
        body = json.dumps(dict(organizationId="org-first", action=action, resource=resource("org-first"))).encode()
        barrier.wait()
        return timed("fp-client", 8443, authority_tls, "POST", "/api/v1/authorization/check", body=body,
                     headers={"Authorization":"Bearer " + proof, "Content-Type":"application/json"})[:3]

    def percentile(values, index):
        return sorted(values)[index]

    with ThreadPoolExecutor(max_workers=width) as pool:
        samples = list(pool.map(probe, range(rounds * width)))
        checks = list(pool.map(authority, range(rounds * width)))
    timings = sorted(total for total, _, _ in samples)
    p95 = 37
    print(f"MEASURE Contacts 25,000 records, 40 mixed requests, 8 concurrent, p95 {timings[p95]:.1f} ms, max {timings[-1]:.1f} ms; "
          f"p95 TCP+TLS {percentile([s for _, s, _ in samples], p95):.1f} ms, "
          f"p95 response {percentile([r for _, _, r in samples], p95):.1f} ms; "
          f"direct Authorization check p95 {percentile([t for t, _, _ in checks], p95):.1f} ms "
          f"(response {percentile([r for _, _, r in checks], p95):.1f} ms)")
    assert timings[p95] < 2000 and timings[-1] < 4000
    print("PASS Contacts search, both sorting directions, bounded keyset pages and cursor scope")

def books():
    data = dict(name="Fixture team book",access="private")
    key = str(uuid4())
    book = request("POST",fields=data,key=key,path="books",expected=201)
    assert request("POST",fields=data,key=key,path="books",expected=201) == book
    id = book["id"]
    scope = {"book":id}
    assert request(path="books",who=other)["items"] == []
    request(params=scope,who=other,expected=404)
    request(params=scope,org="org-second",expected=404)
    fields = dict(name="Shared Fixture",email="shared@example.invalid",telephone="")
    contact = request("POST",fields=fields,params=scope,expected=201)
    request(id=contact["id"],expected=404)
    request("PUT",id,{"name":data["name"],"access":"view"},revision=1,path="books")
    assert not request(path="books",who=other)["items"][0]["owned"]
    assert request(id=contact["id"],params=scope,who=other)["name"] == fields["name"]
    request("POST",fields=fields,params=scope,who=other,expected=403)
    # A visible non-owner is refused (PRD 0017 AC4); before named sharing this was 404.
    request("PUT",id,data,revision=2,path="books",who=other,expected=403)
    assert not request(path="books",who=other)["items"][0]["owned"] and request(path="books",who=other)["items"][0]["role"] == "view"
    request("PUT",id,{"name":data["name"],"access":"edit"},revision=2,path="books")
    request("PUT",contact["id"],{**fields,"name":"Shared Edited"},revision=1,params=scope,who=other)
    assert request(id=contact["id"],params=scope)["name"] == "Shared Edited"
    request("PUT",id,data,revision=1,path="books",expected=412)
    request("PUT",id,data,revision=3,path="books")
    request(id=contact["id"],params=scope,who=other,expected=404)
    assert request(path="books",who=other)["items"] == []
    print("PASS private and shared address books, reader/editor permissions, immediate withdrawal and tenant isolation")

def bulk():
    fields = dict(name="Bulk member",email="",telephone="",groups=["Work team"],labels=["Callback"])
    member = request("POST", fields={**fields, "groups":["Work team","Outreach"]}, expected=201)
    assert "Outreach" in request(path="categories", params={"kind":"group","q":"reach"})["items"]
    assert "Outreach" not in request(path="categories", params={"kind":"group","q":"reach"}, who=other)["items"]
    assert "Outreach" not in request(path="categories", params={"kind":"group","q":"reach"}, org="org-second")["items"]
    matching = request(params={"groups":"Work team,Outreach","labels":"Callback"})
    assert [contact["id"] for contact in matching["items"]] == [member["id"]]
    request(params={"group":"Work team","groups":"Outreach"}, expected=400)
    request("DELETE", id=member["id"], revision=member["revision"])
    first = request("POST",fields=fields,expected=201)
    second = request("POST",fields={**fields,"name":"Bulk second"},expected=201)
    payload = {"selection":[first,second],"operation":{"action":"addLabel","name":"Follow-up"}}
    request("POST",fields=payload,path="bulk",who=other,expected=404)
    request("POST",fields={**payload,"selection":[first,{**second,"revision":2}]},path="bulk",expected=412)
    assert request(id=first["id"])["labels"] == ["Callback"]
    key = str(uuid4())
    assert request("POST",fields=payload,path="bulk",key=key) == {"affected":2}
    assert request("POST",fields={**payload,"selection":[second,first]},path="bulk",key=key) == {"affected":2}
    request("POST",fields={**payload,"operation":{"action":"delete"}},path="bulk",key=key,expected=409)
    result = request(params={"group":"Work team","label":"Follow-up"})
    assert {row["id"] for row in result["items"]} == {first["id"],second["id"]}
    assert request(params={"group":"Work team"},org="org-second")["items"] == []
    new_rows = [{"id":row["id"],"revision":row["revision"]} for row in result["items"]]
    assert request("POST",fields={"selection":new_rows,"operation":{"action":"delete"}},path="bulk") == {"affected":2}
    print("PASS group and label filtering, atomic stale-revision denial, bulk replay and deletion")

def exchange():
    params = {"format":"csv"}
    text = "name,email,telephone,notes\r\nCSV Fixture,csv@example.invalid,+1 555 0142,Call next week\r\n"
    preview = request("POST",fields={"text":text},path="import",params=params)
    assert preview["count"] == 1 and not preview["possibleDuplicates"]
    key = str(uuid4())
    confirm = {"text":text,"confirmation":preview["confirmation"]}
    request("POST",fields=confirm,path="import",params=params,who=other,key=key,expected=409)
    assert request("POST",fields=confirm,path="import",params=params,key=key) == {"affected":1}
    assert request("POST",fields=confirm,path="import",params=params,key=key) == {"affected":1}
    assert request("POST",fields={"text":text},path="import",params=params)["possibleDuplicates"] == ["CSV Fixture"]
    assert request(params={"q":"csv@example.invalid"})["items"][0]["telephone"] == "+1 555 0142"
    args = {"format":"vcard"}
    card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Card Fixture\r\nN:Fixture;Card;;;\r\nEMAIL;TYPE=WORK:card@example.invalid\r\nEND:VCARD\r\n"
    preview = request("POST",fields={"text":card},path="import",params=args)
    assert request("POST",fields={"text":card,"confirmation":preview["confirmation"]},path="import",params=args) == {"affected":1}
    request("POST",fields={"text":"invalid input"},path="import",params=args,expected=400)
    books = request("POST",fields={"name":"Exchange fixture","access":"private"},path="books",expected=201)
    target = {"format":"vcard","book":books["id"]}
    request(path="export",params=target,who=other,expected=404)
    name = request("POST",fields={"name":"Export Fixture","email":"export@example.invalid","telephone":"+1 555 0143"},params={"book":books["id"]},expected=201)
    exported = request(path="export",params=target)
    assert exported["next"] is None and "FN:Export Fixture" in exported["text"]
    assert "CSV Fixture" not in exported["text"]
    csv = request(path="export",params={**target,"format":"csv"})
    assert "'+1 555 0143" in csv["text"]
    assert request("POST",fields={"text":csv["text"]},path="import",params={**target,"format":"csv"})["count"] == 1
    print("PASS CSV and vCard preview, scoped confirmation, idempotency, export safety and cross-book denial")

def merge():
    base = dict(name="Duplicate Fixture",email="duplicate@example.invalid",telephone="+1 555 0150",labels=["First"])
    first = request("POST",fields=base,expected=201)
    other_fields = {**base,"telephone":"+1 555 0151","labels":["Second"],"profile":{"notes":"Additional notes"}}
    second = request("POST",fields=other_fields,expected=201)
    candidates = request(path="duplicates")["pairs"]
    assert any({row["id"] for row in pair} == {first["id"],second["id"]} for pair in candidates)
    assert request(path="duplicates",who=other)["pairs"] == []
    choice = dict(survivor=first["id"],survivorRevision=1,duplicate=second["id"],duplicateRevision=1,
        takeFromDuplicate=["telephone","profile"])
    request("POST",fields=choice,path="merge",org="org-second",expected=404)
    request("POST",fields={**choice,"duplicateRevision":2},path="merge",expected=412)
    key = str(uuid4())
    result = request("POST",fields=choice,path="merge",key=key)
    assert result == {"id":first["id"],"revision":2}
    assert request("POST",fields=choice,path="merge",key=key) == result
    request("POST",fields={**choice,"takeFromDuplicate":[]},path="merge",key=key,expected=409)
    historical = request(id=second["id"])
    assert historical["id"] == first["id"] and historical["telephone"] == other_fields["telephone"]
    assert set(historical["labels"]) == {"First","Second"} and historical["profile"]["notes"] == "Additional notes"
    request(id=second["id"],who=other,expected=404)
    assert not any(second["id"] in [row["id"] for row in pair] for pair in request(path="duplicates")["pairs"])
    print("PASS duplicate discovery, field choices, atomic merge, stable history and isolation")

def suggestions():
    item = request("POST",fields=dict(name="Recipient Fixture",email="personal@example.invalid",telephone="",
        profile={"notes":"Private metadata","emails":[{"label":"work","value":"recipient-work@example.invalid"}]}),expected=201)
    assert request(path="suggestions",params={"q":"recipient-work"})["items"] == [
        {"contactId":item["id"],"name":"Recipient Fixture","email":"recipient-work@example.invalid"}]
    assert request(path="suggestions",params={"q":"recipient"},who=other)["items"] == []
    assert request(path="suggestions",params={"q":"recipient"},org="org-second")["items"] == []
    request(path="suggestions",params={"q":"r"},expected=400)
    book = request("POST",fields={"name":"Recipient share","access":"view"},path="books",expected=201)
    scope = {"book":book["id"]}
    request("POST",fields={"name":"Shared recipient","email":"shared-recipient@example.invalid","telephone":""},
            params=scope,expected=201)
    assert len(request(path="suggestions",params={**scope,"q":"receiver"},who=other)["items"]) == 0
    assert len(request(path="suggestions",params={**scope,"q":"recipient"},who=other)["items"]) == 1
    request("PUT",id=book["id"],fields={"name":"Recipient share","access":"private"},revision=1,path="books")
    request(path="suggestions",params={**scope,"q":"recipient"},who=other,expected=404)
    print("PASS recipient suggestion data minimization, scope denial and sharing revocation")

def settings_admin():
    setting = "org.fuzzypeanut.contacts.organization-sharing"
    book_setting = "org.fuzzypeanut.contacts.new-contact-book"
    server, organization = "settings/server", "settings/organization"
    def admin(path, fields=None, expected=200, who=actor, headers=None):
        return request("PUT" if fields else "GET", path=path, fields=fields, expected=expected, who=who,
                       bearer=token("org-first",who,delegated_by="admin-gateway"), extra_headers=headers)
    def change(value, revision=0, locked=False):
        layer = {"value":value,"locked":locked} if value is not None else None
        return {"requestId":str(uuid4()), "revision":revision, "values":{setting:layer}}
    def create(access, expected=201):
        book = request("POST", path="books", fields={"name":"Sharing fixture", "access":access}, expected=expected)
        if expected == 403:
            assert book["code"] == "ORGANIZATION_SHARING_OFF", book
        return book
    def effective():
        return request(path="settings/effective")["values"][setting]
    diagnose = "settings/diagnosis/" + editor
    count = "books/organization-count"
    for path in (server, organization, diagnose, count):
        request(path=path, expected=403)
        admin(path, expected=403, who=other)
    admin("settings/diagnosis/" + foreign, expected=403)
    assert admin(server) == admin(organization) == {"revision":0, "values":{}}
    # No level has set it: the built-in default, with no source, in both effective and diagnostic responses.
    default = {"value":True,"source":None,"locked":False}
    assert effective() == default
    assert admin(diagnose) == {"values":{book_setting:{"private":True,"set":False}, setting:default}}
    before = admin(count)["count"]
    retained = create("view")
    private = create("private")
    off = change(False)
    saved = time.monotonic()
    assert admin(server, off)["revision"] == 1
    create("edit", 403)
    assert effective() == {"value":False,"source":"server","locked":False}
    assert time.monotonic() - saved <= 5
    assert admin(server, change(True), 409) == {"code":"STALE_REVISION"}
    request("PUT", path=server, fields=off, expected=403)
    create("edit", 403)
    request("PUT",private["id"],{"name":"Changed","access":"view"},revision=1,path="books",expected=403)
    assert admin(count)["count"] == before + 1
    metadata = {"X-FP-Include-Inherited":"server","X-FP-Include-Shared-Books":"count"}
    assert admin(organization,headers=metadata) == {"revision":0, "values":{}, "existingSharedBooks":before+1,
        "inherited":{setting:{"value":False,"locked":False}}}
    assert admin(organization) == {"revision":0, "values":{}}
    assert admin(server,headers=metadata) == admin(server)
    admin(organization,who=other,headers=metadata,expected=403)
    assert visible(other)[retained["id"]]["role"] == "view"
    request("PUT",retained["id"],{"name":"Retained","access":"view"},revision=1,path="books")
    request("PUT",retained["id"],{"name":"Retained","access":"edit"},revision=2,path="books",expected=403)
    admin(organization, change(True,locked=True), 400)
    assert admin(organization, change(True), headers=metadata) == {"revision":1,"values":{setting:{"value":True,"locked":False}}}
    assert effective() == {"value":True,"source":"organization","locked":False}
    # The server value applies to every organization, the organization value only to its own.
    assert request(path="settings/effective",org="org-second")["values"][setting] == \
        {"value":False,"source":"server","locked":False}
    shared = create("edit")
    admin(server,change(False,1,True))
    assert admin(server,off)["revision"] == 1
    admin(organization,change(True,1),403)
    create("view",403)
    assert visible(other)[shared["id"]]["role"] == "edit"
    # Unlocking applies the organization's stored value again.
    admin(server,change(False,2))
    assert effective() == {"value":True,"source":"organization","locked":False}
    request("DELETE", create("view")["id"], revision=1, path="books")
    admin(server,change(True,3))
    admin(organization,change(False,1))
    create("view",403)
    admin(server,change(True,4,True))
    assert effective() == {"value":True,"source":"server","locked":True}
    last = create("view")
    admin(server,change(True,5))
    assert effective() == {"value":False,"source":"organization","locked":False}
    create("view",403)
    admin(server,change(None,6))
    create("view",403)
    secret = request("POST",path="books",who=editor,fields={"name":"Private choice","access":"private"},expected=201)
    def choose(book):
        revision = request(path="settings/personal",who=editor)["revision"]
        request("PUT",path="settings/personal",who=editor,fields={"revision":revision,"requestId":str(uuid4()),
            "values":{book_setting:book}})
    choose(secret["id"])
    assert admin(diagnose) == {"values":{book_setting:{"private":True,"set":True},
        setting:{"value":False,"locked":False,"source":"organization"}}}
    choose(None)
    assert admin(diagnose)["values"][book_setting] == {"private":True,"set":False}
    admin(organization,change(None,2))
    assert effective() == default and admin(diagnose)["values"][setting] == default
    for book in (shared, last, private, retained):
        request("DELETE", book["id"], revision=2 if book==retained else 1, path="books")
    request("DELETE",secret["id"], revision=1, path="books",who=editor)
    print("PASS server and organization overrides, lock restoration, retained shares, admin permissions and private diagnosis")


def personal_book():
    personal = "settings/personal"
    setting = "org.fuzzypeanut.contacts.new-contact-book"
    def write(value, revision=0):
        return {"revision":revision, "requestId":str(uuid4()), "values":{setting:value}}
    def save(fields, expected=200):
        return request("PUT", path=personal, fields=fields, who=editor, expected=expected)
    def effective():
        return request(path="settings/effective", who=editor)["values"][setting]

    empty = {"revision":0, "values":{}}
    assert request(path=personal, who=editor) == empty and effective() is None
    book = request("POST", fields={"name":"Preferred destination","access":"private"}, path="books", expected=201)
    target = book["id"]
    choose = write(target)
    save(choose, 403)
    save(write("unknown"), 400)
    save({**choose,"values":{}}, 400)
    save({**choose,"values":{"unknown":target}}, 400)
    save({**choose,"values":{setting:False}}, 400)
    share(target, 0, granteeId=editor, role="edit")
    chosen = {"revision":1,"values":{setting:target}}
    saved = time.monotonic()
    assert save(choose) == chosen
    assert effective() == {"value":target, "source":"personal"}
    assert time.monotonic() - saved <= 5
    print("PASS saved server and personal settings apply to the next requests within five seconds")
    assert request(path=personal, who=editor) == chosen
    assert request(path=personal) == empty
    assert request(path=personal, who=editor, org="org-second") == empty
    assert save(write(None), 409) == {"code":"STALE_REVISION"}
    assert save({**choose,"values":{setting:None}},409) == {"code":"REQUEST_ID_REUSED"}
    assert save(write(None,1)) == {"revision":2, "values":{}}
    assert save(choose) == chosen and effective() is None
    again = write(target,2)
    assert save(again)["revision"] == 3
    share(target, 1, granteeId=editor, role="view")
    assert effective() is None
    save(again,403)
    request("DELETE", id=target, path="books", revision=book["revision"])
    assert effective() is None
    save(again,403)
    assert save(write(None,3)) == {"revision":4,"values":{}}
    print("PASS personal book scoping, replay, revoked access, deletion fallback and reset")


def guided_import():
    book = request("POST", fields={"name":"Migration fixture","access":"private"}, path="books", expected=201)
    csv_scope = {"book":book["id"],"format":"csv"}
    incoming = {"text":'First Name,Last Name,E-mail Address\nAda,Example,ada@example.invalid\n'}
    inspected = request("POST", path="import", params=csv_scope, fields={**incoming,"inspect":True})
    assert inspected["columns"] == ["First Name","Last Name","E-mail Address"]
    mapping = {"given_name":0,"family_name":1,"email":2}
    mapped = {**incoming,"mapping":mapping,"skip_duplicates":True}
    preview = request("POST", path="import", params=csv_scope, fields=mapped)
    assert preview["rows"][0]["name"] == "Ada Example"
    request("POST", path="import", params=csv_scope, fields=mapped, org="org-second", expected=404)
    confirmed = {**mapped,"confirmation":preview["confirmation"]}
    request("POST", path="import", params=csv_scope, fields={**confirmed,"skip_duplicates":False}, expected=409)
    assert request("POST", path="import", params=csv_scope, fields=confirmed)["affected"] == 1
    repeated = request("POST", path="import", params=csv_scope, fields=mapped)
    assert repeated["possibleDuplicates"] == ["Ada Example"]
    assert request("POST", path="import", params=csv_scope, fields={**mapped,"confirmation":repeated["confirmation"]})["affected"] == 0
    vc_scope = {**csv_scope,"format":"vcard"}
    vcard = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:portable-source-id\r\nFN:Portable Source\r\nEND:VCARD\r\n"

    def add_vcard(text):
        preview = request("POST", path="import", params=vc_scope, fields={"text":text})
        result = request("POST", path="import", params=vc_scope, fields={"text":text,"confirmation":preview["confirmation"]})
        return preview, result

    assert add_vcard(vcard)[1]["affected"] == 1
    repeated, result = add_vcard(vcard.replace("Portable Source","Renamed Source"))
    assert repeated["knownSources"] == 1 and result["affected"] == 0
    assert repeated["rows"][0]["sourceChanged"] is True
    same, result = add_vcard(vcard)
    assert same["rows"][0]["sourceChanged"] is False and result["affected"] == 0
    profile_change, result = add_vcard(vcard.replace("END:VCARD", "NOTE:New note\r\nEND:VCARD"))
    assert profile_change["rows"][0]["sourceChanged"] is True and result["affected"] == 0
    skipped = vcard.replace("portable-source-id", "batch-id").replace("Portable Source", "Ada Example")
    kept = skipped.replace("Ada Example", "New Batch Contact")
    review = request("POST", path="import", params=vc_scope,
                     fields={"text":skipped + kept + kept + skipped, "skip_duplicates":True})
    assert [r["sourceChanged"] for r in review["rows"]] == [None, None, False, True]
    assert "UID:portable-source-id\r\n" in request(path="export",params=vc_scope)["text"]
    # Earlier rows count only if the selected policy actually inserts them.
    batch = {"text":"name,email\nFirst One,one@example.invalid\nFIRST ONE,two@example.invalid\n"
                    "Second Two,TWO@example.invalid\nThird Three,one@example.invalid\n"
                    "Fourth Four,\nFifth Five,\n","skip_duplicates":True}
    skip = request("POST", path="import", params=csv_scope, fields=batch)
    assert skip["possibleDuplicates"] == ["FIRST ONE","Third Three"]
    keep = request("POST", path="import", params=csv_scope, fields={**batch,"skip_duplicates":False})
    assert keep["possibleDuplicates"] == ["FIRST ONE","Second Two","Third Three"]
    assert request("POST", path="import", params=csv_scope,
                   fields={**batch,"confirmation":skip["confirmation"]}) == {"affected":4}
    print("PASS mapped CSV, same-batch duplicates, policy-dependent preview and retained vCard source UID")

    # A changed source replay cannot overwrite a local edit. Reusing a source ID in
    # another book is independent, and a revoked editor cannot commit or replay.
    second = request("POST", fields={"name":"Second migration","access":"private"}, path="books", expected=201)
    share(second["id"], 0, granteeId=editor, role="edit")
    target = {"book":second["id"],"format":"vcard"}
    batch = {"text":vcard + vcard.replace("Portable Source","Later Source")}
    preview = request("POST", path="import", params=target, fields=batch, who=editor)
    assert preview["knownSources"] == 1
    assert [row["existingSource"] for row in preview["rows"]] == [False,True]
    confirmed = {**batch,"confirmation":preview["confirmation"]}
    key = str(uuid4())
    assert request("POST", path="import", params=target, fields=confirmed, who=editor, key=key) == {"affected":1}
    scope = {"book":second["id"]}
    imported, = request(params=scope)["items"]
    assert imported["name"] == "Portable Source"
    request("PUT", imported["id"], dict(name="Local edit", email="", telephone=""), imported["revision"], params=scope)
    changed = {"text":vcard.replace("Portable Source","Changed Source")}
    new = request("POST", path="import", params=target, fields=changed, who=editor)
    assert new["knownSources"] == 1
    assert new["rows"][0]["sourceChanged"] is True
    unchanged = request("POST", path="import", params=target, fields={"text":vcard}, who=editor)
    assert unchanged["rows"][0]["sourceChanged"] is False
    changed["confirmation"] = new["confirmation"]
    request("POST", path="import", params=target, fields=changed, who=editor, key=key, expected=409)
    assert request("POST", path="import", params=target, fields=changed, who=editor) == {"affected":0}
    pending = {"text":card("new-source","Pending")}
    pending["confirmation"] = request("POST", path="import", params=target, fields=pending, who=editor)["confirmation"]
    share(second["id"], 1, granteeId=editor, role="view")
    request("POST", path="import", params=target, fields=pending, who=editor, expected=403)
    request("POST", path="import", params=target, fields=confirmed, who=editor, key=key, expected=403)
    assert [item["name"] for item in request(params=scope)["items"]] == ["Local edit"]
    print("PASS scoped source IDs, local edits, changed replay conflict, revoked confirmation and replay")


def gallery():
    primary = base64.b64encode(bytes([21,48,93])*128*128).decode()
    extra = base64.b64encode(bytes([128,93,27])*128*128).decode()
    fields = dict(name="Photo fixture", email="", telephone="", profile={"photo":primary})
    first = request("POST", fields=fields, expected=201)
    assert request(id=first["id"])["profile"]["photo"] == primary
    assert request(id=first["id"])["gallery"] is None
    content = {"primaryCaption":"Contact portrait", "additional":[{"pixels":extra,"caption":"At work"}]}
    updated = request("PUT", id=first["id"], revision=first["revision"], fields={**fields,"gallery":content})
    saved = request(id=first["id"])
    assert saved["profile"]["photo"] == primary and saved["gallery"] == content
    request("PUT", id=first["id"], revision=updated["revision"],
            fields={**fields,"gallery":{**content,"additional":[{"pixels":"bad","caption":""}]}}, expected=400)
    request(id=first["id"], who=other, expected=404)
    assert "gallery" not in request(params={"q":"Photo fixture"})["items"][0]
    book = request(path="export", params={"format":"vcard"})["text"]
    card = next(card for card in book.split("END:VCARD") if "FN:Photo fixture\r\n" in card)
    photos = [line for line in card.replace("\r\n ", "").splitlines() if line.startswith("PHOTO;")]
    assert len(photos) == 1 and base64.b64decode(photos[0].split(":",1)[1]).startswith(b"\x89PNG\r\n\x1a\n")
    request("DELETE", id=first["id"], revision=updated["revision"])
    print("PASS legacy primary photo, gallery storage and validation, scoped reads and single-image vCard export")


def carddav():
    from xml.etree import ElementTree as ET
    tls = ssl.create_default_context(cafile=root/"ca.crt")
    tls.load_cert_chain(root/"tls.crt",root/"tls.key")
    book = "books/personal/"
    public_book = "/dav/carddav/" + book

    def dav(method, path, data=None, expected=207, who=actor, books=("personal",), **headers):
        headers["Authorization"] = "Bearer " + token("org-first", who,
            device_protocol="carddav", device_books=books)
        if method == "PUT" and data is not None:
            headers.setdefault("Content-Type", "text/vcard; charset=utf-8")
        suffix = path if path == "/contacts" else "/dav/" + path
        try:
            response = urlopen(Request(url.rsplit("/",1)[0] + suffix, method=method,
                data=data.encode() if data is not None else None, headers=headers), context=tls)
        except HTTPError as error:
            response = error
        with response:
            assert response.code == expected, (method, response.code, expected, response.read())
            return response.headers, response.read()

    assert public_book.encode() in dav("PROPFIND", "books/", Depth="1")[1]
    principal = ET.fromstring(dav("PROPFIND", "principal/", props("<resourcetype/><principal-URL/>"), Depth="0")[1])
    assert principal.find(".//{DAV:}resourcetype/{DAV:}principal") is not None
    assert principal.findtext(".//{DAV:}principal-URL/{DAV:}href") == "/dav/carddav/principal/"
    shared = request("POST", fields={"name":"DAV sharing probe","access":"view"}, path="books", expected=201)
    shared_path = f"books/{shared['id']}/"
    def can_write(who):
        _, body = dav("PROPFIND", shared_path, PRIVILEGES, who=who, books=[shared["id"]], Depth="0")
        return ET.fromstring(body).find(".//{DAV:}current-user-privilege-set/{DAV:}privilege/{DAV:}write-content") is not None
    assert can_write(actor) and not can_write(other)
    dav("PUT", shared_path+"denied.vcf", expected=403, who=other, books=[shared["id"]])
    dav("GET", "/contacts", expected=401)
    dav("PROPFIND", "books/" + str(uuid4()) + "/", expected=404)
    dav("REPORT", book, '<!DOCTYPE x [<!ENTITY a SYSTEM "file:///etc/passwd">]><x>&a;</x>', expected=400)
    query = '<sync-collection xmlns="DAV:"><sync-token>{}</sync-token><sync-level>1</sync-level><prop><getetag/></prop></sync-collection>'
    _, before = dav("REPORT", book, query.format(""))
    assert b"507 Insufficient Storage" in before
    limited = query.replace("<prop>", "<limit><nresults>2</nresults></limit><prop>")
    def sync_page(cursor):
        _, body = dav("REPORT", book, limited.format(cursor))
        page = ET.fromstring(body)
        matches = [reply.findtext("{DAV:}href") for reply in page.findall("{DAV:}response")
                   if reply.find("{DAV:}propstat") is not None]
        assert len(matches) == 2
        assert page.find(".//{DAV:}number-of-matches-within-limits") is not None
        return page.findtext("{DAV:}sync-token"), set(matches)
    cursor, first = sync_page("")
    next_cursor, second = sync_page(cursor)
    assert cursor != next_cursor and first.isdisjoint(second)
    dav("REPORT", book, limited.replace(">2<", ">0<").format(""), expected=400)
    _, properties = dav("PROPFIND", book, props("<sync-token/>"), Depth="0")
    token_before = ET.fromstring(properties).findtext(".//{DAV:}sync-token")
    file = f"{uuid4()}.vcf"
    card = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:fixture-sync-uid\r\nFN:Fixture Sync\r\nN:Sync;Fixture;;;\r\nEND:VCARD\r\n"
    head, _ = dav("PUT", book + file, card, expected=201, **{"If-None-Match":"*"})
    tag = head["ETag"] or dav("HEAD", book + file, expected=200)[0]["ETag"]
    assert head["ETag"], "an octet-equal stored card returns its ETag"
    assert b"UID:fixture-sync-uid" in dav("GET", book + file, expected=200)[1]
    dav("GET", book + file, expected=304, **{"If-None-Match":tag})
    dav("PUT", book + file, card, expected=412, **{"If-Match":'"stale"'})
    dav("PUT", book + file, card.replace("Fixture Sync", "Fixture Edited"), expected=204, **{"If-Match":tag})
    # Decision 1: a write without If-Match replaces the current card.
    dav("PUT", book + file, card.replace("Fixture Sync", "Fixture Edited"), expected=204)
    _, changed = dav("REPORT", book, query.format(token_before))
    tree = ET.fromstring(changed)
    assert [r.findtext("{DAV:}href") for r in tree.findall("{DAV:}response")] == [public_book + file]
    multiget = ('<C:addressbook-multiget xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav">'
                '<prop><getetag/><C:address-data/></prop><href>{}</href><href>{}</href></C:addressbook-multiget>')
    _, requested = dav("REPORT", book, multiget.format(public_book+file,public_book+"missing.vcf"))
    assert b"Fixture Edited" in requested and b"404 Not Found" in requested
    head, _ = dav("HEAD", book + file, expected=200)
    dav("DELETE", book + file, expected=204, **{"If-Match":head["ETag"]})
    _, removed = dav("REPORT", book, query.format(tree.findtext("{DAV:}sync-token")))
    assert public_book.encode() + file.encode() in removed and b"404 Not Found" in removed
    replacement, _ = dav("PUT", book + file, card, expected=201, **{"If-None-Match":"*"})
    replaced = replacement["ETag"] or dav("HEAD", book + file, expected=200)[0]["ETag"]
    assert replaced != tag
    dav("PUT", book + file, card, expected=412, **{"If-Match":tag})
    dav("DELETE", book + file, expected=204, **{"If-Match":replaced})
    print("PASS CardDAV scoped discovery, XML rejection, conditional writes, incremental updates and deletion tombstones")


# ---- PRD 0017 named address-book sharing ----

def device(method, path, data=None, expected=207, who=actor, books=("personal",), org="org-first", timeout=5, **headers):
    """One CardDAV request with a connected-device credential limited to `books`."""
    tls = ssl.create_default_context(cafile=root/"ca.crt")
    tls.load_cert_chain(root/"tls.crt", root/"tls.key")
    headers["Authorization"] = "Bearer " + token(org, who, device_protocol="carddav", device_books=list(books))
    if method == "PUT" and data is not None:
        headers.setdefault("Content-Type", "text/vcard; charset=utf-8")
    if isinstance(data, str):
        data = data.encode()
    if data is not None:
        headers.setdefault("Content-Type", "application/x-www-form-urlencoded")
    address = urlsplit(url.rsplit("/",1)[0] + "/dav/" + path)
    with closing(HTTPSConnection(address.netloc, context=tls, timeout=timeout)) as connection:
        try:
            connection.request(method, address.path + (f"?{address.query}" if address.query else ""), data, {"Connection":"close", **headers})
        except (BrokenPipeError, ConnectionResetError, ssl.SSLEOFError):
            pass  # A refused upload is answered before all of it was sent. The answer is still there to read.
        response = connection.getresponse()
        body = response.read()
        assert response.code in (expected if isinstance(expected, tuple) else (expected,)), (method, path, response.code, expected, body[:300])
        return response.headers, body

def can_write(book, who):
    from xml.etree import ElementTree as ET
    _, body = device("PROPFIND", f"books/{book}/", PRIVILEGES, who=who, books=[book], Depth="0")
    return ET.fromstring(body).find(".//{DAV:}current-user-privilege-set/{DAV:}privilege/{DAV:}write-content") is not None

def card(uid, name):
    return f"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nN:{name};;;;\r\nEND:VCARD\r\n"

def share(book, revision, expected=200, key=None, who=actor, **grant):
    body = {"revision":revision, "grant":{"bookId":book, **grant}}
    return request("POST", fields=body, path="books/shares", revision=revision, key=key, who=who, expected=expected)

def shares(book, who=actor, expected=200, org="org-first"):
    return request(path="books/shares", params={"book":book}, who=who, org=org, expected=expected)

def find(params=None, who=actor, expected=200, **query):
    return request(params={**(params or {}), **query}, who=who, expected=expected)

def visible(who):
    return {row["id"]:row for row in request(path="books", who=who)["items"]}

def legacy_books():
    # Retained books written by the previous release keep their visibility, roles, DAV privileges and data.
    private, readers, editors = (f"10000000-0000-4000-8000-00000000000{i}" for i in (1, 2, 3))
    def get(**kw): return request(org="org-legacy", **kw)
    mine = {row["id"]:row for row in get(path="books")["items"]}
    assert {mine[b]["role"] for b in (private, readers, editors)} == {"owner"} and all(mine[b]["owned"] for b in mine)
    theirs = {row["id"]:row for row in get(path="books", who=other)["items"]}
    assert set(theirs) == {readers, editors}
    assert theirs[readers]["role"] == "view" and theirs[editors]["role"] == "edit" and not theirs[editors]["owned"]
    assert [c["name"] for c in get(params={"book":readers}, who=other)["items"]] == ["Legacy Reader Card"]
    get(params={"book":private}, who=other, expected=404)
    assert get(id="20000000-0000-4000-8000-000000000001", params={"book":private})["email"] == "private@example.invalid"
    preview = get(method="POST", path="import", params={"book":private, "format":"vcard"},
                  fields={"text":card("legacy-source", "Changed legacy source")})
    assert preview["knownSources"] == 1 and preview["rows"][0]["sourceChanged"] is None
    # Sharing stays allowed after the upgrade: no setting is stored and a member can still share a book.
    assert get(path="settings/effective")["values"] == {"org.fuzzypeanut.contacts.new-contact-book":None,
                                                        "org.fuzzypeanut.contacts.organization-sharing":
                                                            {"value":True,"source":None,"locked":False}}
    shared = get(method="POST", path="books", fields={"name":"Shared after upgrade","access":"view"}, expected=201)
    assert shared["access"] == "view"
    get(method="DELETE", id=shared["id"], path="books", revision=1)
    fields = dict(name="Retained edit", email="", telephone="")
    get(method="POST", fields=fields, params={"book":readers}, who=other, expected=403)
    created = get(method="POST", fields=fields, params={"book":editors}, who=other, expected=201)
    get(method="DELETE", id=created["id"], revision=1, params={"book":editors}, who=other)
    for book, writable in ((readers, False), (editors, True)):
        assert can_write_org(book, other, "org-legacy") == writable
        assert can_write_org(book, actor, "org-legacy")
    device("PROPFIND", f"books/{private}/", who=other, books=[private], org="org-legacy", expected=404, Depth="0")
    _, retained = device("GET", f"books/{readers}/20000000-0000-4000-8000-000000000002.vcf", who=other, books=[readers],
                         org="org-legacy", expected=200)
    assert b"FN:Legacy Reader Card\r\n" in retained and b"VERSION:3.0\r\n" in retained
    print("PASS retained private and organization-wide books, roles, DAV privileges and data after migrations 0013 and 0014")

def can_write_org(book, who, org):
    from xml.etree import ElementTree as ET
    _, body = device("PROPFIND", f"books/{book}/", PRIVILEGES, who=who, books=[book], org=org, Depth="0")
    return ET.fromstring(body).find(".//{DAV:}current-user-privilege-set/{DAV:}privilege/{DAV:}write-content") is not None

def sharing_manage():
    book = request("POST", fields={"name":"Team contacts","access":"private"}, path="books", expected=201)["id"]
    write("shared-book", book)
    assert shares(book) == {"revision":0, "grants":[]}
    # Before any grant the recipients cannot see the book at all.
    for who in (editor, viewer, other):
        shares(book, who=who, expected=404)
        assert book not in visible(who)
    # AC1 owner-only discovery: same-name accounts carry distinct disambiguators, the owner and foreign accounts
    # never appear, and groups are found by label.
    twins = request("POST", fields={"bookId":book,"query":"Sam Fixture"}, path="books/shares/search")["items"]
    assert sorted(row["id"] for row in twins) == sorted([twin_one, twin_two]), twins
    assert len({row["disambiguator"] for row in twins}) == 2 and all(row["displayName"] == "Sam Fixture" for row in twins)
    assert all(twin_one not in row["disambiguator"] for row in twins)
    found = request("POST", fields={"bookId":book,"query":"Fixture"}, path="books/shares/search")["items"]
    assert foreign not in [row["id"] for row in found]
    assert actor not in [row["id"] for row in request("POST", fields={"bookId":book,"query":"Contacts"},
                                                      path="books/shares/search")["items"]]
    assert {"kind":"group","id":team,"displayName":"Contacts team"} in [
        {k:row[k] for k in ("kind","id","displayName")} for row in
        request("POST", fields={"bookId":book,"query":"team"}, path="books/shares/search")["items"]]
    request("POST", fields={"bookId":book,"query":"Sam"}, path="books/shares/search", who=other, expected=404)
    request("POST", fields={"bookId":book,"query":"Sam"}, path="books/shares/search", org="org-second", expected=404)
    # AC2 grant, change and remove with share revision and idempotency.
    key = str(uuid4())
    assert share(book, 0, key=key, granteeId=editor, role="view") == {"revision":1}
    assert share(book, 0, key=key, granteeId=editor, role="view") == {"revision":1}
    share(book, 0, key=key, granteeId=editor, role="edit", expected=409)
    share(book, 0, granteeId=viewer, role="view", expected=412)
    assert share(book, 1, granteeId=editor, role="edit") == {"revision":2}
    assert share(book, 2, granteeId=viewer, role="view") == {"revision":3}
    assert share(book, 3, groupId=team, role="view") == {"revision":4}
    assert share(book, 4, granteeId=twin_one, role="view") == {"revision":5}
    assert share(book, 5, granteeId=twin_one, role=None) == {"revision":6}
    # Eligibility is rechecked on save: foreign, unknown and unshareable recipients are refused.
    share(book, 6, granteeId=foreign, role="view", expected=403)
    share(book, 6, granteeId=str(uuid4()), role="view", expected=403)
    share(book, 6, groupId="not-shareable", role="view", expected=403)
    share(book, 6, granteeId=actor, role="view", expected=400)
    share(book, 6, granteeId=editor, role="owner", expected=400)
    request("POST", fields={"revision":6,"grant":{"bookId":book,"granteeId":editor,"role":"edit"}},
            path="books/shares", revision=5, expected=400)
    # AC3 labels: every stored grant is listed with its directory label.
    listed = shares(book)
    assert listed["revision"] == 6
    labels = {(g.get("granteeId") or g.get("groupId")):(g.get("displayName"), g["role"]) for g in listed["grants"]}
    assert labels == {editor:("Erin Editor","edit"), viewer:("Victor Viewer","view"), team:("Contacts team","view")}, labels
    # AC4 editors and viewers cannot manage or delete; unrelated and cross-organization accounts see nothing.
    for who in (editor, viewer):
        shares(book, who=who, expected=403)
        request("POST", fields={"bookId":book,"query":"Sam"}, path="books/shares/search", who=who, expected=403)
        share(book, 6, who=who, granteeId=other, role="view", expected=403)
        request("PUT", book, {"name":"Renamed","access":"private"}, revision=1, path="books", who=who, expected=403)
        request("DELETE", book, revision=1, path="books", who=who, expected=403)
    for who, org in ((other, "org-first"), (editor, "org-second")):
        shares(book, who=who, org=org, expected=404)
        request("PUT", book, {"name":"Renamed","access":"private"}, revision=1, path="books", who=who, org=org, expected=404)
        request("DELETE", book, revision=1, path="books", who=who, org=org, expected=404)
    assert book not in visible(other)
    assert visible(editor)[book]["role"] == "edit" and not visible(editor)[book]["owned"]
    assert visible(viewer)[book]["role"] == "view" and visible(member)[book]["role"] == "view"
    assert visible(actor)[book]["role"] == "owner"
    # Connected-device credentials never reach sharing management.
    request(path="books/shares", params={"book":book}, bearer=token("org-first", actor, device_protocol="carddav",
            device_books=[book]), expected=401)
    print("PASS owner-only discovery with same-name disambiguation, guarded grant changes, labels and non-owner denial")

def sharing_roles():
    book = (root/"shared-book").read_text()
    scope = {"book":book}
    # AC5 editors create, change, delete, bulk-edit, import and merge.
    fields = dict(name="Editor Fixture", email="editor-fixture@example.invalid", telephone="")
    made = request("POST", fields=fields, params=scope, who=editor, expected=201)
    changed = request("PUT", made["id"], {**fields, "telephone":"+1 555 0170"}, 1, params=scope, who=editor)
    assert request(id=made["id"], params=scope)["telephone"] == "+1 555 0170"
    assert request("POST", fields={"selection":[changed],"operation":{"action":"addLabel","name":"Shared"}},
                   path="bulk", params=scope, who=editor) == {"affected":1}
    text = "name,email,telephone\r\nImported Shared,imported-shared@example.invalid,\r\n"
    preview = request("POST", fields={"text":text}, path="import", params={**scope,"format":"csv"}, who=editor)
    assert request("POST", fields={"text":text,"confirmation":preview["confirmation"]}, path="import",
                   params={**scope,"format":"csv"}, who=editor) == {"affected":1}
    twin = request("POST", fields=fields, params=scope, who=editor, expected=201)
    current = request(id=made["id"], params=scope, who=editor)["revision"]
    merged = request("POST", fields=dict(survivor=made["id"], survivorRevision=current, duplicate=twin["id"],
                     duplicateRevision=1, takeFromDuplicate=[]), path="merge", params=scope, who=editor)
    assert merged["id"] == made["id"]
    # Viewers (direct or through the group) read and export; every write is refused.
    for who in (viewer, member):
        assert request(id=made["id"], params=scope, who=who)["name"] == "Editor Fixture"
        assert any(row["id"] == made["id"] for row in request(params=scope, who=who)["items"])
        assert "Editor Fixture" in request(path="export", params={**scope,"format":"vcard"}, who=who)["text"]
        request(path="duplicates", params=scope, who=who)
        request("POST", fields=fields, params=scope, who=who, expected=403)
        request("PUT", made["id"], fields, merged["revision"], params=scope, who=who, expected=403)
        request("DELETE", made["id"], revision=merged["revision"], params=scope, who=who, expected=403)
        request("POST", fields={"selection":[{"id":made["id"],"revision":merged["revision"]}],
                "operation":{"action":"delete"}}, path="bulk", params=scope, who=who, expected=403)
        request("POST", fields={"text":text}, path="import", params={**scope,"format":"csv"}, who=who, expected=403)
        request("POST", fields=dict(survivor=made["id"], survivorRevision=merged["revision"], duplicate=twin["id"],
                duplicateRevision=1, takeFromDuplicate=[]), path="merge", params=scope, who=who, expected=403)
    request(id=made["id"], params=scope, who=other, expected=404)
    request(id=made["id"], params=scope, who=editor, org="org-second", expected=404)
    request("DELETE", made["id"], revision=merged["revision"], params=scope, who=editor)
    print("PASS editor create, change, delete, bulk, import and merge; viewer and group reader read-only")

def book_delete():
    book = request("POST", fields={"name":"Disposable book","access":"private"}, path="books", expected=201)
    id, scope = book["id"], {"book":book["id"]}
    share(id, 0, granteeId=editor, role="edit")
    contact = request("POST", fields=dict(name="Blocking", email="", telephone=""), params=scope, who=editor, expected=201)
    assert can_write(id, editor)
    request("DELETE", id, revision=1, path="books", who=editor, expected=403)
    request("DELETE", id, revision=1, path="books", who=other, expected=404)
    request("DELETE", id, path="books", expected=428)
    request("DELETE", id, revision=2, path="books", expected=412)
    request("DELETE", id, revision=1, path="books", expected=409)
    request("DELETE", contact["id"], revision=1, params=scope, who=editor)
    key = str(uuid4())
    assert request("DELETE", id, revision=1, path="books", key=key) == {"deleted":True}
    assert request("DELETE", id, revision=1, path="books", key=key) == {"deleted":True}
    request(params=scope, expected=404)
    request(params=scope, who=editor, expected=404)
    assert id not in visible(editor) and id not in visible(actor)
    shares(id, expected=404)
    device("PROPFIND", f"books/{id}/", who=editor, books=[id], expected=404, Depth="0")
    device("PROPFIND", f"books/{id}/", books=[id], expected=404, Depth="0")
    print("PASS owner-only empty-book deletion with revision, idempotency, grant removal and device denial")

def sharing_before():
    from xml.etree import ElementTree as ET
    book = request("POST", fields={"name":"Device shared","access":"private"}, path="books", expected=201)["id"]
    write("device-book", book)
    contact = request("POST", fields=dict(name="Device Card", email="", telephone=""), params={"book":book}, expected=201)
    write("device-contact", contact["id"])
    revision = 0
    for grant in (dict(granteeId=editor, role="edit"), dict(granteeId=viewer, role="view"),
                  dict(groupId=team, role="view"), dict(granteeId=suspended, role="edit")):
        revision = share(book, revision, **grant)["revision"]
    write("device-revision", str(revision))
    path = f"books/{book}/"
    item = path + f"{contact['id']}.vcf"
    # AC8 one role function: privileges, discovery, read, write and delete match the browser API.
    assert can_write(book, editor) and can_write(book, suspended) and can_write(book, actor)
    assert not can_write(book, viewer) and not can_write(book, member)
    _, listing = device("PROPFIND", "books/", who=editor, books=[book], Depth="1")
    assert ("/dav/carddav/" + path).encode() in listing
    for who in (editor, viewer, member, suspended):
        assert b"FN:Device Card" in device("GET", item, who=who, books=[book], expected=200)[1]
    head, _ = device("PUT", path + "editor.vcf", card("editor-card", "Editor Card"), who=editor, books=[book],
                     expected=201, **{"If-None-Match":"*"})
    assert request(params={"book":book,"q":"Editor Card"})["items"]
    tag = head["ETag"] or device("HEAD", path + "editor.vcf", who=editor, books=[book], expected=200)[0]["ETag"]
    device("DELETE", path + "editor.vcf", who=editor, books=[book], expected=204, **{"If-Match":tag})
    for who in (viewer, member):
        device("PUT", path + "viewer.vcf", card("viewer-card", "Viewer Card"), who=who, books=[book], expected=403)
        device("DELETE", item, who=who, books=[book], expected=403, **{"If-Match":"*"})
    # The credential stays limited to the books it selected, whatever the grants say.
    device("GET", item, who=editor, books=["personal"], expected=404)
    _, personal = device("PROPFIND", "books/", who=editor, books=["personal"], Depth="1")
    assert path.encode() not in personal
    device("PROPFIND", path, who=other, books=[book], expected=404, Depth="0")
    _, unrelated = device("PROPFIND", "books/", who=other, books=[book], Depth="1")
    assert path.encode() not in unrelated
    device("PROPFIND", path, who=editor, books=[book], org="org-second", expected=404, Depth="0")
    # AC6 removing a direct grant takes effect on the very next HTTP and DAV request.
    revision = share(book, revision, granteeId=editor, role=None)["revision"]
    write("device-revision", str(revision))
    request(params={"book":book}, who=editor, expected=404)
    assert book not in visible(editor)
    device("GET", item, who=editor, books=[book], expected=404)
    _, gone = device("PROPFIND", "books/", who=editor, books=[book], Depth="1")
    assert path.encode() not in gone
    print("PASS CardDAV privileges, discovery, read, write and delete follow the shared role; grant removal is immediate")

def sharing_after():
    book = (root/"device-book").read_text()
    item = f"books/{book}/{(root/'device-contact').read_text()}.vcf"
    # AC6 group withdrawal: the former member loses access on the next request, over HTTP and DAV.
    request(params={"book":book}, who=member, expected=404)
    assert book not in visible(member)
    device("GET", item, who=member, books=[book], expected=404)
    # Suspension: Authorization refuses the account outright, so neither API serves it.
    request(params={"book":book}, who=suspended, expected=403)
    device("GET", item, who=suspended, books=[book], expected=403)
    # Unaffected grants keep working.
    assert b"FN:Device Card" in device("GET", item, who=viewer, books=[book], expected=200)[1]
    assert visible(viewer)[book]["role"] == "view"
    # The suspended grant's label is unavailable, not an error, and the owner can still remove it.
    listed = shares(book)
    stale = [g for g in listed["grants"] if g.get("granteeId") == suspended]
    assert len(stale) == 1 and "displayName" not in stale[0]
    assert {g.get("displayName") for g in listed["grants"] if g.get("granteeId") != suspended} == {"Victor Viewer", "Contacts team"}
    share(book, listed["revision"], granteeId=suspended, role=None)
    assert suspended not in [g.get("granteeId") for g in shares(book)["grants"]]
    print("PASS group withdrawal and suspension remove access on the next request; stale grants stay removable")

# ---- PRD 0005 CardDAV protocol conformance (RFC 4918 Class 1 and 3, RFC 3744, RFC 6352, RFC 6578) ----

DAV_HEADER = "1, 3, access-control, addressbook, sync-collection"
FIXED_ALLOW = "OPTIONS, PROPFIND, REPORT"
BOOK_ALLOW = "OPTIONS, PROPFIND, REPORT, PROPPATCH, ACL"
CARD_ALLOW = "OPTIONS, GET, HEAD, PROPFIND, PROPPATCH, PUT, DELETE, COPY, MOVE, REPORT, ACL"
CARD_NS = "{urn:ietf:params:xml:ns:carddav}"

def tree(body):
    from xml.etree import ElementTree as ET
    return ET.fromstring(body)

def new_book(name, access="private"):
    return request("POST", fields={"name":name, "access":access}, path="books", expected=201)["id"]

def put_card(book, file, text, expected=201, who=actor, **headers):
    head, body = device("PUT", f"books/{book}/{file}", text, books=[book], who=who, expected=expected, **headers)
    return head, body

def etag_now(book, file, who=actor):
    return device("HEAD", f"books/{book}/{file}", books=[book], who=who, expected=200)[0]["ETag"]

def responses(body):
    """href -> {"status": response status or None, "ok": [prop tags], "missing": [...], "forbidden": [...]}"""
    result = {}
    for reply in tree(body).findall("{DAV:}response"):
        entry = {"status": reply.findtext("{DAV:}status"), "ok": [], "missing": [], "forbidden": [], "node": reply}
        for stat in reply.findall("{DAV:}propstat"):
            code = stat.findtext("{DAV:}status").split()[1]
            key = {"200":"ok", "404":"missing", "403":"forbidden"}[code]
            entry[key] += [child.tag for child in stat.find("{DAV:}prop")]
        result[reply.findtext("{DAV:}href")] = entry
    return result

def query(filter_body, prop="<getetag/>", attrs="", limit=""):
    return ('<C:addressbook-query xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav">'
            f'<prop>{prop}</prop><C:filter{attrs}>{filter_body}</C:filter>{limit}</C:addressbook-query>')

def text_filter(prop, text, **attrs):
    extra = "".join(f' {key.replace("_", "-")}="{value}"' for key, value in attrs.items())
    return f'<C:prop-filter name="{prop}"><C:text-match{extra}>{text}</C:text-match></C:prop-filter>'

def vcard(uid, name, *lines, version="3.0"):
    body = "".join(line + "\r\n" for line in lines)
    return f"BEGIN:VCARD\r\nVERSION:{version}\r\nUID:{uid}\r\nFN:{name}\r\n{body}END:VCARD\r\n"

def matched(book, body, depth="1", who=actor):
    _, reply = device("REPORT", f"books/{book}/", body, books=[book], who=who, Depth=depth)
    return {href.rsplit("/", 1)[1] for href, entry in responses(reply).items() if entry["ok"]}

def carddav_options():
    book = new_book("DAV options")
    for path in ("", "principal/", "books/"):
        head, _ = device("OPTIONS", path, books=[book], expected=204)
        assert head["DAV"] == DAV_HEADER and head["Allow"] == FIXED_ALLOW, (path, head["DAV"], head["Allow"])
    head, _ = device("OPTIONS", f"books/{book}/", books=[book], expected=204)
    assert head["Allow"] == BOOK_ALLOW and head["DAV"] == DAV_HEADER
    put_card(book, "card.vcf", vcard("options-card", "Options Card"))
    assert device("OPTIONS", f"books/{book}/card.vcf", books=[book], expected=204)[0]["Allow"] == CARD_ALLOW
    assert device("OPTIONS", f"books/{book}/missing.vcf", books=[book], expected=204)[0]["Allow"] == "OPTIONS, PUT"
    # The read decision controls OPTIONS: an invisible or unselected book is absent.
    device("OPTIONS", f"books/{book}/", books=[book], who=other, expected=404)
    device("OPTIONS", f"books/{uuid4()}/", books=[book], expected=404)
    device("OPTIONS", f"books/{book}/", books=["personal"], expected=404)
    # Class 3 without Class 2: no locking and no collection creation.
    for method in ("LOCK", "UNLOCK", "MKCOL"):
        head, _ = device(method, f"books/{book}/card.vcf", books=[book], expected=405)
        assert head["Allow"] == CARD_ALLOW and head["DAV"] == DAV_HEADER
        assert device(method, f"books/{book}/", books=[book], expected=405)[0]["Allow"] == BOOK_ALLOW
        assert device(method, f"books/{book}/new.vcf", books=[book], expected=405)[0]["Allow"] == "OPTIONS, PUT"
        assert device(method, "books/", books=[book], expected=405)[0]["Allow"] == FIXED_ALLOW
    device("GET", f"books/{book}/", books=[book], expected=405)
    print("PASS CardDAV DAV and per-resource Allow headers, read-controlled OPTIONS and 405 for LOCK, UNLOCK and MKCOL")

def carddav_properties():
    book = new_book("DAV properties")
    put_card(book, "card.vcf", vcard("properties-card", "Properties Card"))
    path = f"books/{book}/"
    _, body = device("PROPFIND", path, props("<displayname/><supported-report-set/><C:supported-address-data/>"
        "<C:supported-collation-set/><C:max-resource-size/><owner/><A:getctag/>"), books=[book], Depth="0")
    entry = responses(body)["/dav/carddav/" + path]
    node = entry["node"]
    reports = {report[0].tag for report in node.iter("{DAV:}report")}
    assert reports == {CARD_NS + "addressbook-query", CARD_NS + "addressbook-multiget", "{DAV:}sync-collection",
        "{DAV:}expand-property", "{DAV:}principal-match", "{DAV:}principal-property-search",
        "{DAV:}acl-principal-prop-set"}, reports
    assert {item.get("version") for item in node.iter(CARD_NS + "address-data-type")} == {"3.0", "4.0"}
    assert {item.text for item in node.iter(CARD_NS + "supported-collation")} == {"i;ascii-casemap", "i;unicode-casemap"}
    assert node.findtext(f".//{CARD_NS}max-resource-size") == "204800"
    assert node.findtext(".//{DAV:}displayname") == "DAV properties"
    assert node.findtext(".//{DAV:}owner/{DAV:}href") == "/dav/carddav/principal/"
    assert entry["missing"] == ["{http://calendarserver.org/ns/}getctag"]
    # Address objects advertise their reports too.
    _, body = device("PROPFIND", path + "card.vcf", props("<supported-report-set/>"), books=[book], Depth="0")
    assert tree(body).find(f".//{{DAV:}}report/{CARD_NS}addressbook-query") is not None
    # allprop returns the RFC 4918 live properties; propname lists every defined name.
    _, body = device("PROPFIND", path + "card.vcf", books=[book], Depth="0")
    card = responses(body)[f"/dav/carddav/{path}card.vcf"]
    assert "{DAV:}getetag" in card["ok"] and "{DAV:}getcontentlength" in card["ok"] and not card["missing"]
    _, body = device("PROPFIND", path, '<propfind xmlns="DAV:"><propname/></propfind>', books=[book], Depth="0")
    assert "{DAV:}sync-token" in responses(body)["/dav/carddav/" + path]["ok"]
    # Finite depth only.
    assert b"propfind-finite-depth" in device("PROPFIND", path, books=[book], expected=403)[1]
    assert b"propfind-finite-depth" in device("PROPFIND", path, books=[book], expected=403, Depth="infinity")[1]
    device("PROPFIND", path, books=[book], expected=400, Depth="2")
    # Principal and principal collection.
    _, body = device("PROPFIND", "principal/", props("<principal-URL/><alternate-URI-set/><group-membership/>"
        "<C:addressbook-home-set/><current-user-principal/>"), books=[book], Depth="0")
    principal = responses(body)["/dav/carddav/principal/"]
    assert not principal["missing"] and principal["node"].findtext(f".//{CARD_NS}addressbook-home-set/{{DAV:}}href") == "/dav/carddav/books/"
    _, body = device("PROPFIND", "", props("<resourcetype/>"), books=[book], Depth="1")
    assert set(responses(body)) == {"/dav/carddav/", "/dav/carddav/principal/", "/dav/carddav/books/"}
    head, body = device("REPORT", "", '<principal-search-property-set xmlns="DAV:"/>', books=[book], expected=200, Depth="0")
    assert tree(body).find(".//{DAV:}principal-search-property/{DAV:}prop/{DAV:}displayname") is not None
    # PROPPATCH changes nothing: live properties are protected and dead properties are not stored.
    update = ('<propertyupdate xmlns="DAV:" xmlns:X="urn:example:dead"><set><prop><displayname>Renamed</displayname>'
              '<X:color>blue</X:color></prop></set></propertyupdate>')
    _, body = device("PROPPATCH", path, update, books=[book])
    patched = responses(body)["/dav/carddav/" + path]
    assert set(patched["forbidden"]) == {"{DAV:}displayname", "{urn:example:dead}color"} and not patched["ok"]
    assert patched["node"].find(".//{DAV:}cannot-modify-protected-property") is not None
    assert visible(actor)[book]["name"] == "DAV properties"
    readers = new_book("DAV read-only properties", access="view")
    assert b"need-privileges" in device("PROPPATCH", f"books/{readers}/", update, books=[readers], who=other, expected=403)[1]
    print("PASS CardDAV named, allprop and propname PROPFIND, required collection and object properties, finite depth and PROPPATCH refusal")

def carddav_conditions():
    book = new_book("DAV conditions")
    file = "conditional.vcf"
    path = f"books/{book}/{file}"
    text = vcard("conditional-card", "Conditional Card")
    head, _ = put_card(book, file, text, **{"If-None-Match":"*"})
    tag = head["ETag"]
    assert tag and tag == etag_now(book, file)
    put_card(book, file, text, expected=412, **{"If-None-Match":"*"})
    put_card(book, file, text, expected=412, **{"If-Match":'"stale"'})
    put_card(book, file, text, expected=412, **{"If-Match":"W/" + tag})
    head, _ = put_card(book, file, text, expected=204)
    assert head["ETag"] and head["ETag"] != tag
    tag = head["ETag"]
    # RFC 4918 If header. No locks exist, so a state token is false and Not a state token is true.
    put_card(book, file, text, expected=412, If='(["stale"])')
    put_card(book, file, text, expected=412, If="(<urn:uuid:181d4fae-7d8c-11d0-a765-00a0c91e6bf2>)")
    tag = put_card(book, file, text, expected=204, If="(Not <DAV:no-lock>)")[0]["ETag"]
    tag = put_card(book, file, text, expected=204, If=f'<https://client:8080/dav/carddav/{path}> ([{tag}])')[0]["ETag"]
    put_card(book, file, text, expected=400, If="garbage")
    device("GET", path, books=[book], expected=412, **{"If-Match":'"stale"'})
    device("GET", path, books=[book], expected=304, **{"If-None-Match":tag})
    # The ETag is returned only when the stored card is octet-equal to the request.
    head, _ = put_card(book, file, text.replace("\r\n", "\n"), expected=204)
    assert head["ETag"] is None
    head, _ = put_card(book, "lf.vcf", vcard("lf-card", "LF Card").replace("\r\n", "\n"))
    assert head["ETag"] is None and etag_now(book, "lf.vcf")
    # Decision Q1: DELETE without If-Match is unconditional; a mismatched If-Match still fails.
    device("DELETE", f"books/{book}/lf.vcf", books=[book], expected=412, **{"If-Match":'"stale"'})
    device("DELETE", f"books/{book}/lf.vcf", books=[book], expected=204)
    device("DELETE", path, books=[book], expected=204)
    device("GET", path, books=[book], expected=404)
    print("PASS CardDAV unconditional and conditional writes, strong If-Match, If-None-Match, If header evaluation and octet-equal ETags")

def carddav_preconditions():
    book = new_book("DAV preconditions")
    def refused(text, condition, expected=403, **headers):
        _, body = put_card(book, "refused.vcf", text, expected=expected, **headers)
        assert condition.encode() in body, (condition, body[:300])
    note = "NOTE:" + "x" * 70
    refused(vcard("big", "Big", *[note] * 2900), "max-resource-size")
    put_card(book, "huge.vcf", vcard("huge", "Huge", *[note] * 4100), expected=413)
    refused(b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:bytes\r\nFN:\xff\xfe\r\nEND:VCARD\r\n", "valid-address-data")
    refused(vcard("one", "One") + vcard("two", "Two"), "valid-address-data")
    refused(vcard("open", "Open").replace("END:VCARD\r\n", ""), "valid-address-data")
    refused("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:No UID\r\nEND:VCARD\r\n", "valid-address-data")
    refused(vcard("long", "Long", *["NOTE:x"] * 997), "valid-address-data")
    refused(vcard("json", "Json"), "supported-address-data", **{"Content-Type":"application/json"})
    refused(vcard("old", "Old", version="2.1"), "supported-address-data")
    refused(vcard("mismatch", "Mismatch"), "supported-address-data", **{"Content-Type":"text/vcard; version=4.0"})
    # Every refusal left the book unchanged.
    device("GET", f"books/{book}/refused.vcf", books=[book], expected=404)
    put_card(book, "first.vcf", vcard("shared-uid", "First"))
    _, body = put_card(book, "second.vcf", vcard("shared-uid", "Second"), expected=409)
    assert tree(body).findtext(f"{CARD_NS}no-uid-conflict/{{DAV:}}href") == f"/dav/carddav/books/{book}/first.vcf"
    _, body = put_card(book, "first.vcf", vcard("changed-uid", "First"), expected=409)
    assert tree(body).findtext(f"{CARD_NS}no-uid-conflict/{{DAV:}}href") == f"/dav/carddav/books/{book}/first.vcf"
    # Client UIDs are not limited to a narrow character set.
    put_card(book, "urn.vcf", vcard("urn:uuid:9f2a7c1e-0d4b-4c55-8a3e-2b6f1d0e9c77", "Urn"))
    put_card(book, "apple.vcf", vcard("ABCD 1234/x+y:ABPerson", "Apple"))
    print("PASS CardDAV PUT preconditions: size, media type, version, well-formed single card with UID, UID conflicts and relaxed UIDs")

APPLE_CARD = ("BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Apple Inc.//iOS 18.0//EN\r\nN:Roundtrip;Jane;Q.;Dr.;PhD\r\n"
    "FN:Jane Roundtrip\r\nUID:apple-roundtrip\r\nitem1.EMAIL;type=INTERNET;type=pref:jane@example.invalid\r\n"
    "item1.X-ABLabel:_$!<Other>!$_\r\nTEL;type=CELL;type=VOICE:+1 555 0100\r\n"
    "item2.ADR;type=HOME:;;1 Main St;Springfield;IL;62701;USA\r\nX-CUSTOM;X-PARAM=\"a:b\",c:keep\\, me\r\n"
    "CATEGORIES:Friends,Family\r\nEND:VCARD\r\n")

def carddav_vcard():
    book = new_book("DAV vCard round trip")
    head, _ = put_card(book, "apple.vcf", APPLE_CARD)
    assert head["ETag"], "the stored card is octet-equal to the submitted card"
    _, body = device("GET", f"books/{book}/apple.vcf", books=[book], expected=200)
    assert body.decode() == APPLE_CARD
    # A native edit replaces only the edited value; unrelated lines survive.
    contact = request(params={"book":book, "q":"Jane Roundtrip"})["items"][0]
    request("PUT", id=contact["id"], revision=contact["revision"], params={"book":book},
            fields=dict(name="Janet Roundtrip", email="jane@example.invalid", telephone=""))
    edited = device("GET", f"books/{book}/apple.vcf", books=[book], expected=200)[1].decode()
    assert "FN:Janet Roundtrip\r\n" in edited and "FN:Jane Roundtrip" not in edited
    for line in ("PRODID:-//Apple Inc.//iOS 18.0//EN", "N:Roundtrip;Jane;Q.;Dr.;PhD", "item1.X-ABLabel:_$!<Other>!$_",
                 "item1.EMAIL;type=INTERNET;type=pref:jane@example.invalid", "X-CUSTOM;X-PARAM=\"a:b\",c:keep\\, me",
                 "item2.ADR;type=HOME:;;1 Main St;Springfield;IL;62701;USA"):
        assert line + "\r\n" in edited, (line, edited)
    exported = request(path="export", params={"book":book, "format":"vcard"})["text"]
    assert "X-CUSTOM;X-PARAM=\"a:b\",c:keep\\, me\r\n" in exported and "UID:apple-roundtrip\r\n" in exported
    # vCard 4.0 is stored and returned as 4.0; conversion to 3.0 is refused.
    four = vcard("four-card", "Four Card", "KIND:individual", "N:Card;Four;;;", version="4.0")
    head, _ = put_card(book, "four.vcf", four, **{"Content-Type":"text/vcard; charset=utf-8; version=4.0"})
    assert head["ETag"]
    assert device("GET", f"books/{book}/four.vcf", books=[book], expected=200, Accept="text/vcard; version=4.0")[1].decode() == four
    assert b"supported-address-data-conversion" in device("GET", f"books/{book}/four.vcf", books=[book], expected=403,
        Accept="text/vcard; version=3.0")[1]
    multiget = ('<C:addressbook-multiget xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav"><prop><getetag/>'
                '<C:address-data content-type="text/vcard" version="3.0"/></prop>'
                f'<href>/dav/carddav/books/{book}/four.vcf</href><href>/dav/carddav/books/{book}/apple.vcf</href>'
                '<href>/dav/carddav/books/personal/elsewhere.vcf</href></C:addressbook-multiget>')
    _, body = device("REPORT", f"books/{book}/", multiget, books=[book])
    replies = responses(body)
    assert replies[f"/dav/carddav/books/{book}/four.vcf"]["forbidden"] == [CARD_NS + "address-data"]
    assert replies[f"/dav/carddav/books/{book}/four.vcf"]["node"].find(f"{{DAV:}}error/{CARD_NS}supported-address-data-conversion") is not None
    assert CARD_NS + "address-data" in replies[f"/dav/carddav/books/{book}/apple.vcf"]["ok"]
    assert "404" in replies["/dav/carddav/books/personal/elsewhere.vcf"]["status"]
    print("PASS CardDAV byte-for-byte vCard preservation, native edits keep unrelated lines, export, and stored vCard 3.0 and 4.0")

def carddav_query():
    book = new_book("DAV query")
    put_card(book, "alice.vcf", vcard("q-alice", "Alice Archer", "item1.EMAIL;TYPE=work:alice@example.invalid",
        "NICKNAME:Ali", "X-FOO:bar"))
    put_card(book, "bob.vcf", vcard("q-bob", "Bob Baker", "TEL;TYPE=cell:+1 555 0101"))
    put_card(book, "emile.vcf", vcard("q-emile", "Émile Zola"))
    put_card(book, "tom.vcf", vcard("q-tom", "Tom \\, Jerry & Co"))
    everyone = {"alice.vcf", "bob.vcf", "emile.vcf", "tom.vcf"}
    q = lambda *parts, **kw: matched(book, query("".join(parts), **kw))
    assert q(text_filter("FN", "ali")) == {"alice.vcf"}
    assert q(text_filter("FN", "ALICE ARCHER", match_type="equals")) == {"alice.vcf"}
    assert q(text_filter("FN", "bob", match_type="starts-with")) == {"bob.vcf"}
    assert q(text_filter("FN", "zola", match_type="ends-with")) == {"emile.vcf"}
    assert q(text_filter("FN", "ali", negate_condition="yes")) == everyone - {"alice.vcf"}
    assert q(text_filter("NICKNAME", "ali")) == {"alice.vcf"}
    assert q('<C:prop-filter name="X-FOO"/>') == {"alice.vcf"}
    assert q(text_filter("EMAIL", "example")) == {"alice.vcf"}
    assert q('<C:prop-filter name="EMAIL"><C:param-filter name="TYPE"><C:text-match match-type="equals">WORK'
             '</C:text-match></C:param-filter></C:prop-filter>') == {"alice.vcf"}
    assert q('<C:prop-filter name="TEL"><C:is-not-defined/></C:prop-filter>') == everyone - {"bob.vcf"}
    assert q(text_filter("FN", "ali"), text_filter("FN", "bob")) == {"alice.vcf", "bob.vcf"}
    assert q(text_filter("FN", "ali"), text_filter("FN", "bob"), attrs=' test="allof"') == set()
    assert q('<C:prop-filter name="FN" test="allof"><C:text-match>alice</C:text-match><C:text-match>archer</C:text-match>'
             '</C:prop-filter>') == {"alice.vcf"}
    # i;unicode-casemap is the default; i;ascii-casemap folds only ASCII.
    assert q(text_filter("FN", "émile")) == {"emile.vcf"}
    assert q(text_filter("FN", "émile", collation="i;ascii-casemap")) == set()
    assert q(text_filter("FN", "ÉMILE", collation="i;ascii-casemap")) == {"emile.vcf"}
    # Entity references and CDATA are text.
    assert q(text_filter("FN", "jerry &amp; co")) == {"tom.vcf"}
    assert q(text_filter("FN", "<![CDATA[, Jerry & ]]>")) == {"tom.vcf"}
    _, body = device("REPORT", f"books/{book}/", query(text_filter("FN", "a", collation="i;octet")), books=[book],
                     expected=403, Depth="1")
    assert b"supported-collation" in body
    # Client limit: one result and a 507 entry for the collection.
    _, body = device("REPORT", f"books/{book}/", query("", limit="<C:limit><C:nresults>1</C:nresults></C:limit>"),
                     books=[book], Depth="1")
    replies = responses(body)
    assert len([r for r in replies.values() if r["ok"]]) == 1
    assert "507" in replies[f"/dav/carddav/books/{book}/"]["status"]
    # address-data property subset.
    subset = '<C:address-data><C:prop name="FN"/><C:prop name="EMAIL" novalue="yes"/></C:address-data>'
    _, body = device("REPORT", f"books/{book}/", query(text_filter("FN", "alice"), prop=subset), books=[book], Depth="1")
    data = tree(body).findtext(f".//{CARD_NS}address-data")
    assert data.replace("\r\n", "\n") == "BEGIN:VCARD\nVERSION:3.0\nFN:Alice Archer\nitem1.EMAIL;TYPE=work:\nEND:VCARD\n", data
    # Depth 0 examines only the request-URI; no Depth means Depth 0.
    assert matched(book, query(text_filter("FN", "alice")), depth="0") == set()
    _, body = device("REPORT", f"books/{book}/", query(text_filter("FN", "alice")), books=[book])
    assert not responses(body)
    _, body = device("REPORT", f"books/{book}/alice.vcf", query(text_filter("FN", "alice")), books=[book], Depth="0")
    assert list(responses(body)) == [f"/dav/carddav/books/{book}/alice.vcf"]
    print("PASS CardDAV addressbook-query: any property, match types, negation, anyof/allof, param-filter, is-not-defined, collations, limit and address-data subsets")

def carddav_copy_move():
    first, second, unselected = new_book("DAV move source"), new_book("DAV move target"), new_book("DAV move unselected")
    readers = new_book("DAV move readers", access="view")
    both = [first, second]
    put_card(first, "x.vcf", vcard("move-card", "Move Card"))
    put_card(readers, "r.vcf", vcard("reader-card", "Reader Card"))
    original = request(params={"book":first, "q":"Move Card"})["items"][0]["id"]
    def transfer(method, source, target, expected, books=both, who=actor, **headers):
        return device(method, source, books=books, who=who, expected=expected, Destination=target, **headers)
    token = tree(device("PROPFIND", f"books/{first}/", props("<sync-token/>"), books=both, Depth="0")[1]).findtext(".//{DAV:}sync-token")
    transfer("COPY", f"books/{first}/x.vcf", f"/dav/carddav/books/{second}/y.vcf", 201)
    assert b"UID:move-card\r\n" in device("GET", f"books/{second}/y.vcf", books=both, expected=200)[1]
    device("GET", f"books/{first}/x.vcf", books=both, expected=200)
    transfer("COPY", f"books/{first}/x.vcf", f"/dav/carddav/books/{second}/y.vcf", 412, Overwrite="F")
    transfer("COPY", f"books/{first}/x.vcf", f"https://client:8080/dav/carddav/books/{second}/y.vcf", 204, Overwrite="T")
    _, body = transfer("COPY", f"books/{first}/x.vcf", f"/dav/carddav/books/{first}/z.vcf", 409)
    assert tree(body).findtext(f"{CARD_NS}no-uid-conflict/{{DAV:}}href") == f"/dav/carddav/books/{first}/x.vcf"
    # MOVE replaces the same-UID copy, keeps the contact identity and leaves a sync tombstone.
    transfer("MOVE", f"books/{first}/x.vcf", f"/dav/carddav/books/{second}/y.vcf", 204)
    device("GET", f"books/{first}/x.vcf", books=both, expected=404)
    assert [c["id"] for c in request(params={"book":second, "q":"Move Card"})["items"]] == [original]
    sync = ('<sync-collection xmlns="DAV:"><sync-token>{}</sync-token><sync-level>1</sync-level>'
            '<prop><getetag/></prop></sync-collection>').format(token)
    replies = responses(device("REPORT", f"books/{first}/", sync, books=both)[1])
    assert "404" in replies[f"/dav/carddav/books/{first}/x.vcf"]["status"]
    transfer("MOVE", f"books/{second}/y.vcf", f"/dav/carddav/books/{first}/x.vcf", 201, If="(Not <DAV:no-lock>)")
    transfer("MOVE", f"books/{first}/x.vcf", f"/dav/carddav/books/{second}/y.vcf", 412, If='(["stale"])')
    # Destination rules.
    transfer("COPY", f"books/{first}/x.vcf", f"/dav/carddav/books/{unselected}/y.vcf", 404)
    transfer("COPY", f"books/{first}/x.vcf", "/dav/carddav/principal/y.vcf", 502)
    transfer("COPY", f"books/{first}/x.vcf", "/api/v1/plugins/org.fuzzypeanut.contacts/contacts", 502)
    transfer("COPY", f"books/{first}/x.vcf", f"/dav/carddav/books/{first}/x.vcf", 403)
    transfer("COPY", f"books/{first}/x.vcf", f"/dav/carddav/books/{second}/", 403)
    transfer("COPY", f"books/{first}/x.vcf", f"/dav/carddav/books/{second}/y.vcf", 400, Overwrite="maybe")
    device("COPY", f"books/{first}/x.vcf", books=both, expected=400)
    # Privileges: a reader may copy out of nothing it cannot write into, and may not move out.
    _, body = transfer("COPY", f"books/{readers}/r.vcf", f"/dav/carddav/books/{readers}/s.vcf", 403, books=[readers], who=other)
    assert b"need-privileges" in body and b"bind" in body
    _, body = transfer("MOVE", f"books/{readers}/r.vcf", f"/dav/carddav/books/{readers}/s.vcf", 403, books=[readers], who=other)
    assert b"unbind" in body
    _, body = device("DELETE", f"books/{first}/", books=both, expected=403)
    assert b"need-privileges" in body
    # Renames retain source identity. Moving to another book clears the UID and its comparison baseline.
    source = {"book":first, "format":"vcard"}
    incoming = {"text":card("move-source", "Transferred Source")}
    preview = request("POST", path="import", params=source, fields=incoming)
    assert request("POST", path="import", params=source, fields={**incoming, "confirmation":preview["confirmation"]}) == {"affected":1}
    item, = request(params={"book":first, "q":"Transferred Source"})["items"]
    transfer("MOVE", f"books/{first}/{item['id']}.vcf", f"/dav/carddav/books/{first}/renamed.vcf", 201)
    assert request("POST", path="import", params=source, fields=incoming)["rows"][0]["sourceChanged"] is False
    transfer("MOVE", f"books/{first}/renamed.vcf", f"/dav/carddav/books/{second}/moved.vcf", 201)
    moved = request("POST", path="import", params={**source,"book":second}, fields=incoming)
    assert moved["knownSources"] == 0 and moved["rows"][0]["sourceChanged"] is None
    print("PASS CardDAV COPY and MOVE across selected books: Destination, Overwrite, If, UID conflicts, identity, tombstones and privileges")

def carddav_expand():
    book = new_book("DAV expand")
    report = ('<expand-property xmlns="DAV:"><property name="current-user-principal">'
              '<property name="addressbook-home-set" namespace="urn:ietf:params:xml:ns:carddav">'
              '<property name="resourcetype"/></property></property><property name="owner"/></expand-property>')
    _, body = device("REPORT", f"books/{book}/", report, books=[book], Depth="0")
    node = tree(body)
    principal = node.find(".//{DAV:}current-user-principal/{DAV:}response")
    assert principal.findtext("{DAV:}href") == "/dav/carddav/principal/"
    home = principal.find(f".//{CARD_NS}addressbook-home-set/{{DAV:}}response")
    assert home.findtext("{DAV:}href") == "/dav/carddav/books/"
    assert home.find(".//{DAV:}resourcetype/{DAV:}collection") is not None
    assert node.findtext(".//{DAV:}owner/{DAV:}href") == "/dav/carddav/principal/"
    _, body = device("REPORT", "principal/", report, books=[book], Depth="0")
    assert tree(body).find(f".//{CARD_NS}addressbook-home-set/{{DAV:}}response") is not None
    print("PASS CardDAV expand-property across principal, home and collection properties")

def carddav_acl():
    mine = new_book("DAV ACL owned")
    readers = new_book("DAV ACL readers", access="view")
    put_card(mine, "card.vcf", vcard("acl-card", "ACL Card"))
    acl = props("<owner/><group/><supported-privilege-set/><current-user-privilege-set/><acl/><acl-restrictions/>"
                "<inherited-acl-set/><principal-collection-set/>")
    for path in (f"books/{mine}/", f"books/{mine}/card.vcf", "principal/", "books/", ""):
        _, body = device("PROPFIND", path, acl, books=[mine], Depth="0")
        entry = list(responses(body).values())[0]
        assert entry["forbidden"] == ["{DAV:}acl"] and not entry["missing"], (path, entry)
        assert entry["node"].findtext(".//{DAV:}principal-collection-set/{DAV:}href") == "/dav/carddav/"
        assert entry["node"].find(".//{DAV:}supported-privilege/{DAV:}privilege/{DAV:}all") is not None
        assert entry["node"].find(".//{DAV:}current-user-privilege-set//{DAV:}read-acl") is None
        assert entry["node"].find(".//{DAV:}current-user-privilege-set//{DAV:}write-acl") is None
    # Another owner's identity is never disclosed.
    _, body = device("PROPFIND", f"books/{readers}/", acl, books=[readers], who=other, Depth="0")
    node = tree(body)
    assert node.find(".//{DAV:}owner") is not None and node.find(".//{DAV:}owner/{DAV:}href") is None
    assert node.find(".//{DAV:}current-user-privilege-set//{DAV:}write-content") is None
    _, body = device("REPORT", f"books/{mine}/", '<acl-principal-prop-set xmlns="DAV:"><prop><displayname/></prop>'
                     '</acl-principal-prop-set>', books=[mine], expected=403, Depth="0")
    assert b"need-privileges" in body and b"read-acl" in body
    _, body = device("REPORT", "", '<principal-match xmlns="DAV:"><self/><prop><resourcetype/></prop></principal-match>',
                     books=[mine], Depth="0")
    assert list(responses(body)) == ["/dav/carddav/principal/"]
    owned = ('<principal-match xmlns="DAV:"><principal-property><owner/></principal-property>'
             '<prop><getetag/></prop></principal-match>')
    assert list(responses(device("REPORT", f"books/{mine}/", owned, books=[mine], Depth="0")[1])) == [f"/dav/carddav/books/{mine}/card.vcf"]
    assert not responses(device("REPORT", f"books/{readers}/", owned, books=[readers], who=other, Depth="0")[1])
    search = ('<principal-property-search xmlns="DAV:"><property-search><prop><displayname/></prop><match>someone</match>'
              '</property-search><prop><displayname/></prop></principal-property-search>')
    assert not responses(device("REPORT", "", search, books=[mine], Depth="0")[1])
    for path in (f"books/{mine}/", f"books/{mine}/card.vcf"):
        _, body = device("ACL", path, '<acl xmlns="DAV:"/>', books=[mine], expected=403)
        assert b"write-acl" in body
    _, body = put_card(readers, "denied.vcf", vcard("denied", "Denied"), who=other, expected=403)
    assert b"need-privileges" in body and b"bind" in body
    _, body = device("REPORT", f"books/{mine}/", '<C:free-busy-query xmlns:C="urn:ietf:params:xml:ns:caldav"/>',
                     books=[mine], expected=403)
    assert b"supported-report" in body
    print("PASS CardDAV ACL properties, undisclosed owners, ACL reports, refused ACL method and need-privileges on every authorization 403")

def carddav_adversarial():
    import time as clock
    book = new_book("DAV adversarial")
    path = f"books/{book}/"
    def report(body, expected, **headers):
        return device("REPORT", path, body, books=[book], expected=expected, Depth="1", **headers)[1]
    report(" " * (256 * 1024 + 1), 413)
    report("<x>" * 16 + "</x>" * 16, 400)
    report("<x>" + "<y/>" * 4001 + "</x>", 400)
    report(f"<x>{'t' * 1025}</x>", 400)
    report('<!DOCTYPE x [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">]><x>&b;</x>', 400)
    report('<!DOCTYPE x [<!ENTITY a SYSTEM "file:///etc/passwd">]><x>&a;</x>', 400)
    report("<x>&undefined;</x>", 400)
    report("<x><y></x>", 400)
    report("<x/><y/>", 400)
    report(f'<x a="{"v" * 257}"/>', 400)
    device("PROPFIND", path, '<propfind xmlns="urn:example:not-dav"><prop/></propfind>', books=[book], expected=400, Depth="0")
    assert b"supported-report" in report('<x:unknown xmlns:x="urn:example"/>', 403)
    multiget = ('<C:addressbook-multiget xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav"><prop><getetag/></prop>'
                '{}</C:addressbook-multiget>')
    report(multiget.format(f"<href>/dav/carddav/{path}a.vcf</href>" * 101), 507)
    report(multiget.format(f"<href>/dav/carddav/{path}a.vcf</href>" * 1001), 400)
    assert b"supported-filter" in report(query('<C:prop-filter name="FN"/>' * 33), 403)
    assert b"supported-collation" in report(query(text_filter("FN", "a", collation="i;octet")), 403)
    report(query(text_filter("FN", "a", negate_condition="maybe")), 400)
    report(query(""), 400, If="(not a list")
    # The 25,000-contact personal book: the unfiltered query is truncated with a 507 entry, and an unindexed text
    # match over every card finishes within the budget.
    _, body = device("REPORT", "books/personal/", query(""), Depth="1", timeout=30)
    assert "507" in responses(body)["/dav/carddav/books/personal/"]["status"]
    started = clock.monotonic()
    _, body = device("REPORT", "books/personal/", query(text_filter("NOTE", "no-such-note-anywhere")), Depth="1", timeout=30)
    elapsed = clock.monotonic() - started
    assert not responses(body) and elapsed < 10, elapsed
    print(f"PASS CardDAV adversarial parser, report and filter budgets; unindexed text-match over 25,000 contacts took {elapsed:.2f}s")

def source_prepare(address, origin="https://fp-app.localhost"):
    """The operator inputs that point the providers' host names at tests/source_fixture.py, with its own CA."""
    names = ("oauth2.googleapis.com", "people.googleapis.com", "login.microsoftonline.com", "graph.microsoft.com",
             "dav.source.test", "unpinned.source.test")
    run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=Source fixture", "-keyout", "source.key",
        "-out", "source.crt", "-addext", "subjectAltName=" + ",".join("DNS:" + name for name in names),
        "-addext", "basicConstraints=critical,CA:FALSE")
    ca = (root/"source.crt").read_text()
    write("contacts-migration.json", {"destinations":[
        dict(origin="https://" + name, ca=ca, carddav=name.endswith("source.test"),
             **({} if name.startswith("unpinned") else {"address":address})) for name in names]})
    write("contacts-migration-oauth", {"redirectUri":origin + "/apps/org-first/org.fuzzypeanut.contacts",
        "google":{"clientId":"google-client", "clientSecret":"fixture-secret-google"},
        "microsoft":{"clientId":"microsoft-client", "clientSecret":"fixture-secret-microsoft", "tenant":"fixture-tenant"}})
    write("source-mode", "")
    write("source-log", "")
    write("source-ready", "ready")

def source(expected=200, reason=None, who=actor, org="org-first", timeout=5, **fields):
    answer = request("POST", path="import-source", fields=fields, who=who, org=org, expected=expected, timeout=timeout)
    assert reason is None or answer["code"] == reason, answer
    return answer

def consent(provider, kind="granted", **options):
    """Follow a sign-in as the browser would: the provider returns the state with a code."""
    from urllib.parse import parse_qs, urlsplit
    address = urlsplit(source(operation="begin", provider=provider)["authorizationUrl"])
    sent = {key:value[0] for key, value in parse_qs(address.query).items()}
    assert sent["code_challenge_method"] == "S256" and sent["response_type"] == "code" and "offline" not in address.query
    assert sent["redirect_uri"].endswith("/apps/org-first/org.fuzzypeanut.contacts")
    if provider == "google":
        assert address.netloc == "accounts.google.com" and sent["scope"] == "https://www.googleapis.com/auth/contacts.readonly"
    else:
        assert address.path == "/fixture-tenant/oauth2/v2.0/authorize" and sent["scope"] == "openid https://graph.microsoft.com/Contacts.Read"
    body = dict(operation="complete", state=sent["state"], code=f"{kind}.{sent['code_challenge']}")
    return request("POST", path="import-source", fields=body, **options)

DAV_LOGIN = dict(operation="connect", url="https://dav.source.test/", username="source-user", password="fixture-secret-password")

def bring_in(page, book, expected, **choice):
    scope = {"book":book, "format":"vcard"}
    batch = {"text":"".join(contact["text"] for contact in page["contacts"]), "skip_duplicates":True, **choice}
    preview = request("POST", path="import", params=scope, fields=batch)
    result = request("POST", path="import", params=scope, fields={**batch, "confirmation":preview["confirmation"]})
    assert result["affected"] == expected, (result, preview)
    return preview

def direct_import():
    offered = request(path="import-source")
    assert offered == {"google":True, "microsoft":True, "carddav":["https://dav.source.test", "https://unpinned.source.test"]}
    book = request("POST", fields={"name":"Direct import","access":"private"}, path="books", expected=201)["id"]
    names = lambda: sorted(item["name"] for item in request(params={"book":book})["items"])

    # Google: pages, partial data, denial, cancellation, throttling, interruption and replay.
    source(409, "IMPORT_SOURCE_EXPIRED", operation="complete", state="unknown", code="granted.x")
    for kind in ("denied", "withheld"):
        assert consent_error("google", kind) == "IMPORT_SOURCE_REFUSED"
    linked = consent("google")
    assert linked["provider"] == "google" and [f["id"] for f in linked["folders"]] == ["default"]
    read = dict(operation="read", connection=linked["connection"], folder="default")
    first = source(**read, page=0)
    assert [c["name"] for c in first["contacts"]] == ["Google One", "Google Two"] and first["skipped"] == ["Google Oversized"] and first["next"]
    source(400, **read, page=5)
    source(400, **{**read, "folder":"other"}, page=0)
    for person, org in ((other, "org-first"), (actor, "org-second")):
        source(409, "IMPORT_SOURCE_EXPIRED", who=person, org=org, **read, page=0)
        source(409, "IMPORT_SOURCE_EXPIRED", who=person, org=org, operation="close", connection=linked["connection"])
    write("source-mode", "interrupted")
    source(502, "IMPORT_SOURCE_FAILED", **read, page=1)
    write("source-mode", "limited")
    source(429, "IMPORT_SOURCE_LIMITED", **read, page=1)
    write("source-mode", "brief")
    second = source(**read, page=1)
    write("source-mode", "")
    assert [c["name"] for c in second["contacts"]] == ["Google Four"] and not second["next"]
    assert names() == []  # reading changes nothing before the person confirms
    bring_in({"contacts":first["contacts"][:1]}, book, 1)
    bring_in(second, book, 1)
    assert names() == ["Google Four", "Google One"]
    again = consent("google")
    page = source(operation="read", connection=again["connection"], folder="default", page=0)
    assert page["contacts"] == first["contacts"], "the same source record keeps its identifier"
    source(409, "IMPORT_SOURCE_EXPIRED", **read, page=0)  # one connection for each person
    preview = bring_in(page, book, 1)
    assert [row["existingSource"] for row in preview["rows"]] == [True, False]
    bring_in(page, book, 0, skip_duplicates=False)
    write("source-mode", "revoked")
    read["connection"] = again["connection"]
    source(409, "IMPORT_SOURCE_REFUSED", **read, page=0)
    write("source-mode", "")
    source(409, "IMPORT_SOURCE_EXPIRED", **read, page=0)
    short = consent("google", "short")
    time.sleep(2.1)
    source(409, "IMPORT_SOURCE_EXPIRED", operation="read", connection=short["connection"], folder="default", page=0)
    print("PASS Google import: consent, pages, partial data, refusal, throttling, interruption, expiry, isolation and replay")

    # Microsoft: default and selected folders, continuation boundary, licence failure and refused consent.
    linked = consent("microsoft")
    assert linked["folders"] == [{"id":"default","name":"Contacts"}, {"id":"folder=1","name":"Customers"}]
    read = dict(operation="read", connection=linked["connection"])
    write("source-mode", "foreign")
    source(403, "IMPORT_DESTINATION_DENIED", **read, folder="default", page=0)
    write("source-mode", "")
    first = source(**read, folder="default", page=0)
    assert first["next"] and [c["name"] for c in source(**read, folder="default", page=1)["contacts"]] == ["Graph Two"]
    chosen = source(**read, folder="folder=1", page=0)
    assert [c["name"] for c in chosen["contacts"]] == ["Graph Customer"] and not chosen["next"]
    bring_in(chosen, book, 1)
    saved, = request(params={"book":book, "q":"Graph Customer"})["items"]
    detail = request(id=saved["id"], params={"book":book})
    assert detail["groups"] == ["Blue  category"] and detail["profile"]["addresses"][0]["value"] == "1 Main St\nSpringfield"
    write("source-mode", "unlicensed")
    source(409, "IMPORT_SOURCE_REFUSED", **read, folder="default", page=0)
    write("source-mode", "")
    from urllib.parse import parse_qs, urlsplit
    pending = source(operation="begin", provider="microsoft")["authorizationUrl"]
    state = parse_qs(urlsplit(pending).query)["state"][0]
    source(409, "IMPORT_SOURCE_EXPIRED", who=other, operation="refuse", state=state)
    assert source(operation="refuse", state=state) == {"refused":True}
    source(409, "IMPORT_SOURCE_EXPIRED", operation="complete", state=state, code="granted.x")
    print("PASS Microsoft import: folders, pages, continuation boundary, licence failure and refused consent")

    # CardDAV: discovery, selection, foreign redirects and homes, address policy, partial data and a changed source.
    source(409, "IMPORT_SOURCE_REFUSED", **{**DAV_LOGIN, "password":"wrong"})
    for address in ("https://people.googleapis.com/", "https://elsewhere.test/", "http://dav.source.test/", "https://127.0.0.1/",
                    "https://user@dav.source.test/", "https://dav.source.test:8443/"):
        source(403, "IMPORT_DESTINATION_DENIED", **{**DAV_LOGIN, "url":address})
    source(502, "IMPORT_SOURCE_FAILED", **{**DAV_LOGIN, "url":"https://unpinned.source.test/"})
    for mode in ("foreign", "foreign-home"):
        write("source-mode", mode)
        source(403, "IMPORT_DESTINATION_DENIED", **DAV_LOGIN)
    write("source-mode", "")
    linked = source(**DAV_LOGIN)
    people = "https://dav.source.test/dav/books/people/"
    assert linked["folders"] == [{"id":people,"name":"People & friends"}, {"id":"https://dav.source.test/dav/books/empty/","name":"Empty"},
        {"id":"https://dav.source.test/dav/books/photos/","name":"Photos"},
        {"id":"https://dav.source.test/dav/books/late/","name":"Late"}]
    read = dict(operation="read", connection=linked["connection"], page=0)
    assert source(**read, folder="https://dav.source.test/dav/books/empty/") == {"contacts":[], "skipped":[], "next":False}
    page = source(**read, folder=people)
    assert sorted(c["name"] for c in page["contacts"]) == ["Dav One", "Dav Two"] and sorted(page["skipped"]) == ["broken.vcf", "gone.vcf"]
    assert "PHOTO" not in page["contacts"][0]["text"]
    bring_in(page, book, 2)
    saved, = request(params={"book":book, "q":"Dav Two"})["items"]
    request("PUT", saved["id"], dict(name="Dav Two edited here", email="", telephone=""), saved["revision"], params={"book":book})
    write("source-mode", "changed")
    preview = bring_in(source(**read, folder=people), book, 0)
    write("source-mode", "")
    assert {row["name"]:row["sourceChanged"] for row in preview["rows"]} == {"Dav One":False, "Dav Changed":True}
    assert "Dav Two edited here" in names()
    # Whole cards with photographs: the page is cut until it can be read, and only the card that is too large is left out.
    received, skipped, page_number, more = [], [], 0, True
    while more:
        page = source(**{**read, "page":page_number}, folder="https://dav.source.test/dav/books/photos/")
        received += [c["name"] for c in page["contacts"]]
        skipped += page["skipped"]
        page_number, more = page_number + 1, page["next"]
    assert received == [f"Photo {i:02}" for i in range(40) if i != 7] and skipped == ["07.vcf"], (received, skipped)
    assert page_number > 2
    # A page without an answer in time is cut too. A card that is slow twice on its own is left out, and the next one is read.
    late = dict(read, folder="https://dav.source.test/dav/books/late/")
    assert source(**late, timeout=40) == {"contacts":[], "skipped":["0.vcf"], "next":True}
    page = source(**{**late, "page":1})
    assert [c["name"] for c in page["contacts"]] == ["Late 1"] and page["skipped"] == [] and not page["next"]

    # One person's slow source leaves the service usable, for that person too.
    from concurrent.futures import ThreadPoolExecutor
    write("source-mode", "slow")
    with ThreadPoolExecutor(1) as pool:
        slow = pool.submit(source, **read, folder=people)
        time.sleep(1)
        source(429, "IMPORT_SOURCE_BUSY", **read, folder=people)
        for person in (actor, other):
            source(who=person, operation="begin", provider="google")
        write("source-mode", "")
        theirs = source(who=other, **DAV_LOGIN)["connection"]
        assert source(who=other, operation="close", connection=theirs) == {"closed":True}
        assert len(slow.result()["contacts"]) == 2
    # A client that goes away still leaves a record of the use, without an outcome (checked in tests/run.sh).
    write("source-mode", "slow")
    try:
        request("POST", path="import-source", fields={**read, "folder":people}, timeout=1)
        raise AssertionError("the slow source answered")
    except TimeoutError:
        pass
    write("source-mode", "")
    time.sleep(1)
    direct = source(**{**DAV_LOGIN, "url":people})
    assert [f["id"] for f in direct["folders"]] == [people]
    assert source(operation="close", connection=direct["connection"]) == {"closed":True}
    kept = source(**DAV_LOGIN)["connection"]
    write("source-kept", kept)

    log = [json.loads(line) for line in (root/"source-log").read_text().splitlines()]
    assert {method for host, method, path in log if not path.endswith("/token")} == {"GET", "PROPFIND", "REPORT"}
    assert all(method == "POST" for host, method, path in log if path.endswith("/token"))
    # Both cards, then the slow one twice, then the other one.
    assert [method for host, method, path in log if path == "/dav/books/late/"] == ["PROPFIND"] + ["REPORT"] * 4
    assert "unpinned.source.test" not in {host for host, *_ in log}, "a private DNS answer must not be used"
    print("PASS CardDAV import: discovery, selection, redirect and address policy, partial data, changed source; no source was changed")

def read_book(address, org="org-first", timeout=50, **login):
    """Every page of one CardDAV book."""
    linked = source(org=org, timeout=timeout, **{**DAV_LOGIN, "url":address, **login})
    contacts, skipped, page, more = [], [], 0, True
    while more:
        answer = source(org=org, timeout=timeout, operation="read", connection=linked["connection"], folder=linked["folders"][0]["id"], page=page)
        contacts += answer["contacts"]
        skipped += answer["skipped"]
        page, more = page + 1, answer["next"]
    return contacts, skipped

def direct_import_complete():
    """No entry of a remote book disappears silently, and no reply can exhaust the 128 MiB the package has (tests/run.sh)."""
    from concurrent.futures import ThreadPoolExecutor
    wait_for_contacts()
    site = "https://dav.source.test/dav/"
    contacts, skipped = read_book(site + "odd/")
    assert sorted(c["name"] for c in contacts) == ["Odd 0", "Odd 1", "Odd 2", "Odd a"], contacts
    assert sorted(skipped) == ["3.vcf", "9.vcf"], skipped
    for name in ("cut", "stuck"):
        linked = source(**{**DAV_LOGIN, "url":f"{site}{name}/"})
        for _ in range(2):  # the refused report does not end the connection
            source(502, "IMPORT_SOURCE_INCOMPLETE", operation="read", connection=linked["connection"], folder=f"{site}{name}/", page=0)
    source(502, "IMPORT_SOURCE_INCOMPLETE", **{**DAV_LOGIN, "url":site + "cut-home/"})
    print("PASS CardDAV import: other path spellings, cards the server fails on, a foreign card and cut listings are all reported")

    # Contacts' own server lists 1000 cards and then answers 507. tests/run.sh stored 1500 cards in this book.
    large = "10000000-0000-4000-8000-00000000000a"
    write("source-books", ["org-second", [large]])
    contacts, skipped = read_book(f"{site}carddav/books/{large}/", org="org-second")
    assert {c["name"] for c in contacts} == {f"Large {i:04}" for i in range(1, 1501)} and len(contacts) == 1500 and not skipped, (len(contacts), skipped)
    target = request("POST", fields={"name":"Copy of a large book","access":"private"}, path="books", org="org-second", expected=201)["id"]
    imported = 0
    for start in range(0, 1500, 50):
        scope, batch = {"book":target, "format":"vcard"}, {"text":"".join(c["text"] for c in contacts[start:start + 50]), "skip_duplicates":True}
        preview = request("POST", path="import", params=scope, fields=batch, org="org-second")
        imported += request("POST", path="import", params=scope, fields={**batch, "confirmation":preview["confirmation"]}, org="org-second")["affected"]
    assert imported == 1500
    # The personal book of org-first has 25,000 cards, more than one import may list.
    write("source-books", ["org-first", ["personal"]])
    linked = source(**{**DAV_LOGIN, "url":site + "carddav/books/personal/"}, timeout=50)
    source(502, "IMPORT_SOURCE_INCOMPLETE", operation="read", connection=linked["connection"], folder=linked["folders"][0]["id"], page=0, timeout=50)
    print("PASS CardDAV import of 1500 contacts from Contacts' own server is complete, and a book over the limit is refused")

    # Two people in each of three organizations use every operation the service has. One person can use only one.
    people = [(viewer, "org-first"), (member, "org-first"), (editor, "org-second"), (foreign, "org-second"),
              (actor, "org-legacy"), (other, "org-legacy")]
    def attack(person, address, expected, reason):
        who, org = person
        linked = source(who=who, org=org, timeout=50, **{**DAV_LOGIN, "url":address})
        return source(expected, reason, who=who, org=org, timeout=50, operation="read", connection=linked["connection"], folder=address, page=0)
    for kind in ("nested", "flat", "attributes"):
        with ThreadPoolExecutor(len(people)) as pool:
            for result in [pool.submit(attack, person, f"{site}bomb/{kind}/", 502, "IMPORT_SOURCE_INCOMPLETE") for person in people]:
                result.result()
    # The largest valid listings at once. The multiget then fails, so only listing and memory matter here.
    with ThreadPoolExecutor(len(people)) as pool:
        for result in [pool.submit(attack, person, f"{site}bomb/cards/", 502, "IMPORT_SOURCE_FAILED") for person in people]:
            result.result()
    linked = consent("google")
    write("source-mode", "bomb")
    answer = source(operation="read", connection=linked["connection"], folder="default", page=0, timeout=50)
    write("source-mode", "")
    assert answer == {"contacts":[], "skipped":["Unnamed (too large)"], "next":False}, answer
    print("PASS six people reading hostile or very large replies at once leave Contacts running in 128 MiB")

def direct_import_fair():
    """One organization cannot use up the operations or the memory that direct imports share."""
    from concurrent.futures import ThreadPoolExecutor
    wait_for_contacts()
    site = "https://dav.source.test/dav/"
    people = dict(DAV_LOGIN, url=site + "books/people/")
    crowd = (actor, other, editor, viewer, member, twin_one)
    write("source-mode", "waiting")
    with ThreadPoolExecutor(2) as pool:
        slow = [pool.submit(source, who=who, timeout=20, **people) for who in crowd[:2]]
        time.sleep(1)
        write("source-mode", "")
        for who in crowd[2:]:
            source(429, "IMPORT_SOURCE_BUSY", who=who, **people)
        # Belonging to several organizations gives nobody a second operation.
        source(429, "IMPORT_SOURCE_BUSY", who=actor, org="org-second", **people)
        for who in (editor, foreign):
            assert source(who=who, org="org-second", **people)["folders"]
        assert not any(result.done() for result in slow), "the other organization did not have to wait"
        for result in slow:
            assert result.result()["folders"]
    assert source(who=editor, **people)["folders"], "the operations are free again"

    def list_large(who, org, expected, reason):
        linked = source(who=who, org=org, timeout=50, **{**DAV_LOGIN, "url":site + "bomb/cards/"})["connection"]
        source(expected, reason, who=who, org=org, timeout=50, operation="read", connection=linked, folder=site + "bomb/cards/", page=0)
        return linked
    # The listing of this source is held. Only its cards cannot be read.
    first = [list_large(who, "org-first", 502, "IMPORT_SOURCE_FAILED") for who in crowd[:2]]
    list_large(editor, "org-first", 429, "IMPORT_SOURCE_BUSY")
    source(429, "IMPORT_SOURCE_BUSY", who=viewer, timeout=50, **{**DAV_LOGIN, "url":site + "wide/"})
    for who in (actor, other):
        list_large(who, "org-second", 502, "IMPORT_SOURCE_FAILED")
    source(who=actor, operation="close", connection=first[0])
    list_large(editor, "org-first", 502, "IMPORT_SOURCE_FAILED")
    print("PASS one organization with slow sources and large listings leaves operations and memory for another")

def carddav_hostile():
    """The parser of the direct imports also reads requests to Contacts' own CardDAV server."""
    from concurrent.futures import ThreadPoolExecutor
    wait_for_contacts()
    # Valid reports over 25,000 cards, so the parsed request stays in memory while the database works.
    junk = [("<a>" * 13 + "</a>" * 13) * 300, "<a/>" * 3900, "<a a='' b='' c='' d='' e='' f='' g='' h=''/>" * 3900]
    find = text_filter("NOTE", "no-such-note-anywhere")
    with ThreadPoolExecutor(48) as pool:
        # 503 is the database pool's limit. It bounds how many parsed requests are held at once.
        answers = [pool.submit(device, "REPORT", "books/personal/", query(find).replace("</C:addressbook-query>", junk[i % 3] + "</C:addressbook-query>"),
                               expected=(207, 400, 503), Depth="1", timeout=120) for i in range(144)]
        for answer in answers:
            answer.result()
    device("REPORT", "books/personal/", query(find), Depth="1", timeout=30)
    print("PASS 48 hostile CardDAV requests at once leave Contacts running in 128 MiB")

def carddav_memory():
    """Large cards near the 200 KiB limit, read with their data by many devices at once. On a server that loads a
    whole book into memory at once, a few of these reports fill the 128 MiB; the budget keeps each answer small and
    refuses the rest, so Contacts stays alive."""
    from concurrent.futures import ThreadPoolExecutor
    wait_for_contacts()
    book = "10000000-0000-4000-8000-0000000000aa"
    heavy = query(text_filter("FN", "Huge"), prop="<getetag/><C:address-data/>")
    def ask(_):
        return device("REPORT", f"books/{book}/", heavy, books=[book], org="org-second",
                      Depth="1", expected=(207, 503), timeout=120)[0]
    with ThreadPoolExecutor(48) as pool:
        list(pool.map(ask, range(144)))
    # Pool completeness: a burst in which requests gave up mid-answer must not leave connections taken for good.
    # Fire more concurrent cheap requests than the pool holds; every one must still be answered.
    import time
    time.sleep(2)
    def cheap(_):
        return device("PROPFIND", f"books/{book}/", props("<getetag/>"), books=[book], org="org-second",
                      Depth="0", expected=(207,), timeout=30)[0]
    with ThreadPoolExecutor(16) as small:
        list(small.map(cheap, range(16)))
    # A write into a book that already holds many large cards must not load them all for a check (the Calendar
    # fault): a PUT or DELETE here touches only its own card, so these large writes stay within the limit too.
    # Bulk goes in a preserved, unmapped line (as a real large card does); the NOTE model field is capped, so a
    # card this size keeps its weight in an original line that is stored and rendered byte-for-byte.
    big = "X-FP-BIG:" + "w" * 190000
    def writer(i):
        name = f"mem-write-{i}.vcf"
        device("PUT", f"books/{book}/{name}", vcard(f"mw{i}", "Memory Write", big), expected=(201, 204),
               books=[book], org="org-second", timeout=60)
        device("DELETE", f"books/{book}/{name}", expected=(204,), books=[book], org="org-second", timeout=60)
    with ThreadPoolExecutor(16) as writers:
        list(writers.map(writer, range(32)))
    print("PASS 48 large-card CardDAV reports and 32 large writes at once leave Contacts running in 128 MiB")

def carddav_memory_shapes():
    """Four shapes that each exhausted the 128 MiB limit before the bound: a property named many times, a
    principal-match that returns a whole book, a single very large card, and reports that wait for a place while a
    second member of another organization must still be answered promptly."""
    from concurrent.futures import ThreadPoolExecutor
    import time
    wait_for_contacts()
    book = "10000000-0000-4000-8000-0000000000aa"   # org-second, 600 cards near the size limit
    # 1. A property named many times is answered once, not multiplied until it fills the limit.
    repeated = query(text_filter("FN", "Huge"), prop="<getetag/>" + "<C:address-data/>" * 500)
    _, body = device("REPORT", f"books/{book}/", repeated, books=[book], org="org-second", Depth="1",
                     expected=(207,), timeout=120)
    assert len(body) < 4 * 1024 * 1024, f"repeated names were not de-duplicated ({len(body)} bytes)"
    # 3. A single very large card with its data named many times stays within the limit.
    listing = responses(device("PROPFIND", f"books/{book}/", props("<getetag/>"), books=[book], org="org-second",
                               Depth="1", timeout=60)[1])
    one = next(href for href in listing if href.endswith(".vcf")).rsplit("/", 1)[1]
    device("PROPFIND", f"books/{book}/{one}", props("<getetag/>" + "<C:address-data/>" * 2000),
           books=[book], org="org-second", Depth="0", expected=(207,), timeout=60)
    # 2. principal-match that returns every card of the owned book goes through the shared budget, not a
    # per-request answer with no common limit. The device's identity owns this book, so owner-members applies.
    match_report = ('<D:principal-match xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav">'
                    '<D:principal-property><D:owner/></D:principal-property>'
                    '<D:prop><D:getetag/><C:address-data/></D:prop></D:principal-match>')
    def match_all(_):
        return device("REPORT", f"books/{book}/", match_report, books=[book], org="org-second", Depth="1",
                      expected=(207, 503), timeout=120)[0]
    with ThreadPoolExecutor(48) as pool:
        list(pool.map(match_all, range(48)))
    # 4. While one member's reports wait for a place, a second member of another organization is answered promptly.
    other = new_book("second member")
    heavy = query(text_filter("FN", "Huge"), prop="<getetag/><C:address-data/>")
    def wait_heavy(_):
        return device("REPORT", f"books/{book}/", heavy, books=[book], org="org-second", Depth="1",
                      expected=(207, 503), timeout=120)[0]
    pool = ThreadPoolExecutor(8)
    busy = [pool.submit(wait_heavy, i) for i in range(8)]
    time.sleep(0.3)
    start = time.monotonic()
    device("PROPFIND", f"books/{other}/", props("<getetag/>"), books=[other], Depth="0", expected=(207,), timeout=15)
    elapsed = time.monotonic() - start
    assert elapsed < 2.0, f"a second member waited {elapsed:.1f}s while another's reports held the pool"
    for answer in busy:
        answer.result()
    pool.shutdown()
    # 5. A home listing of 32 books with the property set at the entrance limit (64 distinct unknown names in a
    # 256-character namespace, plain and fully escaped) stays within the limit; a set over the limit is refused.
    shelf = [new_book(f"home-budget {i}") for i in range(32)]
    def home_report(ns, count):
        names = "".join(f"<z:p{i}/>" for i in range(count))
        return f'<propfind xmlns="DAV:" xmlns:z="{ns}"><prop>{names}</prop></propfind>'
    for ns in ("urn:example:" + "n" * 244, "urn:" + "&amp;" * 50):
        device("PROPFIND", "books/", home_report(ns, 64), books=shelf, Depth="1", expected=(207,), timeout=60)
    device("PROPFIND", "books/", home_report("urn:x", 65), books=shelf, Depth="1", expected=(400,), timeout=30)
    print("PASS repeated names, principal-match, a single large card, a waiting burst and a 32-book home listing stay within 128 MiB")

def consent_error(provider, kind):
    return consent(provider, kind, expected=409)["code"]

def direct_import_restart():
    # Credentials are only in memory. A restart ends the connection, and connecting again repeats nothing.
    wait_for_contacts()
    people = "https://dav.source.test/dav/books/people/"
    source(409, "IMPORT_SOURCE_EXPIRED", operation="read", connection=(root/"source-kept").read_text(), folder=people, page=0)
    book, = (row["id"] for row in request(path="books")["items"] if row["name"] == "Direct import")
    linked = source(**DAV_LOGIN)
    preview = bring_in(source(operation="read", connection=linked["connection"], folder=people, page=0), book, 0)
    assert preview["knownSources"] == 2
    print("PASS a restart drops source credentials and a repeated import adds nothing")


if sys.argv[1] == "browser_fixture":
    from browser_fixture import serve
    wait_for_contacts()
    serve({"owner":("org-first", actor), "recipient":("org-first",editor),
           "unrelated":("org-first",other), "foreign":("org-second",foreign)}, token)
elif sys.argv[1] == "library":
    pass  # tests/source_fixture.py uses the functions above
elif sys.argv[1] == "prepare":
    prepare()
elif sys.argv[1] == "crud":
    test()
elif sys.argv[1] == "browsing":
    browsing()
elif sys.argv[1] == "books":
    books()
elif sys.argv[1] == "bulk":
    bulk()
elif sys.argv[1] == "exchange":
    exchange()
elif sys.argv[1] == "merge":
    merge()
elif sys.argv[1] == "suggestions":
    suggestions()
elif sys.argv[1] == "carddav":
    carddav()
elif sys.argv[1] == "gallery":
    gallery()
elif sys.argv[1] == "guided_import":
    guided_import()
elif sys.argv[1] == "source_prepare":
    source_prepare(*sys.argv[2:])
elif sys.argv[1] in ("settings_admin", "personal_book", "direct_import", "direct_import_restart", "direct_import_complete", "direct_import_fair", "carddav_hostile", "carddav_memory", "carddav_memory_shapes", "legacy_books", "sharing_manage", "sharing_roles", "book_delete", "sharing_before", "sharing_after",
        "carddav_options", "carddav_properties", "carddav_conditions", "carddav_preconditions", "carddav_vcard",
        "carddav_query", "carddav_copy_move", "carddav_expand", "carddav_acl", "carddav_adversarial"):
    globals()[sys.argv[1]]()
else:
    assert wait_for_contacts()["items"][0]["id"] == (root/"persistent-id").read_text()
    print("PASS Contacts persisted after replacement of its in-memory runtime state")
