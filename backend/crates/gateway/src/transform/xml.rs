//! XML restated as JSON (`XmlToJson.java`), with a small hardened reader of its own.
//!
//! The mapping is mechanical: attributes become `@name`, text beside structure becomes `#text`, an
//! element with neither is its text, a repeated element is an array, every value stays a string,
//! and namespace prefixes are dropped. No DTD is read and no entity beyond the five predefined ones
//! and character references is expanded, so neither XXE nor entity expansion is possible.

use encoding_rs::Encoding;
use serde_json::{Map, Value};

use super::array_paths::ArrayPaths;
use crate::media::MediaType;

pub const ATTRIBUTE_PREFIX: &str = "@";
pub const TEXT_KEY: &str = "#text";
const MAX_DEPTH: usize = 100;
const MAX_NODES: usize = 200_000;

const PARSE_FAILED: &str = "XML document could not be parsed";

pub fn handles(content_type: &MediaType) -> bool {
    content_type.compatible_with(&MediaType::of("application", "xml"))
        || content_type.compatible_with(&MediaType::of("text", "xml"))
        || content_type.subtype.ends_with("+xml")
}

pub fn read(body: &[u8], content_type: &MediaType, arrays: &ArrayPaths) -> Result<Value, String> {
    let text = decode(body, content_type.charset().as_deref()).ok_or_else(|| PARSE_FAILED.to_string())?;
    let mut reader = Reader { src: text.as_bytes(), text: &text, pos: 0, nodes: 0 };
    reader.prologue()?;
    if !reader.at(b"<") || reader.peek(1).is_none_or(|c| !is_name_start(c)) {
        return Err(if reader.pos >= reader.src.len() {
            "XML document has no root element".into()
        } else {
            PARSE_FAILED.into()
        });
    }
    let (root, value) = reader.element("", arrays, 1)?;
    let mut document = Map::new();
    document.insert(root, value);
    Ok(Value::Object(document))
}

/// The declared charset when there is one; else the byte-order mark; else the XML declaration.
fn decode(body: &[u8], declared: Option<&str>) -> Option<String> {
    let encoding = match declared.and_then(|c| Encoding::for_label(c.trim().as_bytes())) {
        Some(e) => e,
        None => match Encoding::for_bom(body) {
            Some((e, _)) => e,
            None => declaration_encoding(body).unwrap_or(encoding_rs::UTF_8),
        },
    };
    let (text, _, malformed) = encoding.decode(body);
    if malformed {
        return None;
    }
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn declaration_encoding(body: &[u8]) -> Option<&'static Encoding> {
    let head = &body[..body.len().min(200)];
    if !head.starts_with(b"<?xml") {
        return None;
    }
    let end = head.windows(2).position(|w| w == b"?>")?;
    let declaration = std::str::from_utf8(&head[..end]).ok()?;
    let at = declaration.find("encoding")?;
    let rest = declaration[at + 8..].trim_start().strip_prefix('=')?.trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let value = &rest[1..rest[1..].find(quote)? + 1];
    Encoding::for_label(value.as_bytes())
}

fn is_name_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c == b':' || c >= 0x80
}

fn is_name_char(c: u8) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == b'-' || c == b'.'
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

struct Reader<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
    nodes: usize,
}

impl<'a> Reader<'a> {
    fn at(&self, s: &[u8]) -> bool {
        self.src[self.pos..].starts_with(s)
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.src.get(self.pos + offset).copied()
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len() && matches!(self.src[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
            self.pos += 1;
        }
    }

    fn skip_past(&mut self, end: &[u8]) -> Result<(), String> {
        match self.src[self.pos..].windows(end.len()).position(|w| w == end) {
            Some(i) => {
                self.pos += i + end.len();
                Ok(())
            }
            None => Err(PARSE_FAILED.into()),
        }
    }

    fn prologue(&mut self) -> Result<(), String> {
        loop {
            self.skip_ws();
            if self.at(b"<?") {
                self.skip_past(b"?>")?;
            } else if self.at(b"<!--") {
                self.skip_past(b"-->")?;
            } else if self.at(b"<!DOCTYPE") {
                self.skip_doctype()?;
            } else {
                return Ok(());
            }
        }
    }

    /// Steps over a DOCTYPE, internal subset included, without reading a declaration in it.
    fn skip_doctype(&mut self) -> Result<(), String> {
        let mut quote: Option<u8> = None;
        let mut bracket = 0usize;
        while self.pos < self.src.len() {
            let c = self.src[self.pos];
            self.pos += 1;
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None => match c {
                    b'"' | b'\'' => quote = Some(c),
                    b'[' => bracket += 1,
                    b']' => bracket = bracket.saturating_sub(1),
                    b'>' if bracket == 0 => return Ok(()),
                    _ => {}
                },
            }
        }
        Err(PARSE_FAILED.into())
    }

