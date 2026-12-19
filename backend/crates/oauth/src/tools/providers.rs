//! `ProviderService` (catalog, get, getBySlug, create, update, delete, ping, capabilities) as the
//! MCP tools call it, with `ProviderRequest`'s validation, `Provider`'s normalisation, the
//! credentials' adoption of a changed strategy, and `ProviderResponse`'s shape.

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use janus_core::audit::AuditAction;
use janus_core::auth::ConsoleUser;
use janus_core::events::RegistryEvent;
use janus_core::state::AppState;
use regex::Regex;
use serde::Serialize;
use uuid::Uuid;

use super::ToolFailure;
use super::args::{
    Fields, Kind, NO_CONTROL, NO_CONTROL_MESSAGE, Spec, Violations, blank_to_null, has_text, matches, refuse,
};
use super::destinations::{Destinations, ProviderPing, reach};

pub const AUTH_TYPES: &[&str] =
    &["NONE", "BEARER", "API_KEY_HEADER", "API_KEY_QUERY", "BASIC", "OAUTH2_CLIENT_CREDENTIALS", "HMAC_SIGNATURE"];
const CLIENT_AUTH: &[&str] = &["BASIC", "POST"];
const ALGORITHMS: &[&str] = &["HMAC_SHA256", "HMAC_SHA512"];
const ENCODINGS: &[&str] = &["HEX", "BASE64"];

/// `ProviderRequest`'s components, in declaration order.
pub const SPEC: Spec = &[
    ("name", Kind::Str),
    ("slug", Kind::Str),
    ("baseUrl", Kind::Str),
    ("enabled", Kind::Bool),
    ("cacheEnabled", Kind::OptBool),
    ("cacheTtlSeconds", Kind::Int),
    ("rateLimitPerMinute", Kind::Int),
    ("rateLimitBurst", Kind::Int),
    ("authType", Kind::Enum(AUTH_TYPES)),
    ("headerName", Kind::Str),
    ("queryParameter", Kind::Str),
    ("tokenUrl", Kind::Str),
    ("tokenScopes", Kind::Str),
    ("tokenClientAuth", Kind::Enum(CLIENT_AUTH)),
    ("signatureAlgorithm", Kind::Enum(ALGORITHMS)),
    ("signatureTemplate", Kind::Str),
    ("signatureEncoding", Kind::Enum(ENCODINGS)),
    ("signatureHeader", Kind::Str),
    ("signatureParameter", Kind::Str),
    ("timestampHeader", Kind::Str),
    ("timestampParameter", Kind::Str),
    ("allowPrivateDestination", Kind::OptBool),
    ("normalizeJson", Kind::OptBool),
    ("jsonArrayPaths", Kind::Str),
    ("connectionAuthorizationUrl", Kind::Str),
    ("connectionTokenUrl", Kind::Str),
    ("connectionScopes", Kind::Str),
    ("connectionClientAuth", Kind::Enum(CLIENT_AUTH)),
    ("clientIdHeader", Kind::Str),
    ("graphqlPath", Kind::Str),
    ("graphqlMaxDepth", Kind::Int),
    ("graphqlMaxAliases", Kind::Int),
];

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(NO_CONTROL).unwrap());
static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new("[a-z0-9][a-z0-9-]{1,78}[a-z0-9]").unwrap());
static ARRAY_PATHS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_.:, -]*").unwrap());
static HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new("[A-Za-z0-9-]{1,100}").unwrap());
static PARAMETER: LazyLock<Regex> = LazyLock::new(|| Regex::new("[A-Za-z0-9._~-]{1,100}").unwrap());
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[a-z_]+\}").unwrap());

/// `ProviderRequest`, after its compact constructor.
#[derive(Debug, Clone)]
pub struct ProviderRequest {
    f: Fields,
    pub name: Option<String>,
    pub allow_private: bool,
    pub normalize_json: bool,
}

