//! `CredentialRequest.java`: what an administrator may state about a stored secret.

use chrono::{DateTime, Utc};
use janus_core::prelude::*;
use serde::Deserialize;
use uuid::Uuid;

use super::model::Strategy;
use super::types::{
    AuthType, SignatureAlgorithm, SignatureEncoding, SignatureSettings, TokenClientAuth, is_header_name,
    is_parameter_name, template,
};
use crate::support::{is_blank, no_control};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialRequest {
    pub name: Option<String>,
    pub provider_id: Option<Uuid>,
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
    /// Written straight to OpenBao and never stored here; blank on an update keeps what is held.
    pub secret: Option<String>,
    #[serde(default, with = "janus_core::json::instant_opt")]
    pub expires_at: Option<DateTime<Utc>>,
    pub enabled: bool,
    /// The OAuth client an account connection exchanges with, when it is not the one above.
    pub connection_secret: Option<String>,
    pub client_id_header: Option<String>,
}

impl CredentialRequest {
    /// Trims the name, then applies the Bean Validation constraints.
    pub fn validated(mut self) -> ApiResult<Self> {
        self.name = self.name.map(|n| crate::grants::scope::java_trim(&n).to_string());
        let mut v = Validator::new();
        v.not_blank("name", self.name.as_deref()).size("name", self.name.as_deref(), 0, 120);
        no_control(&mut v, "name", self.name.as_deref());
        v.not_null("providerId", &self.provider_id).not_null("authType", &self.auth_type);
        v.size("headerName", self.header_name.as_deref(), 0, 100)
            .size("queryParameter", self.query_parameter.as_deref(), 0, 100)
            .size("tokenUrl", self.token_url.as_deref(), 0, 500)
            .size("tokenScopes", self.token_scopes.as_deref(), 0, 500)
            .size("signatureTemplate", self.signature_template.as_deref(), 0, template::MAX_LENGTH)
            .size("signatureHeader", self.signature_header.as_deref(), 0, 100)
            .size("signatureParameter", self.signature_parameter.as_deref(), 0, 100)
            .size("timestampHeader", self.timestamp_header.as_deref(), 0, 100)
            .size("timestampParameter", self.timestamp_parameter.as_deref(), 0, 100)
            .size("secret", self.secret.as_deref(), 1, 8192)
            .size("connectionSecret", self.connection_secret.as_deref(), 1, 8192)
            .size("clientIdHeader", self.client_id_header.as_deref(), 0, 100);
        no_control(&mut v, "secret", self.secret.as_deref());
        no_control(&mut v, "connectionSecret", self.connection_secret.as_deref());
        v.finish()?;
        Ok(self)
    }

    pub fn carries_secret(&self) -> bool {
        !is_blank(self.secret.as_deref())
    }

    pub fn carries_connection_secret(&self) -> bool {
        !is_blank(self.connection_secret.as_deref())
    }

    fn auth_type(&self) -> AuthType {
        self.auth_type.unwrap_or(AuthType::None)
    }

    /// The signing recipe, or none when this strategy does not sign.
    pub fn signature(&self) -> Result<Option<SignatureSettings>, String> {
        if !self.auth_type().signs() {
            return Ok(None);
        }
        let template = if is_blank(self.signature_template.as_deref()) {
            None
        } else {
            Some(template::parse(self.signature_template.as_deref())?)
        };
        Ok(Some(SignatureSettings::new(
            self.signature_algorithm,
            template,
            self.signature_encoding,
            self.signature_header.as_deref(),
            self.signature_parameter.as_deref(),
            self.timestamp_header.as_deref(),
            self.timestamp_parameter.as_deref(),
        )))
    }

    pub fn strategy(&self) -> Result<Strategy, String> {
        Ok(Strategy {
            auth_type: self.auth_type(),
            header_name: self.header_name.clone(),
            query_parameter: self.query_parameter.clone(),
            token_url: self.token_url.clone(),
            token_scopes: self.token_scopes.clone(),
            token_client_auth: self.token_client_auth,
            signature: self.signature()?,
            client_id_header: self.client_id_header.clone(),
        })
    }

    /// `CredentialRequest.validate()`: the rules that involve the secret itself, against the
    /// strategy this request states.
    pub fn validate(&self) -> Result<(), String> {
        match self.auth_type() {
            AuthType::ApiKeyHeader => {
                if !self.header_name.as_deref().is_some_and(is_header_name) {
                    return Err("A valid header name is required for a header API key".into());
                }
            }
            AuthType::ApiKeyQuery => {
                if !self.query_parameter.as_deref().is_some_and(is_parameter_name) {
                    return Err("A valid query parameter name is required, such as apikey or access_token".into());
                }
            }
            AuthType::Basic => self.require_pair("Basic credentials must be supplied as username:password")?,
            AuthType::Oauth2ClientCredentials => {
                if is_blank(self.token_url.as_deref()) {
                    return Err("A token endpoint is required, such as https://accounts.spotify.com/api/token".into());
                }
                self.require_pair("Client credentials must be supplied as client_id:client_secret")?;
                if let Some(h) = self.client_id_header.as_deref()
                    && !h.trim().is_empty()
                    && !is_header_name(h)
                {
                    return Err("A valid header name is required for the client id".into());
                }
            }
            AuthType::HmacSignature => {
                self.require_pair("Signing credentials must be supplied as key:secret")?;
                let settings = self.signature()?;
                let Some(settings) = settings.filter(|s| s.template.is_some()) else {
                    return Err(format!(
                        "A signing recipe is required, such as {}",
                        template::TIMESTAMP_METHOD_PATH_BODY
                    ));
                };
                settings.validate()?;
                if self.header_name.as_deref().is_some_and(|h| !is_header_name(h)) {
                    return Err("A valid header name is required for the key".into());
                }
            }
            AuthType::Bearer => {}
            AuthType::None => {
                if self.carries_secret() {
                    return Err("An open API takes no secret; choose how the key is sent".into());
                }
            }
        }
        if self.carries_connection_secret() && !self.connection_secret.as_deref().unwrap_or_default().contains(':') {
            return Err("The account connection's credentials must be supplied as client_id:client_secret".into());
        }
        Ok(())
    }

