//! The vocabulary of a stored secret: `AuthType`, `TokenClientAuth`, `SignatureAlgorithm`,
//! `SignatureEncoding`, `ExpiryStage`, `Identity`, and the signing recipe's validation
//! (`SignatureSettings`, `SignatureTemplate`). Signing itself is the gateway's.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use janus_core::prelude::AuditAction;
use serde::{Deserialize, Serialize};

use crate::support::blank_to_null;

macro_rules! java_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str { match self { $($name::$variant => $text),+ } }
        }
        impl FromStr for $name {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, String> {
                match s { $($text => Ok($name::$variant),)+ other => Err(format!("unknown {}: {other}", stringify!($name))) }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) }
        }
        janus_core::pg_text_enum!($name);
    };
}

java_enum!(
    /// How Janus presents the application's own credential to the API it is calling.
    AuthType {
        None = "NONE",
        Bearer = "BEARER",
        ApiKeyHeader = "API_KEY_HEADER",
        ApiKeyQuery = "API_KEY_QUERY",
        Basic = "BASIC",
        Oauth2ClientCredentials = "OAUTH2_CLIENT_CREDENTIALS",
        HmacSignature = "HMAC_SIGNATURE",
    }
);

impl AuthType {
    /// Whether the stored value is exchanged at a token endpoint first.
    pub fn exchanged(self) -> bool {
        self == Self::Oauth2ClientCredentials
    }

    /// Whether there is a stored value at all.
    pub fn anonymous(self) -> bool {
        self == Self::None
    }

    pub fn in_query(self) -> bool {
        self == Self::ApiKeyQuery
    }

    /// Whether the stored secret signs the request instead of travelling in it.
    pub fn signs(self) -> bool {
        self == Self::HmacSignature
    }

    /// Whether the stored value holds two things separated by a colon.
    pub fn paired(self) -> bool {
        matches!(self, Self::Basic | Self::Oauth2ClientCredentials | Self::HmacSignature)
    }
}

java_enum!(
    /// How Janus proves who it is at an upstream token endpoint.
    TokenClientAuth { Basic = "BASIC", Post = "POST" }
);

impl TokenClientAuth {
    /// RFC 6749 §2.3.1: both halves form-urlencoded before they are joined and base64-encoded.
    pub fn basic_credentials(client_id: &str, client_secret: &str) -> String {
        use base64::Engine;
        let pair = format!("{}:{}", form_encode(client_id), form_encode(client_secret));
        base64::engine::general_purpose::STANDARD.encode(pair.as_bytes())
    }
}

/// `URLEncoder.encode(value, UTF_8)`: unreserved `A-Za-z0-9.-*_` kept, space as `+`, the rest
/// percent-encoded in upper case.
pub fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

java_enum!(
    /// The keyed hashes Janus will sign a request with.
    SignatureAlgorithm { HmacSha256 = "HMAC_SHA256", HmacSha512 = "HMAC_SHA512" }
);

java_enum!(
    /// How a computed signature is written down before it is sent.
    SignatureEncoding { Hex = "HEX", Base64 = "BASE64" }
);

java_enum!(
    /// How close a stored secret is to the date recorded for it. The stages escalate in declaration
    /// order, which is what `Ord` compares.
    ExpiryStage { Notice = "NOTICE", Warning = "WARNING", Expired = "EXPIRED" }
);

impl ExpiryStage {
    /// The tone the console and the outbound channels render this stage in.
    pub fn severity(self) -> &'static str {
        match self {
            Self::Notice => "INFO",
            Self::Warning => "WARN",
            Self::Expired => "CRITICAL",
        }
    }

    pub fn audit_action(self) -> AuditAction {
        match self {
            Self::Notice => AuditAction::CredentialExpiryNotice,
            Self::Warning => AuditAction::CredentialExpiryWarning,
            Self::Expired => AuditAction::CredentialExpired,
        }
    }

    /// The stage reached at `now`, or `None` while the deadline is further off than the notice
    /// window. A deadline exactly on a threshold counts as reached.
    pub fn reached(
        expires_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        notice_days: i64,
        warning_days: i64,
    ) -> Option<Self> {
        let expires_at = expires_at?;
        if now >= expires_at {
            return Some(Self::Expired);
        }
        let remaining = expires_at - now;
        if remaining <= Duration::days(warning_days) {
            return Some(Self::Warning);
        }
        if remaining <= Duration::days(notice_days) {
            return Some(Self::Notice);
        }
        None
    }

    /// Whole days left, rounded away from zero, negative once the date has passed.
    pub fn days_remaining(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
        let minutes = (expires_at - now).num_minutes();
        let days = (minutes.abs() + 1439) / 1440;
        if minutes < 0 { -days } else { days }
    }
}

