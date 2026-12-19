//! `Credential.java`: metadata for a secret held in OpenBao, with the invariants the entity
//! enforced. The secret value itself never reaches this table.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::types::{AuthType, ExpiryStage, SignatureAlgorithm, SignatureEncoding, SignatureSettings, TokenClientAuth};
use crate::support::{blank_to_null, now};

/// The columns of a provider (API) a credential copies, read straight from `providers`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProviderContract {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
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
}

pub const PROVIDER_COLUMNS: &str = "id, name, slug, auth_type, header_name, query_parameter, token_url, token_scopes, \
     token_client_auth, client_id_header, connection_authorization_url, connection_token_url, connection_scopes, \
     connection_client_auth, signature_algorithm, signature_template, signature_encoding, signature_header, \
     signature_parameter, timestamp_header, timestamp_parameter";

impl ProviderContract {
    /// A provider with nothing but a name and a strategy, for tests.
    pub fn bare(name: &str, slug: &str, auth_type: AuthType) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            slug: slug.into(),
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
            signature_algorithm: None,
            signature_template: None,
            signature_encoding: None,
            signature_header: None,
            signature_parameter: None,
            timestamp_header: None,
            timestamp_parameter: None,
        }
    }

    pub fn connection(&self) -> Connection {
        Connection {
            authorization_url: self.connection_authorization_url.clone(),
            token_url: self.connection_token_url.clone(),
            scopes: self.connection_scopes.clone(),
            client_auth: self.connection_client_auth,
        }
    }

    /// `Provider.signatureSettings()`: the recipe, or none when this API does not sign.
    pub fn signature_settings(&self) -> Result<Option<SignatureSettings>, String> {
        if !self.auth_type.signs() || self.signature_template.is_none() {
            return Ok(None);
        }
        let template = super::types::template::parse(self.signature_template.as_deref())?;
        Ok(Some(SignatureSettings::new(
            self.signature_algorithm,
            Some(template),
            self.signature_encoding,
            self.signature_header.as_deref(),
            self.signature_parameter.as_deref(),
            self.timestamp_header.as_deref(),
            self.timestamp_parameter.as_deref(),
        )))
    }

    /// `Credential.strategyOf(provider)`.
    pub fn strategy(&self) -> Result<Strategy, String> {
        Ok(Strategy {
            auth_type: self.auth_type,
            header_name: self.header_name.clone(),
            query_parameter: self.query_parameter.clone(),
            token_url: self.token_url.clone(),
            token_scopes: self.token_scopes.clone(),
            token_client_auth: self.token_client_auth,
            signature: self.signature_settings()?,
            client_id_header: self.client_id_header.clone(),
        })
    }
}

/// `Provider.Connection`: the account connection's contract.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Connection {
    pub authorization_url: Option<String>,
    pub token_url: Option<String>,
    pub scopes: Option<String>,
    pub client_auth: Option<TokenClientAuth>,
}

impl Connection {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn offered(&self) -> bool {
        self.authorization_url.is_some() && self.token_url.is_some()
    }
}

/// `Credential.Strategy`: how a secret is presented, and the settings that belong to that way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strategy {
    pub auth_type: AuthType,
    pub header_name: Option<String>,
    pub query_parameter: Option<String>,
    pub token_url: Option<String>,
    pub token_scopes: Option<String>,
    pub token_client_auth: Option<TokenClientAuth>,
    pub signature: Option<SignatureSettings>,
    pub client_id_header: Option<String>,
}

impl Strategy {
    /// For the types that need nothing beyond the stored value.
    pub fn of(auth_type: AuthType) -> Self {
        Self {
            auth_type,
            header_name: None,
            query_parameter: None,
            token_url: None,
            token_scopes: None,
            token_client_auth: None,
            signature: None,
            client_id_header: None,
        }
    }
}

