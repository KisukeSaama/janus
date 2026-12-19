//! `Provider`, `ProviderRequest`, `ProviderResponse`, `ProviderPage`, `ProviderCapabilities` and
//! the credential enums a destination is described with.

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use janus_core::validation::Validator;

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $($(#[$vmeta])* #[serde(rename = $text)] $variant),+ }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
        }

        impl std::str::FromStr for $name {
            type Err = ();
            fn from_str(s: &str) -> Result<Self, ()> {
                match s { $($text => Ok($name::$variant),)+ _ => Err(()) }
            }
        }

        janus_core::pg_text_enum!($name);
    };
}

text_enum! {
    /// How Janus presents the application's own credential to the API.
    AuthType {
        None = "NONE",
        Bearer = "BEARER",
        ApiKeyHeader = "API_KEY_HEADER",
        ApiKeyQuery = "API_KEY_QUERY",
        Basic = "BASIC",
        Oauth2ClientCredentials = "OAUTH2_CLIENT_CREDENTIALS",
        HmacSignature = "HMAC_SIGNATURE",
    }
}

impl AuthType {
    /// The stored value is exchanged at a token endpoint before anything is sent.
    pub fn exchanged(self) -> bool {
        self == AuthType::Oauth2ClientCredentials
    }

    /// Nothing is stored, nothing is read from OpenBao.
    pub fn anonymous(self) -> bool {
        self == AuthType::None
    }

    /// The stored secret signs the request rather than travelling in it.
    pub fn signs(self) -> bool {
        self == AuthType::HmacSignature
    }

    fn uses_header_name(self) -> bool {
        matches!(self, AuthType::ApiKeyHeader | AuthType::HmacSignature)
    }
}

text_enum! {
    /// How Janus proves who it is at a token endpoint.
    TokenClientAuth { Basic = "BASIC", Post = "POST" }
}

text_enum! {
    SignatureAlgorithm { HmacSha256 = "HMAC_SHA256", HmacSha512 = "HMAC_SHA512" }
}

text_enum! {
    SignatureEncoding { Hex = "HEX", Base64 = "BASE64" }
}

/// A `providers` row.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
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
    pub graphql_path: Option<String>,
    pub graphql_max_depth: i32,
    pub graphql_max_aliases: i32,
    pub rate_limit_per_minute: i32,
    pub rate_limit_burst: i32,
    pub auth_type: AuthType,
    pub header_name: Option<String>,
    pub query_parameter: Option<String>,
    pub token_url: Option<String>,
    pub token_scopes: Option<String>,
    pub token_client_auth: Option<TokenClientAuth>,
    pub client_id_header: Option<String>,
    pub connection_authorization_url: Option<String>,
    pub connection_token_url: Option<String>,
    pub connection_scopes: Option<String>,
    pub connection_client_auth: Option<TokenClientAuth>,
    pub signature_algorithm: Option<SignatureAlgorithm>,
    pub signature_template: Option<String>,
    pub signature_encoding: Option<SignatureEncoding>,
    pub signature_header: Option<String>,
    pub signature_parameter: Option<String>,
    pub timestamp_header: Option<String>,
    pub timestamp_parameter: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub const PROVIDER_COLUMNS: &str = "id, name, slug, base_url, enabled, allow_private_destination, cache_enabled, \
    cache_ttl_seconds, normalize_json, json_array_paths, graphql_path, graphql_max_depth, graphql_max_aliases, \
    rate_limit_per_minute, rate_limit_burst, auth_type, header_name, query_parameter, token_url, token_scopes, \
    token_client_auth, client_id_header, connection_authorization_url, connection_token_url, connection_scopes, \
    connection_client_auth, signature_algorithm, signature_template, signature_encoding, signature_header, \
    signature_parameter, timestamp_header, timestamp_parameter, created_at, updated_at";

/// The account connection a destination offers (`Provider.Connection`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Connection {
    pub authorization_url: Option<String>,
    pub token_url: Option<String>,
    pub scopes: Option<String>,
    pub client_auth: Option<TokenClientAuth>,
}

impl Connection {
    pub fn offered(&self) -> bool {
        self.authorization_url.is_some() && self.token_url.is_some()
    }
}

/// The signing recipe (`SignatureSettings`), normalised as its constructor did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub algorithm: Option<SignatureAlgorithm>,
    /// The trimmed template, or `None` when none was stated.
    pub template: Option<String>,
    pub encoding: SignatureEncoding,
    pub signature_header: Option<String>,
    pub signature_parameter: Option<String>,
    pub timestamp_header: Option<String>,
    pub timestamp_parameter: Option<String>,
}