/// Whom a request speaks for (`Identity.java`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Identity {
    App,
    Account,
}

impl Identity {
    pub fn wire(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Account => "account",
        }
    }

    /// `None` when the caller stated nothing; an unrecognised value is refused.
    pub fn parse(header: Option<&str>) -> Result<Option<Self>, String> {
        let Some(header) = header.filter(|h| !h.trim().is_empty()) else { return Ok(None) };
        let value = header.trim().to_lowercase();
        [Self::App, Self::Account]
            .into_iter()
            .find(|i| i.wire() == value)
            .map(Some)
            .ok_or_else(|| format!("Unknown identity '{}'; expected app or account", header.trim()))
    }
}

/// `SignatureTemplate`: the string an API wants signed, as a template.
pub mod template {
    pub const TIMESTAMP_MILLIS: &str = "{timestamp_ms}";
    pub const QUERY_STRING: &str = "{query}";
    pub const TIMESTAMP_METHOD_PATH_BODY: &str = "{timestamp}{method}{path}{body}";
    pub const MAX_LENGTH: usize = 500;
    const KNOWN: [&str; 6] = ["{method}", "{path}", QUERY_STRING, "{body}", "{timestamp}", TIMESTAMP_MILLIS];

    /// The constructor's checks: present, at most 500 characters once trimmed, and no placeholder
    /// outside the vocabulary. Returns the trimmed pattern.
    pub fn parse(pattern: Option<&str>) -> Result<String, String> {
        let Some(pattern) = pattern.filter(|p| !p.trim().is_empty()) else {
            return Err(format!("A signing recipe is required, such as {TIMESTAMP_METHOD_PATH_BODY}"));
        };
        let pattern = crate::grants::scope::java_trim(pattern);
        if pattern.encode_utf16().count() > MAX_LENGTH {
            return Err(format!("A signing recipe may not exceed {MAX_LENGTH} characters"));
        }
        if let Some(unknown) = placeholders(pattern).into_iter().find(|p| !KNOWN.contains(p)) {
            return Err(format!(
                "Unknown placeholder {unknown} in the signing recipe; [{}] are understood",
                KNOWN.join(", ")
            ));
        }
        Ok(pattern.to_string())
    }

    /// Every match of `\{[a-z_]+}`, left to right.
    fn placeholders(pattern: &str) -> Vec<&str> {
        let bytes = pattern.as_bytes();
        let mut found = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'{' {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_lowercase() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > i + 1 && j < bytes.len() && bytes[j] == b'}' {
                    found.push(&pattern[i..=j]);
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
        found
    }
}

/// `SignatureSettings`: the recipe for signing an outbound request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureSettings {
    pub algorithm: Option<SignatureAlgorithm>,
    /// A pattern that passed [`template::parse`], or none.
    pub template: Option<String>,
    pub encoding: SignatureEncoding,
    pub signature_header: Option<String>,
    pub signature_parameter: Option<String>,
    pub timestamp_header: Option<String>,
    pub timestamp_parameter: Option<String>,
}

impl SignatureSettings {
    /// The compact constructor: blanks become null, the encoding defaults to hex.
    pub fn new(
        algorithm: Option<SignatureAlgorithm>,
        template: Option<String>,
        encoding: Option<SignatureEncoding>,
        signature_header: Option<&str>,
        signature_parameter: Option<&str>,
        timestamp_header: Option<&str>,
        timestamp_parameter: Option<&str>,
    ) -> Self {
        Self {
            algorithm,
            template,
            encoding: encoding.unwrap_or(SignatureEncoding::Hex),
            signature_header: blank_to_null(signature_header),
            signature_parameter: blank_to_null(signature_parameter),
            timestamp_header: blank_to_null(timestamp_header),
            timestamp_parameter: blank_to_null(timestamp_parameter),
        }
    }