/// A row of `credentials`, with the provider's name and slug beside it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Credential {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub name: String,
    pub provider_id: Uuid,
    pub provider_name: String,
    pub provider_slug: String,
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
    pub signature_algorithm: Option<SignatureAlgorithm>,
    pub signature_template: Option<String>,
    pub signature_encoding: Option<SignatureEncoding>,
    pub signature_header: Option<String>,
    pub signature_parameter: Option<String>,
    pub timestamp_header: Option<String>,
    pub timestamp_parameter: Option<String>,
    pub authorized_at: Option<DateTime<Utc>>,
    pub authorized_subject: Option<String>,
    pub secret_path: String,
    pub enabled: bool,
    pub requires_reprovision: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub expiry_stage_notified: Option<ExpiryStage>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Requested without its value, which has not arrived yet: the gateway will not use it.
    pub awaiting_provision: bool,
    pub requested_at: Option<DateTime<Utc>>,
    pub request_expires_at: Option<DateTime<Utc>>,
    pub requested_by: Option<String>,
}

/// Whether a credential can be used, in the words an assistant and the console both read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialStatus {
    /// Its value is stored (or it needs none) and the gateway may use it.
    Ready,
    /// Requested; a person has to type the value in the console.
    AwaitingSecret,
    /// A person has to connect their account at the provider.
    AwaitingConnection,
    /// Requested, never provided, and past its deadline: about to be swept.
    Expired,
}

impl CredentialStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::AwaitingSecret => "awaiting_secret",
            Self::AwaitingConnection => "awaiting_connection",
            Self::Expired => "expired",
        }
    }
}

/// Every column [`Credential`] reads, for `SELECT … FROM credentials c JOIN providers p`.
pub const CREDENTIAL_COLUMNS: &str = "c.id, c.owner_id, c.name, c.provider_id, p.name AS provider_name, p.slug AS provider_slug, \
     c.auth_type, c.header_name, c.query_parameter, c.token_url, c.token_scopes, c.token_client_auth, c.client_id_header, \
     c.connection_authorization_url, c.connection_token_url, c.connection_scopes, c.connection_client_auth, \
     c.connection_provisioned, c.signature_algorithm, c.signature_template, c.signature_encoding, c.signature_header, \
     c.signature_parameter, c.timestamp_header, c.timestamp_parameter, c.authorized_at, c.authorized_subject, \
     c.secret_path, c.enabled, c.requires_reprovision, c.expires_at, c.expiry_stage_notified, c.created_at, c.updated_at, \
     c.awaiting_provision, c.requested_at, c.request_expires_at, c.requested_by";

impl Credential {
    pub fn new(
        owner_id: Uuid,
        provider: &ProviderContract,
        name: &str,
        strategy: Strategy,
        expires_at: Option<DateTime<Utc>>,
        enabled: bool,
    ) -> Self {
        let id = Uuid::new_v4();
        let at = now();
        let mut credential = Self {
            id,
            owner_id,
            name: name.to_string(),
            provider_id: provider.id,
            provider_name: provider.name.clone(),
            provider_slug: provider.slug.clone(),
            auth_type: strategy.auth_type,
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
            signature_algorithm: None,
            signature_template: None,
            signature_encoding: None,
            signature_header: None,
            signature_parameter: None,
            timestamp_header: None,
            timestamp_parameter: None,
            authorized_at: None,
            authorized_subject: None,
            // Server-derived, and derived once: it must never move when the record is edited.
            secret_path: format!("janus/{}/{}", provider.slug, id),
            enabled,
            requires_reprovision: false,
            expires_at: None,
            expiry_stage_notified: None,
            created_at: at,
            updated_at: at,
            awaiting_provision: false,
            requested_at: None,
            request_expires_at: None,
            requested_by: None,
        };
        credential.describe(name, strategy, expires_at, enabled);
        credential
    }