/// The authentication contract (`Provider.Auth`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Auth {
    pub auth_type: AuthType,
    pub header_name: Option<String>,
    pub query_parameter: Option<String>,
    pub token_url: Option<String>,
    pub token_scopes: Option<String>,
    pub token_client_auth: Option<TokenClientAuth>,
    pub signature: Option<Signature>,
    pub client_id_header: Option<String>,
}

/// `Provider.TrafficPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrafficPolicy {
    pub cache_enabled: bool,
    pub ttl_seconds: i32,
    pub rate_per_minute: i32,
    pub burst: i32,
}

impl ProviderRow {
    /// `Provider.connection()`.
    pub fn connection(&self) -> Connection {
        Connection {
            authorization_url: self.connection_authorization_url.clone(),
            token_url: self.connection_token_url.clone(),
            scopes: self.connection_scopes.clone(),
            client_auth: self.connection_client_auth,
        }
    }

    pub fn offers_connection(&self) -> bool {
        self.connection_authorization_url.is_some() && self.connection_token_url.is_some()
    }

    /// `Provider.signatureSettings()`: present only for a signing strategy with a template.
    pub fn signature(&self) -> Option<Signature> {
        if !self.auth_type.signs() || self.signature_template.is_none() {
            return None;
        }
        Some(Signature {
            algorithm: self.signature_algorithm,
            template: self.signature_template.clone(),
            encoding: self.signature_encoding.unwrap_or(SignatureEncoding::Hex),
            signature_header: trim_to_null(self.signature_header.as_deref()),
            signature_parameter: trim_to_null(self.signature_parameter.as_deref()),
            timestamp_header: trim_to_null(self.timestamp_header.as_deref()),
            timestamp_parameter: trim_to_null(self.timestamp_parameter.as_deref()),
        })
    }

    /// `Provider.describe`.
    pub fn describe(&mut self, name: &str, slug: &str, base_url: String, enabled: bool, private: bool) {
        self.name = name.to_string();
        self.slug = slug.to_string();
        self.base_url = base_url;
        self.enabled = enabled;
        self.allow_private_destination = private;
    }

    /// `Provider.applyTrafficPolicy`.
    pub fn apply_traffic_policy(&mut self, traffic: TrafficPolicy) {
        self.cache_enabled = traffic.cache_enabled;
        self.cache_ttl_seconds = traffic.ttl_seconds;
        self.rate_limit_per_minute = traffic.rate_per_minute;
        self.rate_limit_burst = traffic.burst;
    }

    /// `Provider.applyNormalization`: paths are only kept while normalisation is on.
    pub fn apply_normalization(&mut self, enabled: bool, array_paths: Option<&str>) {
        self.normalize_json = enabled;
        self.json_array_paths = if enabled { blank_to_null(array_paths) } else { None };
    }

    /// `Provider.applyGraphQl`, with an already normalised path: limits only kept with an endpoint.
    pub fn apply_graphql(&mut self, path: Option<String>, max_depth: i32, max_aliases: i32) {
        let declared = path.is_some();
        self.graphql_path = path;
        self.graphql_max_depth = if declared { max_depth } else { 0 };
        self.graphql_max_aliases = if declared { max_aliases } else { 0 };
    }

    /// `Provider.applyAuth`: clears every setting that belongs to another strategy.
    pub fn apply_auth(&mut self, auth: &Auth) {
        let kind = auth.auth_type;
        self.auth_type = kind;
        self.header_name = if kind.uses_header_name() { auth.header_name.clone() } else { None };
        self.query_parameter = if kind == AuthType::ApiKeyQuery { auth.query_parameter.clone() } else { None };
        self.token_url = if kind.exchanged() { auth.token_url.clone() } else { None };
        self.token_scopes = if kind.exchanged() { blank_to_null(auth.token_scopes.as_deref()) } else { None };
        self.token_client_auth =
            if kind.exchanged() { Some(auth.token_client_auth.unwrap_or(TokenClientAuth::Basic)) } else { None };
        self.client_id_header = if kind.exchanged() { blank_to_null(auth.client_id_header.as_deref()) } else { None };
        let signature = auth.signature.as_ref().filter(|_| kind.signs());
        self.signature_algorithm = signature.and_then(|s| s.algorithm);
        self.signature_template = signature.and_then(|s| s.template.clone());
        self.signature_encoding = signature.map(|s| s.encoding);
        self.signature_header = signature.and_then(|s| s.signature_header.clone());
        self.signature_parameter = signature.and_then(|s| s.signature_parameter.clone());
        self.timestamp_header = signature.and_then(|s| s.timestamp_header.clone());
        self.timestamp_parameter = signature.and_then(|s| s.timestamp_parameter.clone());
    }