    /// Everything an administrator must have stated for a request to be signable.
    pub fn validate(&self) -> Result<(), String> {
        if self.algorithm.is_none() {
            return Err("A signing algorithm is required".into());
        }
        if self.template.is_none() {
            return Err("A signing recipe is required".into());
        }
        if self.signature_header.is_none() == self.signature_parameter.is_none() {
            return Err("A signature travels either in a header or in a query parameter; state exactly one".into());
        }
        if self.signature_header.as_deref().is_some_and(|h| !is_header_name(h)) {
            return Err("A valid header name is required for the signature".into());
        }
        if self.signature_parameter.as_deref().is_some_and(|p| !is_parameter_name(p)) {
            return Err("A valid query parameter name is required for the signature".into());
        }
        if self.timestamp_header.as_deref().is_some_and(|h| !is_header_name(h)) {
            return Err("A valid header name is required for the timestamp".into());
        }
        if self.timestamp_parameter.as_deref().is_some_and(|p| !is_parameter_name(p)) {
            return Err("A valid query parameter name is required for the timestamp".into());
        }
        if self.timestamp_header.is_some() && self.timestamp_parameter.is_some() {
            return Err("A timestamp travels in one place: a header or a query parameter".into());
        }
        Ok(())
    }
}

/// `[A-Za-z0-9-]{1,100}`.
pub fn is_header_name(value: &str) -> bool {
    (1..=100).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `[A-Za-z0-9._~-]{1,100}`: a name that survives a URL without encoding.
pub fn is_parameter_name(value: &str) -> bool {
    (1..=100).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'))
}

#[cfg(test)]
mod tests {
    //! `ExpiryStageTest.java`, plus the small enums.
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 10, 9, 0, 0).unwrap()
    }

    fn in_days(days: f64) -> DateTime<Utc> {
        now() + Duration::minutes((days * 1440.0) as i64)
    }

    const NOTICE: i64 = 30;
    const WARNING: i64 = 7;

    #[test]
    fn a_deadline_beyond_the_notice_window_is_not_worth_saying() {
        assert_eq!(ExpiryStage::reached(Some(in_days(31.0)), now(), NOTICE, WARNING), None);
    }

    #[test]
    fn a_deadline_inside_the_notice_window_is_a_quiet_notice() {
        assert_eq!(ExpiryStage::reached(Some(in_days(29.0)), now(), NOTICE, WARNING), Some(ExpiryStage::Notice));
    }

    #[test]
    fn a_deadline_inside_the_warning_window_is_insistent() {
        assert_eq!(ExpiryStage::reached(Some(in_days(6.0)), now(), NOTICE, WARNING), Some(ExpiryStage::Warning));
    }

    #[test]
    fn a_passed_deadline_is_expired() {
        assert_eq!(ExpiryStage::reached(Some(in_days(-1.0)), now(), NOTICE, WARNING), Some(ExpiryStage::Expired));
    }

    #[test]
    fn a_deadline_exactly_on_a_threshold_counts() {
        assert_eq!(ExpiryStage::reached(Some(in_days(30.0)), now(), NOTICE, WARNING), Some(ExpiryStage::Notice));
        assert_eq!(ExpiryStage::reached(Some(in_days(7.0)), now(), NOTICE, WARNING), Some(ExpiryStage::Warning));
    }

    #[test]
    fn the_instant_of_expiry_is_already_expired() {
        assert_eq!(ExpiryStage::reached(Some(now()), now(), NOTICE, WARNING), Some(ExpiryStage::Expired));
    }

    #[test]
    fn a_credential_with_no_recorded_deadline_is_never_announced() {
        assert_eq!(ExpiryStage::reached(None, now(), NOTICE, WARNING), None);
    }