    /// Applies everything an administrator may change about a stored secret's metadata, clearing
    /// every setting that belongs to another strategy.
    pub fn describe(&mut self, name: &str, strategy: Strategy, expires_at: Option<DateTime<Utc>>, enabled: bool) {
        let t = strategy.auth_type;
        self.name = name.to_string();
        self.auth_type = t;
        self.header_name =
            if matches!(t, AuthType::ApiKeyHeader | AuthType::HmacSignature) { strategy.header_name } else { None };
        self.query_parameter = if t == AuthType::ApiKeyQuery { strategy.query_parameter } else { None };
        self.token_url = if t.exchanged() { strategy.token_url } else { None };
        self.token_scopes = if t.exchanged() { blank_to_null(strategy.token_scopes.as_deref()) } else { None };
        self.token_client_auth =
            if t.exchanged() { Some(strategy.token_client_auth.unwrap_or(TokenClientAuth::Basic)) } else { None };
        self.client_id_header = if t.exchanged() { blank_to_null(strategy.client_id_header.as_deref()) } else { None };
        self.apply_signature(t, strategy.signature);
        self.enabled = enabled;
        // The deadline belongs to whatever is actually stored.
        let keep = !(t.anonymous() && !self.offers_connection());
        self.set_expires_at(if keep { expires_at } else { None });
    }

    /// Copies the API's account connection; losing one clears the consent with it.
    pub fn apply_connection(&mut self, connection: &Connection) {
        let offered = connection.offered();
        self.connection_authorization_url = if offered { connection.authorization_url.clone() } else { None };
        self.connection_token_url = if offered { connection.token_url.clone() } else { None };
        self.connection_scopes = if offered { blank_to_null(connection.scopes.as_deref()) } else { None };
        self.connection_client_auth =
            if offered { Some(connection.client_auth.unwrap_or(TokenClientAuth::Basic)) } else { None };
        if !offered {
            self.connection_provisioned = false;
            self.forget_authorization();
        }
    }

    /// `adoptProviderStrategy`: keeps the credential aligned with the API contract after the
    /// administrator edited it. A changed strategy disables it until a new value is supplied; a
    /// moved authorisation page or token endpoint withdraws the consent given for the old one.
    pub fn adopt_provider_strategy(
        &mut self,
        provider: &ProviderContract,
        previous_type: AuthType,
        previous_connection: &Connection,
    ) -> Result<(), String> {
        let name = self.name.clone();
        let (expires_at, enabled) = (self.expires_at, self.enabled);
        self.describe(&name, provider.strategy()?, expires_at, enabled);
        self.apply_connection(&provider.connection());
        if previous_type != provider.auth_type {
            self.enabled = false;
            self.requires_reprovision = !provider.auth_type.anonymous();
        }
        let current = provider.connection();
        if previous_connection.authorization_url != current.authorization_url
            || previous_connection.token_url != current.token_url
        {
            self.forget_authorization();
        }
        Ok(())
    }

    fn apply_signature(&mut self, t: AuthType, signature: Option<SignatureSettings>) {
        let s = signature.filter(|_| t.signs());
        self.signature_algorithm = s.as_ref().and_then(|s| s.algorithm);
        self.signature_template = s.as_ref().and_then(|s| s.template.clone());
        self.signature_encoding = s.as_ref().map(|s| s.encoding);
        self.signature_header = s.as_ref().and_then(|s| s.signature_header.clone());
        self.signature_parameter = s.as_ref().and_then(|s| s.signature_parameter.clone());
        self.timestamp_header = s.as_ref().and_then(|s| s.timestamp_header.clone());
        self.timestamp_parameter = s.as_ref().and_then(|s| s.timestamp_parameter.clone());
    }

    /// A different deadline is a different promise: the stages already announced stop applying.
    fn set_expires_at(&mut self, expires_at: Option<DateTime<Utc>>) {
        if self.expires_at != expires_at {
            self.expiry_stage_notified = None;
        }
        self.expires_at = expires_at;
    }

    /// Production claims a stage through a conditional update; this exists for the tests.
    #[cfg(test)]
    pub fn claim_expiry_stage(&mut self, stage: ExpiryStage) {
        self.expiry_stage_notified = Some(stage);
    }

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

