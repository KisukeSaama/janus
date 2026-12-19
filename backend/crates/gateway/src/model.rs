//! What the gateway reads from the registry: a destination, the grant admitting a caller to it, and
//! the credential the grant carries. Read-only snapshots (`Provider.java`, `Grant.java`,
//! `GrantScope.java`, `Credential.java`, `AuthType.java`, `Identity.java`, `TokenClientAuth.java`),
//! loaded by [`crate::registry`] and shared between requests behind an `Arc`.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::graphql::OperationType;
use crate::signing::{SignatureAlgorithm, SignatureEncoding, SignatureSettings, SignatureTemplate};

/// How Janus presents the application's own credential to the API it is calling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthType {
    None,
    Bearer,
    ApiKeyHeader,
    ApiKeyQuery,
    Basic,
    Oauth2ClientCredentials,
    HmacSignature,
}

impl AuthType {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthType::None => "NONE",
            AuthType::Bearer => "BEARER",
            AuthType::ApiKeyHeader => "API_KEY_HEADER",
            AuthType::ApiKeyQuery => "API_KEY_QUERY",
            AuthType::Basic => "BASIC",
            AuthType::Oauth2ClientCredentials => "OAUTH2_CLIENT_CREDENTIALS",
            AuthType::HmacSignature => "HMAC_SIGNATURE",
        }
    }

    /// The stored value is exchanged at a token endpoint before anything is sent.
    pub fn exchanged(self) -> bool {
        self == AuthType::Oauth2ClientCredentials
    }

    /// Nothing is stored, and nothing is read from OpenBao.
    pub fn anonymous(self) -> bool {
        self == AuthType::None
    }

    /// The secret travels in the URL.
    pub fn in_query(self) -> bool {
        self == AuthType::ApiKeyQuery
    }

    /// The secret signs the request instead of travelling in it.
    pub fn signs(self) -> bool {
        self == AuthType::HmacSignature
    }
}

impl FromStr for AuthType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Ok(match s {
            "NONE" => AuthType::None,
            "BEARER" => AuthType::Bearer,
            "API_KEY_HEADER" => AuthType::ApiKeyHeader,
            "API_KEY_QUERY" => AuthType::ApiKeyQuery,
            "BASIC" => AuthType::Basic,
            "OAUTH2_CLIENT_CREDENTIALS" => AuthType::Oauth2ClientCredentials,
            "HMAC_SIGNATURE" => AuthType::HmacSignature,
            other => return Err(format!("unknown auth type {other}")),
        })
    }
}

impl fmt::Display for AuthType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whom a request speaks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Identity {
    /// The application's own token, its key, or nothing at all when the API is open.
    App,
    /// The token a person granted at the provider's site.
    Account,
}

impl Identity {
    pub const ALL: [Identity; 2] = [Identity::App, Identity::Account];

    /// What a caller writes in `X-Janus-Identity`, and what a response states it used.
    pub fn wire(self) -> &'static str {
        match self {
            Identity::App => "app",
            Identity::Account => "account",
        }
    }

    /// The enum constant's name, as cache keys spell it.
    pub fn name(self) -> &'static str {
        match self {
            Identity::App => "APP",
            Identity::Account => "ACCOUNT",
        }
    }

    pub fn other(self) -> Identity {
        match self {
            Identity::App => Identity::Account,
            Identity::Account => Identity::App,
        }
    }

    /// `None` when nothing was stated; an unrecognised value is refused, never guessed.
    pub fn parse(header: Option<&str>) -> Result<Option<Identity>, String> {
        let Some(header) = header else { return Ok(None) };
        if header.trim().is_empty() {
            return Ok(None);
        }
        let value = header.trim().to_lowercase();
        Identity::ALL
            .into_iter()
            .find(|i| i.wire() == value)
            .map(Some)
            .ok_or_else(|| format!("Unknown identity '{}'; expected app or account", header.trim()))
    }
}

/// How Janus proves who it is at an upstream token endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenClientAuth {
    Basic,
    Post,
}

impl TokenClientAuth {
    pub fn parse(value: Option<&str>) -> Option<TokenClientAuth> {
        match value? {
            "BASIC" => Some(TokenClientAuth::Basic),
            "POST" => Some(TokenClientAuth::Post),
            _ => None,
        }
    }

    /// The value after `Basic`, each half form-urlencoded before joining (RFC 6749 §2.3.1).
    pub fn basic_credentials(client_id: &str, client_secret: &str) -> String {
        use base64::Engine;
        let pair = format!("{}:{}", form_encode(client_id), form_encode(client_secret));
        base64::engine::general_purpose::STANDARD.encode(pair.as_bytes())
    }
}

/// `URLEncoder.encode(value, UTF_8)`: unreserved `A-Za-z0-9.-*_` kept, space as `+`, the rest `%XX`.
pub fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => out.push(b as char),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// A registered destination, as the gateway needs it.
#[derive(Debug, Clone)]
pub struct Provider {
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
}