    #[test]
    fn a_part_day_counts_as_a_whole_day_left() {
        assert_eq!(ExpiryStage::days_remaining(in_days(0.45), now()), 1);
        assert_eq!(ExpiryStage::days_remaining(in_days(6.5), now()), 7);
    }

    #[test]
    fn days_run_negative_once_the_date_has_passed() {
        assert_eq!(ExpiryStage::days_remaining(in_days(-2.0), now()), -2);
        assert_eq!(ExpiryStage::days_remaining(now(), now()), 0);
    }

    #[test]
    fn the_stages_escalate_in_order_so_a_worse_one_can_be_recognised() {
        assert!(ExpiryStage::Notice < ExpiryStage::Warning);
        assert!(ExpiryStage::Warning < ExpiryStage::Expired);
    }

    #[test]
    fn each_stage_carries_its_own_tone_and_audit_action() {
        assert_eq!(ExpiryStage::Notice.severity(), "INFO");
        assert_eq!(ExpiryStage::Warning.severity(), "WARN");
        assert_eq!(ExpiryStage::Expired.severity(), "CRITICAL");
        assert_eq!(ExpiryStage::Notice.audit_action(), AuditAction::CredentialExpiryNotice);
        assert_eq!(ExpiryStage::Warning.audit_action(), AuditAction::CredentialExpiryWarning);
        assert_eq!(ExpiryStage::Expired.audit_action(), AuditAction::CredentialExpired);
    }

    #[test]
    fn enums_travel_as_their_java_names() {
        assert_eq!(serde_json::to_string(&AuthType::Oauth2ClientCredentials).unwrap(), "\"OAUTH2_CLIENT_CREDENTIALS\"");
        assert_eq!("HMAC_SIGNATURE".parse::<AuthType>().unwrap(), AuthType::HmacSignature);
        assert!(serde_json::from_str::<AuthType>("\"OAUTH2_AUTHORIZATION_CODE\"").is_err());
        assert_eq!(AuthType::ALL.len(), 7);
    }

    #[test]
    fn basic_credentials_are_form_encoded_before_they_are_joined() {
        use base64::Engine;
        let value = TokenClientAuth::basic_credentials("client id", "a+b/c=");
        let decoded = base64::engine::general_purpose::STANDARD.decode(value).unwrap();
        assert_eq!(String::from_utf8(decoded).unwrap(), "client+id:a%2Bb%2Fc%3D");
    }

    #[test]
    fn identities_are_parsed_or_refused() {
        assert_eq!(Identity::parse(None).unwrap(), None);
        assert_eq!(Identity::parse(Some(" ")).unwrap(), None);
        assert_eq!(Identity::parse(Some(" Account ")).unwrap(), Some(Identity::Account));
        assert!(Identity::parse(Some("person")).unwrap_err().contains("person"));
    }

    #[test]
    fn templates_know_their_vocabulary() {
        assert_eq!(
            template::parse(Some(" {timestamp}{method}{path}{body} ")).unwrap(),
            "{timestamp}{method}{path}{body}"
        );
        assert!(template::parse(Some("{secret}")).unwrap_err().contains("{secret}"));
        assert!(template::parse(Some("  ")).is_err());
        assert!(template::parse(Some(&"x".repeat(501))).is_err());
        assert!(template::parse(Some("literal {query} text")).is_ok());
    }

    #[test]
    fn a_signature_travels_in_exactly_one_place() {
        let s = |header: Option<&str>, parameter: Option<&str>| {
            SignatureSettings::new(
                Some(SignatureAlgorithm::HmacSha256),
                Some("{query}".into()),
                None,
                header,
                parameter,
                None,
                None,
            )
        };
        assert!(s(None, None).validate().is_err());
        assert!(s(Some("X-Sig"), Some("sig")).validate().is_err());
        assert!(s(Some("X-Sig"), None).validate().is_ok());
        assert!(s(Some("bad header"), None).validate().is_err());
        assert_eq!(s(Some(" "), Some("signature")).signature_header, None);
        assert_eq!(s(None, Some("signature")).encoding, SignatureEncoding::Hex);
    }
}
