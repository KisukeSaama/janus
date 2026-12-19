//! Reading the journal (`AuditAdminController.java`, `AuditEventRepository.search*`).
//!
//! - `GET /api/admin/audit-events?page&size&outcome&from&to` — one page of the caller's own events.
//! - `GET /api/admin/audit-events/export?outcome&from&to` — the same window as a CSV file.
//!
//! An owner sees what happened to their own records and nothing else; no role widens it. `from` is
//! inclusive and `to` exclusive, so adjacent ranges count every event exactly once.

use std::collections::HashMap;

use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeZone, Utc};
use janus_core::prelude::*;
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

pub const MAX_PAGE_SIZE: i64 = 200;
/// How much of the journal one export may carry.
pub const MAX_EXPORT_ROWS: i64 = 10_000;
/// Byte order mark, so a spreadsheet reads the file as UTF-8.
const BOM: &str = "\u{FEFF}";

/// The bounds used when the reader named none, so the query always has a window to read.
pub fn beginning() -> DateTime<Utc> {
    DateTime::<Utc>::UNIX_EPOCH
}

pub fn forever() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(9999, 12, 31, 23, 59, 59).unwrap()
}

/// A row of `audit_events` as read back.
#[derive(Debug, Clone, FromRow)]
pub struct AuditEventRow {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub actor_type: String,
    pub actor_id: Option<String>,
    pub actor_label: Option<String>,
    pub owner_id: Option<Uuid>,
    pub action: String,
    pub outcome: String,
    pub provider_id: Option<Uuid>,
    pub request_method: Option<String>,
    pub request_path: Option<String>,
    pub status_code: Option<i32>,
    pub detail: Option<String>,
    pub correlation_id: String,
}

/// `AuditAdminController.Event`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: Uuid,
    #[serde(with = "janus_core::json::instant")]
    pub occurred_at: DateTime<Utc>,
    pub actor_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_label: Option<String>,
    pub action: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub correlation_id: String,
}

impl From<AuditEventRow> for Event {
    fn from(e: AuditEventRow) -> Self {
        Self {
            id: e.id,
            occurred_at: e.occurred_at,
            actor_type: e.actor_type,
            actor_id: e.actor_id,
            actor_label: e.actor_label,
            action: e.action,
            outcome: e.outcome,
            provider_id: e.provider_id,
            request_method: e.request_method,
            request_path: e.request_path,
            status_code: e.status_code,
            detail: e.detail,
            correlation_id: e.correlation_id,
        }
    }
}

/// `AuditAdminController.EventPage`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPage {
    pub content: Vec<Event>,
    pub page: i64,
    pub size: i64,
    pub total_elements: i64,
    pub total_pages: i64,
}

/// One window over the journal: an owner, a span (`from` inclusive, `until` exclusive) and
/// optionally an outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub owner: Uuid,
    pub outcome: Option<String>,
    pub from: DateTime<Utc>,
    pub until: DateTime<Utc>,
}

const COLUMNS: &str = "id, occurred_at, actor_type, actor_id, actor_label, owner_id, action, outcome, provider_id, \
                       request_method, request_path, status_code, detail, correlation_id";
const WHERE: &str = "owner_id = $1 AND occurred_at >= $2 AND occurred_at < $3 AND ($4::text IS NULL OR outcome = $4)";

/// `AuditEventRepository.searchAll`: newest first, at most `limit` rows from `offset`.
pub async fn search(db: &PgPool, w: &Window, limit: i64, offset: i64) -> Result<Vec<AuditEventRow>, sqlx::Error> {
    // The identifier breaks ties between events stamped in the same microsecond, so paging is stable.
    sqlx::query_as::<_, AuditEventRow>(&format!(
        "SELECT {COLUMNS} FROM audit_events WHERE {WHERE} ORDER BY occurred_at DESC, id DESC LIMIT $5 OFFSET $6"
    ))
    .bind(w.owner)
    .bind(w.from)
    .bind(w.until)
    .bind(w.outcome.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
}

pub async fn count(db: &PgPool, w: &Window) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(&format!("SELECT count(*) FROM audit_events WHERE {WHERE}"))
        .bind(w.owner)
        .bind(w.from)
        .bind(w.until)
        .bind(w.outcome.as_deref())
        .fetch_one(db)
        .await
}

