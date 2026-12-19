//! Reading what an assistant passed: the helpers `McpTools` used (`uuid`, `string`, `integer`),
//! the conversion of an argument map into a request record (Jackson's `convertValue`, with its
//! default coercions), and Bean Validation with McpTools' wording.

use std::collections::HashMap;

use regex::Regex;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::ToolFailure;

/// `McpTools.ToolError`.
pub fn refuse(message: impl Into<String>) -> ToolFailure {
    ToolFailure::Message(message.into())
}

/// `McpTools.uuid`.
pub fn uuid(args: &Map<String, Value>, name: &str) -> Result<Uuid, ToolFailure> {
    let value = match args.get(name) {
        None | Some(Value::Null) => return Err(refuse(format!("'{name}' is required"))),
        Some(v) => text_of(v),
    };
    Uuid::parse_str(value.trim())
        .ok()
        .filter(|_| is_java_uuid(value.trim()))
        .ok_or_else(|| refuse(format!("'{name}' must be a UUID")))
}

/// `UUID.fromString` accepts the hyphenated form only; `Uuid::parse_str` also takes the simple
/// and braced forms.
fn is_java_uuid(value: &str) -> bool {
    value.split('-').count() == 5
}

/// `McpTools.string`: `toString()` of whatever was passed.
pub fn string(args: &Map<String, Value>, name: &str, fallback: &str) -> String {
    match args.get(name) {
        None | Some(Value::Null) => fallback.to_string(),
        Some(v) => text_of(v),
    }
}

/// `McpTools.integer`.
pub fn integer(args: &Map<String, Value>, name: &str, fallback: i64) -> Result<i64, ToolFailure> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(fallback),
        Some(Value::Number(n)) => Ok(int_value(n)),
        Some(other) => text_of(other)
            .trim()
            .parse::<i32>()
            .map(i64::from)
            .map_err(|_| refuse(format!("'{name}' must be an integer"))),
    }
}

/// `Number.intValue()`: truncated towards zero, wrapped to 32 bits like Java.
fn int_value(n: &serde_json::Number) -> i64 {
    if let Some(i) = n.as_i64() {
        i64::from(i as i32)
    } else if let Some(u) = n.as_u64() {
        i64::from(u as i32)
    } else {
        i64::from(n.as_f64().unwrap_or(0.0) as i32)
    }
}

/// `Object.toString()` of a JSON value as Jackson read it into a map.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/* ── Request records ─────────────────────────────────────────────────── */

/// What a request record's component is, for conversion.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Str,
    /// `Integer`: absent or null is null.
    Int,
    /// `boolean`: absent or null cannot be read.
    Bool,
    /// `Boolean`.
    OptBool,
    Uuid,
    /// A Java enum, by constant name.
    Enum(&'static [&'static str]),
    /// `List<String>`.
    StrList,
}

/// One component of a request record, in declaration order.
pub type Spec = &'static [(&'static str, Kind)];

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Str(String),
    Int(i64),
    Bool(bool),
    Uuid(Uuid),
    List(Vec<String>),
}

/// A converted request: every component of its spec, null where nothing was given.
#[derive(Debug, Clone, Default)]
pub struct Fields(HashMap<&'static str, Val>);

impl Fields {
    pub fn str(&self, name: &str) -> Option<String> {
        match self.0.get(name) {
            Some(Val::Str(s)) => Some(s.clone()),
            _ => None,
        }
    }
    pub fn int(&self, name: &str) -> Option<i64> {
        match self.0.get(name) {
            Some(Val::Int(i)) => Some(*i),
            _ => None,
        }
    }
    pub fn bool(&self, name: &str) -> bool {
        self.opt_bool(name).unwrap_or(false)
    }
    pub fn opt_bool(&self, name: &str) -> Option<bool> {
        match self.0.get(name) {
            Some(Val::Bool(b)) => Some(*b),
            _ => None,
        }
    }
    pub fn uuid(&self, name: &str) -> Option<Uuid> {
        match self.0.get(name) {
            Some(Val::Uuid(u)) => Some(*u),
            _ => None,
        }
    }
    pub fn list(&self, name: &str) -> Option<Vec<String>> {
        match self.0.get(name) {
            Some(Val::List(l)) => Some(l.clone()),
            _ => None,
        }
    }
    pub fn set(&mut self, name: &'static str, value: Val) {
        self.0.insert(name, value);
    }
}

fn names(spec: Spec) -> String {
    format!("[{}]", spec.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "))
}

/// `McpTools.rejectUnknown`.
pub fn reject_unknown(args: &Map<String, Value>, spec: Spec) -> Result<(), ToolFailure> {
    let unknown: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|k| *k != "id" && !spec.iter().any(|(n, _)| n == k))
        .collect();
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(refuse(format!("Unknown argument(s) [{}]; accepted: {}", unknown.join(", "), names(spec))))
    }
}

