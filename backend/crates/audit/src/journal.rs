//! Reading the journal (`AuditAdminController.java`, `AuditEventRepository.search*`).
//!
//! - `GET /api/admin/audit-events?page&size&outcome&from&to&kind&applicationId&providerId&q` — one
//!   page of the caller's own events.
//! - `GET /api/admin/audit-events/export?…` — the same window as a CSV file.
//! - `GET /api/admin/audit-events/summary?from&to` — how many proxied calls the window holds and
//!   how many of them failed.
//!
//! An owner sees what happened to their own records and nothing else; no role widens it. `from` is
//! inclusive and `to` exclusive, so adjacent ranges count every event exactly once. Every filter is
//! part of the statement, never applied to rows already read.

use std::collections::HashMap;

use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeZone, Utc};
use janus_core::prelude::*;
use serde::Serialize;
use sqlx::{FromRow, PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

pub const MAX_PAGE_SIZE: i64 = 200;
/// How much of the journal one export may carry.
pub const MAX_EXPORT_ROWS: i64 = 10_000;
/// The longest text `q` may carry, in characters.
pub const MAX_QUERY_CHARS: usize = 100;
/// The action every proxied call is journalled under; everything else is administrative.
const GATEWAY_ACTION: &str = "GATEWAY_REQUEST";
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
    pub duration_ms: Option<i32>,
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
    /// How long a proxied call took. Written as null rather than omitted for everything else and
    /// for calls journalled before durations were.
    pub duration_ms: Option<i32>,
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
            duration_ms: e.duration_ms,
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

/// Which half of the journal: the calls services made through the gateway, or what people and
/// their assistants changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Gateway,
    Admin,
}

/// One window over the journal: an owner, a span (`from` inclusive, `until` exclusive) and
/// whatever narrows it further.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub owner: Uuid,
    pub outcome: Option<String>,
    pub from: DateTime<Utc>,
    pub until: DateTime<Utc>,
    pub kind: Option<Kind>,
    /// The service whose calls these are.
    pub application_id: Option<Uuid>,
    pub provider_id: Option<Uuid>,
    /// Text to find, as typed: [`like_pattern`] makes it safe to match with.
    pub text: Option<String>,
}

impl Window {
    /// Everything an owner has in a span.
    pub fn of(owner: Uuid, from: DateTime<Utc>, until: DateTime<Utc>) -> Self {
        Self { owner, outcome: None, from, until, kind: None, application_id: None, provider_id: None, text: None }
    }
}

const COLUMNS: &str = "e.id, e.occurred_at, e.actor_type, e.actor_id, e.actor_label, e.owner_id, e.action, e.outcome, \
                       e.provider_id, e.request_method, e.request_path, e.status_code, e.detail, e.correlation_id, \
                       e.duration_ms";

/// `text` as an `ILIKE` pattern that matches it anywhere and literally: the three characters the
/// operator reads (`%`, `_` and the escape itself) are escaped, so what somebody types is searched
/// for, never interpreted.
pub fn like_pattern(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len() + 2);
    pattern.push('%');
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

/// `FROM … WHERE …` for a window. The owner always leads, and only the filters that were named
/// are written, so the planner sees exactly the conditions an index can serve. Every value is a
/// bound parameter.
///
/// The statements built from this are not kept prepared: their text changes with the filters, and
/// planned afresh each is planned for the service or API actually named, which is what tells a
/// busy one (read the timeline, it is mostly theirs) from a quiet one (read only its own rows).
fn from_where<'a>(query: &mut QueryBuilder<'a, Postgres>, w: &'a Window) {
    query.push(" FROM audit_events e WHERE e.owner_id = ").push_bind(w.owner);
    query.push(" AND e.occurred_at >= ").push_bind(w.from);
    query.push(" AND e.occurred_at < ").push_bind(w.until);
    if let Some(outcome) = &w.outcome {
        query.push(" AND e.outcome = ").push_bind(outcome.as_str());
    }
    // Written as text, not bound: the statement must say which half it reads for the index that
    // holds only the changes to be usable.
    match w.kind {
        Some(Kind::Gateway) => {
            query.push(format!(" AND e.action = '{GATEWAY_ACTION}'"));
        }
        Some(Kind::Admin) => {
            query.push(format!(" AND e.action <> '{GATEWAY_ACTION}'"));
        }
        None => {}
    }
    if let Some(application) = w.application_id {
        // A service is named by its identifier in the actor column, as text. Nothing else can
        // carry it there: every other actor is an account, a login or nobody.
        query.push(" AND e.actor_id = ").push_bind(application.to_string());
    }
    if let Some(provider) = w.provider_id {
        query.push(" AND e.provider_id = ").push_bind(provider);
    }
    if let Some(text) = &w.text {
        // The names searched are the caller's own services' and the shared catalogue's, both
        // resolved once, not per event.
        let pattern = like_pattern(text);
        query.push(" AND (e.request_path ILIKE ").push_bind(pattern.clone()).push(" ESCAPE '\\'");
        query.push(" OR e.detail ILIKE ").push_bind(pattern.clone()).push(" ESCAPE '\\'");
        query.push(" OR e.actor_label ILIKE ").push_bind(pattern.clone()).push(" ESCAPE '\\'");
        query
            .push(
                " OR (e.actor_type = 'APPLICATION' AND e.actor_id IN \
                 (SELECT a.id::text FROM applications a WHERE a.owner_id = ",
            )
            .push_bind(w.owner)
            .push(" AND a.name ILIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\'))");
        query
            .push(" OR e.provider_id IN (SELECT p.id FROM providers p WHERE p.slug ILIKE ")
            .push_bind(pattern)
            .push(" ESCAPE '\\'))");
    }
}