impl ProviderRequest {
    pub fn from_fields(f: Fields) -> Result<Self, ToolFailure> {
        let request = Self {
            name: f.str("name").map(|n| n.trim().to_string()),
            allow_private: f.opt_bool("allowPrivateDestination").unwrap_or(false),
            normalize_json: f.opt_bool("normalizeJson").unwrap_or(false),
            f,
        };
        let f = &request.f;
        let s = |n: &str| f.str(n);
        let mut v = Violations::default();
        v.not_blank("name", request.name.as_deref())
            .size("name", request.name.as_deref(), 120)
            .pattern("name", request.name.as_deref(), &NAME, NO_CONTROL_MESSAGE)
            .not_blank("slug", s("slug").as_deref())
            .pattern("slug", s("slug").as_deref(), &SLUG, "must be lowercase letters, digits, and hyphens")
            .not_blank("baseUrl", s("baseUrl").as_deref())
            .size("baseUrl", s("baseUrl").as_deref(), 500)
            .range("cacheTtlSeconds", f.int("cacheTtlSeconds"), 0, 86400)
            .range("rateLimitPerMinute", f.int("rateLimitPerMinute"), 0, 1_000_000)
            .range("rateLimitBurst", f.int("rateLimitBurst"), 0, 100_000)
            .not_null("authType", &s("authType"));
        for (field, max) in [
            ("headerName", 100),
            ("queryParameter", 100),
            ("tokenUrl", 500),
            ("tokenScopes", 500),
            ("signatureTemplate", 500),
            ("signatureHeader", 100),
            ("signatureParameter", 100),
            ("timestampHeader", 100),
            ("timestampParameter", 100),
            ("jsonArrayPaths", 1000),
            ("connectionAuthorizationUrl", 500),
            ("connectionTokenUrl", 500),
            ("connectionScopes", 500),
            ("clientIdHeader", 100),
            ("graphqlPath", 200),
        ] {
            v.size(field, s(field).as_deref(), max);
        }
        v.pattern(
            "jsonArrayPaths",
            s("jsonArrayPaths").as_deref(),
            &ARRAY_PATHS,
            "must be element names or dotted paths, separated by commas",
        )
        .range("graphqlMaxDepth", f.int("graphqlMaxDepth"), 0, 100)
        .range("graphqlMaxAliases", f.int("graphqlMaxAliases"), 0, 10_000);
        v.finish()?;
        Ok(request)
    }

    fn s(&self, name: &str) -> Option<String> {
        self.f.str(name)
    }
    fn n(&self, name: &str) -> i32 {
        self.f.int(name).unwrap_or(0) as i32
    }
    fn auth_type(&self) -> String {
        self.s("authType").unwrap_or_else(|| "NONE".into())
    }
}

/// A `providers` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ProviderRow {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub base_url: String,
    pub enabled: bool,
    pub allow_private_destination: bool,
    pub cache_enabled: bool,
    pub cache_ttl_seconds: i32,
    pub normalize_json: bool,
    pub json_array_paths: Option<String>,
    pub rate_limit_per_minute: i32,
    pub rate_limit_burst: i32,
    pub auth_type: String,
    pub header_name: Option<String>,
    pub query_parameter: Option<String>,
    pub token_url: Option<String>,
    pub token_scopes: Option<String>,
    pub token_client_auth: Option<String>,
    pub client_id_header: Option<String>,
    pub connection_authorization_url: Option<String>,
    pub connection_token_url: Option<String>,
    pub connection_scopes: Option<String>,
    pub connection_client_auth: Option<String>,
    pub signature_algorithm: Option<String>,
    pub signature_template: Option<String>,
    pub signature_encoding: Option<String>,
    pub signature_header: Option<String>,
    pub signature_parameter: Option<String>,
    pub timestamp_header: Option<String>,
    pub timestamp_parameter: Option<String>,
    pub graphql_path: Option<String>,
    pub graphql_max_depth: i32,
    pub graphql_max_aliases: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub const COLUMNS: &str = "id, name, slug, base_url, enabled, allow_private_destination, cache_enabled, cache_ttl_seconds, \
    normalize_json, json_array_paths, rate_limit_per_minute, rate_limit_burst, auth_type, header_name, query_parameter, \
    token_url, token_scopes, token_client_auth, client_id_header, connection_authorization_url, connection_token_url, \
    connection_scopes, connection_client_auth, signature_algorithm, signature_template, signature_encoding, \
    signature_header, signature_parameter, timestamp_header, timestamp_parameter, graphql_path, graphql_max_depth, \
    graphql_max_aliases, created_at, updated_at";

impl ProviderRow {
    pub fn offers_connection(&self) -> bool {
        self.connection_authorization_url.is_some() && self.connection_token_url.is_some()
    }
    fn signs(&self) -> bool {
        self.auth_type == "HMAC_SIGNATURE"
    }
}

/// `ProviderResponse`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderResponse {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub base_url: String,
    pub enabled: bool,
    pub allow_private_destination: bool,
    pub cache_enabled: bool,
    pub cache_ttl_seconds: i32,
    pub normalize_json: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_array_paths: Option<String>,
    pub rate_limit_per_minute: i32,
    pub rate_limit_burst: i32,
    pub auth_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_scopes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_client_auth: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_authorization_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_token_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_scopes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_client_auth: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_algorithm: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_encoding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graphql_path: Option<String>,
    pub graphql_max_depth: i32,
    pub graphql_max_aliases: i32,
    pub activated: bool,
    #[serde(with = "janus_core::json::instant")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub updated_at: DateTime<Utc>,
}