impl Provider {
    /// A destination with every policy at its default, for tests and fixtures.
    pub fn new(slug: &str, base_url: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: slug.to_string(),
            slug: slug.to_string(),
            base_url: base_url.to_string(),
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
        }
    }

    pub fn is_graphql(&self) -> bool {
        self.graphql_path.is_some()
    }
}

/// A credential: how the application presents itself, and whether a person's account is connected.
#[derive(Debug, Clone)]
pub struct Credential {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub provider_id: Uuid,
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
    pub connection_provisioned: bool,
    pub signature: Option<SignatureSettings>,
    pub authorized_at: Option<DateTime<Utc>>,
    pub secret_path: String,
    pub enabled: bool,
    /// Requested over MCP and not provided yet: nothing is stored behind it.
    pub awaiting_provision: bool,
}

impl Credential {
    /// A credential of one strategy with nothing else set, for tests and fixtures.
    pub fn new(provider: &Provider, auth_type: AuthType) -> Self {
        let id = Uuid::new_v4();
        Self {
            id,
            owner_id: Uuid::new_v4(),
            provider_id: provider.id,
            auth_type,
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
            connection_provisioned: false,
            signature: None,
            authorized_at: None,
            secret_path: format!("janus/{}/{}", provider.slug, id),
            enabled: true,
            awaiting_provision: false,
        }
    }

    pub fn offers_connection(&self) -> bool {
        self.connection_authorization_url.is_some() && self.connection_token_url.is_some()
    }

    pub fn refresh_token_path(&self) -> String {
        format!("{}/refresh", self.secret_path)
    }

    pub fn connection_shares_application_secret(&self) -> bool {
        self.auth_type.anonymous() || self.auth_type == AuthType::Oauth2ClientCredentials
    }

    pub fn connection_secret_path(&self) -> String {
        if self.connection_shares_application_secret() {
            self.secret_path.clone()
        } else {
            format!("{}/connection", self.secret_path)
        }
    }

    pub fn connection_usable(&self) -> bool {
        self.offers_connection() && (self.connection_shares_application_secret() || self.connection_provisioned)
    }

    pub fn awaiting_authorization(&self) -> bool {
        self.offers_connection() && self.authorized_at.is_none()
    }

    /// Whether a person's account is connected and usable.
    pub fn connected(&self) -> bool {
        self.connection_usable() && self.authorized_at.is_some()
    }

    pub fn token_client_auth(&self) -> TokenClientAuth {
        self.token_client_auth.unwrap_or(TokenClientAuth::Basic)
    }

    pub fn connection_client_auth(&self) -> TokenClientAuth {
        self.connection_client_auth.unwrap_or(TokenClientAuth::Basic)
    }
}

/// What a grant admits of its destination (`GrantScope.java`). Empty on every count is everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantScope {
    pub path_prefix: Option<String>,
    pub methods: BTreeSet<String>,
    pub admits_account_identity: bool,
    pub graphql_operations: BTreeSet<OperationType>,
    pub graphql_root_fields: BTreeSet<String>,
}

impl GrantScope {
    pub fn everything() -> Self {
        Self {
            path_prefix: None,
            methods: BTreeSet::new(),
            admits_account_identity: true,
            graphql_operations: BTreeSet::new(),
            graphql_root_fields: BTreeSet::new(),
        }
    }

    /// From the stored columns. An unreadable stored value is skipped rather than failing the call.
    pub fn of(
        path_prefix: Option<&str>,
        methods: Option<&str>,
        admits_account_identity: bool,
        graphql_operations: Option<&str>,
        graphql_root_fields: Option<&str>,
    ) -> Self {
        Self {
            path_prefix: normalise_prefix(path_prefix),
            methods: split(methods).into_iter().map(|m| m.to_uppercase()).collect(),
            admits_account_identity,
            graphql_operations: split(graphql_operations)
                .into_iter()
                .filter_map(|o| OperationType::parse(&o).ok())
                .collect(),
            graphql_root_fields: split(graphql_root_fields).into_iter().collect(),
        }
    }

    pub fn narrows_graphql(&self) -> bool {
        !self.graphql_operations.is_empty() || !self.graphql_root_fields.is_empty()
    }

    pub fn admits_path(&self, decoded_path: &str) -> bool {
        let Some(prefix) = &self.path_prefix else { return true };
        let path = if decoded_path.starts_with('/') { decoded_path.to_string() } else { format!("/{decoded_path}") };
        let branch = if prefix.ends_with('/') { prefix.clone() } else { format!("{prefix}/") };
        &path == prefix || path.starts_with(&branch)
    }

    pub fn admits_method(&self, method: &str) -> bool {
        self.methods.is_empty() || self.methods.contains(&method.to_uppercase())
    }

    pub fn admits_operation(&self, kind: OperationType) -> bool {
        self.graphql_operations.is_empty() || self.graphql_operations.contains(&kind)
    }

    pub fn admits_root_field(&self, field: &str) -> bool {
        self.graphql_root_fields.is_empty() || self.graphql_root_fields.contains(field) || field == "__typename"
    }
}

