"""Synthetic Google, Microsoft and CardDAV sources on one HTTPS address. Replies follow the providers' published formats.

Contacts reaches it because the test's destination policy pins the providers' real host names to this container and
trusts its throwaway CA. No real provider is contacted. /fixture/source-mode selects a failure, and
/fixture/source-log records every request so the test can prove that no source was changed.
"""
import base64
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import ssl
import sys
import time
from urllib.parse import parse_qs, urlsplit
from xml.sax.saxutils import escape

ROOT = Path("/fixture")
CLIENTS = json.loads((ROOT / "contacts-migration-oauth").read_text())
BASIC = "Basic " + base64.b64encode(b"source-user:fixture-secret-password").decode()
brief = []


def b64(value):
    return base64.urlsafe_b64encode(value).decode().rstrip("=")


def person(ident, name, **more):
    return {"resourceName": f"people/{ident}", "etag": "%x", "names": [
        {"metadata": {"primary": True}, "displayName": name, "givenName": name.split()[0], "familyName": name.split()[-1]}], **more}


GOOGLE = {None: {"connections": [
    person("c1", "Google One", emailAddresses=[{"value": "one@google.invalid", "type": "home", "metadata": {"primary": True}}],
           phoneNumbers=[{"value": "+1 555 0201", "type": "mobile"}], organizations=[{"name": "Fixture Ltd", "title": "Tester"}]),
    person("c2", "Google Two"),
    person("c3", "Google Oversized", biographies=[{"value": "x" * 3000}])],
    "nextPageToken": "page-2", "totalPeople": 4, "totalItems": 4},
    "page-2": {"connections": [person("c4", "Google Four")], "totalPeople": 4, "totalItems": 4}}
GRAPH = "https://graph.microsoft.com/v1.0/"


def outlook(ident, name):
    return {"@odata.etag": "W/\"1\"", "id": ident, "displayName": name, "givenName": name.split()[0], "surname": name.split()[-1],
            "companyName": None, "jobTitle": None, "personalNotes": "", "emailAddresses": [
                {"name": name, "address": name.replace(" ", ".").lower() + "@outlook.invalid"}],
            "businessPhones": ["+1 555 0301"], "homePhones": [], "mobilePhone": None, "businessAddress": {},
            "homeAddress": {"street": "1 Main St", "city": "Springfield"}, "otherAddress": {}, "categories": ["Blue, category"]}


CARDS = {
    "/dav/books/people/one.vcf": "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:dav-one\r\nFN:Dav One\r\nN:One;Dav;;;\r\n"
                                 "EMAIL;TYPE=HOME:one@dav.invalid\r\nPHOTO;ENCODING=b;TYPE=PNG:AAAA\r\nNOTE:a & b <c>\r\nEND:VCARD\r\n",
    "/dav/books/people/two.vcf": "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:dav-two\r\nFN:Dav Two\r\nN:Two;Dav;;;\r\nEND:VCARD\r\n",
    "/dav/books/people/broken.vcf": "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:dav-broken\r\nEND:VCARD\r\n",
}
# A server that sends whole cards, whatever was asked: more than one reply can hold, and one card too large on its own.
PHOTOS = {f"/dav/books/photos/{i:02}.vcf": f"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:photo-{i}\r\nFN:Photo {i:02}\r\nPHOTO;ENCODING=b;TYPE=JPEG:"
          + "A" * (300_000 if i == 7 else 150_000) + "\r\nEND:VCARD\r\n" for i in range(40)}

# The server never answers in time for a page with the first card.
LATE = {f"/dav/books/late/{i}.vcf": f"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:late-{i}\r\nFN:Late {i}\r\nEND:VCARD\r\n" for i in range(2)}


# A server that spells paths differently, fails to describe some cards and lists one card of another book.
ODD = "/dav/odd/"
PLAIN = "<d:resourcetype/><d:getetag>\"1\"</d:getetag>"
BOOK = "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>{}</d:displayname>"
CUT = ("<d:response><d:href>{}</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status>"
       "<d:error><d:number-of-matches-within-limits/></d:error></d:response>")


def closing(text, more):
    """The same multistatus with one more part."""
    return text.replace("</d:multistatus>", more + "</d:multistatus>")


