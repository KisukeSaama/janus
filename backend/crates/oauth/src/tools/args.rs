//! Reading what an assistant passed: the helpers `McpTools` used (`uuid`, `string`, `integer`),
//! and the conversion of an argument map into the console's own request record (Jackson's
//! `convertValue`, with its default coercions). Validation is the record's own, run by the service.

use serde::de::DeserializeOwned;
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

/// What a request record's component is, for Jackson's coercions.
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
    /// A Java enum, by constant name; the record's own type decides which names it knows.
    Enum,
    /// `List<String>`.
    StrList,
}

/// The components of a request record, in declaration order (`Class.getRecordComponents`).
pub type Spec = &'static [(&'static str, Kind)];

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

/// `McpTools.request` before validation: `mapper.convertValue(known, type)`, keeping only the
/// record's components. The record itself is the console's; this only applies Jackson's default
/// coercions first (scalars read as text, numeric text as numbers, `"true"` as a boolean), which
/// the console's strict JSON reader does not.
pub fn request<T: DeserializeOwned>(args: &Map<String, Value>, spec: Spec) -> Result<T, ToolFailure> {
    let known = convert(args, spec)?;
    serde_path_to_error::deserialize(Value::Object(known)).map_err(|err| {
        let path = err.path().to_string();
        let field = path.split(['.', '[']).next().unwrap_or_default();
        if field.is_empty() || field == "?" { refuse("The arguments could not be read") } else { unusable(field) }
    })
}

/// The record's components, coerced, in the order they arrived; the first unreadable one is named.
pub fn convert(args: &Map<String, Value>, spec: Spec) -> Result<Map<String, Value>, ToolFailure> {
    let mut known = Map::new();
    for (key, value) in args {
        let Some((name, kind)) = spec.iter().find(|(n, _)| n == key) else { continue };
        let converted = read(value, *kind).ok_or_else(|| unusable(name))?;
        known.insert((*name).to_string(), converted);
    }
    // A primitive that was never given, or given as null, cannot be read either.
    for (name, kind) in spec {
        if matches!(kind, Kind::Bool) && known.get(*name).is_none_or(Value::is_null) {
            return Err(unusable(name));
        }
    }
    Ok(known)
}

fn read(value: &Value, kind: Kind) -> Option<Value> {
    if value.is_null() {
        return match kind {
            Kind::Bool => None,
            _ => Some(Value::Null),
        };
    }
    match kind {
        Kind::Str | Kind::Enum => match value {
            Value::String(_) => Some(value.clone()),
            Value::Number(_) | Value::Bool(_) if matches!(kind, Kind::Str) => Some(Value::String(value.to_string())),
            _ => None,
        },
        Kind::Int => read_int(value).map(Value::from),
        Kind::Bool | Kind::OptBool => match value {
            Value::Bool(_) => Some(value.clone()),
            Value::String(s) if s == "true" => Some(Value::Bool(true)),
            Value::String(s) if s == "false" => Some(Value::Bool(false)),
            _ => None,
        },
        Kind::Uuid => match value {
            Value::String(s) if is_java_uuid(s) && Uuid::parse_str(s).is_ok() => Some(value.clone()),
            _ => None,
        },
        Kind::StrList => match value {
            Value::Array(items) => items
                .iter()
                .map(|item| match item {
                    // A null element stays null, as in Java; the service refuses it where it matters.
                    Value::String(_) | Value::Null => Some(item.clone()),
                    Value::Number(_) | Value::Bool(_) => Some(Value::String(item.to_string())),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .map(Value::Array),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    const SPEC: Spec = &[("name", Kind::Str), ("enabled", Kind::Bool), ("limit", Kind::Int), ("kind", Kind::Enum)];

    #[derive(Debug, Deserialize)]
    enum Letter {
        A,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Record {
        name: Option<String>,
        enabled: bool,
        limit: Option<i32>,
        kind: Option<Letter>,
    }

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn conversion_coerces_like_jackson() {
        let r: Record = request(&map(json!({"name": 5, "enabled": "true", "limit": "12", "extra": 1})), SPEC).unwrap();
        assert_eq!(r.name.as_deref(), Some("5"));
        assert!(r.enabled);
        assert_eq!(r.limit, Some(12));
        let refused = request::<Record>(&map(json!({"enabled": true, "kind": "B"})), SPEC).unwrap_err();
        assert!(matches!(refused, ToolFailure::Message(m) if m == "Argument 'kind' is missing or has an unusable value"));
        assert!(request::<Record>(&map(json!({"name": "x"})), SPEC).is_err(), "a primitive cannot be absent");
    }

    #[test]
    fn helpers_read_like_mctools() {
        let args = map(json!({"id": " 00000000-0000-0000-0000-000000000001 ", "page": 2.7, "bad": "x"}));
        assert_eq!(uuid(&args, "id").unwrap(), Uuid::from_u128(1));
        assert_eq!(integer(&args, "page", 0).unwrap(), 2);
        assert!(integer(&args, "bad", 0).is_err());
        assert!(matches!(uuid(&args, "missing"), Err(ToolFailure::Message(m)) if m == "'missing' is required"));
    }
}
