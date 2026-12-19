//! The part of `Credential` a provider edit reaches: `adoptProviderStrategy`, which keeps each
//! account's credential metadata aligned with the administrator-owned API contract.

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::model::{
    AuthType, Connection, ProviderRow, SignatureAlgorithm, SignatureEncoding, TokenClientAuth, blank_to_null,
};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CredentialRow {
    pub id: Uuid,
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
    pub expiry_stage_notified: Option<String>,
}

const COLUMNS: &str = "id, auth_type, header_name, query_parameter, token_url, token_scopes, token_client_auth, \
    client_id_header, connection_authorization_url, connection_token_url, connection_scopes, connection_client_auth, \
    connection_provisioned, signature_algorithm, signature_template, signature_encoding, signature_header, \
    signature_parameter, timestamp_header, timestamp_parameter, authorized_at, authorized_subject, secret_path, \
    enabled, requires_reprovision, expires_at, expiry_stage_notified";

impl CredentialRow {
    pub fn offers_connection(&self) -> bool {
        self.connection_authorization_url.is_some() && self.connection_token_url.is_some()
    }

    /// Whether the connection exchanges with the credential the application already stores.
    pub fn connection_shares_application_secret(&self) -> bool {
        self.auth_type.anonymous() || self.auth_type == AuthType::Oauth2ClientCredentials
    }

    /// Where the OAuth client the connection exchanges with lives.
    pub fn connection_secret_path(&self) -> String {
        if self.connection_shares_application_secret() {
            self.secret_path.clone()
        } else {
            format!("{}/connection", self.secret_path)
        }
    }

    fn forget_authorization(&mut self) {
        self.authorized_at = None;
        self.authorized_subject = None;
    }

    /// `adoptProviderStrategy(previousType, previousConnection)`, where both are the provider's
    /// values before the edit and `provider` is the provider after it.
    pub fn adopt_provider_strategy(
        &mut self,
        previous_type: AuthType,
        previous_connection: &Connection,
        provider: &ProviderRow,
    ) {
        // describe(name, strategyOf(provider), expiresAt, enabled)
        let kind = provider.auth_type;
        self.auth_type = kind;
        self.header_name = if matches!(kind, AuthType::ApiKeyHeader | AuthType::HmacSignature) {
            provider.header_name.clone()
        } else {
            None
        };
        self.query_parameter = if kind == AuthType::ApiKeyQuery { provider.query_parameter.clone() } else { None };
        self.token_url = if kind.exchanged() { provider.token_url.clone() } else { None };
        self.token_scopes = if kind.exchanged() { blank_to_null(provider.token_scopes.as_deref()) } else { None };
        self.token_client_auth =
            if kind.exchanged() { Some(provider.token_client_auth.unwrap_or(TokenClientAuth::Basic)) } else { None };
        self.client_id_header =
            if kind.exchanged() { blank_to_null(provider.client_id_header.as_deref()) } else { None };
        let signature = provider.signature();
        let s = signature.as_ref();
        self.signature_algorithm = s.and_then(|s| s.algorithm);
        self.signature_template = s.and_then(|s| s.template.clone());
        self.signature_encoding = s.map(|s| s.encoding);
        self.signature_header = s.and_then(|s| s.signature_header.clone());
        self.signature_parameter = s.and_then(|s| s.signature_parameter.clone());
        self.timestamp_header = s.and_then(|s| s.timestamp_header.clone());
        self.timestamp_parameter = s.and_then(|s| s.timestamp_parameter.clone());
        // The deadline belongs to whatever is stored; read against the connection held so far.
        let expires_at = if kind.anonymous() && !self.offers_connection() { None } else { self.expires_at };
        if self.expires_at != expires_at {
            self.expiry_stage_notified = None;
        }
        self.expires_at = expires_at;

        // applyConnection(provider.connection())
        let current = provider.connection();
        let offered = current.offered();
        self.connection_authorization_url = current.authorization_url.clone().filter(|_| offered);
        self.connection_token_url = current.token_url.clone().filter(|_| offered);
        self.connection_scopes = if offered { blank_to_null(current.scopes.as_deref()) } else { None };
        self.connection_client_auth =
            if offered { Some(current.client_auth.unwrap_or(TokenClientAuth::Basic)) } else { None };
        if !offered {
            self.connection_provisioned = false;
            self.forget_authorization();
        }

        if previous_type != provider.auth_type {
            self.enabled = false;
            self.requires_reprovision = !provider.auth_type.anonymous();
        }
        // Consent was given for the old contract: an authorisation page or token endpoint that
        // moved means it was given somewhere else.
        if previous_connection.authorization_url != current.authorization_url
            || previous_connection.token_url != current.token_url
        {
            self.forget_authorization();
        }
    }
}

/// Every credential held for `provider_id`, locked for the caller's transaction.
pub async fn for_provider(tx: &mut PgConnection, provider_id: Uuid) -> Result<Vec<CredentialRow>, sqlx::Error> {
    sqlx::query_as(&format!("SELECT {COLUMNS} FROM credentials WHERE provider_id = $1 ORDER BY id FOR UPDATE"))
        .bind(provider_id)
        .fetch_all(tx)
        .await
}

/// Writes what `adopt_provider_strategy` changed, touching `updated_at` as Hibernate's dirty check did.
pub async fn save(tx: &mut PgConnection, c: &CredentialRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE credentials SET auth_type = $2, header_name = $3, query_parameter = $4, token_url = $5, \
         token_scopes = $6, token_client_auth = $7, client_id_header = $8, connection_authorization_url = $9, \
         connection_token_url = $10, connection_scopes = $11, connection_client_auth = $12, \
         connection_provisioned = $13, signature_algorithm = $14, signature_template = $15, \
         signature_encoding = $16, signature_header = $17, signature_parameter = $18, timestamp_header = $19, \
         timestamp_parameter = $20, authorized_at = $21, authorized_subject = $22, enabled = $23, \
         requires_reprovision = $24, expires_at = $25, expiry_stage_notified = $26, updated_at = $27 \
         WHERE id = $1",
    )
    .bind(c.id)
    .bind(c.auth_type)
    .bind(&c.header_name)
    .bind(&c.query_parameter)
    .bind(&c.token_url)
    .bind(&c.token_scopes)
    .bind(c.token_client_auth)
    .bind(&c.client_id_header)
    .bind(&c.connection_authorization_url)
    .bind(&c.connection_token_url)
    .bind(&c.connection_scopes)
    .bind(c.connection_client_auth)
    .bind(c.connection_provisioned)
    .bind(c.signature_algorithm)
    .bind(&c.signature_template)
    .bind(c.signature_encoding)
    .bind(&c.signature_header)
    .bind(&c.signature_parameter)
    .bind(&c.timestamp_header)
    .bind(&c.timestamp_parameter)
    .bind(c.authorized_at)
    .bind(&c.authorized_subject)
    .bind(c.enabled)
    .bind(c.requires_reprovision)
    .bind(c.expires_at)
    .bind(&c.expiry_stage_notified)
    .bind(Utc::now())
    .execute(tx)
    .await?;
    Ok(())
}
