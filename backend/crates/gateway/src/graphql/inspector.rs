//! Reads a GraphQL request far enough to decide what it is (`GraphQlInspector.java`), and the
//! documents behind persisted-query hashes it has verified (`PersistedQueries.java`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, Method, StatusCode};
use janus_core::error::ErrorCode;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{GraphQlCall, OperationType, analyse, parser};
use crate::failure::Failure;
use crate::media::{self, MediaType};
use crate::model::Provider;
use crate::util::{query_pairs, read_json};

/// What reading a request produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inspection {
    /// Operations Janus could read, or a persisted query it did not need to.
    Read(GraphQlCall),
    /// No document at all: an ordinary request to an ordinary path.
    NotAnOperation,
    /// Only persisted-query hashes Janus has never seen, where something depends on reading them.
    UnknownPersistedQuery { entries: usize, batch: bool },
}

pub fn sha256(document: &str) -> String {
    hex::encode(Sha256::digest(document.as_bytes()))
}

/// Documents longer than this are verified and forwarded, and not kept.
pub const MAX_DOCUMENT_CHARS: usize = 100_000;

/// Two generations, keyed by destination and hash.
type Generation = HashMap<(Uuid, String), Arc<str>>;

pub struct PersistedQueries {
    generation: usize,
    maps: Mutex<(Generation, Generation)>,
}

impl PersistedQueries {
    pub fn new(capacity: u32) -> Self {
        Self { generation: (capacity as usize / 2).max(1), maps: Mutex::new((HashMap::new(), HashMap::new())) }
    }

    pub fn recall(&self, provider_id: Uuid, hash: &str) -> Option<Arc<str>> {
        let mut maps = self.maps.lock().unwrap();
        let key = (provider_id, hash.to_string());
        if let Some(document) = maps.0.get(&key) {
            return Some(document.clone());
        }
        let document = maps.1.remove(&key)?;
        maps.0.entry(key).or_insert_with(|| document.clone());
        Some(document)
    }

    pub fn remember(&self, provider_id: Uuid, hash: &str, document: &str) {
        if document.encode_utf16().count() > MAX_DOCUMENT_CHARS {
            return;
        }
        let mut maps = self.maps.lock().unwrap();
        if maps.0.len() >= self.generation {
            let recent = std::mem::take(&mut maps.0);
            maps.1 = recent;
        }
        maps.0.insert((provider_id, hash.to_string()), Arc::from(document));
    }

    pub fn forget(&self, provider_id: Uuid) {
        let mut maps = self.maps.lock().unwrap();
        maps.0.retain(|(p, _), _| *p != provider_id);
        maps.1.retain(|(p, _), _| *p != provider_id);
    }

    pub fn tracked(&self) -> usize {
        let maps = self.maps.lock().unwrap();
        maps.0.len() + maps.1.len()
    }
}

pub struct Inspector {
    pub persisted: Arc<PersistedQueries>,
    pub max_batch: usize,
}

fn graphql_type() -> MediaType {
    MediaType::of("application", "graphql")
}

impl Inspector {
    pub fn new(persisted: Arc<PersistedQueries>, max_batch: u32) -> Self {
        Self { persisted, max_batch: max_batch as usize }
    }