    /// The recipe for signing a request, or none when this credential does not sign one.
    pub fn signature_settings(&self) -> Option<SignatureSettings> {
        if !self.auth_type.signs() || self.signature_template.is_none() {
            return None;
        }
        Some(SignatureSettings::new(
            self.signature_algorithm,
            self.signature_template.clone(),
            self.signature_encoding,
            self.signature_header.as_deref(),
            self.signature_parameter.as_deref(),
            self.timestamp_header.as_deref(),
            self.timestamp_parameter.as_deref(),
        ))
    }

    /// Where the refresh token lives: beside the client secret, not inside it.
    pub fn refresh_token_path(&self) -> String {
        format!("{}/refresh", self.secret_path)
    }

    /// Where the OAuth client the connection exchanges with lives.
    pub fn connection_secret_path(&self) -> String {
        if self.connection_shares_application_secret() {
            self.secret_path.clone()
        } else {
            format!("{}/connection", self.secret_path)
        }
    }

    pub fn connection_shares_application_secret(&self) -> bool {
        self.auth_type.anonymous() || self.auth_type == AuthType::Oauth2ClientCredentials
    }

    /// Whether there is an OAuth client to send somebody to the provider with.
    pub fn connection_usable(&self) -> bool {
        self.offers_connection() && (self.connection_shares_application_secret() || self.connection_provisioned)
    }

    /// Whether the account identity is offered here but nobody has agreed to it yet.
    pub fn awaiting_authorization(&self) -> bool {
        self.offers_connection() && self.authorized_at.is_none()
    }

    /// Whether a request for this credential would leave anything for a person to do: a value to
    /// type, or an account to connect. An open API with no connection is usable the moment it exists.
    pub fn needs_provision(&self) -> bool {
        !self.auth_type.anonymous() || self.offers_connection()
    }

    /// Where this credential stands, as of now.
    pub fn status(&self) -> CredentialStatus {
        self.status_at(Utc::now())
    }

    pub fn status_at(&self, now: DateTime<Utc>) -> CredentialStatus {
        if self.awaiting_provision {
            if self.request_expires_at.is_some_and(|deadline| now >= deadline) {
                return CredentialStatus::Expired;
            }
            return if self.auth_type.anonymous() {
                CredentialStatus::AwaitingConnection
            } else {
                CredentialStatus::AwaitingSecret
            };
        }
        // An open API reached only through somebody's account is not usable until they connect it.
        if self.auth_type.anonymous() && self.awaiting_authorization() {
            return CredentialStatus::AwaitingConnection;
        }
        CredentialStatus::Ready
    }

    /// The request is answered: the gateway may use it, and it no longer lapses.
    pub fn provided(&mut self) {
        self.awaiting_provision = false;
        self.request_expires_at = None;
    }

    pub fn connected(&self) -> bool {
        self.connection_usable() && self.authorized_at.is_some()
    }

    /// Records that consent was given, and whom the provider says it was given by.
    pub fn authorized(&mut self, subject: Option<&str>) {
        self.authorized_at = Some(now());
        self.authorized_subject = blank_to_null(subject);
    }

    pub fn forget_authorization(&mut self) {
        self.authorized_at = None;
        self.authorized_subject = None;
    }