/// `AuditEventRepository.searchAll`: newest first, at most `limit` rows from `offset`.
pub async fn search(db: &PgPool, w: &Window, limit: i64, offset: i64) -> Result<Vec<AuditEventRow>, sqlx::Error> {
    let mut query = QueryBuilder::new(format!("SELECT {COLUMNS}"));
    from_where(&mut query, w);
    // The identifier breaks ties between events stamped in the same microsecond, so paging is stable.
    query.push(" ORDER BY e.occurred_at DESC, e.id DESC LIMIT ").push_bind(limit);
    query.push(" OFFSET ").push_bind(offset);
    query.build_query_as::<AuditEventRow>().persistent(false).fetch_all(db).await
}

pub async fn count(db: &PgPool, w: &Window) -> Result<i64, sqlx::Error> {
    let mut query = QueryBuilder::new("SELECT count(*)");
    from_where(&mut query, w);
    query.build_query_scalar::<i64>().persistent(false).fetch_one(db).await
}

/// How much traffic a span holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, FromRow)]
pub struct Summary {
    /// Calls services made through the gateway.
    pub calls: i64,
    /// Those that did not succeed: refused, throttled or failed.
    pub failed: i64,
}

/// Counts an owner's proxied calls in a span, and those among them whose outcome is not success.
///
/// The calls are everything the span holds minus what is not a call, so the count reads indexes
/// only (the owner's timeline, and the two small partial ones), whatever the traffic. One
/// statement, so the three counts see the same journal.
pub async fn summary(
    db: &PgPool,
    owner: Uuid,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<Summary, sqlx::Error> {
    const SPAN: &str = "FROM audit_events e WHERE e.owner_id = $1 AND e.occurred_at >= $2 AND e.occurred_at < $3";
    sqlx::query_as::<_, Summary>(&format!(
        "SELECT (SELECT count(*) {SPAN}) - (SELECT count(*) {SPAN} AND e.action <> '{GATEWAY_ACTION}') AS calls, \
         (SELECT count(*) {SPAN} AND e.action = '{GATEWAY_ACTION}' AND e.outcome <> 'SUCCESS') AS failed"
    ))
    .bind(owner)
    .bind(from)
    .bind(until)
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

/// An optional identifier: absent or empty is no filter, anything else must be a UUID.
fn uuid_param(params: &Params, name: &str) -> ApiResult<Option<Uuid>> {
    match params.get(name).map(|v| v.trim()) {
        None | Some("") => Ok(None),
        Some(raw) => Uuid::parse_str(raw)
            .map(Some)
            .map_err(|_| ApiError::parameter(format!("Parameter '{name}' has an unusable value"))),
    }
}

/// `kind=gateway|admin`; absent or empty is both.
fn kind_param(params: &Params) -> ApiResult<Option<Kind>> {
    match params.get("kind").map(|v| v.trim()) {
        None | Some("") => Ok(None),
        Some("gateway") => Ok(Some(Kind::Gateway)),
        Some("admin") => Ok(Some(Kind::Admin)),
        Some(_) => Err(ApiError::parameter("Parameter 'kind' has an unusable value")),
    }
}

/// `q`: trimmed, blank is no filter, and bounded so a pattern cannot be made arbitrarily costly.
fn text_param(params: &Params) -> ApiResult<Option<String>> {
    let Some(text) = params.get("q").map(|v| v.trim()).filter(|v| !v.is_empty()) else { return Ok(None) };
    if text.chars().count() > MAX_QUERY_CHARS {
        return Err(ApiError::parameter(format!("Parameter 'q' must be at most {MAX_QUERY_CHARS} characters")));
    }
    Ok(Some(text.to_string()))
}

/// The span `from` and `to` describe, or the refusals the controller gave.
fn span(params: &Params) -> ApiResult<(DateTime<Utc>, DateTime<Utc>)> {
    let from = instant_param(params, "from")?;
    let to = instant_param(params, "to")?;
    check_window(from, to)?;
    Ok((from.unwrap_or_else(beginning), to.unwrap_or_else(forever)))
}

/// The window the filters describe, or the refusals the controller gave.
pub fn window(owner: Uuid, params: &Params) -> ApiResult<Window> {
    let (from, until) = span(params)?;
    Ok(Window {
        owner,
        // A blank outcome is the console's "all", not a filter on the empty string.
        outcome: params.get("outcome").filter(|o| !o.trim().is_empty()).cloned(),
        from,
        until,
        kind: kind_param(params)?,
        application_id: uuid_param(params, "applicationId")?,
        provider_id: uuid_param(params, "providerId")?,
        text: text_param(params)?,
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

pub async fn summarize(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiQuery(params): ApiQuery<Params>,
) -> ApiResult<ApiJson<Summary>> {
    let (from, until) = span(&params)?;
    Ok(ApiJson(summary(&state.db, user.owner_filter(), from, until).await?))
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
        assert_eq!(w, Window::of(owner, beginning(), forever()));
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
    fn reads_the_filters_that_narrow_a_window() {
        let owner = Uuid::new_v4();
        let application = Uuid::new_v4();
        let provider = Uuid::new_v4();
        let w = window(
            owner,
            &params(&[
                ("kind", "gateway"),
                ("applicationId", &application.to_string()),
                ("providerId", &provider.to_string()),
                ("q", "  /v1/me "),
            ]),
        )
        .unwrap();
        assert_eq!(w.kind, Some(Kind::Gateway));
        assert_eq!(w.application_id, Some(application));
        assert_eq!(w.provider_id, Some(provider));
        assert_eq!(w.text.as_deref(), Some("/v1/me"));
        assert_eq!(window(owner, &params(&[("kind", "admin")])).unwrap().kind, Some(Kind::Admin));
        // Blank is "no filter" for each of them, as it is for the outcome.
        let blank = window(owner, &params(&[("kind", ""), ("applicationId", " "), ("providerId", ""), ("q", "  ")]));
        assert_eq!(blank.unwrap(), Window::of(owner, beginning(), forever()));
    }

    #[test]
    fn refuses_a_filter_it_cannot_read() {
        for (name, value) in [("kind", "traffic"), ("kind", "GATEWAY"), ("applicationId", "x"), ("providerId", "1")] {
            let err = window(Uuid::new_v4(), &params(&[(name, value)])).unwrap_err();
            assert_eq!(err.code(), Some(ErrorCode::ValidationFailed), "{name}");
            assert_eq!(err.detail(), Some(format!("Parameter '{name}' has an unusable value").as_str()));
        }
    }

    #[test]
    fn bounds_the_text_it_searches_for() {
        let longest = "é".repeat(MAX_QUERY_CHARS);
        assert_eq!(window(Uuid::new_v4(), &params(&[("q", &longest)])).unwrap().text, Some(longest.clone()));
        let err = window(Uuid::new_v4(), &params(&[("q", &format!("{longest}x"))])).unwrap_err();
        assert_eq!(err.status().as_u16(), 400);
        assert_eq!(err.code(), Some(ErrorCode::ValidationFailed));
        assert_eq!(err.detail(), Some("Parameter 'q' must be at most 100 characters"));
    }

    #[test]
    fn searches_for_what_was_typed_not_for_a_pattern() {
        assert_eq!(like_pattern("v1/me"), "%v1/me%");
        assert_eq!(like_pattern("100%"), "%100\\%%");
        assert_eq!(like_pattern("a_b"), "%a\\_b%");
        assert_eq!(like_pattern("a\\b"), "%a\\\\b%");
        assert_eq!(like_pattern("'; DROP TABLE audit_events; --"), "%'; DROP TABLE audit\\_events; --%");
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
