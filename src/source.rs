//! Direct, read-only imports from Google Contacts, Microsoft 365 and a remote CardDAV address book (PRD 0055).
//!
//! A source page becomes ordinary vCards whose UID identifies the provider, account and source record. The existing
//! import previews, confirms, deduplicates and records them, so nothing here writes a contact. The operator decides
//! which origins can be reached. Credentials live only in this process, for one account, for at most 30 minutes.
use std::{collections::{HashMap, HashSet}, net::{IpAddr, Ipv4Addr, SocketAddr}, sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant}};

use axum::{Json, extract::{State, rejection::JsonRejection}, http::{HeaderMap, Method, StatusCode, header}};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, Url, dns::{Addrs, Name, Resolve, Resolving}};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, SemaphorePermit};
use uuid::Uuid;

use crate::{App, Claims, Fault, Fields, INVALID, UNAVAILABLE, actor,
    dav::xml::{self, CARD_NS, DAV_NS, Element}, exchange, profile::{Label, LabeledValue, Profile}, vcard};

pub(crate) const PATH: &str = "/api/v1/plugins/org.fuzzypeanut.contacts/import-source";
const DESTINATIONS: &str = "/run/fp/application/egress/contacts-migration.json";
const CLIENTS: &str = "/run/fp/application/secrets/contacts-migration-oauth";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_API: &str = "https://people.googleapis.com/v1/people/me";
const GOOGLE_SCOPE: &str = "https://www.googleapis.com/auth/contacts.readonly";
const MICROSOFT_LOGIN: &str = "https://login.microsoftonline.com/";
const GRAPH: &str = "https://graph.microsoft.com/v1.0/";
const GRAPH_SCOPE: &str = "https://graph.microsoft.com/Contacts.Read";
const DEFAULT_FOLDER: &str = "default";
const PAGE: usize = 50;
const PAGES: usize = 200;
const BOOK_LIMIT: usize = 10_000;
const REDIRECTS: usize = 3;
const FLOW_LIFETIME: Duration = Duration::from_secs(10 * 60);
const CREDENTIAL_LIFETIME: Duration = Duration::from_secs(30 * 60);
const HELD: usize = 1000;
/// Remote operations at once in the whole service. One person has at most one of them.
const WORK: usize = 6;
/// The longest one operation may take, with all its requests.
const DEADLINE: Duration = Duration::from_secs(45);

const DISABLED: Fault = Fault(StatusCode::FORBIDDEN, "IMPORT_SOURCE_DISABLED", "This import source is not available.");
const DESTINATION: Fault = Fault(StatusCode::FORBIDDEN, "IMPORT_DESTINATION_DENIED", "This address is not an approved import source.");
const EXPIRED: Fault = Fault(StatusCode::CONFLICT, "IMPORT_SOURCE_EXPIRED", "Connect to the import source again.");
const REFUSED: Fault = Fault(StatusCode::CONFLICT, "IMPORT_SOURCE_REFUSED", "The import source refused access.");
const LIMITED: Fault = Fault(StatusCode::TOO_MANY_REQUESTS, "IMPORT_SOURCE_LIMITED", "The import source is busy. Try again later.");
const FAILED: Fault = Fault(StatusCode::BAD_GATEWAY, "IMPORT_SOURCE_FAILED", "The import source did not answer correctly. Try again.");
// Two kinds of failure a smaller page can avoid. Outside a page both are FAILED.
const UNREADABLE: Fault = Fault(StatusCode::BAD_GATEWAY, "UNREADABLE", "");
const SLOW: Fault = Fault(StatusCode::BAD_GATEWAY, "SLOW", "");

fn too_much(fault: &Fault) -> bool { fault.1 == UNREADABLE.1 || fault.1 == SLOW.1 }

/// A request that ran out of time after connecting is slow. A server that cannot be reached has failed.
fn broken(error: reqwest::Error) -> Fault { if error.is_timeout() && !error.is_connect() { SLOW } else { FAILED } }

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Provider { Google, Microsoft, Carddav }

impl Provider {
    fn name(self) -> &'static str {
        match self { Self::Google => "google", Self::Microsoft => "microsoft", Self::Carddav => "carddav" }
    }
}

// Operator configuration.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings { destinations: Vec<Entry> }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    origin: String,
    /// An address pinned by the operator, which may be private. Without it only public DNS answers are used.
    address: Option<IpAddr>,
    ca: Option<String>,
    #[serde(default)]
    carddav: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Clients {
    redirect_uri: String,
    google: Option<OauthClient>,
    microsoft: Option<OauthClient>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct OauthClient { client_id: String, client_secret: String, tenant: Option<String> }

struct Destination { origin: Url, client: Client, carddav: bool }

/// Resolve a name and use the answers only if every one is a public address.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            if found.is_empty() || found.iter().any(|address| !public(address.ip())) {
                return Err("destination address refused".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

fn public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => public_v4(address),
        IpAddr::V6(address) => {
            if let Some(mapped) = address.to_ipv4_mapped() { return public_v4(mapped); }
            // Global unicast only, without the documentation, 6to4 and special-purpose 2001::/23 blocks.
            let [first, second, ..] = address.segments();
            first & 0xe000 == 0x2000 && first != 0x2002 && !(first == 0x2001 && (second < 0x200 || second == 0xdb8))
        }
    }
}

/// An operator can pin a private address, but not this host, its link or a group of hosts.
fn pinnable(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => !(address.is_unspecified() || address.is_loopback() || address.is_link_local()
            || address.is_multicast() || address.is_broadcast()),
        IpAddr::V6(address) => !(address.is_unspecified() || address.is_loopback() || address.is_unicast_link_local()
            || address.is_multicast()),
    }
}

fn public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(address.is_private() || address.is_loopback() || address.is_link_local() || address.is_documentation()
        || a == 0 || a >= 224 || (a == 100 && (64..128).contains(&b)) || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99) || (a == 198 && (b == 18 || b == 19)))
}

/// An HTTPS URL with a host name and no embedded credentials.
fn address(value: &str) -> Option<Url> {
    if value.len() > 2048 { return None; }
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https" && url.domain().is_some() && url.username().is_empty() && url.password().is_none()
        && url.fragment().is_none()).then_some(url)
}

