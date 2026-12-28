//! Direct, read-only imports from Google Contacts, Microsoft 365 and a remote CardDAV address book (PRD 0055).
//!
//! A source page becomes ordinary vCards whose UID identifies the provider, account and source record. The existing
//! import previews, confirms, deduplicates and records them, so nothing here writes a contact. The operator decides
//! which origins can be reached. Credentials live only in this process, for one account, for at most 30 minutes.
use std::{collections::{BTreeMap, HashMap, HashSet}, net::{IpAddr, Ipv4Addr, SocketAddr}, sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant}};

use axum::{Json, extract::{State, rejection::JsonRejection}, http::{HeaderMap, Method, StatusCode, header}};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, Url, dns::{Addrs, Name, Resolve, Resolving}};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Deserializer, Serialize, de::{DeserializeOwned, Error, SeqAccess, Visitor}};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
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
/// Pages of changes read to list a book whose server cuts a plain listing short.
const CHANGES: usize = 50;
/// The paths of one address book, and all listings and folders held for every account, in bytes.
const LISTING: usize = 3 * 1024 * 1024;
const KEPT: usize = 20 * 1024 * 1024;
/// One organization's part of KEPT. It holds two of the largest listings.
const ORGANIZATION_KEPT: usize = KEPT / 3;
const PATH_LIMIT: usize = 1024;
/// A provider's page has at most 100 records. One larger than this cannot fit Contacts' limits.
const RECORDS: usize = 1000;
const RECORD_BYTES: usize = 64 * 1024;
const REDIRECTS: usize = 3;
const FLOW_LIFETIME: Duration = Duration::from_secs(10 * 60);
const CREDENTIAL_LIFETIME: Duration = Duration::from_secs(30 * 60);
const HELD: usize = 1000;
/// Remote operations at once in the whole service, and for one organization. One person has at most one of them.
const WORK: usize = 6;
const ORGANIZATION_WORK: usize = 2;
/// The longest one operation may take, with all its requests.
const DEADLINE: Duration = Duration::from_secs(45);

const DISABLED: Fault = Fault(StatusCode::FORBIDDEN, "IMPORT_SOURCE_DISABLED", "This import source is not available.");
const DESTINATION: Fault = Fault(StatusCode::FORBIDDEN, "IMPORT_DESTINATION_DENIED", "This address is not an approved import source.");
const EXPIRED: Fault = Fault(StatusCode::CONFLICT, "IMPORT_SOURCE_EXPIRED", "Connect to the import source again.");
const REFUSED: Fault = Fault(StatusCode::CONFLICT, "IMPORT_SOURCE_REFUSED", "The import source refused access.");
const LIMITED: Fault = Fault(StatusCode::TOO_MANY_REQUESTS, "IMPORT_SOURCE_LIMITED", "The import source is busy. Try again later.");
const BUSY: Fault = Fault(StatusCode::TOO_MANY_REQUESTS, "IMPORT_SOURCE_BUSY", "Contacts is busy with other imports. Try again in a few minutes.");
const FAILED: Fault = Fault(StatusCode::BAD_GATEWAY, "IMPORT_SOURCE_FAILED", "The import source did not answer correctly. Try again.");
const INCOMPLETE: Fault = Fault(StatusCode::BAD_GATEWAY, "IMPORT_SOURCE_INCOMPLETE",
    "This address book is too large, or its server did not list all of it. Nothing was read.");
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
enum Step { Google(Option<String>), Graph(Url), Cards(Vec<String>),
    /// Labels of entries the server listed in a way that cannot be read.
    Unusable(Vec<String>) }

/// Where each page of one folder read so far starts, so an interrupted page can be read again.
struct Listing { folder: String, steps: Vec<Step>, _kept: Share }

struct Connection {
    organization: String,
    actor: Uuid,
    provider: Provider,
    account: String,
    secret: Secret,
    expires: Instant,
    folders: Vec<Folder>,
    _kept: Share,
    /// The folder being read. Another folder replaces it.
    listing: tokio::sync::Mutex<Option<Listing>>,
}

pub(crate) struct Sources {
    destinations: Vec<Destination>,
    clients: Clients,
    flows: Mutex<HashMap<String, Flow>>,
    connections: Mutex<HashMap<Uuid, Arc<Connection>>>,
    /// One reply is parsed at a time, because parsing needs several times its size.
    reading: tokio::sync::Mutex<()>,
    /// Bytes held between requests, for each organization.
    kept: Arc<Mutex<HashMap<String, usize>>>,
    /// Who is using a source now.
    busy: Mutex<HashSet<(String, Uuid)>>,
}