impl ProviderResponse {
    pub fn of(p: &ProviderRow, activated: bool) -> Self {
        // `Provider.signatureSettings()`: none unless it signs and has a recipe.
        let signature = p.signs() && p.signature_template.is_some();
        let sig = |v: &Option<String>| if signature { v.clone() } else { None };
        Self {
            id: p.id,
            name: p.name.clone(),
            slug: p.slug.clone(),
            base_url: p.base_url.clone(),
            enabled: p.enabled,
            allow_private_destination: p.allow_private_destination,
            cache_enabled: p.cache_enabled,
            cache_ttl_seconds: p.cache_ttl_seconds,
            normalize_json: p.normalize_json,
            json_array_paths: p.json_array_paths.clone(),
            rate_limit_per_minute: p.rate_limit_per_minute,
            rate_limit_burst: p.rate_limit_burst,
            auth_type: p.auth_type.clone(),
            header_name: p.header_name.clone(),
            query_parameter: p.query_parameter.clone(),
            token_url: p.token_url.clone(),
            token_scopes: p.token_scopes.clone(),
            token_client_auth: p.token_client_auth.clone(),
            client_id_header: p.client_id_header.clone(),
            connection_authorization_url: p.connection_authorization_url.clone(),
            connection_token_url: p.connection_token_url.clone(),
            connection_scopes: p.connection_scopes.clone(),
            connection_client_auth: p.connection_client_auth.clone(),
            signature_algorithm: p.signature_algorithm.clone(),
            signature_template: sig(&p.signature_template),
            signature_encoding: if signature {
                Some(p.signature_encoding.clone().unwrap_or_else(|| "HEX".into()))
            } else {
                None
            },
            signature_header: sig(&p.signature_header),
            signature_parameter: sig(&p.signature_parameter),
            timestamp_header: sig(&p.timestamp_header),
            timestamp_parameter: sig(&p.timestamp_parameter),
            graphql_path: p.graphql_path.clone(),
            graphql_max_depth: p.graphql_max_depth,
            graphql_max_aliases: p.graphql_max_aliases,
            activated,
            created_at: p.created_at,
            updated_at: p.updated_at,
        }
    }
}

/// `ProviderPage`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPage {
    pub content: Vec<ProviderResponse>,
    pub page: i64,
    pub size: i64,
    pub total_elements: i64,
    pub total_pages: i64,
}

fn require_administrator(user: &ConsoleUser) -> Result<(), ToolFailure> {
    if user.administers() {
        Ok(())
    } else {
        // AccessDeniedException("Only administrators manage APIs"), as McpServerController words it.
        Err(refuse("Not permitted for this account: Only administrators manage APIs"))
    }
}

pub async fn find(state: &AppState, id: Uuid) -> Result<Option<ProviderRow>, sqlx::Error> {
    sqlx::query_as::<_, ProviderRow>(&format!("SELECT {COLUMNS} FROM providers WHERE id = $1"))
        .bind(id)
        .fetch_optional(&state.db)
        .await
}

async fn require(state: &AppState, id: Uuid) -> Result<ProviderRow, ToolFailure> {
    find(state, id).await?.ok_or_else(|| refuse("Provider not found"))
}

/// `ProviderService.catalog`: a page of the catalogue, marked with what this account activated.
pub async fn catalog(
    state: &AppState,
    user: &ConsoleUser,
    query: &str,
    page: i64,
    size: i64,
) -> Result<ProviderPage, ToolFailure> {
    let size = size.clamp(1, 100);
    let page = page.max(0);
    let query = query.trim();
    let filter = "lower(name) LIKE lower('%' || $1 || '%') OR lower(slug) LIKE lower('%' || $1 || '%')";
    let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM providers WHERE {filter}"))
        .bind(query)
        .fetch_one(&state.db)
        .await?;
    let rows = sqlx::query_as::<_, ProviderRow>(&format!(
        "SELECT {COLUMNS} FROM providers WHERE {filter} ORDER BY name LIMIT $2 OFFSET $3"
    ))
    .bind(query)
    .bind(size)
    .bind(page.saturating_mul(size))
    .fetch_all(&state.db)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let active: Vec<Uuid> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar("SELECT provider_id FROM credentials WHERE owner_id = $1 AND provider_id = ANY($2)")
            .bind(user.id)
            .bind(&ids)
            .fetch_all(&state.db)
            .await?
    };
    let content = rows.iter().map(|r| ProviderResponse::of(r, active.contains(&r.id))).collect();
    Ok(ProviderPage { content, page, size, total_elements: total, total_pages: (total + size - 1) / size })
}

pub async fn get(state: &AppState, id: Uuid) -> Result<ProviderResponse, ToolFailure> {
    Ok(ProviderResponse::of(&require(state, id).await?, false))
}

pub async fn get_by_slug(state: &AppState, slug: &str) -> Result<ProviderResponse, ToolFailure> {
    let row = sqlx::query_as::<_, ProviderRow>(&format!("SELECT {COLUMNS} FROM providers WHERE slug = $1"))
        .bind(slug)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| refuse("Provider not found"))?;
    Ok(ProviderResponse::of(&row, false))
}

/// `ProviderService.capabilities`.
pub fn private_destinations(state: &AppState) -> bool {
    Destinations::new(&state.config.gateway).offering_private()
}

