//! Personal book preference. It conveys no book access and contains no contact data.
use crate::{actor, books, App, Claims, Fault, DENIED, INVALID, MISSING};
use axum::{Json, extract::State, http::{HeaderMap, StatusCode}, response::{IntoResponse, Response}};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::sync::Arc;
use uuid::Uuid;

pub const PERSONAL: &str = "/api/v1/plugins/org.fuzzypeanut.contacts/settings/personal";
pub const EFFECTIVE: &str = "/api/v1/plugins/org.fuzzypeanut.contacts/settings/effective";
const BOOK: &str = "org.fuzzypeanut.contacts.new-contact-book";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Write {
    revision: i64,
    request_id: String,
    values: Changes,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Changes {
    #[serde(rename = "org.fuzzypeanut.contacts.new-contact-book")]
    book: Value,
}

fn uuid(value: &str) -> Result<Uuid, Fault> {
    Uuid::parse_str(value).ok().filter(|id| id.to_string() == value).ok_or(INVALID)
}

fn snapshot(revision: i64, book: Option<Uuid>) -> Response {
    let values = match book { Some(id) => json!({(BOOK):id}), None => json!({}) };
    Json(json!({"revision":revision, "values":values})).into_response()
}

fn conflict(code: &str) -> Response {
    (StatusCode::CONFLICT, Json(json!({"code":code}))).into_response()
}

async fn preference(db: &mut PgConnection, who: &Claims) -> Result<(i64, Option<Uuid>), Fault> {
    Ok(sqlx::query_as("SELECT revision, book_id FROM contact_personal_book WHERE organization=$1 AND actor=$2")
        .bind(&who.organization_id).bind(who.sub).fetch_optional(db).await?.unwrap_or_default())
}

pub async fn personal(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, Fault> {
    let who = actor(&app, &headers).await?;
    let (revision, book) = preference(&mut *app.db.acquire().await?, &who).await?;
    Ok(snapshot(revision, book))
}

pub async fn effective(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, Fault> {
    let who = actor(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    let (_, book) = preference(&mut tx, &who).await?;
    let choice = match book {
        None => Value::Null,
        Some(id) => match books::contact_owner(&app, &mut tx, &who, book, true).await {
            Ok(_) => json!({"value":id, "source":"personal"}),
            Err(fault) if fault.0 == MISSING.0 || fault.0 == DENIED.0 => Value::Null,
            Err(fault) => return Err(fault),
        }
    };
    let policy = reported(sharing(&mut tx, &who.organization_id).await?);
    Ok(Json(json!({"values":{(BOOK):choice,(SHARING):policy}})).into_response())
}

pub async fn save(State(app): State<Arc<App>>, headers: HeaderMap,
    body: Result<Json<Write>, axum::extract::rejection::JsonRejection>) -> Result<Response, Fault>
{
    let who = actor(&app, &headers).await?;
    let Json(input) = body.map_err(|_| INVALID)?;
    let request = uuid(&input.request_id)?;
    let book = match input.values.book {
        Value::Null => None,
        Value::String(raw) => Some(uuid(&raw)?),
        _ => return Err(INVALID),
    };
    if !(0..=9007199254740991).contains(&input.revision) { return Err(INVALID); }
    let mut tx = app.db.begin().await?;
    sqlx::query("INSERT INTO contact_personal_book (organization, actor) VALUES ($1,$2) ON CONFLICT DO NOTHING")
        .bind(&who.organization_id).bind(who.sub).execute(&mut *tx).await?;
    let current: i64 = sqlx::query_scalar("SELECT revision FROM contact_personal_book WHERE organization=$1 AND actor=$2 FOR UPDATE")
        .bind(&who.organization_id).bind(who.sub).fetch_one(&mut *tx).await?;
    // Check the caller's current right to select this book even on a retry.
    books::contact_owner(&app, &mut tx, &who, book, true).await.map_err(|error| {
        if error.0 == MISSING.0 { DENIED } else { error }
    })?;
    if let Some((revision, original)) = sqlx::query_as::<_, (i64, Option<Uuid>)>(
        "SELECT revision, book_id FROM contact_personal_book_mutation
         WHERE organization=$1 AND actor=$2 AND request_id=$3")
        .bind(&who.organization_id).bind(who.sub).bind(request).fetch_optional(&mut *tx).await?
    {
        return Ok(if original == book && revision == input.revision + 1 {
            snapshot(revision, original)
        } else { conflict("REQUEST_ID_REUSED") });
    }
    if current != input.revision { return Ok(conflict("STALE_REVISION")); }
    if current == 9007199254740991 { return Err(INVALID); }
    sqlx::query("UPDATE contact_personal_book SET revision=revision+1, book_id=$3 WHERE organization=$1 AND actor=$2")
        .bind(&who.organization_id).bind(who.sub).bind(book).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO contact_personal_book_mutation (organization,actor,request_id,revision,book_id)
        VALUES ($1,$2,$3,$4,$5)")
        .bind(&who.organization_id).bind(who.sub).bind(request).bind(current + 1).bind(book).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(snapshot(current + 1, book))
}

use crate::{ACTION, PLUGIN, UNAVAILABLE};
use axum::extract::Path;
use fuzzypeanut_sdk::{AuthorizationCheck, Decision, ResourceReference, SettingsPermission as Permission,
    SettingsPermissionCheck, settings::{Layers, OverrideLayer, OverrideResult, resolve_override}};

pub const SERVER: &str = "/api/v1/plugins/org.fuzzypeanut.contacts/settings/server";
pub const ORGANIZATION: &str = "/api/v1/plugins/org.fuzzypeanut.contacts/settings/organization";
pub const DIAGNOSIS: &str = "/api/v1/plugins/org.fuzzypeanut.contacts/settings/diagnosis/{member}";
pub const COUNT: &str = "/api/v1/plugins/org.fuzzypeanut.contacts/books/organization-count";
const SHARING: &str = "org.fuzzypeanut.contacts.organization-sharing";
const SHARING_OFF: Fault = Fault(StatusCode::FORBIDDEN, "ORGANIZATION_SHARING_OFF", "Organization-wide sharing is turned off.");

async fn admin(app: &App, headers: &HeaderMap, permission: Permission, member: Option<Uuid>) -> Result<Claims, Fault> {
    let who = actor(app, headers).await?;
    if who.organization_id.is_empty() { return Err(DENIED); }
    let request = SettingsPermissionCheck {
        check: AuthorizationCheck {
            organization_id: who.organization_id.clone(),
            action: ACTION.into(),
            resource: ResourceReference {
                organization_id: who.organization_id.clone(), owner: PLUGIN.into(),
                resource_type: "platform.route".into(), id: "personal".into(), capability_version: "1.0.0".into(),
            },
        },
        permission,
        member_id: member.map(|id| id.to_string()),
    };
    match app.authorization.check_settings_permission(&request, &who.delegation).await {
        Ok(answer) if answer.decision == Decision::Allow => Ok(who),
        Ok(_) | Err(fuzzypeanut_sdk::Error::Api { status:401 | 403, .. }) => Err(DENIED),
        Err(_) => Err(UNAVAILABLE),
    }
}

#[derive(Default, sqlx::FromRow)]
struct Sharing {
    revision: i64,
    allowed: Option<bool>,
    locked: bool,
}

impl Sharing {
    fn layer(&self) -> Option<OverrideLayer> {
        self.allowed.map(|value| OverrideLayer { value: json!(value), locked:self.locked })
    }
    fn values(&self) -> Value {
        match self.layer() { Some(layer) => json!({(SHARING):layer}), None => json!({}) }
    }
    fn snapshot(&self) -> Response {
        Json(json!({"revision":self.revision, "values":self.values()})).into_response()
    }
}

// Holding the server row for share makes book changes atomic with policy changes,
// including the first organization write when no organization row exists yet.
async fn sharing(db: &mut PgConnection, org: &str) -> Result<Option<OverrideResult>, Fault> {
    if org.is_empty() { return Err(DENIED); }
    let server: Sharing = sqlx::query_as(
        "SELECT revision,allowed,locked FROM contact_sharing_setting WHERE scope='' FOR SHARE")
        .fetch_one(&mut *db).await?;
    let local: Option<Sharing> = sqlx::query_as(
        "SELECT revision,allowed,locked FROM contact_sharing_setting WHERE scope=$1")
        .bind(org).fetch_optional(db).await?;
    Ok(resolve_override(&Layers { server:server.layer(), organization:local.and_then(|v| v.layer()), personal:None }))
}

// Sharing is on unless a level turns it off. Settings v1 reports a built-in default with a null source.
fn reported(policy: Option<OverrideResult>) -> Value {
    policy.map_or_else(|| json!({"value":true, "source":null, "locked":false}), |result| json!(result))
}

pub async fn require_sharing(db: &mut PgConnection, org: &str) -> Result<(), Fault> {
    if sharing(db, org).await?.is_some_and(|s| s.value != true) { return Err(SHARING_OFF); }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct PolicyWrite {
    revision: i64,
    request_id: String,
    values: PolicyChange,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyChange {
    #[serde(rename = "org.fuzzypeanut.contacts.organization-sharing", deserialize_with = "required_layer")]
    layer: Option<PolicyValue>,
}

fn required_layer<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<PolicyValue>, D::Error> {
    Option::<PolicyValue>::deserialize(d)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyValue {
    value: bool,
    #[serde(default)]
    locked: bool,
}

async fn policy(app: &App, headers: HeaderMap, permission: Permission, write: Option<PolicyWrite>) -> Result<Response, Fault> {
    let who = admin(app, &headers, permission, None).await?;
    let server = permission == Permission::Server;
    let scope = if server { "" } else { &who.organization_id };
    let Some(change) = write else {
        let mut tx = app.db.begin().await?;
        // Policy writes also lock this row, so both layers describe one policy.
        let top: Sharing = sqlx::query_as(
            "SELECT revision,allowed,locked FROM contact_sharing_setting WHERE scope='' FOR SHARE")
            .fetch_one(&mut *tx).await?;
        if server { return Ok(top.snapshot()); }
        let stored: Sharing = sqlx::query_as(
            "SELECT revision,allowed,locked FROM contact_sharing_setting WHERE scope=$1")
            .bind(scope).fetch_optional(&mut *tx).await?.unwrap_or_default();
        let mut result = json!({"revision":stored.revision, "values":stored.values()});
        if crate::single(&headers, "x-fp-include-inherited") == Some("server") {
            result["inherited"] = top.values();
        }
        if crate::single(&headers, "x-fp-include-shared-books") == Some("count") {
            result["existingSharedBooks"] = json!(shared_count(&mut tx, scope).await?);
        }
        return Ok(Json(result).into_response());
    };
    let request = uuid(&change.request_id)?;
    let allowed = change.values.layer.as_ref().map(|v| v.value);
    let locked = change.values.layer.is_some_and(|v| v.locked);
    if (!server && locked) || !(0..9007199254740991).contains(&change.revision) { return Err(INVALID); }
    let mut tx = app.db.begin().await?;
    let top: Sharing = sqlx::query_as(
        "SELECT revision,allowed,locked FROM contact_sharing_setting WHERE scope='' FOR UPDATE")
        .fetch_one(&mut *tx).await?;
    if let Some(original) = sqlx::query_as::<_,Sharing>("SELECT revision,allowed,locked FROM contact_sharing_mutation
         WHERE scope=$1 AND actor=$2 AND request_id=$3")
        .bind(scope).bind(who.sub).bind(request).fetch_optional(&mut *tx).await?
    {
        return Ok(if original.revision == change.revision + 1 && original.allowed == allowed && original.locked == locked {
            original.snapshot()
        } else { conflict("REQUEST_ID_REUSED") });
    }
    let current = if server { top.revision } else {
        if top.locked { return Err(DENIED); }
        sqlx::query_scalar::<_,i64>("SELECT revision FROM contact_sharing_setting WHERE scope=$1")
            .bind(scope).fetch_optional(&mut *tx).await?.unwrap_or_default()
    };
    if current != change.revision { return Ok(conflict("STALE_REVISION")); }
    let next: Sharing = sqlx::query_as("INSERT INTO contact_sharing_setting (scope,revision,allowed,locked)
        VALUES ($1,$2,$3,$4) ON CONFLICT (scope) DO UPDATE
        SET revision=excluded.revision,allowed=excluded.allowed,locked=excluded.locked RETURNING revision,allowed,locked")
        .bind(scope).bind(current + 1).bind(allowed).bind(locked).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO contact_sharing_mutation (scope,actor,request_id,revision,allowed,locked)
        VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(scope).bind(who.sub).bind(request).bind(next.revision).bind(allowed).bind(locked).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(next.snapshot())
}

type Body = Result<Json<PolicyWrite>, axum::extract::rejection::JsonRejection>;

pub async fn server(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, Fault> {
    policy(&app, headers, Permission::Server, None).await
}
pub async fn organization(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, Fault> {
    policy(&app, headers, Permission::Organization, None).await
}
pub async fn set_server(State(app): State<Arc<App>>, headers: HeaderMap, body: Body) -> Result<Response, Fault> {
    policy(&app, headers, Permission::Server, Some(body.map_err(|_| INVALID)?.0)).await
}
pub async fn set_organization(State(app): State<Arc<App>>, headers: HeaderMap, body: Body) -> Result<Response, Fault> {
    policy(&app, headers, Permission::Organization, Some(body.map_err(|_| INVALID)?.0)).await
}

async fn shared_count(db: &mut PgConnection, org: &str) -> Result<i64,Fault> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM address_book WHERE organization=$1 AND access <> 'private'")
        .bind(org).fetch_one(db).await?)
}

pub async fn count(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, Fault> {
    let who = admin(&app, &headers, Permission::Organization, None).await?;
    let count = shared_count(&mut *app.db.acquire().await?, &who.organization_id).await?;
    Ok(Json(json!({"count":count})).into_response())
}

pub async fn diagnosis(State(app): State<Arc<App>>, headers: HeaderMap, Path(member): Path<Uuid>) -> Result<Response, Fault> {
    let who = admin(&app, &headers, Permission::Diagnose, Some(member)).await?;
    let mut tx = app.db.begin().await?;
    let policy = reported(sharing(&mut tx, &who.organization_id).await?);
    let set: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM contact_personal_book WHERE organization=$1 AND actor=$2 AND book_id IS NOT NULL)")
        .bind(&who.organization_id).bind(member).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO contact_settings_diagnosis (organization,actor,member) VALUES ($1,$2,$3)")
        .bind(&who.organization_id).bind(who.sub).bind(member).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"values":{(BOOK):{"private":true,"set":set},(SHARING):policy}})).into_response())
}