fn read_input<T: DeserializeOwned>(path: &str) -> anyhow::Result<Option<T>> {
    match std::fs::read(path) {
        // The parser's message can quote the value it stopped at, so it is not repeated.
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("{path} is not valid"))?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

// Accounts and credentials held in memory.

struct Flow { organization: String, actor: Uuid, provider: Provider, verifier: String, expires: Instant }

enum Secret { Token(String), Password(String, String) }

#[derive(Clone, Serialize)]
struct Folder { id: String, name: String }

#[derive(Clone)]
enum Step { Google(Option<String>), Graph(Url), Cards(Vec<String>) }

struct Connection {
    organization: String,
    actor: Uuid,
    provider: Provider,
    account: String,
    secret: Secret,
    expires: Instant,
    folders: Vec<Folder>,
    /// Where each page read so far starts, so an interrupted page can be read again.
    steps: tokio::sync::Mutex<HashMap<String, Vec<Step>>>,
}

pub(crate) struct Sources {
    destinations: Vec<Destination>,
    clients: Clients,
    flows: Mutex<HashMap<String, Flow>>,
    connections: Mutex<HashMap<Uuid, Arc<Connection>>>,
    work: Semaphore,
    busy: Mutex<HashSet<(String, Uuid)>>,
}

/// One person's turn to use a source.
struct Turn<'a> { busy: &'a Mutex<HashSet<(String, Uuid)>>, person: (String, Uuid), _slot: SemaphorePermit<'a> }

impl Drop for Turn<'_> {
    fn drop(&mut self) { held(self.busy).remove(&self.person); }
}

async fn bounded<T>(limit: Duration, operation: impl Future<Output = Result<T, Fault>>) -> Result<T, Fault> {
    tokio::time::timeout(limit, operation).await.unwrap_or(Err(FAILED))
        .map_err(|fault| if too_much(&fault) { FAILED } else { fault })
}

fn held<T>(map: &Mutex<T>) -> MutexGuard<'_, T> { map.lock().unwrap_or_else(|error| error.into_inner()) }

pub(crate) async fn expire(app: Arc<App>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        app.sources.purge();
    }
}

struct Reply { status: StatusCode, location: Option<String>, body: Vec<u8> }

impl Sources {
    /// Invalid configuration disables direct imports. The rest of Contacts keeps working.
    pub(crate) fn load() -> Self {
        let (destinations, clients) = Self::configured().unwrap_or_else(|error| {
            eprintln!("Direct contact imports are disabled: {error}");
            Default::default()
        });
        Self { destinations, clients, flows: Mutex::default(), connections: Mutex::default(), work: Semaphore::new(WORK),
            busy: Mutex::default() }
    }

    fn configured() -> anyhow::Result<(Vec<Destination>, Clients)> {
        let settings: Option<Settings> = read_input(DESTINATIONS)?;
        let clients: Clients = read_input(CLIENTS)?.unwrap_or_default();
        if clients.google.is_some() || clients.microsoft.is_some() {
            anyhow::ensure!(address(&clients.redirect_uri).is_some_and(|url| url.query().is_none()), "redirectUri is not valid");
        }
        anyhow::ensure!(clients.google.as_ref().is_none_or(|client| client.tenant.is_none()), "google takes no tenant");
        anyhow::ensure!(clients.microsoft.as_ref().is_none_or(|client| client.tenant.as_ref().is_some_and(|tenant|
            !tenant.is_empty() && tenant.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                && !tenant.starts_with('.'))), "microsoft needs a tenant");
        Ok((Self::admit(settings.map(|settings| settings.destinations).unwrap_or_default())?, clients))
    }