/// `McpTools.withDefaults`: `putIfAbsent("enabled", true)`, which also replaces an explicit null.
pub fn with_defaults(args: &Map<String, Value>) -> Map<String, Value> {
    let mut filled = args.clone();
    if filled.get("enabled").is_none_or(Value::is_null) {
        filled.insert("enabled".into(), Value::Bool(true));
    }
    filled
}

/// `McpTools.patch`'s merge: the stored record as JSON, with what was passed laid over it.
pub fn merge(current: Value, args: &Map<String, Value>) -> Map<String, Value> {
    let mut merged = match current {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    for (key, value) in args {
        if key != "id" {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged
}

fn unusable(name: &str) -> ToolFailure {
    refuse(format!("Argument '{name}' is missing or has an unusable value"))
}

/// `mapper.convertValue(known, type)`, keeping only the record's components, with Jackson's
/// default coercions: scalars read as text, numeric text as numbers, `"true"` as a boolean.
pub fn convert(args: &Map<String, Value>, spec: Spec) -> Result<Fields, ToolFailure> {
    let mut fields = Fields::default();
    for (name, _) in spec {
        fields.set(name, Val::Null);
    }
    // Jackson reads the properties in the order they arrive; the first unreadable one is named.
    for (key, value) in args {
        let Some((name, kind)) = spec.iter().find(|(n, _)| n == key) else { continue };
        let converted = read(value, *kind).ok_or_else(|| unusable(name))?;
        fields.set(name, converted);
    }
    // A primitive that was never given, or given as null, cannot be read either.
    for (name, kind) in spec {
        if matches!(kind, Kind::Bool) && fields.0.get(name) == Some(&Val::Null) {
            return Err(unusable(name));
        }
    }
    Ok(fields)
}

fn read(value: &Value, kind: Kind) -> Option<Val> {
    if value.is_null() {
        return match kind {
            Kind::Bool => None,
            _ => Some(Val::Null),
        };
    }
    match kind {
        Kind::Str => match value {
            Value::String(s) => Some(Val::Str(s.clone())),
            Value::Number(_) | Value::Bool(_) => Some(Val::Str(value.to_string())),
            _ => None,
        },
        Kind::Int => read_int(value).map(Val::Int),
        Kind::Bool | Kind::OptBool => match value {
            Value::Bool(b) => Some(Val::Bool(*b)),
            Value::String(s) if s == "true" => Some(Val::Bool(true)),
            Value::String(s) if s == "false" => Some(Val::Bool(false)),
            _ => None,
        },
        Kind::Uuid => match value {
            Value::String(s) if is_java_uuid(s) => Uuid::parse_str(s).ok().map(Val::Uuid),
            _ => None,
        },
        Kind::Enum(allowed) => match value {
            Value::String(s) if allowed.contains(&s.as_str()) => Some(Val::Str(s.clone())),
            _ => None,
        },
        Kind::StrList => match value {
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::String(s) => out.push(s.clone()),
                        Value::Number(_) | Value::Bool(_) => out.push(item.to_string()),
                        // A null element stays null in Java; it then fails wherever it is used.
                        Value::Null => out.push(String::new()),
                        _ => return None,
                    }
                }
                Some(Val::List(out))
            }
            _ => None,
        },
    }
}

fn read_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i32::try_from(i).ok().map(i64::from)
            } else {
                let f = n.as_f64()?;
                (f.is_finite() && f >= f64::from(i32::MIN) && f <= f64::from(i32::MAX)).then(|| f.trunc() as i64)
            }
        }
        Value::String(s) => s.trim().parse::<i32>().ok().map(i64::from),
        _ => None,
    }
}

/* ── Bean Validation ─────────────────────────────────────────────────── */

/// Every violation, as `McpTools.request` reports them: `<path> <message>`, sorted, joined.
#[derive(Debug, Default)]
pub struct Violations(Vec<String>);

impl Violations {
    pub fn add(&mut self, path: &str, message: &str) -> &mut Self {
        self.0.push(format!("{path} {message}"));
        self
    }

    pub fn not_blank(&mut self, path: &str, value: Option<&str>) -> &mut Self {
        if !value.is_some_and(|v| !v.trim().is_empty()) {
            self.add(path, "must not be blank");
        }
        self
    }