/// `AuditEventRepository.search`: one page, Spring's `Page` arithmetic.
pub async fn page(db: &PgPool, w: &Window, page: i64, size: i64) -> Result<EventPage, sqlx::Error> {
    let rows = search(db, w, size, page.saturating_mul(size)).await?;
    let total = count(db, w).await?;
    let total_pages = if size == 0 { 1 } else { (total + size - 1) / size };
    Ok(EventPage {
        content: rows.into_iter().map(Event::from).collect(),
        page,
        size,
        total_elements: total,
        total_pages,
    })
}

type Params = HashMap<String, String>;

/// `@RequestParam(defaultValue = …) int`: absent or empty gives the default, anything else must be
/// an `int`.
fn int_param(params: &Params, name: &str, default: i64) -> ApiResult<i64> {
    match params.get(name).map(|v| v.trim()) {
        None | Some("") => Ok(default),
        Some(raw) => raw
            .parse::<i32>()
            .map(i64::from)
            .map_err(|_| ApiError::parameter(format!("Parameter '{name}' has an unusable value"))),
    }
}

/// `@RequestParam(required = false) @DateTimeFormat(iso = DATE_TIME) Instant`.
fn instant_param(params: &Params, name: &str) -> ApiResult<Option<DateTime<Utc>>> {
    match params.get(name).map(|v| v.trim()) {
        None | Some("") => Ok(None),
        Some(raw) => DateTime::parse_from_rfc3339(raw)
            .map(|t| Some(t.with_timezone(&Utc)))
            .map_err(|_| ApiError::parameter(format!("Parameter '{name}' has an unusable value"))),
    }
}

/// The window the filters describe, or the refusals the controller gave.
pub fn window(owner: Uuid, params: &Params) -> ApiResult<Window> {
    let from = instant_param(params, "from")?;
    let to = instant_param(params, "to")?;
    check_window(from, to)?;
    Ok(Window {
        owner,
        // A blank outcome is the console's "all", not a filter on the empty string.
        outcome: params.get("outcome").filter(|o| !o.trim().is_empty()).cloned(),
        from: from.unwrap_or_else(beginning),
        until: to.unwrap_or_else(forever),
    })
}

/// A range that ends before it starts is a mistake worth naming rather than an empty answer.
fn check_window(from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>) -> ApiResult<()> {
    match (from, to) {
        (Some(from), Some(to)) if from >= to => Err(ApiError::bad_request("The range must start before it ends")),
        _ => Ok(()),
    }
}

/// The page and size, converted then validated as `@Min(0) page`, `@Min(1) @Max(200) size`.
pub fn paging(params: &Params) -> ApiResult<(i64, i64)> {
    let page = int_param(params, "page", 0)?;
    let size = int_param(params, "size", 50)?;
    // Spring converts every parameter before validating any: an unreadable instant answers first.
    instant_param(params, "from")?;
    instant_param(params, "to")?;
    let mut v = Validator::new();
    v.min("list.page", Some(page), 0);
    v.min("list.size", Some(size), 1);
    v.max("list.size", Some(size), MAX_PAGE_SIZE);
    v.finish()?;
    Ok((page, size.min(MAX_PAGE_SIZE)))
}

pub async fn list(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiQuery(params): ApiQuery<Params>,
) -> ApiResult<ApiJson<EventPage>> {
    let (page_number, size) = paging(&params)?;
    let w = window(user.owner_filter(), &params)?;
    Ok(ApiJson(page(&state.db, &w, page_number, size).await?))
}