    pub fn inspect(
        &self,
        provider: &Provider,
        method: &Method,
        headers: &HeaderMap,
        body: &[u8],
        raw_query: Option<&str>,
        enforcing: bool,
    ) -> Result<Inspection, Failure> {
        let reads = method == Method::GET || method == Method::HEAD;
        if body.is_empty() {
            let parameters = parameters(raw_query, true)?;
            if !parameters.contains_key("query")
                && !parameters.contains_key("extensions")
                && !parameters.contains_key("documentId")
            {
                return Ok(Inspection::NotAnOperation);
            }
            let mut entry = Map::new();
            for (name, value) in &parameters {
                entry.insert(name.clone(), Value::String(value.clone()));
            }
            if let Some(extensions) = parameters.get("extensions") {
                let parsed = read_json(extensions.as_bytes())
                    .ok_or_else(|| Failure::graphql_invalid("The extensions parameter is not valid JSON"))?;
                entry.insert("extensions".into(), parsed);
            }
            return self.single(provider, &Value::Object(entry), reads, enforcing);
        }
        if reads {
            return Err(Failure::graphql_invalid("A GET request carries its operation in the query string"));
        }
        let content_type = media::content_type(headers)
            .map_err(|_| Failure::graphql_invalid("The Content-Type header could not be read"))?;
        if let Some(t) = &content_type {
            if t.compatible_with(&graphql_type()) {
                let mut entry = Map::new();
                entry.insert("query".into(), Value::String(String::from_utf8_lossy(body).into_owned()));
                if let Some(name) = parameters(raw_query, true)?.get("operationName") {
                    entry.insert("operationName".into(), Value::String(name.clone()));
                }
                return self.single(provider, &Value::Object(entry), false, enforcing);
            }
            if !t.is_json() {
                return Err(Failure::graphql_invalid("A GraphQL request is sent as application/json"));
            }
        }
        let document = read_json(body).ok_or_else(|| Failure::graphql_invalid("The body is not valid JSON"))?;
        if let Value::Array(entries) = &document {
            return self.batch(provider, entries, enforcing);
        }
        self.single(provider, &document, false, enforcing)
    }

    /// One operation carried by a WebSocket `subscribe` or `start` message.
    pub fn inspect_payload(
        &self,
        provider: &Provider,
        payload: &Value,
        enforcing: bool,
    ) -> Result<Inspection, Failure> {
        self.single(provider, payload, false, enforcing)
    }

    /// Whether a request made somewhere other than the declared endpoint is nonetheless GraphQL.
    pub fn looks_like_graphql(&self, headers: &HeaderMap, body: &[u8], raw_query: Option<&str>) -> bool {
        if let Ok(Some(t)) = media::content_type(headers)
            && t.compatible_with(&graphql_type())
        {
            return true;
        }
        if !body.is_empty() {
            let Some(document) = read_json(body) else { return false };
            let entries: Vec<&Value> = match &document {
                Value::Array(items) => items.iter().collect(),
                other => vec![other],
            };
            if entries.iter().any(|e| e.is_object() && carries_operation(e)) {
                return true;
            }
        }
        let parameters = parameters(raw_query, false).unwrap_or_default();
        parameters.contains_key("extensions")
            || parameters.contains_key("documentId")
            || parameters.get("query").is_some_and(|q| parses_as_operation(q))
    }

    fn batch(&self, provider: &Provider, entries: &[Value], enforcing: bool) -> Result<Inspection, Failure> {
        if entries.is_empty() {
            return Err(Failure::graphql_invalid("A batch carries at least one operation"));
        }
        if entries.len() > self.max_batch {
            return Err(Failure::graphql_too_complex(format!(
                "A batch of {} operations is more than the {} this deployment accepts",
                entries.len(),
                self.max_batch
            )));
        }
        let mut operations = Vec::new();
        let mut unread = false;
        let mut unknown = 0;
        for entry in entries {
            match self.single(provider, entry, false, enforcing)? {
                Inspection::Read(call) if call.unreadable() => unread = true,
                Inspection::Read(call) => operations.extend(call.operations),
                Inspection::UnknownPersistedQuery { .. } => unknown += 1,
                Inspection::NotAnOperation => {
                    return Err(Failure::graphql_invalid("Every request in a batch carries a query"));
                }
            }
        }
        if unknown > 0 {
            return Ok(Inspection::UnknownPersistedQuery { entries: entries.len(), batch: true });
        }
        Ok(Inspection::Read(if unread { GraphQlCall::unread() } else { GraphQlCall { operations, batch: true } }))
    }