    pub fn response(&self) -> CredentialResponse {
        let signature = self.signature_settings();
        let connection = self.connection();
        CredentialResponse {
            id: self.id,
            name: self.name.clone(),
            provider_id: self.provider_id,
            provider_name: self.provider_name.clone(),
            auth_type: self.auth_type,
            header_name: self.header_name.clone(),
            query_parameter: self.query_parameter.clone(),
            token_url: self.token_url.clone(),
            token_scopes: self.token_scopes.clone(),
            token_client_auth: self.token_client_auth,
            client_id_header: self.client_id_header.clone(),
            connection_authorization_url: connection.authorization_url,
            connection_token_url: connection.token_url,
            connection_scopes: connection.scopes,
            connection_client_auth: connection.client_auth,
            connection_awaiting_secret: self.offers_connection() && !self.connection_usable(),
            signature_algorithm: self.signature_algorithm,
            signature_template: signature.as_ref().and_then(|s| s.template.clone()),
            signature_encoding: signature.as_ref().map(|s| s.encoding),
            signature_header: signature.as_ref().and_then(|s| s.signature_header.clone()),
            signature_parameter: signature.as_ref().and_then(|s| s.signature_parameter.clone()),
            timestamp_header: signature.as_ref().and_then(|s| s.timestamp_header.clone()),
            timestamp_parameter: signature.as_ref().and_then(|s| s.timestamp_parameter.clone()),
            secret_ref: if self.auth_type.anonymous() { None } else { Some(format!("openbao://{}", self.secret_path)) },
            enabled: self.enabled,
            awaiting_authorization: self.awaiting_authorization(),
            authorized_at: self.authorized_at,
            authorized_subject: self.authorized_subject.clone(),
            expires_at: self.expires_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
            status: self.status(),
            requested_at: self.requested_at,
            request_expires_at: if self.awaiting_provision { self.request_expires_at } else { None },
            requested_by: self.requested_by.clone(),
        }
    }
}

/// A stored secret as the console sees it (`CredentialResponse.java`). `secretRef` is an
/// `openbao://` reference, never the value.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CredentialResponse {
    pub id: Uuid,
    pub name: String,
    pub provider_id: Uuid,
    pub provider_name: String,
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
    pub connection_awaiting_secret: bool,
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
    pub secret_ref: Option<String>,
    pub enabled: bool,
    pub awaiting_authorization: bool,
    #[serde(with = "janus_core::json::instant_opt", skip_serializing_if = "Option::is_none")]
    pub authorized_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authorized_subject: Option<String>,
    #[serde(with = "janus_core::json::instant_opt", skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(with = "janus_core::json::instant")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    pub updated_at: DateTime<Utc>,
    pub status: CredentialStatus,
    /// When an assistant asked for it; null for a credential created with its value. Written as
    /// null rather than omitted, so the console can tell "not a request" from an older backend.
    #[serde(with = "janus_core::json::instant_opt")]
    pub requested_at: Option<DateTime<Utc>>,
    /// Until when a request waits for its value; null once answered, or when not a request.
    #[serde(with = "janus_core::json::instant_opt")]
    pub request_expires_at: Option<DateTime<Utc>>,
    /// The MCP client that asked for it, by the name it registered under; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
}

#[cfg(test)]
mod tests {
    //! `CredentialTest.java` and the entity half of `CredentialRequestTest.java`.
    use super::*;
    use chrono::TimeZone;

