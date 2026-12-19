//! Restating a response as JSON (`io.janus.gateway.transform`). A conversion is never a way for a
//! request to fail: every refusal returns the upstream's own bytes with the reason in
//! `X-Janus-Transform`.

pub mod array_paths;
pub mod xml;

use axum::http::{HeaderMap, header};
use bytes::Bytes;
use encoding_rs::Encoding;
use serde_json::{Map, Value};

pub use array_paths::ArrayPaths;

use crate::media::{self, MediaType};
use crate::util::{form_decode_bytes, read_json};

/// What normalising produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub body: Bytes,
    /// Whether `body` is the JSON restatement rather than the original bytes.
    pub converted: bool,
    /// For `X-Janus-Transform`, or `None` when there was nothing to say.
    pub note: Option<String>,
}

impl Outcome {
    fn unchanged(body: Bytes) -> Self {
        Self { body, converted: false, note: None }
    }

    fn declined(body: Bytes, reason: &str) -> Self {
        Self { body, converted: false, note: Some(format!("none ({reason})")) }
    }
}

#[derive(Debug, Clone, Copy)]
enum Transformer {
    Xml,
    Form,
    Ndjson,
}

impl Transformer {
    fn name(self) -> &'static str {
        match self {
            Self::Xml => "xml",
            Self::Form => "form",
            Self::Ndjson => "ndjson",
        }
    }

    fn handles(self, t: &MediaType) -> bool {
        match self {
            Self::Xml => xml::handles(t),
            Self::Form => t.compatible_with(&MediaType::of("application", "x-www-form-urlencoded")),
            Self::Ndjson => {
                t.kind == "application"
                    && matches!(t.subtype.as_str(), "x-ndjson" | "ndjson" | "jsonl" | "x-jsonlines" | "x-ldjson")
            }
        }
    }

    fn read(self, body: &[u8], t: &MediaType, arrays: &ArrayPaths) -> Result<Value, String> {
        match self {
            Self::Xml => xml::read(body, t, arrays),
            Self::Form => form(body, t, arrays),
            Self::Ndjson => ndjson(body, t),
        }
    }
}

fn charset(t: &MediaType) -> &'static Encoding {
    t.charset().and_then(|c| Encoding::for_label(c.trim().as_bytes())).unwrap_or(encoding_rs::UTF_8)
}

fn form(body: &[u8], t: &MediaType, arrays: &ArrayPaths) -> Result<Value, String> {
    let encoding = charset(t);
    let (text, _, _) = encoding.decode(body);
    let decode = |s: &str| -> Result<String, String> {
        let bytes =
            form_decode_bytes(s).map_err(|_| "Form body holds an invalid percent-encoded sequence".to_string())?;
        Ok(encoding.decode_without_bom_handling(&bytes).0.into_owned())
    };
    let mut content = Map::new();
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = match pair.split_once('=') {
            Some((n, v)) => (decode(n)?, decode(v)?),
            None => (decode(pair)?, String::new()),
        };
        let forced = arrays.forces_array(&name);
        match content.get_mut(&name) {
            None => {
                let value = Value::String(value);
                content.insert(name, if forced { Value::Array(vec![value]) } else { value });
            }
            Some(Value::Array(list)) => list.push(Value::String(value)),
            Some(existing) => {
                let first = existing.take();
                *existing = Value::Array(vec![first, Value::String(value)]);
            }
        }
    }
    Ok(Value::Object(content))
}

/// Java's `\R`: every line break, `\r\n` counted once; trailing empty lines dropped as
/// `String.split` drops them.
fn lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(c, '\n' | '\u{0b}' | '\u{0c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            lines.push(&text[start..i]);
            let mut next = i + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|(_, n)| *n == '\n') {
                chars.next();
                next += 1;
            }
            start = next;
        }
    }
    lines.push(&text[start..]);
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

fn ndjson(body: &[u8], t: &MediaType) -> Result<Value, String> {
    let (text, _, _) = charset(t).decode(body);
    let mut records = Vec::new();
    for (index, line) in lines(&text).into_iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record = read_json(line.as_bytes())
            .ok_or_else(|| format!("Line {} of the NDJSON body is not valid JSON", index + 1))?;
        records.push(record);
    }
    Ok(Value::Array(records))
}

const TRANSFORMERS: [Transformer; 3] = [Transformer::Xml, Transformer::Form, Transformer::Ndjson];

#[derive(Debug, Clone)]
pub struct JsonNormalizer {
    pub enabled: bool,
    pub max_bytes: usize,
}

impl JsonNormalizer {
    pub fn new(enabled: bool, max_bytes: usize) -> Self {
        Self { enabled, max_bytes }
    }