/// Everything the request states about the provider, normalised as `Provider` stores it. The
/// steps run in the order the Java service evaluates them, so the first refusal is the same.
async fn build(state: &AppState, request: &ProviderRequest, into: &mut ProviderRow) -> Result<(), ToolFailure> {
    let destinations = Destinations::new(&state.config.gateway);
    // destination(request)
    let base = destinations.validate_private(&request.s("baseUrl").unwrap_or_default(), request.allow_private).await?;
    let base = base.strip_suffix('/').map(str::to_string).unwrap_or(base);
    into.name = request.name.clone().unwrap_or_default();
    into.slug = request.s("slug").unwrap_or_default();
    into.base_url = base;
    into.enabled = request.f.bool("enabled");
    into.allow_private_destination = request.allow_private;

    // trafficPolicy()
    let (rate, burst) = (request.n("rateLimitPerMinute"), request.n("rateLimitBurst"));
    if burst > 0 && rate == 0 {
        return Err(refuse("A burst is only meaningful with a per-minute rate limit"));
    }
    into.cache_enabled = request.f.opt_bool("cacheEnabled").unwrap_or(true);
    into.cache_ttl_seconds = request.n("cacheTtlSeconds");
    into.rate_limit_per_minute = rate;
    into.rate_limit_burst = burst;

    // applyNormalization
    into.normalize_json = request.normalize_json;
    into.json_array_paths =
        if request.normalize_json { blank_to_null(request.s("jsonArrayPaths").as_deref()) } else { None };

    // applyGraphQl
    let path = graphql_path(request.s("graphqlPath").as_deref())?;
    into.graphql_max_depth = if path.is_some() { request.n("graphqlMaxDepth") } else { 0 };
    into.graphql_max_aliases = if path.is_some() { request.n("graphqlMaxAliases") } else { 0 };
    into.graphql_path = path;

    // auth(request), then applyAuth
    apply_auth(&destinations, request, into).await?;
    // connection(request), then applyConnection
    apply_connection(&destinations, request, into).await?;
    Ok(())
}

/// `GraphQlEndpoint.normalise`.
fn graphql_path(value: Option<&str>) -> Result<Option<String>, ToolFailure> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else { return Ok(None) };
    let mut path = value.trim().to_string();
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    if path.encode_utf16().count() > 200 {
        return Err(refuse("GraphQL endpoint path is longer than 200 characters"));
    }
    if path.contains('?') || path.contains('#') {
        return Err(refuse("GraphQL endpoint path is a path: it carries no query and no fragment"));
    }
    if path.contains("//") || path.contains("..") {
        return Err(refuse("GraphQL endpoint path must not contain empty or traversal segments"));
    }
    if path.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}' || c == '\\') {
        return Err(refuse("GraphQL endpoint path contains a character no path may carry"));
    }
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    Ok(Some(path))
}

const KNOWN_PLACEHOLDERS: &[&str] = &["{method}", "{path}", "{query}", "{body}", "{timestamp}", "{timestamp_ms}"];

/// `new SignatureTemplate(pattern)`.
fn signature_template(pattern: Option<&str>) -> Result<Option<String>, ToolFailure> {
    let Some(pattern) = pattern.filter(|p| !p.trim().is_empty()) else { return Ok(None) };
    let pattern = pattern.trim();
    if pattern.encode_utf16().count() > 500 {
        return Err(refuse("A signing recipe may not exceed 500 characters"));
    }
    if let Some(unknown) = PLACEHOLDER.find_iter(pattern).map(|m| m.as_str()).find(|p| !KNOWN_PLACEHOLDERS.contains(p)) {
        return Err(refuse(format!(
            "Unknown placeholder {unknown} in the signing recipe; [{}] are understood",
            KNOWN_PLACEHOLDERS.join(", ")
        )));
    }
    Ok(Some(pattern.to_string()))
}