    fn name(&mut self) -> Result<&'a str, String> {
        let start = self.pos;
        if self.peek(0).is_none_or(|c| !is_name_start(c)) {
            return Err(PARSE_FAILED.into());
        }
        while self.pos < self.src.len() && is_name_char(self.src[self.pos]) {
            self.pos += 1;
        }
        Ok(&self.text[start..self.pos])
    }

    /// Reads from `<name` to its end tag; returns the element's local name and value.
    fn element(&mut self, parent: &str, arrays: &ArrayPaths, depth: usize) -> Result<(String, Value), String> {
        if depth > MAX_DEPTH {
            return Err(format!("XML document nests deeper than {MAX_DEPTH} elements"));
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(format!("XML document holds more than {MAX_NODES} elements"));
        }
        self.pos += 1; // '<'
        let qname = self.name()?;
        let name = local(qname).to_string();
        let path = if parent.is_empty() { name.clone() } else { format!("{parent}.{name}") };
        let mut content = Map::new();
        let mut seen_attributes: Vec<&str> = Vec::new();
        loop {
            let had_space = matches!(self.peek(0), Some(b' ' | b'\t' | b'\r' | b'\n'));
            self.skip_ws();
            match self.peek(0) {
                Some(b'/') => {
                    if self.peek(1) != Some(b'>') {
                        return Err(PARSE_FAILED.into());
                    }
                    self.pos += 2;
                    return Ok((name, finish(content, String::new())));
                }
                Some(b'>') => {
                    self.pos += 1;
                    break;
                }
                Some(_) if had_space => {
                    let attribute = self.name()?;
                    if seen_attributes.contains(&attribute) {
                        return Err(PARSE_FAILED.into());
                    }
                    seen_attributes.push(attribute);
                    self.skip_ws();
                    if self.peek(0) != Some(b'=') {
                        return Err(PARSE_FAILED.into());
                    }
                    self.pos += 1;
                    self.skip_ws();
                    let quote = self.peek(0).filter(|q| *q == b'"' || *q == b'\'').ok_or(PARSE_FAILED)?;
                    self.pos += 1;
                    let start = self.pos;
                    while self.pos < self.src.len() && self.src[self.pos] != quote {
                        if self.src[self.pos] == b'<' {
                            return Err(PARSE_FAILED.into());
                        }
                        self.pos += 1;
                    }
                    if self.pos >= self.src.len() {
                        return Err(PARSE_FAILED.into());
                    }
                    let raw = &self.text[start..self.pos];
                    self.pos += 1;
                    if attribute == "xmlns" || attribute.starts_with("xmlns:") {
                        continue;
                    }
                    let value = unescape(raw, true)?;
                    content.insert(format!("{ATTRIBUTE_PREFIX}{}", local(attribute)), Value::String(value));
                }
                _ => return Err(PARSE_FAILED.into()),
            }
        }

        let mut text = String::new();
        loop {
            if self.pos >= self.src.len() {
                return Err(PARSE_FAILED.into());
            }
            if self.at(b"</") {
                self.pos += 2;
                let end = self.name()?;
                if end != qname {
                    return Err(PARSE_FAILED.into());
                }
                self.skip_ws();
                if self.peek(0) != Some(b'>') {
                    return Err(PARSE_FAILED.into());
                }
                self.pos += 1;
                return Ok((name, finish(content, text)));
            }
            if self.at(b"<!--") {
                self.skip_past(b"-->")?;
            } else if self.at(b"<![CDATA[") {
                self.pos += 9;
                let start = self.pos;
                self.skip_past(b"]]>")?;
                text.push_str(&self.text[start..self.pos - 3]);
            } else if self.at(b"<?") {
                self.skip_past(b"?>")?;
            } else if self.at(b"<!") {
                return Err(PARSE_FAILED.into());
            } else if self.at(b"<") {
                let (child, value) = self.element(&path, arrays, depth + 1)?;
                let forced = arrays.forces_array(&format!("{path}.{child}"));
                add(&mut content, child, value, forced);
            } else {
                let start = self.pos;
                while self.pos < self.src.len() && self.src[self.pos] != b'<' {
                    self.pos += 1;
                }
                text.push_str(&unescape(&self.text[start..self.pos], false)?);
            }
        }
    }
}

fn finish(mut content: Map<String, Value>, text: String) -> Value {
    let value = text.trim();
    if content.is_empty() {
        return Value::String(value.to_string());
    }
    if !value.is_empty() {
        content.insert(TEXT_KEY.into(), Value::String(value.to_string()));
    }
    Value::Object(content)
}

fn add(content: &mut Map<String, Value>, name: String, child: Value, forced: bool) {
    match content.get_mut(&name) {
        None => {
            content.insert(name, if forced { Value::Array(vec![child]) } else { child });
        }
        Some(Value::Array(list)) => list.push(child),
        Some(existing) => {
            let first = existing.take();
            *existing = Value::Array(vec![first, child]);
        }
    }
}

/// Expands the predefined entities and character references; any other reference is refused,
/// because nothing here reads the DTD that would define it.
fn unescape(raw: &str, attribute: bool) -> Result<String, String> {
    let raw = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.as_str();
    while let Some(at) = rest.find('&') {
        push_normalised(&mut out, &rest[..at], attribute);
        let tail = &rest[at + 1..];
        let end = tail.find(';').ok_or(PARSE_FAILED)?;
        let entity = &tail[..end];
        let expanded = match entity {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "apos" => '\'',
            "quot" => '"',
            _ if entity.starts_with("#x") => {
                u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32).ok_or(PARSE_FAILED)?
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32).ok_or(PARSE_FAILED)?
            }
            _ => return Err(PARSE_FAILED.into()),
        };
        out.push(expanded);
        rest = &tail[end + 1..];
    }
    push_normalised(&mut out, rest, attribute);
    Ok(out)
}

fn push_normalised(out: &mut String, text: &str, attribute: bool) {
    if attribute {
        out.extend(text.chars().map(|c| if matches!(c, '\t' | '\n') { ' ' } else { c }));
    } else {
        out.push_str(text);
    }
}