    pub fn normalize(&self, body: Bytes, response: &HeaderMap, request: &HeaderMap, arrays: &ArrayPaths) -> Outcome {
        if !self.enabled || body.is_empty() {
            return Outcome::unchanged(body);
        }
        if let Some(encoding) = response.get(header::CONTENT_ENCODING) {
            let encoding = String::from_utf8_lossy(encoding.as_bytes()).trim().to_string();
            if !encoding.eq_ignore_ascii_case("identity") {
                return Outcome::declined(body, &format!("body is {encoding}"));
            }
        }
        let Ok(Some(content_type)) = media::content_type(response) else {
            return Outcome::declined(body, "no content type");
        };
        if content_type.is_json() || client_prefers_original(request, &content_type) {
            return Outcome::unchanged(body);
        }
        let Some(transformer) = TRANSFORMERS.into_iter().find(|t| t.handles(&content_type)) else {
            return Outcome::declined(body, &format!("no converter for {content_type}"));
        };
        if body.len() > self.max_bytes {
            return Outcome::declined(body, &format!("body over {} bytes", self.max_bytes));
        }
        match transformer.read(&body, &content_type, arrays) {
            Ok(model) => match serde_json::to_vec(&model) {
                Ok(json) => Outcome {
                    body: Bytes::from(json),
                    converted: true,
                    note: Some(format!("{}->json", transformer.name())),
                },
                Err(_) => Outcome::declined(body, "converted document could not be written as JSON"),
            },
            Err(reason) => Outcome::declined(body, &reason),
        }
    }
}