    /// `Provider.applyConnection`.
    pub fn apply_connection(&mut self, connection: &Connection) {
        let offered = connection.offered();
        self.connection_authorization_url = connection.authorization_url.clone().filter(|_| offered);
        self.connection_token_url = connection.token_url.clone().filter(|_| offered);
        self.connection_scopes = if offered { blank_to_null(connection.scopes.as_deref()) } else { None };
        self.connection_client_auth =
            if offered { Some(connection.client_auth.unwrap_or(TokenClientAuth::Basic)) } else { None };
    }

    /// A row with nothing applied yet; every `apply_*` follows, as the Java constructor did.
    pub fn blank(now: DateTime<Utc>) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: String::new(),
            slug: String::new(),
            base_url: String::new(),
            enabled: true,
            allow_private_destination: false,
            cache_enabled: true,
            cache_ttl_seconds: 0,
            normalize_json: false,
            json_array_paths: None,
            graphql_path: None,
            graphql_max_depth: 0,
            graphql_max_aliases: 0,
            rate_limit_per_minute: 0,
            rate_limit_burst: 0,
            auth_type: AuthType::None,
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
            created_at: now,
            updated_at: now,
        }
    }
}

/// What an administrator may state about a destination (`ProviderRequest`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRequest {
    pub name: Option<String>,
    pub slug: Option<String>,
    pub base_url: Option<String>,
    pub enabled: bool,
    pub cache_enabled: Option<bool>,
    pub cache_ttl_seconds: Option<i32>,
    pub rate_limit_per_minute: Option<i32>,
    pub rate_limit_burst: Option<i32>,
    pub auth_type: Option<AuthType>,
    pub header_name: Option<String>,
    pub query_parameter: Option<String>,
    pub token_url: Option<String>,
    pub token_scopes: Option<String>,
    pub token_client_auth: Option<TokenClientAuth>,
    pub signature_algorithm: Option<SignatureAlgorithm>,
    pub signature_template: Option<String>,
    pub signature_encoding: Option<SignatureEncoding>,
    pub signature_header: Option<String>,
    pub signature_parameter: Option<String>,
    pub timestamp_header: Option<String>,
    pub timestamp_parameter: Option<String>,
    pub allow_private_destination: Option<bool>,
    pub normalize_json: Option<bool>,
    pub json_array_paths: Option<String>,
    pub connection_authorization_url: Option<String>,
    pub connection_token_url: Option<String>,
    pub connection_scopes: Option<String>,
    pub connection_client_auth: Option<TokenClientAuth>,
    pub client_id_header: Option<String>,
    pub graphql_path: Option<String>,
    pub graphql_max_depth: Option<i32>,
    pub graphql_max_aliases: Option<i32>,
}

/// `SignatureTemplate.MAX_LENGTH`.
const SIGNATURE_TEMPLATE_MAX: usize = 500;

static NO_CONTROL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^\x00-\x1F\x7F]*$").unwrap());
static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{1,78}[a-z0-9]$").unwrap());
static ARRAY_PATHS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_.:, -]*$").unwrap());
pub(crate) static HEADER_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9-]{1,100}$").unwrap());
pub(crate) static PARAMETER_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._~-]{1,100}$").unwrap());
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[a-z_]+\}").unwrap());
const KNOWN_PLACEHOLDERS: [&str; 6] = ["{method}", "{path}", "{query}", "{body}", "{timestamp}", "{timestamp_ms}"];

impl ProviderRequest {
    /// The compact constructor: the name is trimmed, the two unstated flags read as false.
    pub fn normalised(mut self) -> Self {
        self.name = self.name.map(|n| java_trim(&n).to_string());
        self.allow_private_destination = Some(self.allow_private_destination.unwrap_or(false));
        self.normalize_json = Some(self.normalize_json.unwrap_or(false));
        self
    }

    pub fn private_destination(&self) -> bool {
        self.allow_private_destination.unwrap_or(false)
    }