async fn apply_auth(
    destinations: &Destinations,
    request: &ProviderRequest,
    into: &mut ProviderRow,
) -> Result<(), ToolFailure> {
    let kind = request.auth_type();
    let signs = kind == "HMAC_SIGNATURE";
    // request.auth() builds the signature first, and a recipe is checked as it is built.
    let template = if signs { signature_template(request.s("signatureTemplate").as_deref())? } else { None };
    let trim = |v: Option<String>| blank_to_null(v.as_deref());
    let signature_header = trim(request.s("signatureHeader"));
    let signature_parameter = trim(request.s("signatureParameter"));
    let timestamp_header = trim(request.s("timestampHeader"));
    let timestamp_parameter = trim(request.s("timestampParameter"));
    let header = request.s("headerName");
    let mut token_url = request.s("tokenUrl");
    match kind.as_str() {
        "API_KEY_HEADER" => {
            if !header.as_deref().is_some_and(|h| matches(&HEADER, h)) {
                return Err(refuse("A valid header name is required for a header API key"));
            }
        }
        "API_KEY_QUERY" => {
            if !request.s("queryParameter").as_deref().is_some_and(|q| matches(&PARAMETER, q)) {
                return Err(refuse("A valid query parameter name is required"));
            }
        }
        "OAUTH2_CLIENT_CREDENTIALS" => {
            if !has_text(token_url.as_deref()) {
                return Err(refuse("A token endpoint is required"));
            }
            let client_id_header = request.s("clientIdHeader");
            if has_text(client_id_header.as_deref()) && !matches(&HEADER, client_id_header.as_deref().unwrap_or("")) {
                return Err(refuse("A valid header name is required for the client id"));
            }
            token_url = Some(destinations.validate(token_url.as_deref().unwrap_or("")).await?);
        }
        "HMAC_SIGNATURE" => {
            if header.as_deref().is_some_and(|h| !matches(&HEADER, h)) {
                return Err(refuse("A valid header name is required for the key"));
            }
            if template.is_none() {
                return Err(refuse("A signing recipe is required"));
            }
            // SignatureSettings.validate()
            if request.s("signatureAlgorithm").is_none() {
                return Err(refuse("A signing algorithm is required"));
            }
            if signature_header.is_none() == signature_parameter.is_none() {
                return Err(refuse(
                    "A signature travels either in a header or in a query parameter; state exactly one",
                ));
            }
            if signature_header.as_deref().is_some_and(|h| !matches(&HEADER, h)) {
                return Err(refuse("A valid header name is required for the signature"));
            }
            if signature_parameter.as_deref().is_some_and(|p| !matches(&PARAMETER, p)) {
                return Err(refuse("A valid query parameter name is required for the signature"));
            }
            if timestamp_header.as_deref().is_some_and(|h| !matches(&HEADER, h)) {
                return Err(refuse("A valid header name is required for the timestamp"));
            }
            if timestamp_parameter.as_deref().is_some_and(|p| !matches(&PARAMETER, p)) {
                return Err(refuse("A valid query parameter name is required for the timestamp"));
            }
            if timestamp_header.is_some() && timestamp_parameter.is_some() {
                return Err(refuse("A timestamp travels in one place: a header or a query parameter"));
            }
        }
        _ => {}
    }
    let exchanged = kind == "OAUTH2_CLIENT_CREDENTIALS";
    into.header_name = if kind == "API_KEY_HEADER" || signs { header } else { None };
    into.query_parameter = if kind == "API_KEY_QUERY" { request.s("queryParameter") } else { None };
    into.token_url = if exchanged { token_url } else { None };
    into.token_scopes = if exchanged { blank_to_null(request.s("tokenScopes").as_deref()) } else { None };
    into.token_client_auth =
        if exchanged { Some(request.s("tokenClientAuth").unwrap_or_else(|| "BASIC".into())) } else { None };
    into.client_id_header = if exchanged { blank_to_null(request.s("clientIdHeader").as_deref()) } else { None };
    let applies = signs && template.is_some();
    into.signature_algorithm = if applies { request.s("signatureAlgorithm") } else { None };
    into.signature_encoding =
        if applies { Some(request.s("signatureEncoding").unwrap_or_else(|| "HEX".into())) } else { None };
    into.signature_template = if applies { template } else { None };
    into.signature_header = if applies { signature_header } else { None };
    into.signature_parameter = if applies { signature_parameter } else { None };
    into.timestamp_header = if applies { timestamp_header } else { None };
    into.timestamp_parameter = if applies { timestamp_parameter } else { None };
    into.auth_type = kind;
    Ok(())
}

async fn apply_connection(
    destinations: &Destinations,
    request: &ProviderRequest,
    into: &mut ProviderRow,
) -> Result<(), ToolFailure> {
    let authorization = request.s("connectionAuthorizationUrl");
    let token = request.s("connectionTokenUrl");
    let (has_authorization, has_token) = (has_text(authorization.as_deref()), has_text(token.as_deref()));
    if !has_authorization && !has_token {
        into.connection_authorization_url = None;
        into.connection_token_url = None;
        into.connection_scopes = None;
        into.connection_client_auth = None;
        return Ok(());
    }
    if !has_authorization {
        return Err(refuse(
            "An authorisation page is required, where the account holder agrees — such as https://accounts.spotify.com/authorize",
        ));
    }
    if !has_token {
        return Err(refuse("A token endpoint is required for an account connection"));
    }
    into.connection_authorization_url = Some(destinations.validate(authorization.as_deref().unwrap_or("")).await?);
    into.connection_token_url = Some(destinations.validate(token.as_deref().unwrap_or("")).await?);
    into.connection_scopes = blank_to_null(request.s("connectionScopes").as_deref());
    into.connection_client_auth = Some(request.s("connectionClientAuth").unwrap_or_else(|| "BASIC".into()));
    Ok(())
}

fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

fn blank_row(id: Uuid, at: DateTime<Utc>) -> ProviderRow {
    ProviderRow {
        id,
        name: String::new(),
        slug: String::new(),
        base_url: String::new(),
        enabled: true,
        allow_private_destination: false,
        cache_enabled: true,
        cache_ttl_seconds: 0,
        normalize_json: false,
        json_array_paths: None,
        rate_limit_per_minute: 0,
        rate_limit_burst: 0,
        auth_type: "NONE".into(),
        header_name: None,
        query_parameter: None,
        token_url: None,
        token_scopes: None,
        token_client_auth: None,
        client_id_header: None,
        connection_authorization_url: None,
        connection_token_url: None,
        connection_scopes: None,
        connection_client_auth: None,
        signature_algorithm: None,
        signature_template: None,
        signature_encoding: None,
        signature_header: None,
        signature_parameter: None,
        timestamp_header: None,
        timestamp_parameter: None,
        graphql_path: None,
        graphql_max_depth: 0,
        graphql_max_aliases: 0,
        created_at: at,
        updated_at: at,
    }
}