/// Whether the caller named the upstream's format and not JSON. A wildcard names nothing.
fn client_prefers_original(request: &HeaderMap, content_type: &MediaType) -> bool {
    let Ok(accepted) = media::accept(request) else { return false };
    let mut names_original = false;
    let mut names_json = false;
    for t in accepted {
        if t.is_wildcard_type() || t.is_wildcard_subtype() {
            continue;
        }
        if t.compatible_with(content_type) {
            names_original = true;
        }
        if t.is_json() {
            names_json = true;
        }
    }
    names_original && !names_json
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn normalizer() -> JsonNormalizer {
        JsonNormalizer::new(true, 2_097_152)
    }

    fn responded(t: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_str(t).unwrap());
        h
    }

    fn asked(accept: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(a) = accept {
            h.insert(header::ACCEPT, HeaderValue::from_str(a).unwrap());
        }
        h
    }

    fn convert_with(body: &str, t: &str, arrays: &ArrayPaths, request: &HeaderMap) -> Outcome {
        normalizer().normalize(Bytes::from(body.to_string()), &responded(t), request, arrays)
    }

    fn convert(body: &str, t: &str) -> Outcome {
        convert_with(body, t, &ArrayPaths::none(), &asked(None))
    }

    fn text(o: &Outcome) -> String {
        String::from_utf8(o.body.to_vec()).unwrap()
    }

    const XML: &str = "application/xml";

    #[test]
    fn restates_xml_mechanically() {
        let o = convert("<MediaContainer size=\"6\" title1=\"Plex Library\"/>", XML);
        assert!(o.converted);
        assert_eq!(o.note.as_deref(), Some("xml->json"));
        assert_eq!(text(&o), "{\"MediaContainer\":{\"@size\":\"6\",\"@title1\":\"Plex Library\"}}");
        assert_eq!(
            text(&convert(
                "<MediaContainer><Directory key=\"4\"><Location path=\"/movies\"/></Directory></MediaContainer>",
                XML
            )),
            "{\"MediaContainer\":{\"Directory\":{\"@key\":\"4\",\"Location\":{\"@path\":\"/movies\"}}}}"
        );
        assert_eq!(
            text(&convert("<MediaContainer><Directory key=\"4\"/><Directory key=\"6\"/></MediaContainer>", XML)),
            "{\"MediaContainer\":{\"Directory\":[{\"@key\":\"4\"},{\"@key\":\"6\"}]}}"
        );
        assert_eq!(text(&convert("<root><path>/movies</path></root>", XML)), "{\"root\":{\"path\":\"/movies\"}}");
        assert_eq!(
            text(&convert("<root><title lang=\"fr\">Films</title></root>", XML)),
            "{\"root\":{\"title\":{\"@lang\":\"fr\",\"#text\":\"Films\"}}}"
        );
        assert_eq!(
            text(&convert("<root id=\"0123\" size=\"6\" on=\"true\"/>", XML)),
            "{\"root\":{\"@id\":\"0123\",\"@size\":\"6\",\"@on\":\"true\"}}"
        );
        let soap = "<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body><Result>ok</Result></soap:Body></soap:Envelope>";
        assert_eq!(text(&convert(soap, "application/soap+xml")), "{\"Envelope\":{\"Body\":{\"Result\":\"ok\"}}}");
        let feed = convert("<rss version=\"2.0\"><channel><title>Feed</title></channel></rss>", "application/rss+xml");
        assert!(feed.converted);
        assert_eq!(text(&feed), "{\"rss\":{\"@version\":\"2.0\",\"channel\":{\"title\":\"Feed\"}}}");
        assert_eq!(text(&convert("<r>a &amp; b <![CDATA[<c>]]> &#233;</r>", XML)), "{\"r\":\"a & b <c> é\"}");
        assert_eq!(text(&convert("<root/>", XML)), "{\"root\":\"\"}");
    }

    #[test]
    fn keeps_declared_elements_arrays() {
        let arrays = ArrayPaths::parse(Some("MediaContainer.Directory"));
        let one = convert_with("<MediaContainer><Directory key=\"4\"/></MediaContainer>", XML, &arrays, &asked(None));
        let two = convert_with(
            "<MediaContainer><Directory key=\"4\"/><Directory key=\"6\"/></MediaContainer>",
            XML,
            &arrays,
            &asked(None),
        );
        assert_eq!(text(&one), "{\"MediaContainer\":{\"Directory\":[{\"@key\":\"4\"}]}}");
        assert_eq!(text(&two), "{\"MediaContainer\":{\"Directory\":[{\"@key\":\"4\"},{\"@key\":\"6\"}]}}");
        let bare = convert_with(
            "<MediaContainer><Directory><Location path=\"/movies\"/></Directory></MediaContainer>",
            XML,
            &ArrayPaths::parse(Some("Directory, Location")),
            &asked(None),
        );
        assert_eq!(text(&bare), "{\"MediaContainer\":{\"Directory\":[{\"Location\":[{\"@path\":\"/movies\"}]}]}}");
    }

    #[test]
    fn refuses_entities_and_malformed_documents_by_returning_the_original() {
        let attack =
            "<?xml version=\"1.0\"?><!DOCTYPE root [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]><root>&xxe;</root>";
        let o = convert(attack, XML);
        assert!(!o.converted);
        assert_eq!(text(&o), attack);
        assert!(o.note.unwrap().starts_with("none ("));
        let broken = "<MediaContainer><Directory></MediaContainer>";
        let o = convert(broken, XML);
        assert!(!o.converted);
        assert_eq!(text(&o), broken);
        assert!(o.note.unwrap().contains("XML document could not be parsed"));
        let deep = format!("{}{}", "<a>".repeat(101), "</a>".repeat(101));
        assert!(convert(&deep, XML).note.unwrap().contains("deeper than 100"));
    }

    #[test]
    fn reads_forms_and_ndjson() {
        let form = "application/x-www-form-urlencoded";
        let o = convert("oauth_token=abc&expires=3600&empty", form);
        assert_eq!(o.note.as_deref(), Some("form->json"));
        assert_eq!(text(&o), "{\"oauth_token\":\"abc\",\"expires\":\"3600\",\"empty\":\"\"}");
        let o = convert("scope=read+write&id=a%2Cb&id=c", form);
        assert_eq!(text(&o), "{\"scope\":\"read write\",\"id\":[\"a,b\",\"c\"]}");
        let o = convert("{\"a\":1}\n{\"a\":2}\n", "application/x-ndjson");
        assert_eq!(o.note.as_deref(), Some("ndjson->json"));
        assert_eq!(text(&o), "[{\"a\":1},{\"a\":2}]");
        let bad = "{\"a\":1}\nnot json\n";
        let o = convert(bad, "application/x-ndjson");
        assert!(!o.converted);
        assert_eq!(text(&o), bad);
        assert!(o.note.unwrap().contains("Line 2"));
    }

    #[test]
    fn leaves_alone_what_it_should() {
        let o = convert("{ \"already\":  \"json\" }", "application/json");
        assert!(!o.converted && o.note.is_none());
        assert_eq!(text(&o), "{ \"already\":  \"json\" }");
        assert!(convert("<html></html>", "text/html").note.unwrap().contains("no converter for text/html"));
        let mut gz = responded(XML);
        gz.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        let o = normalizer().normalize(Bytes::from_static(b"<root/>"), &gz, &asked(None), &ArrayPaths::none());
        assert_eq!(o.note.as_deref(), Some("none (body is gzip)"));
        let small = JsonNormalizer::new(true, 16);
        let o = small.normalize(
            Bytes::from_static(b"<root><a>aaaaaaaaaaaaaaaaaaaa</a></root>"),
            &responded(XML),
            &asked(None),
            &ArrayPaths::none(),
        );
        assert_eq!(o.note.as_deref(), Some("none (body over 16 bytes)"));
        let off = JsonNormalizer::new(false, 2_097_152);
        let o = off.normalize(Bytes::from_static(b"<root/>"), &responded(XML), &asked(None), &ArrayPaths::none());
        assert!(!o.converted);
    }

    #[test]
    fn follows_what_the_caller_asked_for() {
        let none = ArrayPaths::none();
        let o = convert_with("<root/>", XML, &none, &asked(Some("application/xml")));
        assert!(!o.converted && o.note.is_none());
        assert!(convert_with("<root/>", XML, &none, &asked(Some("application/xml, application/json"))).converted);
        assert!(convert_with("<root/>", XML, &none, &asked(Some("*/*"))).converted);
        assert!(convert_with("<root/>", XML, &none, &asked(Some("not a media type"))).converted);
    }
}