    /// The Bean Validation constraints of `ProviderRequest`.
    pub fn validate(&self) -> Result<(), janus_core::error::ApiError> {
        let mut v = Validator::new();
        let name = self.name.as_deref();
        v.not_blank("name", name).size("name", name, 0, 120);
        check_pattern(&mut v, "name", name, &NO_CONTROL, "must not contain control characters");
        let slug = self.slug.as_deref();
        v.not_blank("slug", slug);
        check_pattern(&mut v, "slug", slug, &SLUG, "must be lowercase letters, digits, and hyphens");
        v.not_blank("baseUrl", self.base_url.as_deref()).size("baseUrl", self.base_url.as_deref(), 0, 500);
        range(&mut v, "cacheTtlSeconds", self.cache_ttl_seconds, 86_400);
        range(&mut v, "rateLimitPerMinute", self.rate_limit_per_minute, 1_000_000);
        range(&mut v, "rateLimitBurst", self.rate_limit_burst, 100_000);
        v.not_null("authType", &self.auth_type);
        for (field, value, max) in [
            ("headerName", &self.header_name, 100),
            ("queryParameter", &self.query_parameter, 100),
            ("tokenUrl", &self.token_url, 500),
            ("tokenScopes", &self.token_scopes, 500),
            ("signatureTemplate", &self.signature_template, SIGNATURE_TEMPLATE_MAX),
            ("signatureHeader", &self.signature_header, 100),
            ("signatureParameter", &self.signature_parameter, 100),
            ("timestampHeader", &self.timestamp_header, 100),
            ("timestampParameter", &self.timestamp_parameter, 100),
            ("jsonArrayPaths", &self.json_array_paths, 1000),
            ("connectionAuthorizationUrl", &self.connection_authorization_url, 500),
            ("connectionTokenUrl", &self.connection_token_url, 500),
            ("connectionScopes", &self.connection_scopes, 500),
            ("clientIdHeader", &self.client_id_header, 100),
            ("graphqlPath", &self.graphql_path, 200),
        ] {
            v.size(field, value.as_deref(), 0, max);
        }
        check_pattern(
            &mut v,
            "jsonArrayPaths",
            self.json_array_paths.as_deref(),
            &ARRAY_PATHS,
            "must be element names or dotted paths, separated by commas",
        );
        range(&mut v, "graphqlMaxDepth", self.graphql_max_depth, 100);
        range(&mut v, "graphqlMaxAliases", self.graphql_max_aliases, 10_000);
        v.finish()
    }

    /// `trafficPolicy()`: an unstated policy takes the documented default rather than zero.
    pub fn traffic_policy(&self) -> Result<TrafficPolicy, &'static str> {
        let policy = TrafficPolicy {
            cache_enabled: self.cache_enabled.unwrap_or(true),
            ttl_seconds: self.cache_ttl_seconds.unwrap_or(0),
            rate_per_minute: self.rate_limit_per_minute.unwrap_or(0),
            burst: self.rate_limit_burst.unwrap_or(0),
        };
        if policy.burst > 0 && policy.rate_per_minute == 0 {
            return Err("A burst is only meaningful with a per-minute rate limit");
        }
        Ok(policy)
    }

    /// `auth()`, before the per-strategy checks; fails only on an unusable signing template.
    pub fn auth(&self) -> Result<Auth, String> {
        let auth_type = self.auth_type.unwrap_or(AuthType::None);
        Ok(Auth {
            auth_type,
            header_name: self.header_name.clone(),
            query_parameter: self.query_parameter.clone(),
            token_url: self.token_url.clone(),
            token_scopes: self.token_scopes.clone(),
            token_client_auth: self.token_client_auth,
            signature: self.signature()?,
            client_id_header: self.client_id_header.clone(),
        })
    }

    /// `signature()`: the recipe, or `None` when this strategy does not sign.
    fn signature(&self) -> Result<Option<Signature>, String> {
        if !self.auth_type.is_some_and(AuthType::signs) {
            return Ok(None);
        }
        let template = match self.signature_template.as_deref() {
            None => None,
            Some(t) if is_blank(t) => None,
            Some(t) => Some(signature_template(t)?),
        };
        Ok(Some(Signature {
            algorithm: self.signature_algorithm,
            template,
            encoding: self.signature_encoding.unwrap_or(SignatureEncoding::Hex),
            signature_header: trim_to_null(self.signature_header.as_deref()),
            signature_parameter: trim_to_null(self.signature_parameter.as_deref()),
            timestamp_header: trim_to_null(self.timestamp_header.as_deref()),
            timestamp_parameter: trim_to_null(self.timestamp_parameter.as_deref()),
        }))
    }

    pub fn connection(&self) -> Connection {
        Connection {
            authorization_url: self.connection_authorization_url.clone(),
            token_url: self.connection_token_url.clone(),
            scopes: self.connection_scopes.clone(),
            client_auth: self.connection_client_auth,
        }
    }
}

