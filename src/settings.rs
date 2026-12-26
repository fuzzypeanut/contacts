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
    Ok(Json(json!({"values":{(BOOK):choice}})).into_response())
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