    /// Two values in one stored string, checked only when a value was actually supplied.
    fn require_pair(&self, message: &str) -> Result<(), String> {
        if self.carries_secret() && !self.secret.as_deref().unwrap_or_default().contains(':') {
            return Err(message.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    //! `CredentialRequestTest.java`.
    use super::*;

    fn request(
        auth_type: AuthType,
        header: Option<&str>,
        parameter: Option<&str>,
        token_url: Option<&str>,
        secret: Option<&str>,
    ) -> CredentialRequest {
        CredentialRequest {
            name: Some("key".into()),
            provider_id: Some(Uuid::new_v4()),
            auth_type: Some(auth_type),
            header_name: header.map(Into::into),
            query_parameter: parameter.map(Into::into),
            token_url: token_url.map(Into::into),
            secret: secret.map(Into::into),
            enabled: true,
            ..Default::default()
        }
    }

    const TOKEN: Option<&str> = Some("https://accounts.spotify.com/api/token");

    #[test]
    fn a_header_key_needs_a_usable_header_name() {
        assert!(request(AuthType::ApiKeyHeader, None, None, None, Some("abc")).validate().is_err());
        assert!(request(AuthType::ApiKeyHeader, Some("not a header"), None, None, Some("abc")).validate().is_err());
        assert!(request(AuthType::ApiKeyHeader, Some("X-Api-Key"), None, None, Some("abc")).validate().is_ok());
    }

    #[test]
    fn a_query_key_needs_a_parameter_name_that_survives_a_url() {
        assert!(request(AuthType::ApiKeyQuery, None, None, None, Some("abc")).validate().is_err());
        assert!(request(AuthType::ApiKeyQuery, None, Some("api key"), None, Some("abc")).validate().is_err());
        assert!(request(AuthType::ApiKeyQuery, None, Some("api_key"), None, Some("abc")).validate().is_ok());
    }

    #[test]
    fn an_exchange_needs_a_token_endpoint() {
        let err =
            request(AuthType::Oauth2ClientCredentials, None, None, None, Some("id:secret")).validate().unwrap_err();
        assert!(err.contains("token endpoint"), "{err}");
    }

    #[test]
    fn an_exchange_needs_its_secret_as_client_id_and_client_secret() {
        let err = request(AuthType::Oauth2ClientCredentials, None, None, TOKEN, Some("just-one-value"))
            .validate()
            .unwrap_err();
        assert!(err.contains("client_id:client_secret"), "{err}");
        assert!(
            request(AuthType::Oauth2ClientCredentials, None, None, TOKEN, Some("abc123:s3cret")).validate().is_ok()
        );
    }

    #[test]
    fn an_open_api_takes_no_secret() {
        let err = request(AuthType::None, None, None, None, Some("abc")).validate().unwrap_err();
        assert!(err.contains("takes no secret"), "{err}");
        assert!(request(AuthType::None, None, None, None, None).validate().is_ok());
    }

    #[test]
    fn an_update_without_a_secret_does_not_check_the_secrets_shape() {
        assert!(request(AuthType::Oauth2ClientCredentials, None, None, TOKEN, None).validate().is_ok());
    }

    #[test]
    fn a_signing_request_needs_a_whole_recipe() {
        let mut r = request(AuthType::HmacSignature, None, None, None, Some("key:secret"));
        assert!(r.validate().unwrap_err().contains("signing recipe"));
        r.signature_template = Some("{query}".into());
        r.signature_algorithm = Some(SignatureAlgorithm::HmacSha256);
        assert!(r.validate().unwrap_err().contains("exactly one"));
        r.signature_parameter = Some("signature".into());
        assert!(r.validate().is_ok());
        r.signature_template = Some("{secret}".into());
        assert!(r.validate().unwrap_err().contains("Unknown placeholder"));
    }

    #[test]
    fn a_connection_secret_is_a_pair() {
        let mut r = request(AuthType::Bearer, None, None, None, Some("abc"));
        r.connection_secret = Some("only-an-id".into());
        assert!(r.validate().unwrap_err().contains("account connection"));
    }

    #[test]
    fn bean_validation_names_each_field() {
        let r = CredentialRequest {
            name: Some(" \t ".into()),
            secret: Some(String::new()),
            connection_secret: Some("a\nb".into()),
            header_name: Some("h".repeat(101)),
            ..Default::default()
        };
        let err = r.validated().unwrap_err();
        let errors = err.errors().unwrap();
        assert_eq!(errors["name"], "must not be blank");
        assert_eq!(errors["providerId"], "must not be null");
        assert_eq!(errors["authType"], "must not be null");
        assert_eq!(errors["secret"], "size must be between 1 and 8192");
        assert_eq!(errors["connectionSecret"], "must not contain control characters");
        assert_eq!(errors["headerName"], "size must be between 0 and 100");
    }
}
