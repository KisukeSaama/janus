//! Signing an outbound request with a stored secret (`RequestSigner.java`, `SignatureSettings.java`,
//! `SignatureTemplate.java`, `SignatureAlgorithm.java`, `SignatureEncoding.java`).
//!
//! The signature covers the request as it will be sent, so it is computed last, once the address and
//! the body are settled. The secret half of the stored `key:secret` is only ever the MAC's key.

use std::sync::LazyLock;

use base64::Engine;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use regex::Regex;
use sha2::{Sha256, Sha512};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureAlgorithm {
    HmacSha256,
    HmacSha512,
}

impl SignatureAlgorithm {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "HMAC_SHA256" => Some(Self::HmacSha256),
            "HMAC_SHA512" => Some(Self::HmacSha512),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureEncoding {
    /// Lowercase hexadecimal.
    Hex,
    /// Standard base64, padded.
    Base64,
}

impl SignatureEncoding {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "HEX" => Some(Self::Hex),
            "BASE64" => Some(Self::Base64),
            _ => None,
        }
    }

    pub fn encode(self, signature: &[u8]) -> String {
        match self {
            Self::Hex => hex::encode(signature),
            Self::Base64 => base64::engine::general_purpose::STANDARD.encode(signature),
        }
    }
}

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[a-z_]+\}").unwrap());

/// The string an API wants signed, written as a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureTemplate {
    pattern: String,
}

pub const TIMESTAMP_MILLIS: &str = "{timestamp_ms}";
pub const QUERY_STRING: &str = "{query}";
pub const TIMESTAMP_METHOD_PATH_BODY: &str = "{timestamp}{method}{path}{body}";
pub const MAX_TEMPLATE_LENGTH: usize = 500;
const KNOWN: [&str; 6] = ["{method}", "{path}", QUERY_STRING, "{body}", "{timestamp}", TIMESTAMP_MILLIS];

/// What one outbound request offers a template.
#[derive(Debug, Clone)]
pub struct Parts<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub body: &'a str,
    pub timestamp: i64,
}

impl SignatureTemplate {
    pub fn new(pattern: &str) -> Result<Self, String> {
        if pattern.trim().is_empty() {
            return Err(format!("A signing recipe is required, such as {TIMESTAMP_METHOD_PATH_BODY}"));
        }
        let pattern = pattern.trim().to_string();
        if pattern.encode_utf16().count() > MAX_TEMPLATE_LENGTH {
            return Err(format!("A signing recipe may not exceed {MAX_TEMPLATE_LENGTH} characters"));
        }
        if let Some(unknown) = PLACEHOLDER.find_iter(&pattern).map(|m| m.as_str()).find(|f| !KNOWN.contains(f)) {
            return Err(format!(
                "Unknown placeholder {unknown} in the signing recipe; [{}] are understood",
                KNOWN.join(", ")
            ));
        }
        Ok(Self { pattern })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// Whether the recipe counts time in milliseconds.
    pub fn millis(&self) -> bool {
        self.pattern.contains(TIMESTAMP_MILLIS)
    }

    /// The string to sign; everything outside the placeholders is copied literally.
    pub fn expand(&self, parts: &Parts<'_>) -> String {
        PLACEHOLDER
            .replace_all(&self.pattern, |caps: &regex::Captures<'_>| match &caps[0] {
                "{method}" => parts.method.to_string(),
                "{path}" => parts.path.to_string(),
                QUERY_STRING => parts.query.to_string(),
                "{body}" => parts.body.to_string(),
                _ => parts.timestamp.to_string(),
            })
            .into_owned()
    }
}

/// The recipe for signing an outbound request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureSettings {
    pub algorithm: Option<SignatureAlgorithm>,
    pub template: Option<SignatureTemplate>,
    pub encoding: SignatureEncoding,
    pub signature_header: Option<String>,
    pub signature_parameter: Option<String>,
    pub timestamp_header: Option<String>,
    pub timestamp_parameter: Option<String>,
}

static HEADER_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9-]{1,100}$").unwrap());
static PARAMETER_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._~-]{1,100}$").unwrap());