/// A part of an organization's memory for what is held between requests, given back when dropped.
struct Share { kept: Arc<Mutex<HashMap<String, usize>>>, organization: String, bytes: usize }

impl Drop for Share {
    fn drop(&mut self) {
        let mut kept = held(&self.kept);
        if let Some(bytes) = kept.get_mut(&self.organization) { *bytes = bytes.saturating_sub(self.bytes); }
        kept.retain(|_, bytes| *bytes > 0);
    }
}

/// A new connection that lasts only if it is confirmed. A request can end at any await, and then nobody knows its id.
struct Unconfirmed<'a> { connections: &'a Mutex<HashMap<Uuid, Arc<Connection>>>, id: Uuid, confirmed: bool }

impl Unconfirmed<'_> {
    fn confirm(mut self) -> Uuid {
        self.confirmed = true;
        self.id
    }
}

impl Drop for Unconfirmed<'_> {
    fn drop(&mut self) { if !self.confirmed { held(self.connections).remove(&self.id); } }
}

/// One person's turn to use a source.
struct Turn<'a> { busy: &'a Mutex<HashSet<(String, Uuid)>>, person: (String, Uuid) }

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
        Self { destinations, clients, flows: Mutex::default(), connections: Mutex::default(), reading: Default::default(),
            kept: Default::default(), busy: Mutex::default() }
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
        let person = (who.organization_id.clone(), who.sub);
        let mut busy = held(&self.busy);
        // A source can make every operation last until DEADLINE, so one organization never gets all of them, and neither
        // does a person who belongs to several.
        if busy.len() >= WORK || busy.iter().any(|other| other.1 == person.1)
            || busy.iter().filter(|other| other.0 == person.0).count() >= ORGANIZATION_WORK { return Err(BUSY); }
        busy.insert(person.clone());
        Ok(Turn { busy: &self.busy, person })
    }

    fn keep(&self, organization: &str, bytes: usize) -> Result<Share, Fault> {
        // What has expired makes room first.
        self.purge();
        let mut kept = held(&self.kept);
        let own = kept.get(organization).copied().unwrap_or(0) + bytes;
        if own > ORGANIZATION_KEPT || kept.values().sum::<usize>() + bytes > KEPT { return Err(BUSY); }
        kept.insert(organization.to_owned(), own);
        Ok(Share { kept: self.kept.clone(), organization: organization.to_owned(), bytes })
    }

    fn keep_folders(&self, organization: &str, folders: &[Folder]) -> Result<Share, Fault> {
        self.keep(organization, 4096 + folders.iter().map(|folder| held_size(&folder.id) + held_size(&folder.name)).sum::<usize>())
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
    fn hold(&self, connection: Connection) -> Result<Unconfirmed<'_>, Fault> {
        self.purge();
        let id = Uuid::new_v4();
        let mut all = held(&self.connections);
        all.retain(|_, other| other.actor != connection.actor || other.organization != connection.organization);
        if all.len() >= HELD { return Err(BUSY); }
        all.insert(id, Arc::new(connection));
        Ok(Unconfirmed { connections: &self.connections, id, confirmed: false })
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
            StatusCode::OK => {
                let _one = self.reading.lock().await;
                serde_json::from_slice(&reply.body).map_err(|_| FAILED)
            }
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
        if flows.len() >= HELD { return Err(BUSY); }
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
        if account.is_empty() || account.len() > 1024 { return Err(FAILED); }
        Ok(Connection { organization: flow.organization.clone(), actor: flow.actor, provider: flow.provider, account, secret,
            expires, _kept: self.keep_folders(&flow.organization, &folders)?, folders, listing: Default::default() })
    }

    // Google People API.

    async fn google_page(&self, secret: &Secret, token: Option<&str>) -> Result<(Vec<Item>, Option<Step>), Fault> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page { #[serde(default, deserialize_with = "few")] connections: Vec<Record<Google>>, next_page_token: Option<String> }
        let mut url = Url::parse(&format!("{GOOGLE_API}/connections")).map_err(|_| UNAVAILABLE)?;
        url.query_pairs_mut().append_pair("personFields", "names,emailAddresses,phoneNumbers,addresses,organizations,biographies")
            .append_pair("sources", "READ_SOURCE_TYPE_CONTACT").append_pair("pageSize", &PAGE.to_string());
        if let Some(token) = token { url.query_pairs_mut().append_pair("pageToken", token); }
        let page: Page = self.json(&url, secret, &[]).await?;
        let next = page.next_page_token.filter(|token| !token.is_empty());
        if next.as_ref().is_some_and(|token| token.len() > 4096) { return Err(FAILED); }
        Ok((page.connections.into_iter().map(|record| record.0).collect(), next.map(|token| Step::Google(Some(token)))))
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

    /// Hands every part of a multistatus reply to `read`, with the address that answered. What `read` collected counts
    /// only when the whole reply was valid.
    async fn dav(&self, method: &str, start: &Url, secret: &Secret, depth: &str, body: &str,
        mut read: impl FnMut(&Url, Element) -> Result<(), Fault>) -> Result<(), Fault>
    {
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| UNAVAILABLE)?;
        let mut url = start.clone();
        for _ in 0..=REDIRECTS {
            let reply = self.send(&method, &url, Some(secret), &[("depth", depth)], Body::Xml(body)).await?;
            match reply.status {
                StatusCode::MULTI_STATUS => {
                    let _one = self.reading.lock().await;
                    let mut result = Ok(());
                    xml::parse_reply(&reply.body, &mut |part| if result.is_ok() { result = read(&url, part) })
                        .ok().flatten().filter(|root| root.is(DAV_NS, "multistatus")).ok_or(UNREADABLE)?;
                    return result;
                }
                StatusCode::INSUFFICIENT_STORAGE | StatusCode::PAYLOAD_TOO_LARGE => return Err(UNREADABLE),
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
        let look = async |url: &Url, depth: &str| {
            let mut found = Found::default();
            self.dav("PROPFIND", url, secret, depth, FIND, |base, part| found.read(base, &part)).await.map(|()| found)
        };
        let mut found = if start.path() == "/" {
            let known = start.join("/.well-known/carddav").map_err(|_| INVALID)?;
            match look(&known, "0").await {
                Err(error) if error.1 == FAILED.1 || too_much(&error) => look(start, "0").await?,
                other => other?,
            }
        } else { look(start, "0").await? };
        if let Some(book) = found.books.pop() { return Ok(vec![book]); }
        if found.homes.is_empty() {
            let principal = found.principals.into_iter().next().ok_or(FAILED)?;
            found = look(&principal, "0").await?;
        }
        if found.homes.len() > 5 { return Err(INCOMPLETE); }
        let mut result = Vec::new();
        for home in &found.homes { result.extend(look(home, "1").await?.books); }
        if result.is_empty() { return Err(FAILED); }
        if result.len() > 200 { return Err(INCOMPLETE); }
        Ok(result)
    }

    /// Every card of a book, or a failure. A server that cuts the listing short is asked for the book's changes since
    /// the beginning instead (RFC 6578), which come in pages.
    async fn dav_cards(&self, secret: &Secret, book: &Url) -> Result<Vec<Step>, Fault> {
        const LIST: &str = "<propfind xmlns=\"DAV:\"><prop><resourcetype/><getetag/></prop></propfind>";
        let mut cards = Cards::default();
        let cut = match self.dav("PROPFIND", book, secret, "1", LIST, |base, part| cards.read(base, &part, false)).await {
            Ok(()) => cards.cut,
            Err(fault) if fault.1 == UNREADABLE.1 => true,
            Err(fault) => return Err(fault),
        };
        if cut { cards = self.dav_changes(secret, book).await?; }
        let paths: Vec<String> = cards.paths.into_iter().map(|(key, path)| path.unwrap_or(key)).collect();
        if paths.len() + cards.unusable.len() > BOOK_LIMIT { return Err(INCOMPLETE); }
        Ok(paths.chunks(PAGE).map(|chunk| Step::Cards(chunk.to_vec()))
            .chain(cards.unusable.chunks(PAGE).map(|chunk| Step::Unusable(chunk.to_vec()))).collect())
    }

    async fn dav_changes(&self, secret: &Secret, book: &Url) -> Result<Cards, Fault> {
        let mut cards = Cards::default();
        let mut token = String::new();
        for _ in 0..CHANGES {
            let body = format!("<sync-collection xmlns=\"DAV:\"><sync-token>{}</sync-token><sync-level>1</sync-level>\
                <limit><nresults>1000</nresults></limit><prop><resourcetype/><getetag/></prop></sync-collection>", xml::escape(&token));
            (cards.cut, cards.token) = (false, String::new());
            match self.dav("REPORT", book, secret, "0", &body, |base, part| cards.read(base, &part, true)).await {
                Ok(()) => {}
                Err(fault) if fault.1 == LIMITED.1 => return Err(fault),
                // Also a server without this report. The credential is fine: it just listed a part of the book.
                Err(_) => return Err(INCOMPLETE),
            }
            if !cards.cut { return Ok(cards); }
            if cards.token.is_empty() || cards.token == token || cards.paths.len() > BOOK_LIMIT { break; }
            token.clone_from(&cards.token);
        }
        Err(INCOMPLETE)
    }

    async fn dav_page(&self, secret: &Secret, book: &Url, cards: &[String]) -> Result<Vec<Item>, Fault> {
        // Only what the import maps. A server may still send whole cards, with photographs.
        let wanted: String = ["VERSION", "UID", "FN", "N", "ORG", "TITLE", "NOTE", "EMAIL", "TEL", "ADR", "CATEGORIES", "X-FP-LABELS"]
            .iter().map(|name| format!("<C:prop name=\"{name}\"/>")).collect();
        let hrefs: String = cards.iter().map(|path| format!("<href>{}</href>", xml::escape(path))).collect();
        let body = format!("<C:addressbook-multiget xmlns=\"DAV:\" xmlns:C=\"{CARD_NS}\"><prop><C:address-data>{wanted}</C:address-data></prop>{hrefs}</C:addressbook-multiget>");
        let keys: Vec<String> = cards.iter().map(|path| canonical(path)).collect();
        let mut found: HashMap<&str, Option<(Fields, Option<String>)>> = HashMap::new();
        self.dav("REPORT", book, secret, "1", &body, |base, part| {
            if !part.is(DAV_NS, "response") { return Ok(()); }
            let key = canonical(same_origin(base, href(&part).ok_or(FAILED)?)?.path());
            let Some(key) = keys.iter().find(|known| **known == key) else {
                // Part of the page is missing. A smaller page can hold it.
                return if cut(&part) { Err(UNREADABLE) } else { Ok(()) };
            };
            if let Some(card) = properties(&part).and_then(|p| p.child(CARD_NS, "address-data")) {
                found.insert(key, exchange::parse_vcard_import(&card.text).ok().filter(|cards| cards.len() == 1)
                    .and_then(|mut cards| cards.pop()));
            }
            Ok(())
        }).await?;
        // A card that disappeared or cannot be read is reported, not silently left out.
        Ok(keys.iter().zip(cards).map(|(key, path)| match found.remove(key.as_str()).flatten() {
            Some((fields, uid)) => Item { source: uid.unwrap_or_else(|| key.clone()), fields: Ok(fields) },
            None => Item { source: key.clone(), fields: Err(card_label(path)) },
        }).collect())
    }

    async fn page(&self, connection: &Connection, folder: &Folder, page: usize) -> Result<(Vec<Item>, bool), Fault> {
        let mut listing = connection.listing.try_lock().map_err(|_| BUSY)?;
        if listing.as_ref().is_none_or(|listing| listing.folder != folder.id) {
            // The old listing makes room first.
            *listing = None;
            let steps = match connection.provider {
                Provider::Google => vec![Step::Google(None)],
                Provider::Microsoft => vec![Step::Graph(graph_contacts(&folder.id)?)],
                Provider::Carddav => self.dav_cards(&connection.secret, &Url::parse(&folder.id).map_err(|_| UNAVAILABLE)?).await?,
            };
            let size = steps.iter().map(|step| match step {
                Step::Cards(names) | Step::Unusable(names) => names.iter().map(|name| held_size(name)).sum(),
                _ => 0,
            }).sum::<usize>();
            *listing = Some(Listing { folder: folder.id.clone(), steps, _kept: self.keep(&connection.organization, size)? });
        }
        let steps = &mut listing.as_mut().ok_or(UNAVAILABLE)?.steps;
        if steps.is_empty() && page == 0 { return Ok((Vec::new(), false)); }
        if let Some(Step::Unusable(labels)) = steps.get(page) {
            let items = labels.iter().map(|label| Item { source: label.clone(), fields: Err(label.clone()) }).collect();
            return Ok((items, page + 1 < steps.len()));
        }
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
                let found: GraphPage<Record<Graph>> = self.graph(&connection.secret, &url).await?;
                let next = continuation(found.next.as_deref())?.map(Step::Graph);
                (found.value.into_iter().map(|record| record.0).collect(), next)
            }
            Step::Cards(_) | Step::Unusable(_) => return Err(UNAVAILABLE),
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

/// A provider's record becomes an item while the reply is read, so only one is ever held as a JSON tree.
trait Source { fn item(record: &Value) -> Result<Item, Fault>; }
struct Google;
struct Graph;
impl Source for Google { fn item(record: &Value) -> Result<Item, Fault> { google_item(record) } }
impl Source for Graph { fn item(record: &Value) -> Result<Item, Fault> { graph_item(record) } }
struct Record<S>(Item, std::marker::PhantomData<S>);

impl<'de, S: Source> Deserialize<'de> for Record<S> {
    fn deserialize<D: Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        let raw = <&RawValue>::deserialize(source)?.get();
        let item = if raw.len() > RECORD_BYTES { Item { source: String::new(), fields: Err("Unnamed (too large)".into()) } }
            else { S::item(&serde_json::from_str(raw).map_err(Error::custom)?).map_err(|fault| Error::custom(fault.1))? };
        Ok(Self(item, std::marker::PhantomData))
    }
}

/// A list of at most RECORDS entries.
fn few<'de, D: Deserializer<'de>, T: Deserialize<'de>>(source: D) -> Result<Vec<T>, D::Error> {
    struct Few<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Few<T> {
        type Value = Vec<T>;
        fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result { out.write_str("a short list") }
        fn visit_seq<A: SeqAccess<'de>>(self, mut entries: A) -> Result<Vec<T>, A::Error> {
            let mut all = Vec::new();
            while let Some(entry) = entries.next_element()? {
                if all.len() == RECORDS { return Err(Error::custom("too many records")); }
                all.push(entry);
            }
            Ok(all)
        }
    }
    source.deserialize_seq(Few(std::marker::PhantomData))
}

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct GraphPage<T> { #[serde(deserialize_with = "few")] value: Vec<T>, #[serde(rename = "@odata.nextLink")] next: Option<String> }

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
    if target.len() > 8192 { return Err(FAILED); }
    let url = base.join(target).map_err(|_| FAILED)?;
    if url.origin() != base.origin() || !url.username().is_empty() || url.password().is_some() { return Err(DESTINATION); }
    Ok(url)
}