/// `new SignatureTemplate(pattern)`.
fn signature_template(pattern: &str) -> Result<String, String> {
    let pattern = java_trim(pattern);
    if pattern.encode_utf16().count() > SIGNATURE_TEMPLATE_MAX {
        return Err(format!("A signing recipe may not exceed {SIGNATURE_TEMPLATE_MAX} characters"));
    }
    if let Some(unknown) = PLACEHOLDER.find_iter(pattern).map(|m| m.as_str()).find(|p| !KNOWN_PLACEHOLDERS.contains(p)) {
        return Err(format!(
            "Unknown placeholder {unknown} in the signing recipe; [{}] are understood",
            KNOWN_PLACEHOLDERS.join(", ")
        ));
    }
    Ok(pattern.to_string())
}

impl Signature {
    /// `SignatureSettings.validate()`.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.algorithm.is_none() {
            return Err("A signing algorithm is required");
        }
        if self.template.is_none() {
            return Err("A signing recipe is required");
        }
        if self.signature_header.is_none() == self.signature_parameter.is_none() {
            return Err("A signature travels either in a header or in a query parameter; state exactly one");
        }
        if self.signature_header.as_deref().is_some_and(|h| !HEADER_NAME.is_match(h)) {
            return Err("A valid header name is required for the signature");
        }
        if self.signature_parameter.as_deref().is_some_and(|p| !PARAMETER_NAME.is_match(p)) {
            return Err("A valid query parameter name is required for the signature");
        }
        if self.timestamp_header.as_deref().is_some_and(|h| !HEADER_NAME.is_match(h)) {
            return Err("A valid header name is required for the timestamp");
        }
        if self.timestamp_parameter.as_deref().is_some_and(|p| !PARAMETER_NAME.is_match(p)) {
            return Err("A valid query parameter name is required for the timestamp");
        }
        if self.timestamp_header.is_some() && self.timestamp_parameter.is_some() {
            return Err("A timestamp travels in one place: a header or a query parameter");
        }
        Ok(())
    }
}

/// `GraphQlEndpoint.normalise`: the stored form of a declared path, or `None` when none was given.
pub fn normalise_graphql_path(value: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(value) = value.filter(|v| !is_blank(v)) else { return Ok(None) };
    let mut path = java_trim(value).to_string();
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    if path.encode_utf16().count() > 200 {
        return Err("GraphQL endpoint path is longer than 200 characters");
    }
    if path.contains('?') || path.contains('#') {
        return Err("GraphQL endpoint path is a path: it carries no query and no fragment");
    }
    if path.contains("//") || path.contains("..") {
        return Err("GraphQL endpoint path must not contain empty or traversal segments");
    }
    if path.chars().any(|c| c < '\u{20}' || c == '\u{7f}' || c == '\\') {
        return Err("GraphQL endpoint path contains a character no path may carry");
    }
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    Ok(Some(path))
}

fn check_pattern(v: &mut Validator, field: &str, value: Option<&str>, regex: &Regex, message: &str) {
    if let Some(value) = value {
        v.check(field, regex.is_match(value), message);
    }
}

fn range(v: &mut Validator, field: &str, value: Option<i32>, max: i64) {
    let value = value.map(i64::from);
    v.min(field, value, 0).max(field, value, max);
}

/// `String.trim()`.
pub fn java_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c <= ' ')
}

/// `String.isBlank()`.
pub fn is_blank(value: &str) -> bool {
    value.chars().all(char::is_whitespace)
}

pub fn has_text(value: Option<&str>) -> bool {
    value.is_some_and(|v| !is_blank(v))
}

/// `blankToNull`: blank is absent, anything else is trimmed.
pub fn blank_to_null(value: Option<&str>) -> Option<String> {
    value.filter(|v| !is_blank(v)).map(|v| java_trim(v).to_string())
}

fn trim_to_null(value: Option<&str>) -> Option<String> {
    blank_to_null(value)
}

