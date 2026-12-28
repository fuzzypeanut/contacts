"""Disposable loopback gateway for Chromium. Shell and Contacts are production builds.
Only session, catalog, appearance and route delegation are fixtures. No operator input.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit
from http.client import HTTPSConnection
import json
import mimetypes
import ssl


def serve(accounts, token):
    shell = Path("/shell")
    package = Path("/package")
    manifest = json.loads((package/"manifest.json").read_text())
    plugin = manifest["id"]
    digest = next(asset["digest"] for asset in manifest["frontend"]["assets"] if asset["path"]=="/main.js")
    profile = {}
    tls = ssl.create_default_context(cafile="/fixture/ca.crt")
    tls.load_cert_chain("/fixture/tls.crt","/fixture/tls.key")

    class Gateway(BaseHTTPRequestHandler):
        def reply(self, value, status=200, mime="application/json"):
            data = value if isinstance(value,bytes) else json.dumps(value).encode()
            self.send_response(status)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length",str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def contacts(self, org, actor, method, path, body=b"", headers=None):
            headers = {**(headers or {}), "Authorization":"Bearer "+token(org, actor, delegated_by="admin-gateway")}
            peer = HTTPSConnection("client",8080,context=tls,timeout=10)
            try:
                peer.request(method, f"/api/v1/plugins/{plugin}{path}", body or None, headers)
                result = peer.getresponse()
                return result.status, json.loads(result.read())
            finally:
                peer.close()

        def administer(self, path, org, actor, body):
            """The administrative Gateway's settings routes, with the signed declarations and Contacts' own answers."""
            if self.headers.get("X-FP-Organization") != org:
                return self.reply({},403)
            kind, scope, *rest = path.removeprefix("/api/v1/admin/application-").split("/")
            if kind == "settings" and scope in ("server","organization"):
                declared = [s for s in manifest["settings"] if scope in s["levels"]]
                extra = {"X-FP-Include-Inherited":"server","X-FP-Include-Shared-Books":"count"} \
                    if scope == "organization" and self.command == "GET" else {}
                status, answer = self.contacts(org, actor, self.command, f"/settings/{scope}", body,
                                               {"Content-Type":"application/json", **extra})
                if status != 200:
                    return self.reply(answer, status)
                if not rest:
                    return self.reply({"applications":[{"id":plugin,"label":manifest["name"]}],"unavailable":False})
                projected = {key:answer.pop(key) for key in ("inherited","existingSharedBooks") if key in answer}
                return self.reply({"settings":declared, "snapshot":answer, **projected})
            if kind == "diagnosis" and self.command == "GET":
                if not rest:
                    return self.reply({"applications":[{"id":plugin,"label":manifest["name"]}],"unavailable":False})
                status, answer = self.contacts(org, actor, "GET", f"/settings/diagnosis/{scope}")
                return self.reply({"settings":manifest["settings"],"diagnosis":answer} if status == 200 else answer, status)
            return self.reply({},404)

        def handle_request(self):
            path = urlsplit(self.path).path
            if path == "/ready":
                return self.reply({})
            account = accounts.get(self.headers.get("X-Fixture-Account"))
            if account is None:
                return self.reply({},403)
            org, actor = account
            body = self.rfile.read(int(self.headers.get("Content-Length",0)))
            administration = bool(self.headers.get("X-Fixture-Administration"))
            if administration and path.startswith("/api/v1/admin/application-"):
                return self.administer(path, org, actor, body)
            if path.startswith(f"/api/v1/plugins/{plugin}/"):
                if self.headers.get("X-FP-Organization") != org:
                    return self.reply({},403)
                headers = {k:self.headers[k] for k in ("Content-Type","Idempotency-Key","If-Match") if k in self.headers}
                # Stands in for the administrative Gateway. Authorization still checks the settings grant.
                admin = {"delegated_by":"admin-gateway"} if self.headers.get("X-Fixture-Administration") else {}
                headers["Authorization"] = "Bearer "+token(org, actor, **admin)
                peer = HTTPSConnection("client",8080,context=tls,timeout=10)
                try:
                    peer.request(self.command,self.path,body,headers)
                    result = peer.getresponse()
                    return self.reply(result.read(), result.status, result.getheader("Content-Type","application/json"))
                finally:
                    peer.close()
            if path == "/api/v1/auth/methods":
                return self.reply({"local":True,"federated":False,"administration":administration})
            if path == "/api/v1/session":
                return self.reply({"actorId":actor,"displayName":"Fixture","expiresAt":"2099-01-01T00:00:00Z"})
            if path == "/api/v1/session/organizations":
                return self.reply({"organizations":[org], **({"multipleOrganizations":True} if administration else {})})
            if path == "/api/v1/session/organization-appearance":
                return self.reply({"branding":None,"allowOverrides":True})
            if path == "/api/v1/session/personal-appearance":
                prefs = profile.setdefault(actor,{"revision":0,"preferences":None})
                if self.command=="PUT":
                    prefs.update(revision=prefs["revision"]+1, preferences=json.loads(body)["preferences"])
                return self.reply(prefs)
            if path == "/api/v1/registry/contributions":
                return self.reply({"applications":[{"pluginId":plugin,"label":manifest["name"],"entryDigest":digest}]})
            if path == f"/api/v1/ui/{org}/{plugin}/{digest[7:]}":
                return self.reply((package/"main.js").read_bytes(), mime="application/javascript")
            if path == f"/apps/{org}/{plugin}" or (administration and path == "/"):
                return self.reply((shell/"index.html").read_bytes(), mime="text/html")
            if path.startswith("/assets/") and "/" not in path[8:]:
                file = shell/path[1:]
                if file.is_file():
                    return self.reply(file.read_bytes(),mime=mimetypes.guess_type(path)[0] or "application/octet-stream")
            self.reply({},404)

        do_GET = do_PUT = do_POST = do_DELETE = handle_request

    server = ThreadingHTTPServer(("127.0.0.1",18443),Gateway)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("/fixture/tls.crt","/fixture/tls.key")
    server.socket = context.wrap_socket(server.socket,server_side=True)
    server.serve_forever()