fn href(response: &Element) -> Option<&str> { response.child(DAV_NS, "href").map(|href| href.text.trim()).filter(|text| !text.is_empty()) }

fn properties(response: &Element) -> Option<&Element> {
    response.all(DAV_NS, "propstat").find(|part| part.child(DAV_NS, "status")
        .is_some_and(|status| status.text.split_whitespace().nth(1) == Some("200"))).and_then(|part| part.child(DAV_NS, "prop"))
}

fn status(part: &Element) -> Option<&str> {
    part.child(DAV_NS, "status").and_then(|status| status.text.split_whitespace().nth(1))
}

/// 507 Insufficient Storage: the server left something out here (RFC 6352 8.6.2, RFC 6578 3.6).
fn cut(response: &Element) -> bool {
    status(response) == Some("507") || response.all(DAV_NS, "propstat").any(|part| status(part) == Some("507"))
}

/// One spelling for every way to percent-encode a path. An encoded slash stays different from a slash.
fn canonical(path: &str) -> String {
    let (bytes, mut output, mut at) = (path.as_bytes(), String::with_capacity(path.len()), 0);
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%').then(|| path.get(at + 1..at + 3)).flatten()
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit())).and_then(|hex| u8::from_str_radix(hex, 16).ok());
        let byte = escaped.unwrap_or(bytes[at]);
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) || (byte == b'/' && escaped.is_none()) { output.push(byte.into()); }
        else { output.push_str(&format!("%{byte:02X}")); }
        at += if escaped.is_some() { 3 } else { 1 };
    }
    output
}