fn trim_to_none(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty()).map(|v| v.trim().to_string())
}

impl SignatureSettings {
    pub fn new(
        algorithm: SignatureAlgorithm,
        template: SignatureTemplate,
        encoding: Option<SignatureEncoding>,
        signature_header: Option<String>,
        signature_parameter: Option<String>,
        timestamp_header: Option<String>,
        timestamp_parameter: Option<String>,
    ) -> Self {
        Self::of(
            Some(algorithm),
            Some(template),
            encoding,
            signature_header,
            signature_parameter,
            timestamp_header,
            timestamp_parameter,
        )
    }

    /// The record's canonical constructor: blanks become absent, the encoding defaults to hex.
    pub fn of(
        algorithm: Option<SignatureAlgorithm>,
        template: Option<SignatureTemplate>,
        encoding: Option<SignatureEncoding>,
        signature_header: Option<String>,
        signature_parameter: Option<String>,
        timestamp_header: Option<String>,
        timestamp_parameter: Option<String>,
    ) -> Self {
        Self {
            algorithm,
            template,
            encoding: encoding.unwrap_or(SignatureEncoding::Hex),
            signature_header: trim_to_none(signature_header),
            signature_parameter: trim_to_none(signature_parameter),
            timestamp_header: trim_to_none(timestamp_header),
            timestamp_parameter: trim_to_none(timestamp_parameter),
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
        if self.signature_header.as_ref().is_some_and(|h| !HEADER_NAME.is_match(h)) {
            return Err("A valid header name is required for the signature".into());
        }
        if self.signature_parameter.as_ref().is_some_and(|p| !PARAMETER_NAME.is_match(p)) {
            return Err("A valid query parameter name is required for the signature".into());
        }
        if self.timestamp_header.as_ref().is_some_and(|h| !HEADER_NAME.is_match(h)) {
            return Err("A valid header name is required for the timestamp".into());
        }
        if self.timestamp_parameter.as_ref().is_some_and(|p| !PARAMETER_NAME.is_match(p)) {
            return Err("A valid query parameter name is required for the timestamp".into());
        }
        if self.timestamp_header.is_some() && self.timestamp_parameter.is_some() {
            return Err("A timestamp travels in one place: a header or a query parameter".into());
        }
        Ok(())
    }

    pub fn signature_in_query(&self) -> bool {
        self.signature_parameter.is_some()
    }

    pub fn timestamp_in_query(&self) -> bool {
        self.timestamp_parameter.is_some()
    }
}

/// What to add to a request so it will be accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    /// The address to call, which may carry the timestamp and the signature.
    pub url: Url,
    /// Headers to set, in the order they were decided.
    pub headers: Vec<(String, String)>,
}

/// Appends `name=value` to the query as given (already encoded), as `UriComponentsBuilder` does.
pub fn append_query(url: &mut Url, name: &str, value: &str) {
    let query = match url.query() {
        Some(q) if !q.is_empty() => format!("{q}&{name}={value}"),
        _ => format!("{name}={value}"),
    };
    url.set_query(Some(&query));
}

