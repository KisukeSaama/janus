//! Media types read the way Spring's `MimeTypeUtils` reads them: strictly, so a value nobody could
//! parse is reported as unparseable rather than guessed at, and compared with `isCompatibleWith` and
//! `includes` semantics.

use axum::http::{HeaderMap, header};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaType {
    pub kind: String,
    pub subtype: String,
    pub params: Vec<(String, String)>,
}

fn is_tchar(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

fn token(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_tchar)
}

/// Splits on `separator` outside double quotes.
fn split_unquoted(value: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut start = 0;
    for (i, c) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            c if c == separator && !quoted => {
                parts.push(&value[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

impl MediaType {
    pub fn parse(value: &str) -> Result<Self, String> {
        let value = value.trim();
        if value.is_empty() {
            return Err("'mimeType' must not be empty".into());
        }
        let mut pieces = split_unquoted(value, ';').into_iter();
        let mut full = pieces.next().unwrap_or("").trim().to_string();
        if full == "*" {
            full = "*/*".into();
        }
        let Some((kind, subtype)) = full.split_once('/') else {
            return Err(format!("Invalid mime type \"{value}\": does not contain '/'"));
        };
        if kind.is_empty() || subtype.is_empty() || !token(kind) || !token(subtype) {
            return Err(format!("Invalid mime type \"{value}\""));
        }
        if kind == "*" && subtype != "*" {
            return Err(format!("Invalid mime type \"{value}\": wildcard type is legal only in '*/*'"));
        }
        let mut params = Vec::new();
        for parameter in pieces {
            let parameter = parameter.trim();
            if parameter.is_empty() {
                continue;
            }
            if let Some((name, val)) = parameter.split_once('=') {
                let name = name.trim();
                let val = val.trim();
                let quoted = val.len() >= 2 && val.starts_with('"') && val.ends_with('"');
                if !token(name) || (!quoted && !token(val)) {
                    return Err(format!("Invalid mime type \"{value}\""));
                }
                params.push((name.to_ascii_lowercase(), val.to_string()));
            }
        }
        Ok(Self { kind: kind.to_ascii_lowercase(), subtype: subtype.to_ascii_lowercase(), params })
    }

    /// A comma-separated list, as an `Accept` header carries.
    pub fn parse_list(value: &str) -> Result<Vec<Self>, String> {
        split_unquoted(value, ',').into_iter().filter(|p| !p.trim().is_empty()).map(Self::parse).collect()
    }

    pub fn of(kind: &str, subtype: &str) -> Self {
        Self { kind: kind.into(), subtype: subtype.into(), params: Vec::new() }
    }

    pub fn param(&self, name: &str) -> Option<String> {
        self.params.iter().find(|(n, _)| n == name).map(|(_, v)| v.trim_matches('"').to_string())
    }

    pub fn charset(&self) -> Option<String> {
        self.param("charset")
    }

    pub fn is_wildcard_type(&self) -> bool {
        self.kind == "*"
    }

    pub fn is_wildcard_subtype(&self) -> bool {
        self.subtype == "*" || self.subtype.starts_with("*+")
    }

    fn suffix(&self) -> Option<&str> {
        self.subtype.rfind('+').map(|i| &self.subtype[i + 1..])
    }

    /// `MimeType.isCompatibleWith`.
    pub fn compatible_with(&self, other: &MediaType) -> bool {
        if self.is_wildcard_type() || other.is_wildcard_type() {
            return true;
        }
        if self.kind != other.kind {
            return false;
        }
        if self.subtype == other.subtype {
            return true;
        }
        if self.is_wildcard_subtype() || other.is_wildcard_subtype() {
            if self.subtype == "*" || other.subtype == "*" {
                return true;
            }
            if self.is_wildcard_subtype()
                && let Some(this_suffix) = self.suffix()
            {
                return this_suffix == other.subtype || Some(this_suffix) == other.suffix();
            }
            if other.is_wildcard_subtype()
                && let Some(other_suffix) = other.suffix()
            {
                return self.subtype == other_suffix || Some(other_suffix) == self.suffix();
            }
        }
        false
    }

    /// `MimeType.includes`: whether this (possibly wildcard) type covers `other`.
    pub fn includes(&self, other: &MediaType) -> bool {
        if self.is_wildcard_type() {
            return true;
        }
        if self.kind != other.kind {
            return false;
        }
        if self.subtype == other.subtype {
            return true;
        }
        if self.is_wildcard_subtype() {
            let Some(plus) = self.subtype.rfind('+') else { return true };
            if let Some(other_plus) = other.subtype.rfind('+') {
                let this_base = &self.subtype[..plus];
                return this_base == "*" && self.subtype[plus + 1..] == other.subtype[other_plus + 1..];
            }
        }
        false
    }

    pub fn is_json(&self) -> bool {
        self.compatible_with(&Self::of("application", "json")) || self.subtype.ends_with("+json")
    }

    pub fn essence(&self) -> String {
        format!("{}/{}", self.kind, self.subtype)
    }
}

impl std::fmt::Display for MediaType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.kind, self.subtype)?;
        for (name, value) in &self.params {
            write!(f, ";{name}={value}")?;
        }
        Ok(())
    }
}

/// The first `Content-Type`: `Ok(None)` when absent or empty, `Err` when nothing could parse it.
pub fn content_type(headers: &HeaderMap) -> Result<Option<MediaType>, String> {
    match headers.get(header::CONTENT_TYPE) {
        None => Ok(None),
        Some(value) => {
            let text = value.to_str().map_err(|_| "unreadable".to_string())?;
            if text.is_empty() { Ok(None) } else { MediaType::parse(text).map(Some) }
        }
    }
}

/// Every `Accept` value, parsed; `Err` when any of them cannot be.
pub fn accept(headers: &HeaderMap) -> Result<Vec<MediaType>, String> {
    let mut all = Vec::new();
    for value in headers.get_all(header::ACCEPT) {
        let text = value.to_str().map_err(|_| "unreadable".to_string())?;
        all.extend(MediaType::parse_list(text)?);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(v: &str) -> MediaType {
        MediaType::parse(v).unwrap()
    }

    #[test]
    fn parses_like_spring() {
        let t = m("Application/JSON; charset=\"UTF-8\"");
        assert_eq!(t.essence(), "application/json");
        assert_eq!(t.charset().as_deref(), Some("UTF-8"));
        assert!(MediaType::parse("not a type").is_err());
        assert!(MediaType::parse("text").is_err());
        assert!(MediaType::parse("*/json").is_err());
        assert_eq!(m("*").essence(), "*/*");
        assert_eq!(MediaType::parse_list("text/html, application/xml;q=0.9").unwrap().len(), 2);
    }

    #[test]
    fn compares_like_spring() {
        assert!(m("application/json").compatible_with(&m("application/json;charset=utf-8")));
        assert!(m("application/*+xml").compatible_with(&m("application/soap+xml")));
        assert!(!m("application/xml").compatible_with(&m("application/soap+xml")));
        assert!(m("*/*").compatible_with(&m("text/plain")));
        assert!(m("text/event-stream").includes(&m("text/event-stream")));
        assert!(!m("text/event-stream").includes(&m("text/*")));
        assert!(m("application/vnd.github+json").is_json());
    }
}