/// About what a string costs in memory.
fn held_size(value: &str) -> usize { value.len() + 80 }

/// What discovery finds in a reply.
#[derive(Default)]
struct Found { books: Vec<Folder>, homes: Vec<Url>, principals: Vec<Url> }

impl Found {
    fn read(&mut self, base: &Url, response: &Element) -> Result<(), Fault> {
        if !response.is(DAV_NS, "response") { return Ok(()); }
        if cut(response) { return Err(INCOMPLETE); }
        let Some(prop) = properties(response) else { return Ok(()) };
        let links = |ns: &str, name: &str| -> Result<Vec<Url>, Fault> {
            prop.child(ns, name).into_iter().flat_map(|link| link.all(DAV_NS, "href"))
                .map(|href| same_origin(base, href.text.trim())).collect()
        };
        self.homes.extend(links(CARD_NS, "addressbook-home-set")?);
        self.principals.extend(links(DAV_NS, "current-user-principal")?);
        if prop.child(DAV_NS, "resourcetype").is_some_and(|kind| kind.child(CARD_NS, "addressbook").is_some()) {
            let mut url = same_origin(base, href(response).ok_or(FAILED)?)?;
            if !url.path().ends_with('/') { url.set_path(&format!("{}/", url.path())); }
            let name = prop.child(DAV_NS, "displayname").map(|name| name.text.as_str()).unwrap_or_default();
            self.books.push(Folder { id: url.into(), name: display(name) });
        }
        Ok(())
    }
}