/// Signs at `now`. `stored_secret` is the `key:secret` pair; only the half after the colon signs.
pub fn sign(
    settings: &SignatureSettings,
    stored_secret: &str,
    method: &str,
    target: &Url,
    body: &[u8],
    now: DateTime<Utc>,
) -> Result<Signed, String> {
    let Some((_, secret)) = stored_secret.split_once(':') else {
        return Err("The stored secret is not in the form key:secret".into());
    };
    let (Some(template), Some(algorithm)) = (&settings.template, settings.algorithm) else {
        return Err("This API's signing recipe is incomplete".into());
    };
    let timestamp = if template.millis() { now.timestamp_millis() } else { now.timestamp() };

    // The timestamp goes in first: an API signing its query string signs it with the timestamp.
    let mut signable = target.clone();
    if let Some(parameter) = &settings.timestamp_parameter {
        append_query(&mut signable, parameter, &timestamp.to_string());
    }
    let path = if signable.path().is_empty() { "/" } else { signable.path() };
    let body = if body.is_empty() { String::new() } else { String::from_utf8_lossy(body).into_owned() };
    let payload =
        template.expand(&Parts { method, path, query: signable.query().unwrap_or(""), body: &body, timestamp });
    let mac = match algorithm {
        SignatureAlgorithm::HmacSha256 => {
            let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
                .map_err(|_| "The stored secret could not be used to sign this request".to_string())?;
            mac.update(payload.as_bytes());
            mac.finalize().into_bytes().to_vec()
        }
        SignatureAlgorithm::HmacSha512 => {
            let mut mac = Hmac::<Sha512>::new_from_slice(secret.as_bytes())
                .map_err(|_| "The stored secret could not be used to sign this request".to_string())?;
            mac.update(payload.as_bytes());
            mac.finalize().into_bytes().to_vec()
        }
    };
    let signature = settings.encoding.encode(&mac);

    let mut headers = Vec::new();
    if let Some(header) = &settings.timestamp_header {
        headers.push((header.clone(), timestamp.to_string()));
    }
    let mut url = signable;
    if let Some(parameter) = &settings.signature_parameter {
        append_query(&mut url, parameter, &signature);
    } else if let Some(header) = &settings.signature_header {
        headers.push((header.clone(), signature));
    }
    Ok(Signed { url, headers })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.timestamp_opt(1_700_000_000, 0).unwrap()
    }

    fn template(p: &str) -> SignatureTemplate {
        SignatureTemplate::new(p).unwrap()
    }

    fn coinbase() -> SignatureSettings {
        SignatureSettings::new(
            SignatureAlgorithm::HmacSha256,
            template(TIMESTAMP_METHOD_PATH_BODY),
            Some(SignatureEncoding::Hex),
            Some("CB-ACCESS-SIGN".into()),
            None,
            Some("CB-ACCESS-TIMESTAMP".into()),
            None,
        )
    }

    fn binance() -> SignatureSettings {
        SignatureSettings::new(
            SignatureAlgorithm::HmacSha256,
            template(QUERY_STRING),
            Some(SignatureEncoding::Hex),
            None,
            Some("signature".into()),
            None,
            Some("timestamp".into()),
        )
    }

    fn signed(settings: &SignatureSettings, uri: &str, body: &[u8]) -> Signed {
        sign(settings, "key-1:secret-1", "POST", &Url::parse(uri).unwrap(), body, now()).unwrap()
    }

    fn header(s: &Signed, name: &str) -> String {
        s.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone()).unwrap()
    }

    // --- RequestSignerTest ---

    #[test]
    fn carries_the_signature_and_the_timestamp_in_the_headers_the_api_named() {
        let s = signed(&coinbase(), "https://api.coinbase.com/v2/accounts", b"");
        let names: Vec<_> = s.headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["CB-ACCESS-TIMESTAMP", "CB-ACCESS-SIGN"]);
        assert_eq!(header(&s, "CB-ACCESS-TIMESTAMP"), "1700000000");
        let sig = header(&s, "CB-ACCESS-SIGN");
        assert_eq!(sig.len(), 64);
        assert!(!sig.contains("secret-1"));
        assert_eq!(s.url.as_str(), "https://api.coinbase.com/v2/accounts");
    }

    #[test]
    fn signs_the_body_and_the_path_it_will_actually_send() {
        let a = header(&signed(&coinbase(), "https://api.coinbase.com/v2/orders", b"{\"size\":1}"), "CB-ACCESS-SIGN");
        let b = header(&signed(&coinbase(), "https://api.coinbase.com/v2/orders", b"{\"size\":2}"), "CB-ACCESS-SIGN");
        assert_ne!(a, b);
        let c = header(&signed(&coinbase(), "https://api.coinbase.com/v2/accounts", b""), "CB-ACCESS-SIGN");
        let d = header(&signed(&coinbase(), "https://api.coinbase.com/v2/orders", b""), "CB-ACCESS-SIGN");
        assert_ne!(c, d);
    }

    #[test]
    fn gives_the_same_answer_for_the_same_request_and_signs_with_the_secret_half_alone() {
        let uri = Url::parse("https://api.coinbase.com/v2/accounts").unwrap();
        let a = sign(&coinbase(), "key-1:secret-1", "POST", &uri, b"", now()).unwrap();
        let b = sign(&coinbase(), "key-1:secret-1", "POST", &uri, b"", now()).unwrap();
        let renamed = sign(&coinbase(), "another-key:secret-1", "POST", &uri, b"", now()).unwrap();
        assert_eq!(a.headers, b.headers);
        assert_eq!(a.headers, renamed.headers);
    }

    #[test]
    fn appends_the_timestamp_before_signing_and_the_signature_after_it() {
        let s = signed(&binance(), "https://api.binance.com/api/v3/order?symbol=BTCUSDT", b"");
        assert!(s.headers.is_empty());
        let query = s.url.query().unwrap();
        assert!(query.starts_with("symbol=BTCUSDT&timestamp=1700000000&signature="), "{query}");
        assert!(!query.contains("secret-1"));
    }

    #[test]
    fn covers_the_timestamp_it_appended() {
        let uri = Url::parse("https://api.binance.com/api/v3/order?symbol=BTCUSDT").unwrap();
        let first = sign(&binance(), "k:s", "POST", &uri, b"", now()).unwrap();
        let later = sign(&binance(), "k:s", "POST", &uri, b"", now() + chrono::Duration::seconds(1)).unwrap();
        assert_ne!(first.url.query(), later.url.query());
    }

    #[test]
    fn refuses_a_stored_value_that_is_not_a_pair() {
        let uri = Url::parse("https://api.coinbase.com/v2/accounts").unwrap();
        assert!(sign(&coinbase(), "no-colon-here", "GET", &uri, b"", now()).unwrap_err().contains("key:secret"));
    }

    #[test]
    fn changes_with_the_algorithm_and_the_encoding() {
        let sha512 = SignatureSettings::new(
            SignatureAlgorithm::HmacSha512,
            template(TIMESTAMP_METHOD_PATH_BODY),
            Some(SignatureEncoding::Hex),
            Some("CB-ACCESS-SIGN".into()),
            None,
            None,
            None,
        );
        assert_eq!(header(&signed(&sha512, "https://api.coinbase.com/v2/accounts", b""), "CB-ACCESS-SIGN").len(), 128);
        let base64 = SignatureSettings::new(
            SignatureAlgorithm::HmacSha256,
            template("{method}{path}"),
            Some(SignatureEncoding::Base64),
            Some("X-Signature".into()),
            None,
            None,
            None,
        );
        let sig = header(&signed(&base64, "https://api.example.com/v1/things", b""), "X-Signature");
        assert_eq!(sig.len(), 44);
        assert!(sig.ends_with('='));
    }

    #[test]
    fn a_known_signature_is_reproduced() {
        // HMAC-SHA256("secret-1", "1700000000GET/v2/accounts"), as any implementation computes it.
        let s = sign(
            &coinbase(),
            "key-1:secret-1",
            "GET",
            &Url::parse("https://api.coinbase.com/v2/accounts").unwrap(),
            b"",
            now(),
        )
        .unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(b"secret-1").unwrap();
        mac.update(b"1700000000GET/v2/accounts");
        assert_eq!(header(&s, "CB-ACCESS-SIGN"), hex::encode(mac.finalize().into_bytes()));
    }

    // --- SignatureSettingsTest ---

    fn with(sh: Option<&str>, sp: Option<&str>, th: Option<&str>, tp: Option<&str>) -> SignatureSettings {
        SignatureSettings::new(
            SignatureAlgorithm::HmacSha256,
            template("{method}{path}"),
            Some(SignatureEncoding::Hex),
            sh.map(String::from),
            sp.map(String::from),
            th.map(String::from),
            tp.map(String::from),
        )
    }

    #[test]
    fn settings_accept_one_destination_for_the_signature() {
        assert!(with(Some("X-Signature"), None, Some("X-Timestamp"), None).validate().is_ok());
        assert!(with(None, Some("signature"), None, Some("timestamp")).validate().is_ok());
        assert!(with(Some("X-Signature"), None, None, None).validate().is_ok());
        assert!(with(None, None, None, None).validate().unwrap_err().contains("exactly one"));
        assert!(
            with(Some("X-Signature"), Some("signature"), None, None).validate().unwrap_err().contains("exactly one")
        );
        assert!(
            with(Some("X-Signature"), None, Some("X-Timestamp"), Some("timestamp"))
                .validate()
                .unwrap_err()
                .contains("one place")
        );
    }

    #[test]
    fn settings_refuse_names_that_would_not_survive_the_wire() {
        let e = |s: SignatureSettings| s.validate().unwrap_err();
        assert!(e(with(Some("X Signature"), None, None, None)).contains("header name is required for the signature"));
        assert!(
            e(with(None, Some("sig nature"), None, None))
                .contains("query parameter name is required for the signature")
        );
        assert!(
            e(with(Some("X-Signature"), None, Some("X Timestamp"), None))
                .contains("header name is required for the timestamp")
        );
        assert!(
            e(with(None, Some("signature"), None, Some("time stamp")))
                .contains("query parameter name is required for the timestamp")
        );
    }

    #[test]
    fn settings_refuse_a_recipe_with_nothing_to_sign_or_nothing_to_sign_it_with() {
        let no_algorithm = SignatureSettings::of(
            None,
            Some(template("{path}")),
            Some(SignatureEncoding::Hex),
            Some("X-Sig".into()),
            None,
            None,
            None,
        );
        assert!(no_algorithm.validate().unwrap_err().contains("algorithm is required"));
        let no_template = SignatureSettings::of(
            Some(SignatureAlgorithm::HmacSha256),
            None,
            Some(SignatureEncoding::Hex),
            Some("X-Sig".into()),
            None,
            None,
            None,
        );
        assert!(no_template.validate().unwrap_err().contains("recipe is required"));
    }

    #[test]
    fn settings_treat_a_blank_field_as_absent_and_default_the_encoding() {
        let s = with(Some("X-Signature"), Some("   "), Some("  "), None);
        assert!(s.signature_parameter.is_none() && s.timestamp_header.is_none());
        assert!(!s.signature_in_query() && !s.timestamp_in_query());
        assert!(s.validate().is_ok());
        let d = SignatureSettings::new(
            SignatureAlgorithm::HmacSha256,
            template("{path}"),
            None,
            None,
            Some("signature".into()),
            None,
            None,
        );
        assert_eq!(d.encoding, SignatureEncoding::Hex);
        assert!(d.signature_in_query());
    }

    // --- SignatureTemplateTest ---

    fn parts<'a>(method: &'a str, path: &'a str, query: &'a str, timestamp: i64) -> Parts<'a> {
        Parts { method, path, query, body: "", timestamp }
    }

    #[test]
    fn templates_replace_each_placeholder_and_copy_the_rest() {
        assert_eq!(
            template("{timestamp}{method}{path}{body}").expand(&parts("GET", "/v2/accounts", "", 1_700_000_000)),
            "1700000000GET/v2/accounts"
        );
        assert_eq!(
            template("{method}\n{path}\n{query}").expand(&parts("POST", "/order", "a=1&b=2", 0)),
            "POST\n/order\na=1&b=2"
        );
        assert_eq!(template("$1{method}").expand(&parts("GET", "/", "", 0)), "$1GET");
    }

    #[test]
    fn templates_count_milliseconds_only_when_asked() {
        assert!(!template("{timestamp}{path}").millis());
        assert!(template(&format!("{TIMESTAMP_MILLIS}{{path}}")).millis());
    }

    #[test]
    fn templates_refuse_what_nothing_would_fill_in() {
        assert!(SignatureTemplate::new("{nonce}{path}").unwrap_err().contains("{nonce}"));
        assert!(SignatureTemplate::new("  ").is_err());
        assert!(SignatureTemplate::new(&"x".repeat(MAX_TEMPLATE_LENGTH + 1)).is_err());
    }
}