    fn single(
        &self,
        provider: &Provider,
        entry: &Value,
        via_get: bool,
        enforcing: bool,
    ) -> Result<Inspection, Failure> {
        let Value::Object(map) = entry else {
            return Err(Failure::graphql_invalid("A GraphQL request is a JSON object"));
        };
        let query = string(map, "query")?;
        let operation_name = string(map, "operationName")?;
        let hash = match map.get("extensions").and_then(|e| e.get("persistedQuery")) {
            Some(Value::Object(persisted)) => string(persisted, "sha256Hash")?,
            _ => None,
        };
        let query: String = match (query, hash) {
            (None, Some(hash)) => match self.persisted.recall(provider.id, &normalise_hash(&hash)) {
                Some(document) => document.to_string(),
                None if enforcing => return Ok(Inspection::UnknownPersistedQuery { entries: 1, batch: false }),
                None => return Ok(Inspection::Read(GraphQlCall::unread())),
            },
            (None, None) if map.contains_key("documentId") => {
                if enforcing {
                    return Err(Failure::graphql_invalid(
                        "A document sent by its identifier cannot be read, and this call needs reading: send the document itself",
                    ));
                }
                return Ok(Inspection::Read(GraphQlCall::unread()));
            }
            (None, None) => return Err(Failure::graphql_invalid("A GraphQL request carries a query")),
            (Some(query), Some(hash)) => {
                let expected = normalise_hash(&hash);
                if expected != sha256(&query) {
                    return Err(Failure::graphql_invalid(
                        "The persisted query hash does not match the document it arrived with",
                    ));
                }
                self.persisted.remember(provider.id, &expected, &query);
                query
            }
            (Some(query), None) => query,
        };
        let operation = analyse(&query, operation_name.as_deref(), provider)?;
        if via_get && operation.kind == OperationType::Mutation {
            return Err(Failure::denied(
                StatusCode::METHOD_NOT_ALLOWED,
                ErrorCode::GraphqlInvalid,
                "A mutation is sent with POST, never with GET",
            ));
        }
        Ok(Inspection::Read(GraphQlCall::of(operation)))
    }
}

fn carries_operation(entry: &Value) -> bool {
    if entry.get("documentId").is_some() || entry.get("extensions").and_then(|e| e.get("persistedQuery")).is_some() {
        return true;
    }
    entry.get("query").and_then(Value::as_str).is_some_and(parses_as_operation)
}

fn parses_as_operation(query: &str) -> bool {
    if query.trim().is_empty() {
        return false;
    }
    parser::parse(query).map(|d| d.iter().any(|d| matches!(d, parser::Definition::Operation { .. }))).unwrap_or(false)
}

/// A string member, or `None` when absent or null; anything else there is a malformed request.
fn string(map: &Map<String, Value>, name: &str) -> Result<Option<String>, Failure> {
    match map.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(Failure::graphql_invalid(format!("The {name} member is a string"))),
    }
}

fn normalise_hash(hash: &str) -> String {
    hash.trim().to_lowercase()
}