    fn deadline() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 9, 1, 0, 0, 0).unwrap()
    }

    fn payments() -> ProviderContract {
        ProviderContract::bare("Payments", "payments", AuthType::Bearer)
    }

    fn credential_expiring(expires_at: Option<DateTime<Utc>>) -> Credential {
        Credential::new(Uuid::new_v4(), &payments(), "key", Strategy::of(AuthType::Bearer), expires_at, true)
    }

    fn with_deadline_announced_at(stage: ExpiryStage) -> Credential {
        let mut c = credential_expiring(Some(deadline()));
        c.claim_expiry_stage(stage);
        c
    }

    fn move_deadline(c: &mut Credential, expires_at: Option<DateTime<Utc>>) {
        let (name, t) = (c.name.clone(), c.auth_type);
        c.describe(&name, Strategy::of(t), expires_at, true);
    }

    #[test]
    fn moving_the_deadline_rearms_the_announcements() {
        let mut c = with_deadline_announced_at(ExpiryStage::Warning);
        move_deadline(&mut c, Some(deadline() + chrono::Duration::days(90)));
        assert_eq!(c.expiry_stage_notified, None);
    }

    #[test]
    fn rewriting_the_same_deadline_keeps_what_has_already_been_said() {
        let mut c = with_deadline_announced_at(ExpiryStage::Warning);
        move_deadline(&mut c, Some(deadline()));
        assert_eq!(c.expiry_stage_notified, Some(ExpiryStage::Warning));
    }

    #[test]
    fn clearing_the_deadline_rearms_the_announcements() {
        let mut c = with_deadline_announced_at(ExpiryStage::Expired);
        move_deadline(&mut c, None);
        assert_eq!(c.expiry_stage_notified, None);
        assert_eq!(c.expires_at, None);
    }

    #[test]
    fn becoming_an_open_api_drops_the_deadline() {
        let mut c = with_deadline_announced_at(ExpiryStage::Notice);
        let name = c.name.clone();
        c.describe(&name, Strategy::of(AuthType::None), Some(deadline()), true);
        assert_eq!(c.expires_at, None);
        assert_eq!(c.expiry_stage_notified, None);
    }

    #[test]
    fn the_secret_path_is_derived_from_the_provider_and_never_moves() {
        let mut c = credential_expiring(Some(deadline()));
        let path = c.secret_path.clone();
        assert!(path.starts_with("janus/payments/"));
        move_deadline(&mut c, Some(deadline() + chrono::Duration::days(1)));
        assert_eq!(c.secret_path, path);
    }

    #[test]
    fn changing_the_strategy_clears_the_settings_of_the_old_one() {
        let strategy = Strategy {
            token_url: Some("https://accounts.spotify.com/api/token".into()),
            token_scopes: Some("playlist-read-private".into()),
            token_client_auth: Some(TokenClientAuth::Post),
            ..Strategy::of(AuthType::Oauth2ClientCredentials)
        };
        let mut c = Credential::new(Uuid::new_v4(), &payments(), "spotify", strategy, None, true);
        assert!(c.token_url.is_some());
        c.describe("spotify", Strategy::of(AuthType::Bearer), None, true);
        assert_eq!(c.token_url, None);
        assert_eq!(c.token_scopes, None);
        assert_eq!(c.token_client_auth, None);
    }

    #[test]
    fn an_exchange_without_a_stated_client_authentication_uses_basic() {
        let strategy = Strategy {
            token_url: Some("https://accounts.spotify.com/api/token".into()),
            ..Strategy::of(AuthType::Oauth2ClientCredentials)
        };
        let c = Credential::new(Uuid::new_v4(), &payments(), "spotify", strategy, None, true);
        assert_eq!(c.token_client_auth, Some(TokenClientAuth::Basic));
    }

    #[test]
    fn an_open_api_names_no_secret_and_a_connection_shares_its_path() {
        let mut provider = ProviderContract::bare("Spotify", "spotify", AuthType::None);
        provider.connection_authorization_url = Some("https://accounts.spotify.com/authorize".into());
        provider.connection_token_url = Some("https://accounts.spotify.com/api/token".into());
        let mut c = Credential::new(Uuid::new_v4(), &provider, "spotify", provider.strategy().unwrap(), None, true);
        c.apply_connection(&provider.connection());
        let r = c.response();
        assert_eq!(r.secret_ref, None);
        assert!(r.awaiting_authorization);
        assert!(!r.connection_awaiting_secret);
        assert_eq!(r.connection_client_auth, Some(TokenClientAuth::Basic));
        assert_eq!(c.connection_secret_path(), c.secret_path);
        assert_eq!(c.refresh_token_path(), format!("{}/refresh", c.secret_path));
        // Losing the connection drops the consent with it.
        c.authorized(Some(" someone@example.com "));
        assert_eq!(c.authorized_subject.as_deref(), Some("someone@example.com"));
        assert!(c.connected());
        c.apply_connection(&Connection::none());
        assert_eq!(c.authorized_at, None);
        assert!(!c.awaiting_authorization());
    }

    #[test]
    fn a_connection_beside_a_key_of_its_own_needs_its_own_client() {
        let mut provider = ProviderContract::bare("Discord", "discord", AuthType::Bearer);
        provider.connection_authorization_url = Some("https://discord.com/oauth2/authorize".into());
        provider.connection_token_url = Some("https://discord.com/api/oauth2/token".into());
        let mut c = Credential::new(Uuid::new_v4(), &provider, "discord", provider.strategy().unwrap(), None, true);
        c.apply_connection(&provider.connection());
        assert_eq!(c.connection_secret_path(), format!("{}/connection", c.secret_path));
        assert!(c.response().connection_awaiting_secret);
        c.connection_provisioned = true;
        assert!(c.connection_usable());
    }

    #[test]
    fn a_changed_contract_requires_reprovisioning_and_a_moved_endpoint_forgets_consent() {
        let mut provider = ProviderContract::bare("PokéAPI", "pokeapi", AuthType::None);
        provider.connection_authorization_url = Some("https://a/authorize".into());
        provider.connection_token_url = Some("https://a/token".into());
        let mut c = Credential::new(Uuid::new_v4(), &provider, "pokeapi", provider.strategy().unwrap(), None, true);
        c.apply_connection(&provider.connection());
        c.authorized(Some("me"));
        let previous = c.connection();
        provider.auth_type = AuthType::Bearer;
        provider.connection_token_url = Some("https://b/token".into());
        c.adopt_provider_strategy(&provider, AuthType::None, &previous).unwrap();
        assert!(!c.enabled);
        assert!(c.requires_reprovision);
        assert_eq!(c.authorized_at, None);
    }

    #[test]
    fn a_request_waits_for_its_value_then_lapses() {
        let mut c = credential_expiring(None);
        assert_eq!(c.status(), CredentialStatus::Ready);
        c.awaiting_provision = true;
        c.requested_at = Some(now());
        c.request_expires_at = Some(now() + chrono::Duration::days(7));
        assert_eq!(c.status(), CredentialStatus::AwaitingSecret);
        assert_eq!(c.status_at(now() + chrono::Duration::days(8)), CredentialStatus::Expired);
        let r = serde_json::to_value(c.response()).unwrap();
        assert_eq!(r["status"], "awaiting_secret");
        assert!(r["requestExpiresAt"].is_string());
        c.provided();
        let r = serde_json::to_value(c.response()).unwrap();
        assert_eq!(r["status"], "ready");
        assert!(r["requestedAt"].is_string());
        assert!(r["requestExpiresAt"].is_null());

        let mut provider = ProviderContract::bare("Spotify", "spotify", AuthType::None);
        provider.connection_authorization_url = Some("https://a/authorize".into());
        provider.connection_token_url = Some("https://a/token".into());
        let mut open = Credential::new(Uuid::new_v4(), &provider, "spotify", provider.strategy().unwrap(), None, true);
        open.apply_connection(&provider.connection());
        assert!(open.needs_provision());
        assert_eq!(open.status(), CredentialStatus::AwaitingConnection);
        open.authorized(Some("me"));
        assert_eq!(open.status(), CredentialStatus::Ready);
        let plain = Credential::new(
            Uuid::new_v4(),
            &ProviderContract::bare("Poke", "poke", AuthType::None),
            "poke",
            Strategy::of(AuthType::None),
            None,
            true,
        );
        assert!(!plain.needs_provision());
    }

    #[test]
    fn a_signing_strategy_copies_its_recipe_and_another_drops_it() {
        let mut provider = ProviderContract::bare("Binance", "binance", AuthType::HmacSignature);
        provider.signature_algorithm = Some(SignatureAlgorithm::HmacSha256);
        provider.signature_template = Some(" {query} ".into());
        provider.signature_parameter = Some("signature".into());
        provider.header_name = Some("X-MBX-APIKEY".into());
        let mut c = Credential::new(Uuid::new_v4(), &provider, "binance", provider.strategy().unwrap(), None, true);
        let r = c.response();
        assert_eq!(r.signature_template.as_deref(), Some("{query}"));
        assert_eq!(r.signature_encoding, Some(SignatureEncoding::Hex));
        assert_eq!(r.signature_parameter.as_deref(), Some("signature"));
        assert_eq!(r.header_name.as_deref(), Some("X-MBX-APIKEY"));
        c.describe("binance", Strategy::of(AuthType::Bearer), None, true);
        assert_eq!(c.signature_template, None);
        assert_eq!(c.header_name, None);
    }
}
