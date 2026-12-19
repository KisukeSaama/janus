//! `CredentialService.list` and `CredentialResponse`: metadata only, never a value.

use chrono::{DateTime, Utc};
use janus_core::auth::ConsoleUser;
use janus_core::state::AppState;
use serde::Serialize;
use uuid::Uuid;

use super::ToolFailure;

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    name: String,
    provider_id: Uuid,
    provider_name: String,
    auth_type: String,
    header_name: Option<String>,
    query_parameter: Option<String>,
    token_url: Option<String>,
    token_scopes: Option<String>,
    token_client_auth: Option<String>,
    client_id_header: Option<String>,
    connection_authorization_url: Option<String>,
    connection_token_url: Option<String>,
    connection_scopes: Option<String>,
    connection_client_auth: Option<String>,
    connection_provisioned: bool,
    signature_algorithm: Option<String>,
    signature_template: Option<String>,
    signature_encoding: Option<String>,
    signature_header: Option<String>,
    signature_parameter: Option<String>,
    timestamp_header: Option<String>,
    timestamp_parameter: Option<String>,
    secret_path: String,
    enabled: bool,
    authorized_at: Option<DateTime<Utc>>,
    authorized_subject: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// `CredentialResponse`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialResponse {
    id: Uuid,
    name: String,
    provider_id: Uuid,
    provider_name: String,
    auth_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    header_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query_parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_scopes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_client_auth: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_id_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_authorization_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_token_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_scopes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_client_auth: Option<String>,
    connection_awaiting_secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature_algorithm: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature_encoding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature_parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timestamp_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timestamp_parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret_ref: Option<String>,
    enabled: bool,
    awaiting_authorization: bool,
    #[serde(with = "janus_core::json::instant_opt", skip_serializing_if = "Option::is_none")]
    authorized_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    authorized_subject: Option<String>,
    #[serde(with = "janus_core::json::instant_opt", skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
    #[serde(with = "janus_core::json::instant")]
    created_at: DateTime<Utc>,
    #[serde(with = "janus_core::json::instant")]
    updated_at: DateTime<Utc>,
}

impl From<Row> for CredentialResponse {
    fn from(c: Row) -> Self {
        let offers = c.connection_authorization_url.is_some() && c.connection_token_url.is_some();
        let shares = c.auth_type == "NONE" || c.auth_type == "OAUTH2_CLIENT_CREDENTIALS";
        let usable = offers && (shares || c.connection_provisioned);
        let signature = c.auth_type == "HMAC_SIGNATURE" && c.signature_template.is_some();
        let sig = |v: Option<String>| if signature { v } else { None };
        let anonymous = c.auth_type == "NONE";
        Self {
            id: c.id,
            name: c.name,
            provider_id: c.provider_id,
            provider_name: c.provider_name,
            header_name: c.header_name,
            query_parameter: c.query_parameter,
            token_url: c.token_url,
            token_scopes: c.token_scopes,
            token_client_auth: c.token_client_auth,
            client_id_header: c.client_id_header,
            connection_authorization_url: c.connection_authorization_url,
            connection_token_url: c.connection_token_url,
            connection_scopes: c.connection_scopes,
            connection_client_auth: c.connection_client_auth,
            connection_awaiting_secret: offers && !usable,
            signature_algorithm: c.signature_algorithm,
            signature_template: sig(c.signature_template),
            signature_encoding: if signature { Some(c.signature_encoding.unwrap_or_else(|| "HEX".into())) } else { None },
            signature_header: sig(c.signature_header),
            signature_parameter: sig(c.signature_parameter),
            timestamp_header: sig(c.timestamp_header),
            timestamp_parameter: sig(c.timestamp_parameter),
            secret_ref: if anonymous { None } else { Some(format!("openbao://{}", c.secret_path)) },
            enabled: c.enabled,
            awaiting_authorization: offers && c.authorized_at.is_none(),
            authorized_at: c.authorized_at,
            authorized_subject: c.authorized_subject,
            expires_at: c.expires_at,
            created_at: c.created_at,
            updated_at: c.updated_at,
            auth_type: c.auth_type,
        }
    }
}

/// `CredentialService.list`: the caller's own, by name.
pub async fn list(state: &AppState, user: &ConsoleUser) -> Result<Vec<CredentialResponse>, ToolFailure> {
    let rows = sqlx::query_as::<_, Row>(
        "SELECT c.id, c.name, c.provider_id, p.name AS provider_name, c.auth_type, c.header_name, c.query_parameter, \
                c.token_url, c.token_scopes, c.token_client_auth, c.client_id_header, c.connection_authorization_url, \
                c.connection_token_url, c.connection_scopes, c.connection_client_auth, c.connection_provisioned, \
                c.signature_algorithm, c.signature_template, c.signature_encoding, c.signature_header, \
                c.signature_parameter, c.timestamp_header, c.timestamp_parameter, c.secret_path, c.enabled, \
                c.authorized_at, c.authorized_subject, c.expires_at, c.created_at, c.updated_at \
         FROM credentials c JOIN providers p ON p.id = c.provider_id WHERE c.owner_id = $1 ORDER BY c.name",
    )
    .bind(user.owner_filter())
    .fetch_all(&state.db)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}