    pub fn not_null<T>(&mut self, path: &str, value: &Option<T>) -> &mut Self {
        if value.is_none() {
            self.add(path, "must not be null");
        }
        self
    }

    /// `@Size(max)` on a string, in UTF-16 units.
    pub fn size(&mut self, path: &str, value: Option<&str>, max: usize) -> &mut Self {
        if value.is_some_and(|v| v.encode_utf16().count() > max) {
            self.add(path, &format!("size must be between 0 and {max}"));
        }
        self
    }

    /// `@Size(max)` on a list.
    pub fn count(&mut self, path: &str, value: Option<&[String]>, max: usize) -> &mut Self {
        if value.is_some_and(|v| v.len() > max) {
            self.add(path, &format!("size must be between 0 and {max}"));
        }
        self
    }

    /// `List<@Size(max) String>`: Hibernate names the element `<path>[i].<list element>`.
    pub fn each_size(&mut self, path: &str, value: Option<&[String]>, max: usize) -> &mut Self {
        for (i, item) in value.unwrap_or(&[]).iter().enumerate() {
            if item.encode_utf16().count() > max {
                self.add(&format!("{path}[{i}].<list element>"), &format!("size must be between 0 and {max}"));
            }
        }
        self
    }

    pub fn range(&mut self, path: &str, value: Option<i64>, min: i64, max: i64) -> &mut Self {
        if let Some(v) = value {
            if v < min {
                self.add(path, &format!("must be greater than or equal to {min}"));
            }
            if v > max {
                self.add(path, &format!("must be less than or equal to {max}"));
            }
        }
        self
    }

    /// `@Pattern(regexp, message)`: the whole value must match; null passes.
    pub fn pattern(&mut self, path: &str, value: Option<&str>, regex: &Regex, message: &str) -> &mut Self {
        if let Some(v) = value
            && !regex.find(v).is_some_and(|m| m.start() == 0 && m.end() == v.len())
        {
            self.add(path, message);
        }
        self
    }

    pub fn finish(mut self) -> Result<(), ToolFailure> {
        if self.0.is_empty() {
            return Ok(());
        }
        self.0.sort();
        Err(refuse(format!("Invalid arguments: {}", self.0.join("; "))))
    }
}

/// `[^\p{Cntrl}]*`, Java's ASCII control class.
pub const NO_CONTROL: &str = r"[^\x00-\x1F\x7F]*";
pub const NO_CONTROL_MESSAGE: &str = "must not contain control characters";

/// Whole-string match, as `String.matches` does.
pub fn matches(regex: &Regex, value: &str) -> bool {
    regex.find(value).is_some_and(|m| m.start() == 0 && m.end() == value.len())
}

/// `value == null || value.isBlank() ? null : value.trim()`.
pub fn blank_to_null(value: Option<&str>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty()).map(|v| v.trim().to_string())
}

pub fn has_text(value: Option<&str>) -> bool {
    value.is_some_and(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SPEC: Spec = &[("name", Kind::Str), ("enabled", Kind::Bool), ("limit", Kind::Int), ("kind", Kind::Enum(&["A"]))];

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn conversion_coerces_like_jackson() {
        let f = convert(&map(json!({"name": 5, "enabled": "true", "limit": "12"})), SPEC).unwrap();
        assert_eq!(f.str("name").as_deref(), Some("5"));
        assert!(f.bool("enabled"));
        assert_eq!(f.int("limit"), Some(12));
        let refused = convert(&map(json!({"enabled": true, "kind": "B"})), SPEC).unwrap_err();
        assert!(matches!(refused, ToolFailure::Message(m) if m.contains("'kind'")));
        assert!(convert(&map(json!({"name": "x"})), SPEC).is_err(), "a primitive cannot be absent");
    }

    #[test]
    fn helpers_read_like_mctools() {
        let args = map(json!({"id": " 00000000-0000-0000-0000-000000000001 ", "page": 2.7, "bad": "x"}));
        assert_eq!(uuid(&args, "id").unwrap(), Uuid::from_u128(1));
        assert_eq!(integer(&args, "page", 0).unwrap(), 2);
        assert!(integer(&args, "bad", 0).is_err());
        assert!(matches!(uuid(&args, "missing"), Err(ToolFailure::Message(m)) if m == "'missing' is required"));
    }

    #[test]
    fn violations_are_sorted_and_joined() {
        let mut v = Violations::default();
        v.not_blank("slug", Some("")).not_blank("name", None);
        let ToolFailure::Message(m) = v.finish().unwrap_err() else { panic!() };
        assert_eq!(m, "Invalid arguments: name must not be blank; slug must not be blank");
    }
}