/// A destination as the console sees it (`ProviderResponse`).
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
    pub auth_type: AuthType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_scopes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_client_auth: Option<TokenClientAuth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_authorization_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_token_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_scopes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_client_auth: Option<TokenClientAuth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_algorithm: Option<SignatureAlgorithm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_encoding: Option<SignatureEncoding>,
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
        let signature = p.signature();
        let s = signature.as_ref();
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
            auth_type: p.auth_type,
            header_name: p.header_name.clone(),
            query_parameter: p.query_parameter.clone(),
            token_url: p.token_url.clone(),
            token_scopes: p.token_scopes.clone(),
            token_client_auth: p.token_client_auth,
            client_id_header: p.client_id_header.clone(),
            connection_authorization_url: p.connection_authorization_url.clone(),
            connection_token_url: p.connection_token_url.clone(),
            connection_scopes: p.connection_scopes.clone(),
            connection_client_auth: p.connection_client_auth,
            signature_algorithm: p.signature_algorithm,
            signature_template: s.and_then(|s| s.template.clone()),
            signature_encoding: s.map(|s| s.encoding),
            signature_header: s.and_then(|s| s.signature_header.clone()),
            signature_parameter: s.and_then(|s| s.signature_parameter.clone()),
            timestamp_header: s.and_then(|s| s.timestamp_header.clone()),
            timestamp_parameter: s.and_then(|s| s.timestamp_parameter.clone()),
            graphql_path: p.graphql_path.clone(),
            graphql_max_depth: p.graphql_max_depth,
            graphql_max_aliases: p.graphql_max_aliases,
            activated,
            created_at: p.created_at,
            updated_at: p.updated_at,
        }
    }
}

/// Stable, intentionally small page shape for the catalogue UI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPage {
    pub content: Vec<ProviderResponse>,
    pub page: i32,
    pub size: i32,
    pub total_elements: i64,
    pub total_pages: i32,
}

/// What this deployment permits a destination to be.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCapabilities {
    pub private_destinations: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphql_paths_are_stored_in_one_form() {
        assert_eq!(normalise_graphql_path(Some(" graphql/ ")).unwrap().as_deref(), Some("/graphql"));
        assert_eq!(normalise_graphql_path(Some("  ")).unwrap(), None);
        assert_eq!(normalise_graphql_path(Some("/")).unwrap().as_deref(), Some("/"));
        assert!(normalise_graphql_path(Some("/a/../b")).is_err());
        assert!(normalise_graphql_path(Some("/q?x")).is_err());
        assert!(normalise_graphql_path(Some("/a\\b")).is_err());
    }

    #[test]
    fn signing_templates_know_their_vocabulary() {
        assert_eq!(signature_template(" {timestamp}{method}{path}{body} ").unwrap(), "{timestamp}{method}{path}{body}");
        assert_eq!(
            signature_template("{secret}").unwrap_err(),
            "Unknown placeholder {secret} in the signing recipe; \
             [{method}, {path}, {query}, {body}, {timestamp}, {timestamp_ms}] are understood"
        );
    }

    #[test]
    fn applying_a_strategy_clears_what_belongs_to_another() {
        let mut row = ProviderRow::blank(Utc::now());
        row.apply_auth(&Auth {
            auth_type: AuthType::Oauth2ClientCredentials,
            header_name: Some("X-Key".into()),
            query_parameter: Some("key".into()),
            token_url: Some("https://a/token".into()),
            token_scopes: Some("  ".into()),
            token_client_auth: None,
            signature: None,
            client_id_header: Some(" Client-Id ".into()),
        });
        assert_eq!(row.header_name, None);
        assert_eq!(row.query_parameter, None);
        assert_eq!(row.token_scopes, None);
        assert_eq!(row.token_client_auth, Some(TokenClientAuth::Basic));
        assert_eq!(row.client_id_header.as_deref(), Some("Client-Id"));
    }

    #[test]
    fn enums_travel_as_their_java_names() {
        assert_eq!(serde_json::to_value(AuthType::Oauth2ClientCredentials).unwrap(), "OAUTH2_CLIENT_CREDENTIALS");
        assert_eq!(serde_json::to_value(SignatureAlgorithm::HmacSha256).unwrap(), "HMAC_SHA256");
        assert_eq!("HMAC_SIGNATURE".parse::<AuthType>(), Ok(AuthType::HmacSignature));
    }
}