fn normalise_prefix(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    let mut prefix = if value.starts_with('/') { value.to_string() } else { format!("/{value}") };
    while prefix.len() > 1 && prefix.ends_with('/') {
        prefix.pop();
    }
    if prefix == "/" { None } else { Some(prefix) }
}

fn split(value: Option<&str>) -> Vec<String> {
    value
        .map(|v| v.split(',').map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect())
        .unwrap_or_default()
}

/// An active grant and the credential it carries.
#[derive(Debug, Clone)]
pub struct Grant {
    pub id: Uuid,
    pub application_id: Uuid,
    pub provider_id: Uuid,
    pub rate_limit_per_minute: i32,
    pub rate_limit_burst: i32,
    pub scope: GrantScope,
    pub credential: Arc<Credential>,
}

impl Grant {
    pub fn new(application_id: Uuid, provider: &Provider, credential: Credential) -> Self {
        Self {
            id: Uuid::new_v4(),
            application_id,
            provider_id: provider.id,
            rate_limit_per_minute: 0,
            rate_limit_burst: 0,
            scope: GrantScope::everything(),
            credential: Arc::new(credential),
        }
    }
}

/// Builds the signature settings stored on a credential, `None` unless it signs and has a recipe.
#[allow(clippy::too_many_arguments)]
pub fn signature_settings(
    auth_type: AuthType,
    algorithm: Option<&str>,
    template: Option<&str>,
    encoding: Option<&str>,
    signature_header: Option<String>,
    signature_parameter: Option<String>,
    timestamp_header: Option<String>,
    timestamp_parameter: Option<String>,
) -> Option<SignatureSettings> {
    if !auth_type.signs() {
        return None;
    }
    let template = SignatureTemplate::new(template?).ok()?;
    let algorithm = SignatureAlgorithm::parse(algorithm?)?;
    let encoding = encoding.and_then(SignatureEncoding::parse);
    Some(SignatureSettings::new(
        algorithm,
        template,
        encoding,
        signature_header,
        signature_parameter,
        timestamp_header,
        timestamp_parameter,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_parsed_strictly() {
        assert_eq!(Identity::parse(None), Ok(None));
        assert_eq!(Identity::parse(Some("  ")), Ok(None));
        assert_eq!(Identity::parse(Some(" Account ")), Ok(Some(Identity::Account)));
        assert_eq!(Identity::parse(Some("app")), Ok(Some(Identity::App)));
        assert!(Identity::parse(Some("person")).unwrap_err().contains("expected app or account"));
    }

    // TokenClientAuthTest
    #[test]
    fn basic_credentials_encode_each_half_first() {
        use base64::Engine;
        let decoded = |v: String| {
            String::from_utf8(base64::engine::general_purpose::STANDARD.decode(v).unwrap()).unwrap()
        };
        assert_eq!(decoded(TokenClientAuth::basic_credentials("client", "secret")), "client:secret");
        assert_eq!(decoded(TokenClientAuth::basic_credentials("id", "a+b/c=d e")), "id:a%2Bb%2Fc%3Dd+e");
        assert_eq!(decoded(TokenClientAuth::basic_credentials("ü:x", "s")), "%C3%BC%3Ax:s");
    }

    #[test]
    fn a_scope_admits_its_prefix_and_what_is_under_it() {
        let scope = GrantScope::of(Some("v1/albums/"), Some("get, head"), false, Some("QUERY"), Some("viewer"));
        assert_eq!(scope.path_prefix.as_deref(), Some("/v1/albums"));
        assert!(scope.admits_path("/v1/albums"));
        assert!(scope.admits_path("/v1/albums/3"));
        assert!(!scope.admits_path("/v1/albumsx"));
        assert!(scope.admits_method("GET") && scope.admits_method("head"));
        assert!(!scope.admits_method("POST"));
        assert!(scope.narrows_graphql());
        assert!(scope.admits_root_field("__typename"));
        assert!(!scope.admits_root_field("organization"));
        let everything = GrantScope::of(Some("/"), None, true, None, None);
        assert_eq!(everything, GrantScope::everything());
    }

    #[test]
    fn a_connection_is_usable_once_it_is_provisioned_and_authorised() {
        let provider = Provider::new("spotify", "https://api.spotify.com");
        let mut credential = Credential::new(&provider, AuthType::Bearer);
        assert!(!credential.connected());
        credential.connection_authorization_url = Some("https://accounts/authorize".into());
        credential.connection_token_url = Some("https://accounts/token".into());
        assert!(credential.awaiting_authorization());
        credential.authorized_at = Some(Utc::now());
        assert!(!credential.connected(), "a bearer credential's connection holds its own client");
        credential.connection_provisioned = true;
        assert!(credential.connected());
        assert_eq!(credential.connection_secret_path(), format!("{}/connection", credential.secret_path));
        let shared = Credential::new(&provider, AuthType::Oauth2ClientCredentials);
        assert_eq!(shared.connection_secret_path(), shared.secret_path);
    }
}