/// The query string, form-decoded, first value winning. Strictly, a repeated `query`,
/// `operationName` or `extensions` is refused.
fn parameters(raw_query: Option<&str>, strict: bool) -> Result<HashMap<String, String>, Failure> {
    let pairs = match query_pairs(raw_query) {
        Ok(pairs) => pairs,
        Err(()) if strict => return Err(Failure::graphql_invalid("The query string could not be decoded")),
        Err(()) => return Ok(HashMap::new()),
    };
    let mut parameters = HashMap::new();
    for (name, value) in pairs {
        if parameters.contains_key(&name) {
            if strict && matches!(name.as_str(), "query" | "operationName" | "extensions") {
                return Err(Failure::graphql_invalid(format!("The {name} parameter is given more than once")));
            }
            continue;
        }
        parameters.insert(name, value);
    }
    Ok(parameters)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderValue, header};

    fn graphql(depth: i32, aliases: i32) -> Provider {
        let mut p = Provider::new("github", "https://api.github.com");
        p.graphql_path = Some("/graphql".into());
        p.graphql_max_depth = depth;
        p.graphql_max_aliases = aliases;
        p
    }

    struct Fixture {
        inspector: Inspector,
        provider: Provider,
    }

    fn fixture() -> Fixture {
        Fixture { inspector: Inspector::new(Arc::new(PersistedQueries::new(5000)), 25), provider: graphql(0, 0) }
    }

    fn json() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        h
    }

    fn typed(t: &'static str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(t));
        h
    }

    impl Fixture {
        fn post_to(&self, provider: &Provider, body: &str, enforcing: bool) -> Result<Inspection, Failure> {
            self.inspector.inspect(provider, &Method::POST, &json(), body.as_bytes(), None, enforcing)
        }
        fn post(&self, body: &str, enforcing: bool) -> Result<Inspection, Failure> {
            self.post_to(&self.provider, body, enforcing)
        }
        fn get(&self, query: Option<&str>, enforcing: bool) -> Result<Inspection, Failure> {
            self.inspector.inspect(&self.provider, &Method::GET, &HeaderMap::new(), b"", query, enforcing)
        }
        fn read(&self, body: &str) -> GraphQlCall {
            match self.post(body, false).unwrap() {
                Inspection::Read(call) => call,
                other => panic!("{other:?}"),
            }
        }
        fn refusal(&self, body: &str) -> Failure {
            self.post(body, false).unwrap_err()
        }
    }

    fn request(query: &str) -> String {
        serde_json::json!({ "query": query }).to_string()
    }

    fn call(i: Inspection) -> GraphQlCall {
        match i {
            Inspection::Read(c) => c,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reads_what_an_operation_is() {
        let f = fixture();
        let c = f.read(&request("query Viewer { viewer { login repositories { totalCount } } }"));
        let op = &c.operations[0];
        assert_eq!(op.kind, OperationType::Query);
        assert_eq!(op.name.as_deref(), Some("Viewer"));
        assert_eq!(op.root_fields.iter().collect::<Vec<_>>(), ["viewer"]);
        assert_eq!(op.depth, 3);
        assert!(c.reads_only());
        assert!(f.read(&request("{ viewer { login } }")).reads_only());
        let m = f.read(&request("mutation { deleteRepository(id: 1) { ok } }"));
        assert!(m.writes() && !m.reads_only());
        let a = f.read(&request("{ me: viewer { login } }"));
        assert_eq!(a.operations[0].root_fields.iter().collect::<Vec<_>>(), ["viewer"]);
        assert_eq!(a.operations[0].aliases, 1);
        let t = f.read(&request("{ __typename viewer { login } }"));
        assert_eq!(t.operations[0].root_fields.iter().collect::<Vec<_>>(), ["viewer"]);
        let fr = f.read(&request("query { ...Everything } fragment Everything on Query { secrets { value } }"));
        assert_eq!(fr.operations[0].root_fields.iter().collect::<Vec<_>>(), ["secrets"]);
        assert_eq!(fr.operations[0].depth, 2);
        let inline = f.read(&request("{ ... on Query { viewer { login } } }"));
        assert_eq!(inline.operations[0].root_fields.iter().collect::<Vec<_>>(), ["viewer"]);
    }

    #[test]
    fn chooses_the_operation_that_runs_or_refuses() {
        let f = fixture();
        assert!(
            f.read("{\"query\":\"query A { viewer { login } } mutation B { wipe }\",\"operationName\":\"B\"}").writes()
        );
        for body in [
            request("query A { viewer } mutation B { wipe }"),
            "{\"query\":\"query A { viewer }\",\"operationName\":\"B\"}".to_string(),
            request("{ viewer "),
            request("type Query { viewer: String }"),
            request("{ ...A } fragment A on Query { ...B } fragment B on Query { ...A }"),
            request("{ ...Missing }"),
        ] {
            assert_eq!(f.refusal(&body).code(), ErrorCode::GraphqlInvalid, "{body}");
        }
    }

    #[test]
    fn applies_what_a_destination_accepts() {
        let f = fixture();
        let shallow = graphql(2, 0);
        let refusal = f.post_to(&shallow, &request("{ a { b { c } } }"), true).unwrap_err();
        assert_eq!(refusal.code(), ErrorCode::GraphqlTooComplex);
        assert_eq!(refusal.status(), StatusCode::BAD_REQUEST);
        let strict = graphql(0, 5);
        let doc = "{ a: viewer { ...F } b: viewer { ...F } } fragment F on User { x: login y: login }";
        assert_eq!(f.post_to(&strict, &request(doc), true).unwrap_err().code(), ErrorCode::GraphqlTooComplex);
        assert!(matches!(
            f.post_to(&graphql(3, 2), &request("{ a: viewer { b: login } }"), true),
            Ok(Inspection::Read(_))
        ));
    }

    #[test]
    fn reads_how_it_travels() {
        let f = fixture();
        assert!(call(f.get(Some("query=%7B%20viewer%20%7B%20login%20%7D%20%7D"), true).unwrap()).reads_only());
        let refusal = f.get(Some("query=mutation%20%7B%20wipe%20%7D"), false).unwrap_err();
        assert_eq!(refusal.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(f.get(None, true).unwrap(), Inspection::NotAnOperation);
        assert_eq!(
            f.get(Some("query=%7Ba%7D&query=mutation%7Bb%7D"), false).unwrap_err().code(),
            ErrorCode::GraphqlInvalid
        );
        let old = f.inspector.inspect(
            &f.provider,
            &Method::POST,
            &typed("application/graphql"),
            b"mutation { wipe }",
            None,
            true,
        );
        assert!(call(old.unwrap()).writes());
        let text = f.inspector.inspect(&f.provider, &Method::POST, &typed("text/plain"), b"{ viewer }", None, false);
        assert_eq!(text.unwrap_err().code(), ErrorCode::GraphqlInvalid);
    }

    #[test]
    fn reads_batches() {
        let f = fixture();
        let c = f.read(&format!("[{},{}]", request("{ a }"), request("{ b }")));
        assert!(c.batch && c.reads_only());
        assert!(f.read(&format!("[{},{}]", request("{ a }"), request("mutation { b }"))).writes());
        let big = format!("[{}]", vec![request("{ a }"); 26].join(","));
        assert_eq!(f.refusal(&big).code(), ErrorCode::GraphqlTooComplex);
    }

    fn persisted(hash: &str) -> String {
        format!("{{\"extensions\":{{\"persistedQuery\":{{\"version\":1,\"sha256Hash\":\"{hash}\"}}}}}}")
    }

    fn persisted_with(hash: &str, query: &str) -> String {
        serde_json::json!({"query": query, "extensions": {"persistedQuery": {"version": 1, "sha256Hash": hash}}})
            .to_string()
    }

    #[test]
    fn handles_persisted_queries() {
        let f = fixture();
        assert!(matches!(
            f.post(&persisted(&sha256("{ a }")), true).unwrap(),
            Inspection::UnknownPersistedQuery { .. }
        ));
        let unread = call(f.post(&persisted(&sha256("{ a }")), false).unwrap());
        assert!(unread.unreadable() && unread.writes());

        let query = "mutation { wipe }";
        let hash = sha256(query);
        f.post(&persisted_with(&hash, query), true).unwrap();
        let learned = call(f.post(&persisted(&hash), true).unwrap());
        assert!(learned.writes() && !learned.unreadable());

        assert_eq!(
            f.post(&persisted_with(&sha256("{ a }"), "mutation { b }"), true).unwrap_err().code(),
            ErrorCode::GraphqlInvalid
        );

        let other = graphql(0, 0);
        let q = "{ a }";
        f.post(&persisted_with(&sha256(q), q), true).unwrap();
        assert!(matches!(
            f.post_to(&other, &persisted(&sha256(q)), true).unwrap(),
            Inspection::UnknownPersistedQuery { .. }
        ));
    }

    #[test]
    fn recognises_graphql_elsewhere() {
        let f = fixture();
        let i = &f.inspector;
        assert!(i.looks_like_graphql(&json(), request("mutation { wipe }").as_bytes(), None));
        assert!(i.looks_like_graphql(&HeaderMap::new(), b"", Some("query=%7B%20viewer%20%7D")));
        assert!(!i.looks_like_graphql(&HeaderMap::new(), b"", Some("query=miles+davis")));
        assert!(!i.looks_like_graphql(&json(), b"{\"query\":\"miles davis\"}", None));
        assert!(i.looks_like_graphql(&typed("application/graphql"), b"", None));
        assert!(i.looks_like_graphql(&typed("not a type"), b"{\"documentId\":\"x\"}", None));
        assert!(!i.looks_like_graphql(&json(), b"not json", None));
        assert!(i.looks_like_graphql(&HeaderMap::new(), b"", Some("extensions=x")));
        assert!(!i.looks_like_graphql(&HeaderMap::new(), b"", None));
    }

    fn encoded(v: &str) -> String {
        crate::model::form_encode(v)
    }

    fn hashed(q: &str) -> String {
        format!("{{\"persistedQuery\":{{\"version\":1,\"sha256Hash\":\"{}\"}}}}", sha256(q))
    }

    #[test]
    fn reads_or_refuses_the_less_travelled_shapes() {
        let f = fixture();
        f.post(&format!("{{\"query\":\"{{ a }}\",\"extensions\":{}}}", hashed("{ a }")), true).unwrap();
        assert!(call(f.get(Some(&format!("extensions={}", encoded(&hashed("{ a }")))), true).unwrap()).reads_only());
        assert!(f.get(Some(&format!("extensions={}", encoded("{not json"))), false).is_err());
        assert!(call(f.post("{\"documentId\":\"abc\"}", false).unwrap()).unreadable());
        assert!(f.post("{\"documentId\":\"abc\"}", true).is_err());
        assert!(f.post("{\"query\":5}", false).is_err());
        assert!(f.post("{\"variables\":{}}", false).is_err());
        assert!(f.post("{ viewer }", false).is_err());
        assert!(f.post("[]", false).is_err());
        assert!(f.post("[1]", false).is_err());
        assert_eq!(
            f.post(&format!("[{{\"query\":\"{{ a }}\"}},{{\"extensions\":{}}}]", hashed("{ b }")), true).unwrap(),
            Inspection::UnknownPersistedQuery { entries: 2, batch: true }
        );
        assert!(call(f.post("[{\"query\":\"{ a }\"},{\"documentId\":\"x\"}]", false).unwrap()).unreadable());
        let named = f.inspector.inspect(
            &f.provider,
            &Method::POST,
            &typed("application/graphql"),
            b"query A { a } mutation B { b }",
            Some("operationName=B"),
            false,
        );
        assert!(call(named.unwrap()).writes());
        assert!(f.inspector.inspect(&f.provider, &Method::POST, &typed("not a type"), b"{}", None, false).is_err());
        assert!(
            f.inspector.inspect(&f.provider, &Method::GET, &json(), b"{\"query\":\"{ a }\"}", None, false).is_err()
        );
        let payload = serde_json::json!({"query": "subscription { issues { id } }"});
        let sub = call(f.inspector.inspect_payload(&f.provider, &payload, true).unwrap());
        assert!(sub.subscribes());
        assert_eq!(sub.governing_type(), OperationType::Subscription);
    }
}