def hostile(kind):
    """Small replies that cost many times their size when they are held as a tree, and one that is as large as allowed."""
    part = {"nested": ("<a>" * 12 + "</a>" * 12) * 6600,
            "flat": "<a/>" * 79_000,
            "attributes": "<a a='' b='' c='' d='' e='' f='' g='' h=''/>" * 79_000,
            "cards": ""}[kind]
    if kind == "cards":
        # Valid, and just under the limits of one reply.
        return multistatus(*((f"/dav/bomb/{kind}/{i}-{'x' * 180}.vcf", PLAIN) for i in range(9_900)))
    return closing(multistatus(), f"<d:response>{part}</d:response>")


def ourselves(command, path, body, depth):
    """Contacts' own CardDAV server, reached as the Gateway would for a connected device of org-second."""
    from ssl import create_default_context
    from urllib.error import HTTPError
    from urllib.request import Request, urlopen
    sys.argv[1:] = ["library"]
    import crud
    tls = create_default_context(cafile=ROOT / "ca.crt")
    tls.load_cert_chain(ROOT / "tls.crt", ROOT / "tls.key")
    org, books = json.loads((ROOT / "source-books").read_text())
    proof = crud.token(org, crud.actor, device_protocol="carddav", device_books=books)
    asked = Request(crud.url.rsplit("/", 1)[0] + path.removeprefix("/dav/carddav").replace("/", "/dav/", 1), method=command,
                    data=body.encode(), headers={"Authorization": "Bearer " + proof, "Depth": depth, "Content-Type": "application/xml"})
    try:
        answer = urlopen(asked, context=tls, timeout=30)
    except HTTPError as error:
        answer = error
    with answer:
        return answer.code, answer.read().decode()


def multistatus(*responses):
    return ("<?xml version=\"1.0\"?><d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:carddav\">"
            + "".join(f"<response xmlns=\"DAV:\" xmlns:d=\"DAV:\"><d:href>{href}</d:href>" + (f"<d:propstat><d:prop>{prop}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>"
                      if prop is not None else "<d:status>HTTP/1.1 404 Not Found</d:status>") + "</response>" for href, prop in responses)
            + "</d:multistatus>")