pub async fn export(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiQuery(params): ApiQuery<Params>,
) -> ApiResult<Response> {
    let w = window(user.owner_filter(), &params)?;
    let rows = search(&state.db, &w, MAX_EXPORT_ROWS, 0).await?;
    // The byte order mark is what stops a spreadsheet from opening a UTF-8 file as the platform
    // encoding, which is how an accented actor label turns into mojibake.
    let body = format!("{BOM}{}", crate::csv::render(&rows));
    let disposition = format!("attachment; filename=\"janus-activity-{}.csv\"", Utc::now().format("%Y%m%d-%H%M"));
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/csv;charset=UTF-8"));
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&disposition).expect("ASCII file name"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, &str)]) -> Params {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn at(raw: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(raw).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn reads_the_whole_journal_when_no_range_is_named() {
        let owner = Uuid::new_v4();
        let w = window(owner, &params(&[])).unwrap();
        assert_eq!(w, Window { owner, outcome: None, from: beginning(), until: forever() });
        assert_eq!(janus_core::json::format_instant(&forever()), "9999-12-31T23:59:59Z");
        assert_eq!(janus_core::json::format_instant(&beginning()), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn narrows_to_the_range_it_is_given() {
        let owner = Uuid::new_v4();
        let w = window(
            owner,
            &params(&[("from", "2026-08-01T08:00:00Z"), ("to", "2026-08-01T09:00:00Z"), ("outcome", "DENIED")]),
        )
        .unwrap();
        assert_eq!(w.outcome.as_deref(), Some("DENIED"));
        assert_eq!(w.from, at("2026-08-01T08:00:00Z"));
        assert_eq!(w.until, at("2026-08-01T09:00:00Z"));
    }

    #[test]
    fn treats_a_blank_outcome_as_no_filter() {
        let w = window(Uuid::new_v4(), &params(&[("outcome", " ")])).unwrap();
        assert_eq!(w.outcome, None);
    }

    #[test]
    fn refuses_a_range_that_ends_before_it_starts() {
        let err = window(Uuid::new_v4(), &params(&[("from", "2026-08-02T00:00:00Z"), ("to", "2026-08-01T00:00:00Z")]))
            .unwrap_err();
        assert_eq!(err.status().as_u16(), 400);
        assert_eq!(err.code(), Some(ErrorCode::BadRequest));
        assert_eq!(err.detail(), Some("The range must start before it ends"));
        // An empty range is refused too: it can only be a mistake.
        assert!(
            window(Uuid::new_v4(), &params(&[("from", "2026-08-01T00:00:00Z"), ("to", "2026-08-01T00:00:00Z")]))
                .is_err()
        );
    }

    #[test]
    fn an_unreadable_instant_names_its_parameter() {
        let err = window(Uuid::new_v4(), &params(&[("from", "yesterday")])).unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::ValidationFailed));
        assert_eq!(err.detail(), Some("Parameter 'from' has an unusable value"));
    }

    #[test]
    fn pages_default_and_are_bounded() {
        assert_eq!(paging(&params(&[])).unwrap(), (0, 50));
        assert_eq!(paging(&params(&[("page", "3"), ("size", "200")])).unwrap(), (3, 200));
        let err = paging(&params(&[("page", "-1"), ("size", "201")])).unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::ValidationFailed));
        let errors = err.errors().unwrap();
        assert_eq!(errors["list.page"], "must be greater than or equal to 0");
        assert_eq!(errors["list.size"], "must be less than or equal to 200");
        let err = paging(&params(&[("size", "0")])).unwrap_err();
        assert_eq!(err.errors().unwrap()["list.size"], "must be greater than or equal to 1");
        let err = paging(&params(&[("page", "x")])).unwrap_err();
        assert_eq!(err.detail(), Some("Parameter 'page' has an unusable value"));
    }
}