async fn slug_taken(state: &AppState, slug: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM providers WHERE slug = $1)").bind(slug).fetch_one(&state.db).await
}

fn bind_all<'q>(
    q: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    p: &'q ProviderRow,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    q.bind(p.id)
        .bind(&p.name)
        .bind(&p.slug)
        .bind(&p.base_url)
        .bind(p.enabled)
        .bind(p.allow_private_destination)
        .bind(p.cache_enabled)
        .bind(p.cache_ttl_seconds)
        .bind(p.normalize_json)
        .bind(&p.json_array_paths)
        .bind(p.rate_limit_per_minute)
        .bind(p.rate_limit_burst)
        .bind(&p.auth_type)
        .bind(&p.header_name)
        .bind(&p.query_parameter)
        .bind(&p.token_url)
        .bind(&p.token_scopes)
        .bind(&p.token_client_auth)
        .bind(&p.client_id_header)
        .bind(&p.connection_authorization_url)
        .bind(&p.connection_token_url)
        .bind(&p.connection_scopes)
        .bind(&p.connection_client_auth)
        .bind(&p.signature_algorithm)
        .bind(&p.signature_template)
        .bind(&p.signature_encoding)
        .bind(&p.signature_header)
        .bind(&p.signature_parameter)
        .bind(&p.timestamp_header)
        .bind(&p.timestamp_parameter)
        .bind(&p.graphql_path)
        .bind(p.graphql_max_depth)
        .bind(p.graphql_max_aliases)
        .bind(p.created_at)
        .bind(p.updated_at)
}

fn placeholders() -> String {
    (1..=35).map(|i| format!("${i}")).collect::<Vec<_>>().join(", ")
}

/// `ProviderService.create`.
pub async fn create(state: &AppState, user: &ConsoleUser, request: ProviderRequest) -> Result<ProviderResponse, ToolFailure> {
    require_administrator(user)?;
    if slug_taken(state, &request.s("slug").unwrap_or_default()).await? {
        return Err(refuse("An API with that slug already exists"));
    }
    let mut row = blank_row(Uuid::new_v4(), now());
    build(state, &request, &mut row).await?;
    bind_all(sqlx::query(&format!("INSERT INTO providers ({COLUMNS}) VALUES ({})", placeholders())), &row)
        .execute(&state.db)
        .await?;
    state.events.publish(RegistryEvent::ProviderChanged { provider_id: row.id });
    state.audit.record_admin(Some(user), AuditAction::ProviderCreated, Some(row.id), Some(&row.slug)).await?;
    Ok(ProviderResponse::of(&row, false))
}

/// A `credentials` row, as far as adopting a provider's strategy touches it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
struct CredentialRow {
    id: Uuid,
    auth_type: String,
    header_name: Option<String>,
    query_parameter: Option<String>,
    token_url: Option<String>,
    token_scopes: Option<String>,
    token_client_auth: Option<String>,
    client_id_header: Option<String>,
    signature_algorithm: Option<String>,
    signature_template: Option<String>,
    signature_encoding: Option<String>,
    signature_header: Option<String>,
    signature_parameter: Option<String>,
    timestamp_header: Option<String>,
    timestamp_parameter: Option<String>,
    connection_authorization_url: Option<String>,
    connection_token_url: Option<String>,
    connection_scopes: Option<String>,
    connection_client_auth: Option<String>,
    connection_provisioned: bool,
    authorized_at: Option<DateTime<Utc>>,
    authorized_subject: Option<String>,
    secret_path: String,
    enabled: bool,
    requires_reprovision: bool,
    expires_at: Option<DateTime<Utc>>,
    expiry_stage_notified: Option<String>,
}

const CREDENTIAL_COLUMNS: &str = "id, auth_type, header_name, query_parameter, token_url, token_scopes, token_client_auth, \
    client_id_header, signature_algorithm, signature_template, signature_encoding, signature_header, signature_parameter, \
    timestamp_header, timestamp_parameter, connection_authorization_url, connection_token_url, connection_scopes, \
    connection_client_auth, connection_provisioned, authorized_at, authorized_subject, secret_path, enabled, \
    requires_reprovision, expires_at, expiry_stage_notified";

impl CredentialRow {
    fn offers_connection(&self) -> bool {
        self.connection_authorization_url.is_some() && self.connection_token_url.is_some()
    }
    /// `connectionSharesApplicationSecret`.
    fn shares_secret(&self) -> bool {
        self.auth_type == "NONE" || self.auth_type == "OAUTH2_CLIENT_CREDENTIALS"
    }