/// A book's listing: each card by its canonical path, with the server's own spelling where that differs.
#[derive(Default)]
struct Cards { paths: BTreeMap<String, Option<String>>, unusable: Vec<String>, size: usize, cut: bool, token: String }

impl Cards {
    fn read(&mut self, base: &Url, part: &Element, changes: bool) -> Result<(), Fault> {
        if part.is(DAV_NS, "sync-token") {
            let token = part.text.trim();
            if token.len() > 2048 { return Err(FAILED); }
            self.token = token.to_owned();
        }
        if !part.is(DAV_NS, "response") { return Ok(()); }
        let url = same_origin(base, href(part).ok_or(FAILED)?)?;
        let (key, book) = (canonical(url.path()), canonical(base.path()));
        let book = book.trim_end_matches('/');
        let inside = key.strip_prefix(book).is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'));
        if !inside {
            if cut(part) { self.cut = true; }
            else if key.trim_end_matches('/') != book { self.leave_out(url.path())?; }
            // The book itself, listed with its cards.
            else if status(part).is_some_and(|status| !status.starts_with('2')) { return Err(FAILED); }
            return Ok(());
        }
        if changes && status(part) == Some("404") {
            self.paths.remove(&key);
            return Ok(());
        }
        if properties(part).and_then(|prop| prop.child(DAV_NS, "resourcetype"))
            .is_some_and(|kind| kind.child(DAV_NS, "collection").is_some()) { return Ok(()); }
        if url.path().len() > PATH_LIMIT { return self.leave_out(url.path()); }
        // Any other card is asked for, also when the server failed to describe it. If that fails too, it is reported.
        let path = (url.path() != key).then(|| url.path().to_owned());
        self.grow(held_size(&key) + path.as_deref().map_or(0, held_size))?;
        self.paths.insert(key, path);
        Ok(())
    }