    fn admit(entries: Vec<Entry>) -> anyhow::Result<Vec<Destination>> {
        anyhow::ensure!(entries.len() <= 32, "too many destinations");
        let mut seen = HashSet::new();
        entries.into_iter().map(|entry| {
            let origin = address(&entry.origin).filter(|url| url.path() == "/" && url.query().is_none())
                .ok_or_else(|| anyhow::anyhow!("a destination is not an HTTPS origin with a host name"))?;
            anyhow::ensure!(seen.insert(origin.origin()), "a destination is listed twice");
            let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none()).no_proxy().https_only(true)
                .connect_timeout(Duration::from_secs(4)).timeout(Duration::from_secs(8)).user_agent("FuzzyPeanut-Contacts");
            builder = match entry.address {
                Some(address) => {
                    anyhow::ensure!(pinnable(address), "a destination address is not valid");
                    let port = origin.port_or_known_default().unwrap_or(443);
                    builder.resolve(origin.domain().unwrap_or_default(), (address, port).into())
                }
                None => builder.dns_resolver(Arc::new(PublicOnly)),
            };
            if let Some(ca) = entry.ca {
                builder = builder.add_root_certificate(reqwest::Certificate::from_pem(ca.as_bytes())?);
            }
            Ok(Destination { origin, client: builder.build()?, carddav: entry.carddav })
        }).collect()
    }

    fn destination(&self, url: &Url) -> Result<&Destination, Fault> {
        self.destinations.iter().find(|entry| entry.origin.origin() == url.origin()).ok_or(DESTINATION)
    }

    fn admitted(&self, urls: &[&str]) -> bool {
        urls.iter().all(|url| Url::parse(url).is_ok_and(|url| self.destination(&url).is_ok()))
    }

    fn oauth(&self, provider: Provider) -> Option<&OauthClient> {
        match provider {
            Provider::Google => self.clients.google.as_ref().filter(|_| self.admitted(&[GOOGLE_TOKEN, GOOGLE_API])),
            Provider::Microsoft => self.clients.microsoft.as_ref().filter(|_| self.admitted(&[MICROSOFT_LOGIN, GRAPH])),
            Provider::Carddav => None,
        }
    }

    fn turn(&self, who: &Claims) -> Result<Turn<'_>, Fault> {
        let slot = self.work.try_acquire().map_err(|_| LIMITED)?;
        let person = (who.organization_id.clone(), who.sub);
        if !held(&self.busy).insert(person.clone()) { return Err(LIMITED); }
        Ok(Turn { busy: &self.busy, person, _slot: slot })
    }

    fn purge(&self) {
        let now = Instant::now();
        held(&self.flows).retain(|_, flow| flow.expires > now);
        held(&self.connections).retain(|_, connection| connection.expires > now);
    }

    /// Take the caller's own pending sign-in. Another account's state is left alone.
    fn take_flow(&self, who: &Claims, state: &str) -> Result<Flow, Fault> {
        self.purge();
        let mut flows = held(&self.flows);
        if !flows.get(state).is_some_and(|flow| flow.organization == who.organization_id && flow.actor == who.sub) {
            return Err(EXPIRED);
        }
        flows.remove(state).ok_or(EXPIRED)
    }

    /// One connection per account and organization; a new one replaces it.
    fn hold(&self, connection: Connection) -> Result<Uuid, Fault> {
        self.purge();
        let id = Uuid::new_v4();
        let mut all = held(&self.connections);
        all.retain(|_, other| other.actor != connection.actor || other.organization != connection.organization);
        if all.len() >= HELD { return Err(LIMITED); }
        all.insert(id, Arc::new(connection));
        Ok(id)
    }

    fn connection(&self, who: &Claims, id: Uuid) -> Result<Arc<Connection>, Fault> {
        self.purge();
        held(&self.connections).get(&id).filter(|held| held.organization == who.organization_id && held.actor == who.sub)
            .cloned().ok_or(EXPIRED)
    }

    /// One bounded request to an approved origin. A redirect is returned, never followed here.
    async fn send(&self, method: &Method, url: &Url, secret: Option<&Secret>, headers: &[(&str, &str)], body: Body<'_>)
        -> Result<Reply, Fault>
    {
        let client = &self.destination(url)?.client;
        let mut waited = false;
        loop {
            let mut request = client.request(method.clone(), url.clone());
            request = match secret {
                Some(Secret::Token(token)) => request.bearer_auth(token),
                Some(Secret::Password(user, password)) => request.basic_auth(user, Some(password)),
                None => request,
            };
            for (name, value) in headers { request = request.header(*name, *value); }
            request = match &body {
                Body::None => request,
                Body::Form(fields) => request.form(fields),
                Body::Xml(text) => request.header(header::CONTENT_TYPE, "application/xml; charset=utf-8").body((*text).to_owned()),
            };
            let mut reply = request.send().await.map_err(broken)?;
            let status = reply.status();
            if matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE) {
                let delay = reply.headers().get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
                match delay {
                    // Only reads are repeated, once, and only after a short wait.
                    Some(delay) if delay <= 2 && !waited && !matches!(body, Body::Form(_)) => {
                        waited = true;
                        tokio::time::sleep(Duration::from_secs(delay)).await;
                        continue;
                    }
                    _ => return Err(LIMITED),
                }
            }
            let location = reply.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_owned);
            let mut bytes = Vec::new();
            while let Some(chunk) = reply.chunk().await.map_err(broken)? {
                if bytes.len() + chunk.len() > xml::REPLY_LIMIT { return Err(UNREADABLE); }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(Reply { status, location, body: bytes });
        }
    }

    async fn json<T: DeserializeOwned>(&self, url: &Url, secret: &Secret, headers: &[(&str, &str)]) -> Result<T, Fault> {
        let reply = self.send(&Method::GET, url, Some(secret), headers, Body::None).await?;
        match reply.status {
            StatusCode::OK => serde_json::from_slice(&reply.body).map_err(|_| FAILED),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(REFUSED),
            _ => Err(FAILED),
        }
    }

    // OAuth: authorization code with PKCE, one read-only scope and no refresh token.

    fn begin(&self, who: &Claims, provider: Provider) -> Result<Url, Fault> {
        let client = self.oauth(provider).ok_or(DISABLED)?;
        let (state, verifier) = (random()?, random()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let (endpoint, scope) = match provider {
            Provider::Google => ("https://accounts.google.com/o/oauth2/v2/auth".to_owned(), GOOGLE_SCOPE.to_owned()),
            _ => (format!("{MICROSOFT_LOGIN}{}/oauth2/v2.0/authorize", client.tenant.as_deref().unwrap_or_default()),
                format!("openid {GRAPH_SCOPE}")),
        };
        let mut url = Url::parse(&endpoint).map_err(|_| UNAVAILABLE)?;
        url.query_pairs_mut().append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", &self.clients.redirect_uri).append_pair("response_type", "code")
            .append_pair("scope", &scope).append_pair("state", &state).append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256").append_pair("prompt", "select_account");
        if provider == Provider::Google { url.query_pairs_mut().append_pair("access_type", "online"); }
        else { url.query_pairs_mut().append_pair("response_mode", "query"); }
        self.purge();
        let mut flows = held(&self.flows);
        flows.retain(|_, flow| flow.actor != who.sub || flow.organization != who.organization_id);
        if flows.len() >= HELD { return Err(LIMITED); }
        flows.insert(state, Flow { organization: who.organization_id.clone(), actor: who.sub, provider, verifier,
            expires: Instant::now() + FLOW_LIFETIME });
        Ok(url)
    }

    async fn exchange(&self, flow: &Flow, code: &str) -> Result<Connection, Fault> {
        #[derive(Deserialize)]
        struct Granted { access_token: String, #[serde(default)] expires_in: u64, #[serde(default)] scope: String, id_token: Option<String> }
        let client = self.oauth(flow.provider).ok_or(DISABLED)?;
        let endpoint = match flow.provider {
            Provider::Google => GOOGLE_TOKEN.to_owned(),
            _ => format!("{MICROSOFT_LOGIN}{}/oauth2/v2.0/token", client.tenant.as_deref().unwrap_or_default()),
        };
        let url = Url::parse(&endpoint).map_err(|_| UNAVAILABLE)?;
        let form = [("grant_type", "authorization_code"), ("code", code), ("redirect_uri", self.clients.redirect_uri.as_str()),
            ("client_id", client.client_id.as_str()), ("client_secret", client.client_secret.as_str()),
            ("code_verifier", flow.verifier.as_str())];
        let reply = self.send(&Method::POST, &url, None, &[], Body::Form(&form)).await?;
        if reply.status.is_client_error() { return Err(REFUSED); }
        if reply.status != StatusCode::OK { return Err(FAILED); }
        let granted: Granted = serde_json::from_slice(&reply.body).map_err(|_| FAILED)?;
        // A person can withhold the Contacts permission and still finish the consent screen.
        let wanted: &[&str] = if flow.provider == Provider::Google { &[GOOGLE_SCOPE] } else { &[GRAPH_SCOPE, "Contacts.Read"] };
        if !granted.scope.split_whitespace().any(|scope| wanted.iter().any(|name| scope.eq_ignore_ascii_case(name))) {
            return Err(REFUSED);
        }
        let expires = Instant::now() + CREDENTIAL_LIFETIME.min(Duration::from_secs(granted.expires_in));
        let secret = Secret::Token(granted.access_token);
        let (account, folders) = if flow.provider == Provider::Google {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Me { resource_name: String }
            let mut url = Url::parse(GOOGLE_API).map_err(|_| UNAVAILABLE)?;
            url.query_pairs_mut().append_pair("personFields", "metadata");
            let me: Me = self.json(&url, &secret, &[]).await?;
            (me.resource_name, vec![Folder { id: DEFAULT_FOLDER.into(), name: "Contacts".into() }])
        } else {
            (microsoft_account(granted.id_token.as_deref(), &client.client_id)?, self.graph_folders(&secret).await?)
        };
        if account.is_empty() { return Err(FAILED); }
        Ok(Connection { organization: flow.organization.clone(), actor: flow.actor, provider: flow.provider, account, secret,
            expires, folders, steps: Default::default() })
    }

    // Google People API.

    async fn google_page(&self, secret: &Secret, token: Option<&str>) -> Result<(Vec<Item>, Option<Step>), Fault> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Listing { #[serde(default)] connections: Vec<Value>, next_page_token: Option<String> }
        let mut url = Url::parse(&format!("{GOOGLE_API}/connections")).map_err(|_| UNAVAILABLE)?;
        url.query_pairs_mut().append_pair("personFields", "names,emailAddresses,phoneNumbers,addresses,organizations,biographies")
            .append_pair("sources", "READ_SOURCE_TYPE_CONTACT").append_pair("pageSize", &PAGE.to_string());
        if let Some(token) = token { url.query_pairs_mut().append_pair("pageToken", token); }
        let listing: Listing = self.json(&url, secret, &[]).await?;
        let items = listing.connections.into_iter().map(|person| google_item(&person)).collect::<Result<Vec<_>, _>>()?;
        Ok((items, listing.next_page_token.filter(|token| !token.is_empty()).map(|token| Step::Google(Some(token)))))
    }

    // Microsoft Graph.

    async fn graph<T: DeserializeOwned>(&self, secret: &Secret, url: &Url) -> Result<GraphPage<T>, Fault> {
        self.json(url, secret, &[("prefer", "IdType=\"ImmutableId\"")]).await
    }

    async fn graph_folders(&self, secret: &Secret) -> Result<Vec<Folder>, Fault> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Row { id: String, #[serde(default)] display_name: String }
        let mut folders = vec![Folder { id: DEFAULT_FOLDER.into(), name: "Contacts".into() }];
        let mut next = Some(Url::parse(&format!("{GRAPH}me/contactFolders?$top=100&$select=id,displayName")).map_err(|_| UNAVAILABLE)?);
        for _ in 0..5 {
            let Some(url) = next else { break };
            let page: GraphPage<Row> = self.graph(secret, &url).await?;
            next = continuation(page.next.as_deref())?;
            folders.extend(page.value.into_iter().map(|row| Folder { id: row.id, name: display(&row.display_name) }));
        }
        if next.is_some() { return Err(FAILED); }
        Ok(folders)
    }

    // Remote CardDAV.

    async fn dav(&self, method: &str, start: &Url, secret: &Secret, depth: &str, body: &str) -> Result<(Url, Element), Fault> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| UNAVAILABLE)?;
        let mut url = start.clone();
        for _ in 0..=REDIRECTS {
            let reply = self.send(&method, &url, Some(secret), &[("depth", depth)], Body::Xml(body)).await?;
            match reply.status {
                StatusCode::MULTI_STATUS => {
                    let root = xml::parse_reply(&reply.body).ok().flatten().filter(|root| root.is(DAV_NS, "multistatus")).ok_or(UNREADABLE)?;
                    return Ok((url, root));
                }
                StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT =>
                    url = same_origin(&url, reply.location.as_deref().ok_or(FAILED)?)?,
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(REFUSED),
                _ => return Err(FAILED),
            }
        }
        Err(FAILED)
    }

    /// RFC 6764 and RFC 6352: the given address, its principal, the principal's homes, then their address books.
    async fn dav_books(&self, start: &Url, secret: &Secret) -> Result<Vec<Folder>, Fault> {
        const FIND: &str = "<propfind xmlns=\"DAV:\"><prop><resourcetype/><displayname/><current-user-principal/>\
            <addressbook-home-set xmlns=\"urn:ietf:params:xml:ns:carddav\"/></prop></propfind>";
        let found = if start.path() == "/" {
            let known = start.join("/.well-known/carddav").map_err(|_| INVALID)?;
            match self.dav("PROPFIND", &known, secret, "0", FIND).await {
                Err(error) if error.1 == FAILED.1 || too_much(&error) => self.dav("PROPFIND", start, secret, "0", FIND).await?,
                other => other?,
            }
        } else { self.dav("PROPFIND", start, secret, "0", FIND).await? };
        let (mut base, mut root) = found;
        if let Some(book) = books(&base, &root)?.pop() { return Ok(vec![book]); }
        let mut homes = links(&base, &root, CARD_NS, "addressbook-home-set")?;
        if homes.is_empty() {
            let principal = links(&base, &root, DAV_NS, "current-user-principal")?.into_iter().next().ok_or(FAILED)?;
            (base, root) = self.dav("PROPFIND", &principal, secret, "0", FIND).await?;
            homes = links(&base, &root, CARD_NS, "addressbook-home-set")?;
        }
        let mut result = Vec::new();
        for home in homes.iter().take(5) {
            let (base, root) = self.dav("PROPFIND", home, secret, "1", FIND).await?;
            result.extend(books(&base, &root)?);
        }
        if result.is_empty() || result.len() > 200 { return Err(FAILED); }
        Ok(result)
    }

    async fn dav_cards(&self, secret: &Secret, book: &Url) -> Result<Vec<Step>, Fault> {
        const LIST: &str = "<propfind xmlns=\"DAV:\"><prop><resourcetype/><getetag/></prop></propfind>";
        let (base, root) = self.dav("PROPFIND", book, secret, "1", LIST).await?;
        let mut cards = Vec::new();
        for response in root.all(DAV_NS, "response") {
            let Some(properties) = properties(response) else { continue };
            if properties.child(DAV_NS, "resourcetype").is_some_and(|kind| kind.child(DAV_NS, "collection").is_some()) { continue; }
            let url = same_origin(&base, href(response).ok_or(FAILED)?)?;
            if url.path().starts_with(base.path()) && url.path() != base.path() { cards.push(url.path().to_owned()); }
        }
        cards.sort();
        cards.dedup();
        if cards.len() > BOOK_LIMIT { return Err(FAILED); }
        Ok(cards.chunks(PAGE).map(|chunk| Step::Cards(chunk.to_vec())).collect())
    }

    async fn dav_page(&self, secret: &Secret, book: &Url, cards: &[String]) -> Result<Vec<Item>, Fault> {
        // Only what the import maps. A server may still send whole cards, with photographs.
        let wanted: String = ["VERSION", "UID", "FN", "N", "ORG", "TITLE", "NOTE", "EMAIL", "TEL", "ADR", "CATEGORIES", "X-FP-LABELS"]
            .iter().map(|name| format!("<C:prop name=\"{name}\"/>")).collect();
        let hrefs: String = cards.iter().map(|path| format!("<href>{}</href>", xml::escape(path))).collect();
        let body = format!("<C:addressbook-multiget xmlns=\"DAV:\" xmlns:C=\"{CARD_NS}\"><prop><C:address-data>{wanted}</C:address-data></prop>{hrefs}</C:addressbook-multiget>");
        let (base, root) = self.dav("REPORT", book, secret, "1", &body).await?;
        let mut found = HashMap::new();
        for response in root.all(DAV_NS, "response") {
            let path = same_origin(&base, href(response).ok_or(FAILED)?)?.path().to_owned();
            if let Some(card) = properties(response).and_then(|p| p.child(CARD_NS, "address-data")) { found.insert(path, card.text.clone()); }
        }
        // A card that disappeared or cannot be read is reported, not silently left out.
        Ok(cards.iter().map(|path| {
            let parsed = found.get(path).and_then(|text| exchange::parse_vcard_import(text).ok()).filter(|cards| cards.len() == 1)
                .and_then(|mut cards| cards.pop());
            match parsed {
                Some((fields, uid)) => Item { source: uid.unwrap_or_else(|| path.clone()), fields: Ok(fields) },
                None => Item { source: path.clone(), fields: Err(card_label(path)) },
            }
        }).collect())
    }

    async fn page(&self, connection: &Connection, folder: &Folder, page: usize) -> Result<(Vec<Item>, bool), Fault> {
        let mut all = connection.steps.try_lock().map_err(|_| LIMITED)?;
        if !all.contains_key(&folder.id) {
            let first = match connection.provider {
                Provider::Google => vec![Step::Google(None)],
                Provider::Microsoft => vec![Step::Graph(graph_contacts(&folder.id)?)],
                Provider::Carddav => self.dav_cards(&connection.secret, &Url::parse(&folder.id).map_err(|_| UNAVAILABLE)?).await?,
            };
            all.insert(folder.id.clone(), first);
        }
        let steps = all.get_mut(&folder.id).ok_or(UNAVAILABLE)?;
        if steps.is_empty() && page == 0 { return Ok((Vec::new(), false)); }
        let mut again = false;
        loop {
            // A page that is too large or slow is cut in half for good, so trying again continues from there. A single
            // card that cannot be read, or is slow twice, is listed as left out and does not block the cards after it.
            let Some(Step::Cards(cards)) = steps.get(page) else { break };
            let book = Url::parse(&folder.id).map_err(|_| UNAVAILABLE)?;
            match self.dav_page(&connection.secret, &book, cards).await {
                Ok(items) => return Ok((items, page + 1 < steps.len())),
                Err(fault) if cards.len() > 1 && too_much(&fault) => {
                    let mut first = cards.clone();
                    let rest = first.split_off(first.len() / 2);
                    steps.splice(page..=page, [Step::Cards(first), Step::Cards(rest)]);
                }
                Err(fault) if fault.1 == SLOW.1 && !again => again = true,
                Err(fault) if too_much(&fault) => {
                    let items = cards.iter().map(|path| Item { source: path.clone(), fields: Err(card_label(path)) }).collect();
                    return Ok((items, page + 1 < steps.len()));
                }
                Err(fault) => return Err(fault),
            }
        }
        let (items, next) = match steps.get(page).cloned().ok_or(INVALID)? {
            Step::Google(token) => self.google_page(&connection.secret, token.as_deref()).await?,
            Step::Graph(url) => {
                let found: GraphPage<Value> = self.graph(&connection.secret, &url).await?;
                let next = continuation(found.next.as_deref())?.map(Step::Graph);
                (found.value.iter().map(graph_item).collect::<Result<_, _>>()?, next)
            }
            Step::Cards(_) => return Err(UNAVAILABLE),
        };
        if let Some(next) = next {
            if page + 1 >= PAGES { return Err(FAILED); }
            steps.truncate(page + 1);
            steps.push(next);
        }
        Ok((items, page + 1 < steps.len()))
    }
}