class Source(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, status, value, kind="application/json", headers=(), short=False):
        content = (value if isinstance(value, str) else json.dumps(value)).encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(content) + (100 if short else 0)))
        for name, text in headers:
            self.send_header(name, text)
        self.end_headers()
        self.wfile.write(content)
        if short:
            self.close_connection = True

    def answer(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
        host, url = self.headers["Host"], urlsplit(self.path)
        mode = (ROOT / "source-mode").read_text()
        with (ROOT / "source-log").open("a") as log:
            log.write(json.dumps([host, self.command, url.path]) + "\n")
        time.sleep({"slow": 3, "waiting": 7}.get(mode, 0))
        query = {key: value[0] for key, value in parse_qs(url.query).items()}
        if self.command == "POST" and (host, url.path) in (("oauth2.googleapis.com", "/token"),
                ("login.microsoftonline.com", "/fixture-tenant/oauth2/v2.0/token")):
            return self.token(host, {key: value[0] for key, value in parse_qs(body).items()})
        if host == "dav.source.test":
            return self.dav(url.path, body, mode)
        if self.command != "GET" or self.headers.get("Authorization") != f"Bearer fixture-secret-token-{host}":
            return self.reply(401, {"error": {"code": 401, "status": "UNAUTHENTICATED"}})
        if mode == "revoked":
            return self.reply(401, {"error": {"code": 401, "status": "UNAUTHENTICATED"}})
        if mode == "unlicensed":
            return self.reply(403, {"error": {"code": "ErrorAccessDenied", "message": "Access is denied."}})
        if mode == "limited" or (mode == "brief" and not brief):
            brief.append(1)
            return self.reply(429, {"error": {"code": 429, "status": "RESOURCE_EXHAUSTED"}},
                              headers=[("Retry-After", "1" if mode == "brief" else "60")])
        if host == "people.googleapis.com" and url.path == "/v1/people/me":
            return self.reply(200, {"resourceName": "people/account-1", "etag": "%x"})
        if host == "people.googleapis.com" and url.path == "/v1/people/me/connections":
            assert query["pageSize"] == "50" and "names" in query["personFields"]
            if mode == "bomb":
                return self.reply(200, '{"connections":[{"resourceName":"a","x":[' + '{"":0},' * 550_000 + "0]}]}")
            return self.reply(200, GOOGLE[query.get("pageToken")], short=mode == "interrupted" and "pageToken" in query)
        if host == "graph.microsoft.com":
            assert self.headers["Prefer"] == 'IdType="ImmutableId"'
            if url.path == "/v1.0/me/contactFolders":
                return self.reply(200, {"value": [{"id": "folder=1", "displayName": "Customers"}]})
            if url.path == "/v1.0/me/contacts":
                if "$skip" in query:
                    return self.reply(200, {"value": [outlook("AAk2", "Graph Two")]})
                link = "https://elsewhere.test/v1.0/me/contacts" if mode == "foreign" else GRAPH + "me/contacts?$top=50&$skip=50"
                return self.reply(200, {"value": [outlook("AAk1", "Graph One")], "@odata.nextLink": link})
            if url.path in ("/v1.0/me/contactFolders/folder=1/contacts", "/v1.0/me/contactFolders/folder%3D1/contacts"):
                return self.reply(200, {"value": [outlook("AAk3", "Graph Customer")]})
        self.reply(404, {"error": {"code": 404}})

    def token(self, host, form):
        name = "google" if "google" in host else "microsoft"
        client = CLIENTS[name]
        # The test puts the PKCE challenge in the code, as a provider would remember it.
        kind, _, challenge = form["code"].partition(".")
        if kind == "denied" or form.get("grant_type") != "authorization_code" or form["client_id"] != client["clientId"] \
                or form["client_secret"] != client["clientSecret"] or form["redirect_uri"] != CLIENTS["redirectUri"] \
                or b64(sha256(form["code_verifier"].encode()).digest()) != challenge:
            return self.reply(400, {"error": "invalid_grant"})
        granted = {"token_type": "Bearer", "expires_in": 2 if kind == "short" else 3599}
        if name == "google":
            granted.update(access_token="fixture-secret-token-people.googleapis.com",
                           scope="openid" if kind == "withheld" else "https://www.googleapis.com/auth/contacts.readonly")
        else:
            identity = {"iss": "https://login.microsoftonline.com/fixture-tenant/v2.0", "sub": "account-1", "aud": client["clientId"]}
            granted.update(access_token="fixture-secret-token-graph.microsoft.com", scope="openid https://graph.microsoft.com/Contacts.Read",
                           id_token=".".join((b64(b"{}"), b64(json.dumps(identity).encode()), "signature")))
        self.reply(200, granted)

    def dav(self, path, body, mode):
        def xml(*responses):
            self.reply(207, multistatus(*responses), "application/xml; charset=utf-8")
        if self.headers.get("Authorization") != BASIC:
            return self.reply(401, "", headers=[("WWW-Authenticate", 'Basic realm="source"')])
        if path.startswith("/dav/carddav/"):
            return self.reply(*ourselves(self.command, path, body, self.headers["Depth"]), "application/xml; charset=utf-8")
        if path.startswith(("/dav/odd/", "/dav/cut/", "/dav/stuck/", "/dav/bomb/")):
            return self.unusual(path, body)
        if self.command == "PROPFIND" and path in ("/dav/wide/", "/dav/wide/home/"):
            # As many books, with as long addresses, as a connection may have.
            if path == "/dav/wide/":
                return xml((path, f"<d:resourcetype/><c:addressbook-home-set><d:href>{path}home/</d:href></c:addressbook-home-set>"))
            return xml(*((f"{path}{i}-{'x' * 8000}/", BOOK.format(i)) for i in range(200)))
        if self.command == "PROPFIND" and path == "/dav/cut-home/":
            return xml((path, f"<d:resourcetype/><c:addressbook-home-set><d:href>{path}home/</d:href></c:addressbook-home-set>"))
        if self.command == "PROPFIND" and path == "/dav/cut-home/home/":
            return self.reply(207, closing(multistatus((path + "one/", BOOK.format("One"))), CUT.format(path)), "application/xml")
        if self.command == "PROPFIND" and path == "/.well-known/carddav":
            target = "https://elsewhere.test/dav/" if mode == "foreign" else "/dav/"
            return self.reply(301, "", headers=[("Location", target)])
        if self.command == "PROPFIND" and path == "/dav/":
            return xml((path, "<d:resourcetype><d:collection/></d:resourcetype><d:current-user-principal>"
                              "<d:href>/dav/principal/</d:href></d:current-user-principal>"))
        if self.command == "PROPFIND" and path == "/dav/principal/":
            home = "https://elsewhere.test/dav/books/" if mode == "foreign-home" else "/dav/books/"
            return xml((path, f"<d:resourcetype/><c:addressbook-home-set><d:href>{home}</d:href></c:addressbook-home-set>"))
        book = "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>{}</d:displayname>"
        if self.command == "PROPFIND" and path == "/dav/books/":
            assert self.headers["Depth"] == "1"
            return xml((path, "<d:resourcetype><d:collection/></d:resourcetype>"), ("/dav/books/people/", book.format("People &amp; friends")),
                       ("/dav/books/empty/", book.format("Empty")),
                       ("/dav/books/photos/", book.format("Photos")), ("/dav/books/late/", book.format("Late")))
        if self.command == "PROPFIND" and path == "/dav/books/late/":
            return xml((path, book.format("Late")), *((card, "<d:resourcetype/><d:getetag>\"1\"</d:getetag>") for card in LATE))
        if self.command == "REPORT" and path == "/dav/books/late/":
            if "/dav/books/late/0.vcf" in body:
                time.sleep(10)
            return xml(*((card, f"<c:address-data>{escape(text)}</c:address-data>") for card, text in LATE.items() if card in body))
        if self.command == "PROPFIND" and path == "/dav/books/photos/":
            return xml((path, book.format("Photos")), *((card, "<d:resourcetype/><d:getetag>\"1\"</d:getetag>") for card in PHOTOS))
        if self.command == "REPORT" and path == "/dav/books/photos/":
            return xml(*((card, f"<c:address-data>{escape(text)}</c:address-data>") for card, text in PHOTOS.items() if card in body))
        if self.command == "PROPFIND" and path == "/dav/books/empty/":
            return xml((path, book.format("Empty")))
        if self.command == "PROPFIND" and path == "/dav/books/people/":
            entries = [] if self.headers["Depth"] == "0" else [(card, "<d:resourcetype/><d:getetag>\"1\"</d:getetag>")
                                                               for card in [*CARDS, "/dav/books/people/gone.vcf"]]
            return xml((path, book.format("People &amp; friends")), *entries)
        if self.command == "REPORT" and path == "/dav/books/people/":
            assert '<C:prop name="EMAIL"/>' in body and "PHOTO" not in body
            assert "addressbook-multiget" in body and "/dav/books/people/gone.vcf" in body
            changed = (lambda text: text.replace("Dav Two", "Dav Changed")) if mode == "changed" else (lambda text: text)
            return xml(*((card, f"<c:address-data>{escape(changed(text), {chr(13): '&#13;'})}</c:address-data>") for card, text in CARDS.items()),
                       ("/dav/books/people/gone.vcf", None))
        self.reply(404, "")

    def unusual(self, path, body):
        def xml(text):
            self.reply(207, text, "application/xml; charset=utf-8")
        name = path.split("/")[2]
        if self.command == "PROPFIND" and self.headers["Depth"] == "0":
            return xml(multistatus((path, BOOK.format(name))))
        if self.command == "PROPFIND" and name == "bomb":
            return xml(hostile(path.split("/")[3]))
        if self.command == "PROPFIND" and name in ("cut", "stuck"):
            return xml(closing(multistatus((path, BOOK.format(name)), (path + "1.vcf", PLAIN)), CUT.format(path)))
        if self.command == "REPORT" and name == "stuck" and "sync-collection" in body:
            return xml(closing(multistatus((path + "1.vcf", PLAIN)), CUT.format(path) + "<d:sync-token>same</d:sync-token>"))
        if self.command == "REPORT" and name == "cut":
            return self.reply(403, "")
        if self.command == "PROPFIND" and name == "odd":
            failing = "".join(f"<d:response><d:href>{ODD}{card}.vcf</d:href><d:propstat><d:prop><d:getetag/></d:prop>"
                              "<d:status>HTTP/1.1 500 Internal Server Error</d:status></d:propstat></d:response>" for card in ("2", "3"))
            return xml(closing(multistatus((path, BOOK.format(name)), (ODD + "0.vcf", PLAIN), ("/dav/%6Fdd/1.vcf", PLAIN),
                                           (ODD + "a@b.vcf", PLAIN), ("/dav/other/9.vcf", PLAIN)), failing))
        if self.command == "REPORT" and name == "odd":
            assert "/dav/%6Fdd/1.vcf" in body and "9.vcf" not in body
            return xml(multistatus(*((ODD + card, "<c:address-data>BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Odd " + card[0] + "\r\nEND:VCARD\r\n</c:address-data>")
                                     for card in ("0.vcf", "1.vcf", "2.vcf", "a%40b.vcf"))))
        self.reply(404, "")

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = do_PROPFIND = do_REPORT = do_PROPPATCH = do_MKCOL = answer


server = ThreadingHTTPServer(("0.0.0.0", 443), Source)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain("/fixture/source.crt", "/fixture/source.key")
server.socket = tls.wrap_socket(server.socket, server_side=True)
server.serve_forever()