    /// `Credential.adoptProviderStrategy(previousType, previousConnection)`.
    fn adopt(&mut self, provider: &ProviderRow, previous_type: &str, previous: (&Option<String>, &Option<String>)) {
        // describe(name, strategyOf(provider), expiresAt, enabled)
        let kind = provider.auth_type.as_str();
        let exchanged = kind == "OAUTH2_CLIENT_CREDENTIALS";
        let signs = kind == "HMAC_SIGNATURE";
        self.auth_type = kind.to_string();
        self.header_name =
            if kind == "API_KEY_HEADER" || signs { provider.header_name.clone() } else { None };
        self.query_parameter = if kind == "API_KEY_QUERY" { provider.query_parameter.clone() } else { None };
        self.token_url = if exchanged { provider.token_url.clone() } else { None };
        self.token_scopes = if exchanged { blank_to_null(provider.token_scopes.as_deref()) } else { None };
        self.token_client_auth =
            if exchanged { Some(provider.token_client_auth.clone().unwrap_or_else(|| "BASIC".into())) } else { None };
        self.client_id_header = if exchanged { blank_to_null(provider.client_id_header.as_deref()) } else { None };
        let applies = signs && provider.signature_template.is_some();
        let sig = |v: &Option<String>| if applies { v.clone() } else { None };
        self.signature_algorithm = sig(&provider.signature_algorithm);
        self.signature_template = sig(&provider.signature_template);
        self.signature_encoding =
            if applies { Some(provider.signature_encoding.clone().unwrap_or_else(|| "HEX".into())) } else { None };
        self.signature_header = sig(&provider.signature_header);
        self.signature_parameter = sig(&provider.signature_parameter);
        self.timestamp_header = sig(&provider.timestamp_header);
        self.timestamp_parameter = sig(&provider.timestamp_parameter);
        // Read against the connection the credential still holds: describe runs before applyConnection.
        let expires = if kind == "NONE" && !self.offers_connection() { None } else { self.expires_at };
        if expires != self.expires_at {
            self.expiry_stage_notified = None;
        }
        self.expires_at = expires;

        // applyConnection(provider.connection())
        let offered = provider.offers_connection();
        self.connection_authorization_url = if offered { provider.connection_authorization_url.clone() } else { None };
        self.connection_token_url = if offered { provider.connection_token_url.clone() } else { None };
        self.connection_scopes = if offered { blank_to_null(provider.connection_scopes.as_deref()) } else { None };
        self.connection_client_auth = if offered {
            Some(provider.connection_client_auth.clone().unwrap_or_else(|| "BASIC".into()))
        } else {
            None
        };
        if !offered {
            self.connection_provisioned = false;
            self.authorized_at = None;
            self.authorized_subject = None;
        }

        if previous_type != kind {
            self.enabled = false;
            self.requires_reprovision = kind != "NONE";
        }
        if previous.0 != &provider.connection_authorization_url || previous.1 != &provider.connection_token_url {
            self.authorized_at = None;
            self.authorized_subject = None;
        }
    }
}

/// `ProviderService.update`.
pub async fn update(
    state: &AppState,
    user: &ConsoleUser,
    id: Uuid,
    request: ProviderRequest,
) -> Result<ProviderResponse, ToolFailure> {
    require_administrator(user)?;
    let current = require(state, id).await?;
    let slug = request.s("slug").unwrap_or_default();
    if current.slug != slug && slug_taken(state, &slug).await? {
        return Err(refuse("An API with that slug already exists"));
    }
    let mut row = current.clone();
    build(state, &request, &mut row).await?;
    if row != current {
        row.updated_at = now();
    }

    let mut tx = state.db.begin().await?;
    let assignments: Vec<String> =
        COLUMNS.split(", ").enumerate().skip(1).map(|(i, c)| format!("{} = ${}", c.trim(), i + 1)).collect();
    bind_all(sqlx::query(&format!("UPDATE providers SET {} WHERE id = $1", assignments.join(", "))), &row)
        .execute(&mut *tx)
        .await?;

    let credentials = sqlx::query_as::<_, CredentialRow>(&format!(
        "SELECT {CREDENTIAL_COLUMNS} FROM credentials WHERE provider_id = $1"
    ))
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let mut doomed: Vec<String> = Vec::new();
    // An anonymous destination that still offers a connection keeps its stored value.
    if current.auth_type != "NONE" && row.auth_type == "NONE" && !row.offers_connection() {
        doomed.extend(credentials.iter().map(|c| c.secret_path.clone()));
    }
    // A connection withdrawn leaves its own client secret behind when it had one of its own.
    if current.offers_connection() && !row.offers_connection() {
        doomed.extend(credentials.iter().filter(|c| !c.shares_secret()).map(|c| format!("{}/connection", c.secret_path)));
    }
    let mut changed = Vec::new();
    for credential in &credentials {
        let mut adopted = credential.clone();
        adopted.adopt(
            &row,
            &current.auth_type,
            (&current.connection_authorization_url, &current.connection_token_url),
        );
        if &adopted == credential {
            continue;
        }
        sqlx::query(
            "UPDATE credentials SET auth_type = $2, header_name = $3, query_parameter = $4, token_url = $5, \
             token_scopes = $6, token_client_auth = $7, client_id_header = $8, signature_algorithm = $9, \
             signature_template = $10, signature_encoding = $11, signature_header = $12, signature_parameter = $13, \
             timestamp_header = $14, timestamp_parameter = $15, connection_authorization_url = $16, \
             connection_token_url = $17, connection_scopes = $18, connection_client_auth = $19, \
             connection_provisioned = $20, authorized_at = $21, authorized_subject = $22, enabled = $23, \
             requires_reprovision = $24, expires_at = $25, expiry_stage_notified = $26, updated_at = now() \
             WHERE id = $1",
        )
        .bind(adopted.id)
        .bind(&adopted.auth_type)
        .bind(&adopted.header_name)
        .bind(&adopted.query_parameter)
        .bind(&adopted.token_url)
        .bind(&adopted.token_scopes)
        .bind(&adopted.token_client_auth)
        .bind(&adopted.client_id_header)
        .bind(&adopted.signature_algorithm)
        .bind(&adopted.signature_template)
        .bind(&adopted.signature_encoding)
        .bind(&adopted.signature_header)
        .bind(&adopted.signature_parameter)
        .bind(&adopted.timestamp_header)
        .bind(&adopted.timestamp_parameter)
        .bind(&adopted.connection_authorization_url)
        .bind(&adopted.connection_token_url)
        .bind(&adopted.connection_scopes)
        .bind(&adopted.connection_client_auth)
        .bind(adopted.connection_provisioned)
        .bind(adopted.authorized_at)
        .bind(&adopted.authorized_subject)
        .bind(adopted.enabled)
        .bind(adopted.requires_reprovision)
        .bind(adopted.expires_at)
        .bind(&adopted.expiry_stage_notified)
        .execute(&mut *tx)
        .await?;
        changed.push(adopted.id);
    }
    let pending = state.secret_deletions.enqueue(&mut tx, &doomed).await?;
    tx.commit().await?;
    state.secret_deletions.destroy_after_commit(pending);
    for credential_id in changed {
        state.events.publish(RegistryEvent::CredentialChanged { credential_id, provider_id: Some(id) });
    }
    state.events.publish(RegistryEvent::ProviderChanged { provider_id: id });
    state.audit.record_admin(Some(user), AuditAction::ProviderUpdated, Some(id), Some(&row.slug)).await?;
    Ok(ProviderResponse::of(&row, false))
}