enum Body<'a> { None, Form(&'a [(&'a str, &'a str)]), Xml(&'a str) }

/// One source record: its identifier there, and either its fields or a label for a record that cannot be imported.
struct Item { source: String, fields: Result<Fields, String> }

#[derive(Deserialize)]
struct GraphPage<T> { value: Vec<T>, #[serde(rename = "@odata.nextLink")] next: Option<String> }

fn card_label(path: &str) -> String { display(path.rsplit('/').next().unwrap_or_default()) }

fn random() -> Result<String, Fault> {
    let mut bytes = [0; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| UNAVAILABLE)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn display(value: &str) -> String {
    let text: String = value.chars().filter(|c| !c.is_control()).take(80).collect();
    if text.trim().is_empty() { "Unnamed".into() } else { text.trim().into() }
}

/// The stable account from the ID token, received directly from the token endpoint over TLS (OpenID Connect Core
/// 3.1.3.7). It only labels the import source. It never signs anyone in.
fn microsoft_account(token: Option<&str>, client: &str) -> Result<String, Fault> {
    #[derive(Deserialize)]
    struct Identity { iss: String, sub: String, aud: String }
    let claims = token.and_then(|token| token.split('.').nth(1)).and_then(|part| URL_SAFE_NO_PAD.decode(part).ok()).ok_or(FAILED)?;
    let identity: Identity = serde_json::from_slice(&claims).map_err(|_| FAILED)?;
    if identity.aud != client || identity.sub.is_empty() { return Err(FAILED); }
    Ok(format!("{} {}", identity.iss, identity.sub))
}

fn graph_contacts(folder: &str) -> Result<Url, Fault> {
    let mut url = Url::parse(&format!("{GRAPH}me")).map_err(|_| UNAVAILABLE)?;
    {
        let mut path = url.path_segments_mut().map_err(|_| UNAVAILABLE)?;
        if folder != DEFAULT_FOLDER { path.extend(["contactFolders", folder]); }
        path.push("contacts");
    }
    url.set_query(Some(&format!("$top={PAGE}&$select=id,displayName,givenName,surname,companyName,jobTitle,personalNotes,\
        emailAddresses,businessPhones,homePhones,mobilePhone,businessAddress,homeAddress,otherAddress,categories")));
    Ok(url)
}

/// A continuation link must stay inside the approved Graph API.
fn continuation(link: Option<&str>) -> Result<Option<Url>, Fault> {
    let Some(link) = link else { return Ok(None) };
    let graph = Url::parse(GRAPH).map_err(|_| UNAVAILABLE)?;
    address(link).filter(|url| url.origin() == graph.origin() && url.path().starts_with(graph.path())).map(Some).ok_or(DESTINATION)
}

fn same_origin(base: &Url, target: &str) -> Result<Url, Fault> {
    let url = base.join(target).map_err(|_| FAILED)?;
    if url.origin() != base.origin() || !url.username().is_empty() || url.password().is_some() { return Err(DESTINATION); }
    Ok(url)
}

fn href(response: &Element) -> Option<&str> { response.child(DAV_NS, "href").map(|href| href.text.trim()).filter(|text| !text.is_empty()) }

fn properties(response: &Element) -> Option<&Element> {
    response.all(DAV_NS, "propstat").find(|part| part.child(DAV_NS, "status")
        .is_some_and(|status| status.text.split_whitespace().nth(1) == Some("200"))).and_then(|part| part.child(DAV_NS, "prop"))
}

fn links(base: &Url, root: &Element, ns: &str, name: &str) -> Result<Vec<Url>, Fault> {
    root.all(DAV_NS, "response").filter_map(properties).filter_map(|prop| prop.child(ns, name))
        .flat_map(|link| link.all(DAV_NS, "href")).map(|href| same_origin(base, href.text.trim())).collect()
}

fn books(base: &Url, root: &Element) -> Result<Vec<Folder>, Fault> {
    let mut result = Vec::new();
    for response in root.all(DAV_NS, "response") {
        let Some(prop) = properties(response) else { continue };
        if prop.child(DAV_NS, "resourcetype").is_none_or(|kind| kind.child(CARD_NS, "addressbook").is_none()) { continue; }
        let mut url = same_origin(base, href(response).ok_or(FAILED)?)?;
        if !url.path().ends_with('/') { url.set_path(&format!("{}/", url.path())); }
        let name = prop.child(DAV_NS, "displayname").map(|name| name.text.as_str()).unwrap_or_default();
        result.push(Folder { id: url.into(), name: display(name) });
    }
    Ok(result)
}

// Field mapping.

fn text<'a>(value: &'a Value, key: &str) -> &'a str { value[key].as_str().unwrap_or_default().trim() }
fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] { value[key].as_array().map(Vec::as_slice).unwrap_or_default() }

#[derive(Default)]
struct Draft { name: String, emails: Vec<LabeledValue>, phones: Vec<LabeledValue>, groups: Vec<String>, profile: Profile }

impl Draft {
    fn finish(self, source: &str) -> Result<Item, Fault> {
        if source.is_empty() || source.len() > 1024 { return Err(FAILED); }
        let Self { name, mut emails, mut phones, groups, mut profile } = self;
        // The first value is the primary one, as in the native editor.
        let email = if emails.is_empty() { String::new() } else { emails.remove(0).value };
        let telephone = if phones.is_empty() { String::new() } else { phones.remove(0).value };
        let full = format!("{} {}", profile.given_name, profile.family_name);
        let name = [name.as_str(), full.as_str(), profile.organization.as_str(), email.as_str(), telephone.as_str()]
            .into_iter().map(str::trim).find(|value| !value.is_empty()).unwrap_or_default().to_owned();
        (profile.emails, profile.phones) = (emails, phones);
        let label = display(&name);
        let fields = Fields { name, email, telephone, profile: Some(profile), groups: Some(groups), labels: None, gallery: None };
        Ok(Item { source: source.to_owned(), fields: fields.normalize().map_err(|_| label) })
    }
}

fn labeled(label: Label, value: &str) -> Option<LabeledValue> {
    (!value.trim().is_empty()).then(|| LabeledValue { label, value: value.trim().to_owned() })
}

fn google_item(person: &Value) -> Result<Item, Fault> {
    let label = |entry: &Value| match text(entry, "type") {
        "home" => Label::Home, "work" => Label::Work, "mobile" | "workMobile" => Label::Mobile, _ => Label::Other,
    };
    let values = |key: &str, field: &str| -> Vec<LabeledValue> {
        let mut entries: Vec<&Value> = list(person, key).iter().collect();
        entries.sort_by_key(|entry| entry["metadata"]["primary"].as_bool() != Some(true));
        entries.into_iter().filter_map(|entry| labeled(label(entry), text(entry, field))).collect()
    };
    let null = Value::Null;
    let name = list(person, "names").first().unwrap_or(&null);
    let job = list(person, "organizations").first().unwrap_or(&null);
    let draft = Draft {
        name: text(name, "displayName").into(),
        emails: values("emailAddresses", "value"), phones: values("phoneNumbers", "value"), groups: Vec::new(),
        profile: Profile {
            given_name: text(name, "givenName").into(), family_name: text(name, "familyName").into(),
            organization: text(job, "name").into(), title: text(job, "title").into(),
            notes: list(person, "biographies").first().map(|note| text(note, "value")).unwrap_or_default().into(),
            addresses: values("addresses", "formattedValue"), ..Profile::default()
        },
    };
    draft.finish(text(person, "resourceName"))
}

fn graph_item(contact: &Value) -> Result<Item, Fault> {
    let postal = |label: Label, key: &str| {
        let place = &contact[key];
        let lines: Vec<&str> = ["street", "city", "state", "postalCode", "countryOrRegion"].into_iter()
            .map(|part| text(place, part)).filter(|part| !part.is_empty()).collect();
        labeled(label, &lines.join("\n"))
    };
    let phones = |label: fn() -> Label, key: &str| list(contact, key).iter().filter_map(Value::as_str)
        .filter_map(|value| labeled(label(), value)).collect::<Vec<_>>();
    let mut numbers: Vec<_> = labeled(Label::Mobile, text(contact, "mobilePhone")).into_iter().collect();
    numbers.extend(phones(|| Label::Work, "businessPhones"));
    numbers.extend(phones(|| Label::Home, "homePhones"));
    let draft = Draft {
        name: text(contact, "displayName").into(),
        emails: list(contact, "emailAddresses").iter().filter_map(|entry| labeled(Label::Other, text(entry, "address"))).collect(),
        phones: numbers,
        groups: list(contact, "categories").iter().filter_map(Value::as_str)
            // A group name in Contacts cannot hold a comma.
            .map(|name| name.replace(',', " ")).collect(),
        profile: Profile {
            given_name: text(contact, "givenName").into(), family_name: text(contact, "surname").into(),
            organization: text(contact, "companyName").into(), title: text(contact, "jobTitle").into(),
            notes: text(contact, "personalNotes").into(),
            addresses: [postal(Label::Work, "businessAddress"), postal(Label::Home, "homeAddress"), postal(Label::Other, "otherAddress")]
                .into_iter().flatten().collect(),
            ..Profile::default()
        },
    };
    draft.finish(text(contact, "id"))
}

/// A vCard for the existing import. Its UID is the same for the same provider, account and source record.
fn card(provider: Provider, account: &str, source: &str, fields: Fields) -> Result<Value, Fault> {
    let digest = Sha256::digest(serde_json::to_vec(&(provider, account, source)).map_err(|_| UNAVAILABLE)?);
    let uid = format!("fp-import-{}-{}", provider.name(), URL_SAFE_NO_PAD.encode(digest));
    let mut profile = fields.profile.unwrap_or_default();
    profile.photo = None;
    let row = exchange::Row { id: Uuid::nil(), name: fields.name, email: fields.email, telephone: fields.telephone,
        profile: Some(sqlx::types::Json(profile)), groups: fields.groups.unwrap_or_default(), labels: fields.labels.unwrap_or_default(),
        original_uid: None, vcard_source: None };
    let mut output = String::new();
    vcard::write(&mut output, &row, &uid);
    Ok(json!({"name": row.name, "email": row.email, "telephone": row.telephone, "text": output}))
}

// HTTP interface.

pub(crate) async fn available(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Value>, Fault> {
    actor(&app, &headers).await?;
    let sources = &app.sources;
    let origins: Vec<_> = sources.destinations.iter().filter(|entry| entry.carddav)
        .map(|entry| entry.origin.origin().ascii_serialization()).collect();
    Ok(Json(json!({"google": sources.oauth(Provider::Google).is_some(), "microsoft": sources.oauth(Provider::Microsoft).is_some(),
        "carddav": origins})))
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Request {
    Begin { provider: Provider },
    Complete { state: String, code: String },
    Refuse { state: String },
    Connect { url: String, username: String, password: String },
    Read { connection: Uuid, folder: String, page: usize },
    Close { connection: Uuid },
}

/// Record a use before it happens. A record without an outcome was interrupted, for example by a closed browser.
async fn journal(app: &App, who: &Claims, provider: Provider, destination: &str, operation: &str) -> Result<Uuid, Fault> {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO contact_source_access (organization,actor,id,provider,destination,operation) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(&who.organization_id).bind(who.sub).bind(id).bind(provider.name()).bind(destination).bind(operation)
        .execute(&app.db).await?;
    Ok(id)
}

async fn outcome<T>(app: &App, who: &Claims, id: Uuid, result: &Result<T, Fault>, contacts: usize) -> Result<(), Fault> {
    let outcome = match result {
        Ok(_) => "success",
        Err(fault) if fault.1 == REFUSED.1 => "refused",
        Err(fault) if fault.1 == LIMITED.1 => "limited",
        Err(fault) if fault.1 == DESTINATION.1 || fault.1 == DISABLED.1 => "denied",
        Err(_) => "failed",
    };
    sqlx::query("INSERT INTO contact_source_outcome (organization,actor,access_id,outcome,contacts) VALUES ($1,$2,$3,$4,$5)")
        .bind(&who.organization_id).bind(who.sub).bind(id).bind(outcome).bind(contacts as i32).execute(&app.db).await?;
    Ok(())
}

/// The origin a provider's contacts are read from.
fn origin(provider: Provider, account: &str) -> String {
    match provider { Provider::Google => GOOGLE_API, Provider::Microsoft => GRAPH, Provider::Carddav => account }
        .split_whitespace().next().and_then(|url| Url::parse(url).ok())
        .map(|url| url.origin().ascii_serialization()).unwrap_or_default()
}

fn connected(sources: &Sources, connection: Connection) -> Result<Json<Value>, Fault> {
    let (provider, folders) = (connection.provider, connection.folders.clone());
    Ok(Json(json!({"connection": sources.hold(connection)?, "provider": provider, "folders": folders})))
}

pub(crate) async fn handle(State(app): State<Arc<App>>, headers: HeaderMap, body: Result<Json<Request>, JsonRejection>)
    -> Result<Json<Value>, Fault>
{
    let who = actor(&app, &headers).await?;
    let Json(request) = body.map_err(|_| INVALID)?;
    let sources = &app.sources;
    match request {
        Request::Begin { provider } => Ok(Json(json!({"authorizationUrl": sources.begin(&who, provider)?.as_str()}))),
        Request::Complete { state, code } => {
            if code.is_empty() || code.len() > 8192 || code.chars().any(char::is_control) { return Err(INVALID); }
            let _turn = sources.turn(&who)?;
            let flow = sources.take_flow(&who, &state)?;
            let entry = journal(&app, &who, flow.provider, &origin(flow.provider, ""), "connect").await?;
            let result = bounded(DEADLINE, sources.exchange(&flow, &code)).await;
            outcome(&app, &who, entry, &result, 0).await?;
            connected(sources, result?)
        }
        Request::Refuse { state } => {
            let flow = sources.take_flow(&who, &state)?;
            let entry = journal(&app, &who, flow.provider, &origin(flow.provider, ""), "connect").await?;
            outcome::<()>(&app, &who, entry, &Err(REFUSED), 0).await?;
            Ok(Json(json!({"refused": true})))
        }
        Request::Connect { url, username, password } => {
            if username.is_empty() || username.len() > 254 || password.is_empty() || password.len() > 1024
                || username.contains(':') || [&username, &password].iter().any(|value| value.chars().any(char::is_control)) { return Err(INVALID); }
            let url = address(&url).filter(|url| url.query().is_none()).ok_or(DESTINATION)?;
            let site = url.origin().ascii_serialization();
            let account = format!("{site} {username}");
            let secret = Secret::Password(username, password);
            let _turn = sources.turn(&who)?;
            let entry = journal(&app, &who, Provider::Carddav, &site, "connect").await?;
            let result = match sources.destination(&url) {
                Ok(admitted) if admitted.carddav => bounded(DEADLINE, sources.dav_books(&url, &secret)).await,
                _ => Err(DESTINATION),
            };
            outcome(&app, &who, entry, &result, 0).await?;
            connected(sources, Connection { organization: who.organization_id.clone(), actor: who.sub, provider: Provider::Carddav,
                account, secret, expires: Instant::now() + CREDENTIAL_LIFETIME, folders: result?, steps: Default::default() })
        }
        Request::Read { connection: id, folder, page } => {
            let connection = sources.connection(&who, id)?;
            let folder = connection.folders.iter().find(|known| known.id == folder).ok_or(INVALID)?;
            let _turn = sources.turn(&who)?;
            let entry = journal(&app, &who, connection.provider, &origin(connection.provider, &connection.account), "read").await?;
            let result = bounded(DEADLINE, sources.page(&connection, folder, page)).await;
            outcome(&app, &who, entry, &result, result.as_ref().map_or(0, |(items, _)| items.len())).await?;
            // An expired or revoked credential is dropped at once.
            if matches!(&result, Err(fault) if fault.1 == REFUSED.1) { held(&sources.connections).remove(&id); }
            let (items, next) = result?;
            // The same card in two books of one server is two source records. Google and Graph identifiers are per account.
            let account = if connection.provider == Provider::Carddav { format!("{} {}", connection.account, folder.id) }
                else { connection.account.clone() };
            let (mut cards, mut skipped) = (Vec::new(), Vec::new());
            for item in items {
                match item.fields {
                    Ok(fields) => cards.push(card(connection.provider, &account, &item.source, fields)?),
                    Err(label) => skipped.push(label),
                }
            }
            Ok(Json(json!({"contacts": cards, "skipped": skipped, "next": next})))
        }
        Request::Close { connection: id } => {
            let connection = sources.connection(&who, id)?;
            held(&sources.connections).remove(&id);
            let entry = journal(&app, &who, connection.provider, &origin(connection.provider, &connection.account), "close").await?;
            outcome(&app, &who, entry, &Ok(()), 0).await?;
            Ok(Json(json!({"closed": true})))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_addresses_outside_the_public_internet() {
        for value in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "224.0.0.1",
            "198.18.0.1", "192.0.2.1", "255.255.255.255", "::1", "::", "fe80::1", "fd12::1", "::ffff:10.0.0.1", "64:ff9b::a00:1",
            "2001:db8::1", "2001::1", "2002:a00:1::1", "ff02::1"] {
            assert!(!public(value.parse().unwrap()), "{value}");
        }
        for value in ["8.8.8.8", "2606:4700:4700::1111", "::ffff:8.8.8.8", "2001:4860:4860::8888"] {
            assert!(public(value.parse().unwrap()), "{value}");
        }
    }

    #[tokio::test]
    async fn an_operation_ends_at_its_deadline() {
        let result: Result<(), Fault> = bounded(Duration::from_millis(10), std::future::pending()).await;
        assert!(matches!(result, Err(fault) if fault.1 == FAILED.1));
        let result: Result<(), Fault> = bounded(DEADLINE, async { Err(UNREADABLE) }).await;
        assert!(matches!(result, Err(fault) if fault.1 == FAILED.1));
        let result: Result<(), Fault> = bounded(DEADLINE, async { Err(SLOW) }).await;
        assert!(matches!(result, Err(fault) if fault.1 == FAILED.1));
    }

    #[test]
    fn an_operator_cannot_pin_this_host_or_its_link() {
        for value in ["127.0.0.1", "0.0.0.0", "169.254.169.254", "224.0.0.1", "255.255.255.255", "::1", "::", "fe80::1", "ff02::1", "::ffff:127.0.0.1"] {
            assert!(!pinnable(value.parse().unwrap()), "{value}");
        }
        for value in ["10.0.0.5", "192.168.1.20", "fd12::1", "8.8.8.8"] { assert!(pinnable(value.parse().unwrap()), "{value}"); }
    }

    #[test]
    fn links_stay_inside_the_approved_boundary() {
        for link in ["https://graph.microsoft.com.evil.test/v1.0/me/contacts", "http://graph.microsoft.com/v1.0/me/contacts",
            "https://user@graph.microsoft.com/v1.0/me", "https://graph.microsoft.com/beta/me/contacts", "https://graph.microsoft.com:8443/v1.0/me",
            "https://graph.microsoft.com/v1.0/../beta/me", "/v1.0/me/contacts"] {
            assert!(continuation(Some(link)).is_err(), "{link}");
        }
        assert!(continuation(Some("https://graph.microsoft.com/v1.0/me/contacts?$skip=50")).is_ok_and(|url| url.is_some()));
        let base = Url::parse("https://dav.example.test/books/").unwrap();
        assert_eq!(same_origin(&base, "/a").ok().unwrap().as_str(), "https://dav.example.test/a");
        for target in ["https://other.test/", "//other.test/a", "http://dav.example.test/", "https://dav.example.test:444/", "https://u:p@dav.example.test/"] {
            assert!(same_origin(&base, target).is_err(), "{target}");
        }
        assert!(graph_contacts("a/../b").is_ok_and(|url| url.path() == "/v1.0/me/contactFolders/a%2F..%2Fb/contacts"));
        for value in ["https://127.0.0.1/", "https://[::1]/", "http://a.test/", "https://u@a.test/", "https://a.test/#x", "https://127.1/",
            "https://2130706433/", "https://0x7f.1/", "https://a.127.1/"] {
            assert!(address(value).is_none(), "{value}");
        }
    }

    #[test]
    fn mapped_contacts_survive_the_vcard_import_unchanged() {
        let google = google_item(&json!({"resourceName": "people/c1", "names": [{"displayName": "Ada; Example, PhD", "givenName": "Ada", "familyName": "Example"}],
            "emailAddresses": [{"value": "second@example.invalid", "type": "work"}, {"value": "first@example.invalid", "type": "home", "metadata": {"primary": true}}],
            "phoneNumbers": [{"value": "+1 555 0100", "type": "mobile"}, {"value": "+1 555 0101", "type": "home"}],
            "addresses": [{"formattedValue": "1 Main St\nSpringfield; IL", "type": "home"}],
            "organizations": [{"name": "Fixture, Inc.", "title": "Engineer"}], "biographies": [{"value": "Line one\nLine two \\ three"}]}));
        let graph = graph_item(&json!({"id": "AAk=", "displayName": "Grace Example", "givenName": "Grace", "surname": null, "mobilePhone": "+1 555 0102",
            "businessPhones": ["+1 555 0103"], "emailAddresses": [{"address": "grace@example.invalid"}, {"address": "g2@example.invalid"}],
            "homeAddress": {"street": "2 Main St", "city": "Springfield"}, "categories": ["Friends, old", "Work"]}));
        for (provider, item) in [(Provider::Google, google), (Provider::Microsoft, graph)] {
            let fields = item.ok().unwrap().fields.unwrap();
            let expected = serde_json::to_value(&fields).unwrap();
            let sent = card(provider, "account", "source", fields).ok().unwrap();
            let (fields, uid) = exchange::parse_vcard_import(sent["text"].as_str().unwrap()).ok().unwrap().pop().unwrap();
            assert!(uid.unwrap().starts_with("fp-import-"));
            let mut received = serde_json::to_value(&fields).unwrap();
            if received.get("groups").is_none() { received["groups"] = json!([]); }
            assert_eq!(received, expected);
        }
    }

    #[test]
    fn records_that_do_not_fit_are_reported() {
        let item = google_item(&json!({"resourceName": "people/c2", "names": [{"displayName": "Too Long"}], "biographies": [{"value": "x".repeat(2001)}]}));
        assert!(matches!(item.ok().unwrap().fields, Err(label) if label == "Too Long"));
        assert!(google_item(&json!({"names": [{"displayName": "No identifier"}]})).is_err());
    }
}