    fn leave_out(&mut self, path: &str) -> Result<(), Fault> {
        let label = card_label(path);
        self.grow(held_size(&label))?;
        self.unusable.push(label);
        Ok(())
    }

    fn grow(&mut self, bytes: usize) -> Result<(), Fault> {
        self.size += bytes;
        if self.size > LISTING { Err(INCOMPLETE) } else { Ok(()) }
    }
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
        Err(fault) if fault.1 == LIMITED.1 || fault.1 == BUSY.1 => "limited",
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

/// Hold a new connection, then record the outcome the person gets. Without that record the connection is dropped.
async fn connected(app: &App, who: &Claims, entry: Uuid, result: Result<Connection, Fault>) -> Result<Json<Value>, Fault> {
    let result = result.and_then(|connection| {
        let (provider, folders) = (connection.provider, connection.folders.clone());
        Ok((app.sources.hold(connection)?, provider, folders))
    });
    outcome(app, who, entry, &result, 0).await?;
    let (connection, provider, folders) = result?;
    Ok(Json(json!({"connection": connection.confirm(), "provider": provider, "folders": folders})))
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
            connected(&app, &who, entry, bounded(DEADLINE, sources.exchange(&flow, &code)).await).await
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
            let result = result.and_then(|folders| Ok(Connection { organization: who.organization_id.clone(), actor: who.sub,
                provider: Provider::Carddav, account, secret, expires: Instant::now() + CREDENTIAL_LIFETIME,
                _kept: sources.keep_folders(&who.organization_id, &folders)?, folders, listing: Default::default() }));
            connected(&app, &who, entry, result).await
        }
        Request::Read { connection: id, folder, page } => {
            let connection = sources.connection(&who, id)?;
            let folder = connection.folders.iter().find(|known| known.id == folder).ok_or(INVALID)?;
            let _turn = sources.turn(&who)?;
            let entry = journal(&app, &who, connection.provider, &origin(connection.provider, &connection.account), "read").await?;
            // The same card in two books of one server is two source records. Google and Graph identifiers are per account.
            let account = if connection.provider == Provider::Carddav { format!("{} {}", connection.account, folder.id) }
                else { connection.account.clone() };
            let result = bounded(DEADLINE, sources.page(&connection, folder, page)).await.and_then(|(items, next)| {
                let (mut cards, mut skipped) = (Vec::new(), Vec::new());
                for item in items {
                    match item.fields {
                        Ok(fields) => cards.push(card(connection.provider, &account, &item.source, fields)?),
                        Err(label) => skipped.push(label),
                    }
                }
                Ok((cards, skipped, next))
            });
            outcome(&app, &who, entry, &result, result.as_ref().map_or(0, |(cards, skipped, _)| cards.len() + skipped.len())).await?;
            // An expired or revoked credential is dropped at once.
            if matches!(&result, Err(fault) if fault.1 == REFUSED.1) { held(&sources.connections).remove(&id); }
            let (cards, skipped, next) = result?;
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

    fn sources() -> Sources {
        Sources { destinations: Vec::new(), clients: Clients::default(), flows: Mutex::default(),
            connections: Mutex::default(), reading: Default::default(), kept: Default::default(), busy: Mutex::default() }
    }

    fn connection(sources: &Sources, bytes: usize, lifetime: Duration) -> Connection {
        Connection { organization: "one".into(), actor: Uuid::new_v4(), provider: Provider::Carddav, account: String::new(),
            secret: Secret::Token(String::new()), expires: Instant::now() + lifetime, folders: Vec::new(),
            _kept: sources.keep("one", bytes).ok().unwrap(), listing: Default::default() }
    }

    #[tokio::test]
    async fn a_connection_whose_request_ends_early_is_dropped() {
        let sources = sources();
        // The request ends while the outcome is being written.
        let request = async {
            let _held = sources.hold(connection(&sources, 4096, CREDENTIAL_LIFETIME)).ok().unwrap();
            assert_eq!(held(&sources.connections).len(), 1);
            std::future::pending::<()>().await
        };
        assert!(tokio::time::timeout(Duration::from_millis(10), request).await.is_err());
        assert!(held(&sources.connections).is_empty() && held(&sources.kept).is_empty());
        let id = sources.hold(connection(&sources, 4096, CREDENTIAL_LIFETIME)).ok().unwrap().confirm();
        assert!(held(&sources.connections).contains_key(&id));
    }

    #[test]
    fn an_expired_connection_makes_room_at_once() {
        let sources = sources();
        sources.hold(connection(&sources, ORGANIZATION_KEPT, Duration::from_millis(20))).ok().unwrap().confirm();
        assert!(sources.keep("one", 4096).is_err());
        std::thread::sleep(Duration::from_millis(30));
        assert!(sources.keep("one", 4096).is_ok());
    }

    #[test]
    fn one_organization_leaves_memory_for_the_others() {
        let sources = sources();
        // Two of the largest listings fit, with their connections.
        let first: Vec<_> = (0..2).map(|_| sources.keep("one", LISTING + 4096).ok().unwrap()).collect();
        assert!(sources.keep("one", LISTING).is_err());
        let _others: Vec<_> = ["two", "three"].map(|name| sources.keep(name, ORGANIZATION_KEPT).ok().unwrap()).into();
        assert!(sources.keep("four", LISTING).is_err(), "the total stays bounded");
        drop(first);
        assert!(sources.keep("four", LISTING).is_ok());
        assert_eq!(held(&sources.kept).len(), 2, "nothing is kept for an organization without a share");
    }

    #[test]
    fn one_path_has_one_spelling() {
        for (path, same) in [("/a/%6Fdd/x.vcf", "/a/odd/x.vcf"), ("/a/b@c.vcf", "/a/b%40c.vcf"), ("/a/%c3%a9", "/a/%C3%A9"), ("/a/(1)", "/a/%281%29")] {
            assert_eq!(canonical(path), canonical(same));
        }
        for (path, different) in [("/a%2Fb", "/a/b"), ("/a%2540", "/a%40"), ("/a%zz", "/a%25z"), ("/a/B", "/a/b")] {
            assert_ne!(canonical(path), canonical(different));
        }
    }

    #[test]
    fn a_listing_leaves_nothing_out_silently() {
        let base = Url::parse("https://dav.test/book/").unwrap();
        let read = |body: &str, changes: bool| {
            let (mut cards, mut result) = (Cards::default(), Ok(()));
            let body = format!("<multistatus xmlns=\"DAV:\">{body}</multistatus>");
            xml::parse_reply(body.as_bytes(), &mut |part| if result.is_ok() { result = cards.read(&base, &part, changes) }).unwrap();
            result.map(|()| cards)
        };
        let entry = |href: &str, code: &str| format!("<response><href>{href}</href><propstat><prop><getetag/></prop><status>HTTP/1.1 {code} X</status></propstat></response>");
        let whole = |href: &str, code: &str| format!("<response><href>{href}</href><status>HTTP/1.1 {code} X</status></response>");
        let cards = read(&[entry("/book/", "200"), entry("/book/1.vcf", "200"), entry("/book/2.vcf", "500"), whole("3.vcf", "404"),
            entry("/%62ook/a@b.vcf", "200"), entry("/other/5.vcf", "200"), entry(&format!("/book/{}.vcf", "x".repeat(1024)), "200")].concat(), false).ok().unwrap();
        assert!(!cards.cut && cards.unusable.len() == 2 && cards.unusable[0] == "5.vcf");
        assert_eq!(cards.paths.keys().collect::<Vec<_>>(), ["/book/1.vcf", "/book/2.vcf", "/book/3.vcf", "/book/a%40b.vcf"]);
        assert_eq!(cards.paths["/book/a%40b.vcf"].as_deref(), Some("/%62ook/a@b.vcf"));
        // 507 for the book, however it is spelled or placed, means that cards are missing.
        for body in [whole("/book/", "507"), whole("/%62ook", "507"), entry("/book/", "507")] { assert!(read(&body, false).ok().unwrap().cut); }
        assert!(read(&whole("/book/", "500"), false).is_err());
        assert!(read(&whole("https://elsewhere.test/book/1.vcf", "200"), false).is_err());
        // In a list of changes, 404 is a removed card.
        let cards = read(&[entry("/book/1.vcf", "200"), whole("/book/1.vcf", "404"), "<sync-token>t1</sync-token>".into()].concat(), true).ok().unwrap();
        assert!(cards.paths.is_empty() && cards.token == "t1");
    }

    #[test]
    fn a_page_of_records_is_bounded() {
        let page = |records: String| serde_json::from_str::<GraphPage<Record<Graph>>>(&format!("{{\"value\":[{records}]}}"));
        let one = "{\"id\":\"a\",\"displayName\":\"A\"}";
        assert_eq!(page(vec![one; RECORDS].join(",")).unwrap().value.len(), RECORDS);
        assert!(page(vec![one; RECORDS + 1].join(",")).is_err());
        let large = page(format!("{{\"id\":\"a\",\"extra\":[{}0]}}", "{},".repeat(RECORD_BYTES))).unwrap();
        assert!(large.value[0].0.fields.is_err());
    }

    #[test]
    fn records_that_do_not_fit_are_reported() {
        let item = google_item(&json!({"resourceName": "people/c2", "names": [{"displayName": "Too Long"}], "biographies": [{"value": "x".repeat(2001)}]}));
        assert!(matches!(item.ok().unwrap().fields, Err(label) if label == "Too Long"));
        assert!(google_item(&json!({"names": [{"displayName": "No identifier"}]})).is_err());
    }
}