/// `ProviderService.delete`: the API with its grants and credentials, stored secrets queued.
pub async fn delete(state: &AppState, user: &ConsoleUser, id: Uuid) -> Result<(), ToolFailure> {
    require_administrator(user)?;
    let provider = require(state, id).await?;
    let mut tx = state.db.begin().await?;
    let grants: Vec<(Uuid, Uuid)> =
        sqlx::query_as("DELETE FROM grants WHERE provider_id = $1 RETURNING id, application_id")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    let credentials: Vec<(Uuid, String, String)> =
        sqlx::query_as("DELETE FROM credentials WHERE provider_id = $1 RETURNING id, auth_type, secret_path")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    sqlx::query("DELETE FROM providers WHERE id = $1").bind(id).execute(&mut *tx).await?;
    let stored: Vec<String> =
        credentials.iter().filter(|(_, kind, _)| kind != "NONE").map(|(_, _, path)| path.clone()).collect();
    let pending = state.secret_deletions.enqueue(&mut tx, &stored).await?;
    tx.commit().await?;
    state.secret_deletions.destroy_after_commit(pending);
    for (grant_id, application_id) in grants {
        state.events.publish(RegistryEvent::GrantChanged { grant_id, application_id, provider_id: id });
    }
    for (credential_id, _, _) in credentials {
        state.events.publish(RegistryEvent::CredentialChanged { credential_id, provider_id: Some(id) });
    }
    state.events.publish(RegistryEvent::ProviderChanged { provider_id: id });
    state.audit.record_admin(Some(user), AuditAction::ProviderDeleted, Some(id), Some(&provider.slug)).await?;
    Ok(())
}

/// `ProviderService.ping`.
pub async fn ping(state: &AppState, user: &ConsoleUser, id: Uuid) -> Result<ProviderPing, ToolFailure> {
    require_administrator(user)?;
    let provider = require(state, id).await?;
    let gateway = &state.config.gateway;
    Ok(reach(Destinations::new(gateway), gateway, &provider.base_url, provider.allow_private_destination).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphql_paths_are_normalised() {
        assert_eq!(graphql_path(Some(" graphql/ ")).unwrap().as_deref(), Some("/graphql"));
        assert_eq!(graphql_path(Some("  ")).unwrap(), None);
        assert!(graphql_path(Some("/a/../b")).is_err());
    }

    #[test]
    fn recipes_name_their_unknown_placeholder() {
        let ToolFailure::Message(m) = signature_template(Some("{nonce}{body}")).unwrap_err() else { panic!() };
        assert!(m.starts_with("Unknown placeholder {nonce} in the signing recipe; [{method}, {path}"), "{m}");
        assert_eq!(signature_template(Some(" {timestamp}{body} ")).unwrap().as_deref(), Some("{timestamp}{body}"));
    }
}
