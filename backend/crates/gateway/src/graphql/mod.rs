//! GraphQL, read far enough to decide on (`io.janus.gateway.graphql`).

pub mod inspector;
pub mod parser;

use std::collections::BTreeSet;
use std::str::FromStr;

use axum::http::{HeaderMap, StatusCode};
use janus_core::error::ErrorCode;
use serde_json::Value;

use crate::failure::Failure;
use crate::media;
use crate::model::{GrantScope, Provider};

pub use inspector::{Inspection, Inspector, PersistedQueries, sha256};

/// The three kinds of GraphQL operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OperationType {
    Query,
    Mutation,
    Subscription,
}

impl OperationType {
    /// The keyword a document spells it with, which is also how the journal writes it.
    pub fn wire(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Mutation => "mutation",
            Self::Subscription => "subscription",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Query => "QUERY",
            Self::Mutation => "MUTATION",
            Self::Subscription => "SUBSCRIPTION",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_uppercase().as_str() {
            "QUERY" => Ok(Self::Query),
            "MUTATION" => Ok(Self::Mutation),
            "SUBSCRIPTION" => Ok(Self::Subscription),
            _ => Err(format!("'{}' is not a GraphQL operation type", value.trim())),
        }
    }

    fn of(kind: parser::Kind) -> Self {
        match kind {
            parser::Kind::Query => Self::Query,
            parser::Kind::Mutation => Self::Mutation,
            parser::Kind::Subscription => Self::Subscription,
        }
    }
}

impl FromStr for OperationType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Self::parse(s)
    }
}

/// One operation, as much of it as the gateway needs to decide anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQlOperation {
    pub kind: OperationType,
    pub name: Option<String>,
    /// Sorted, `__typename` left out, aliases resolved.
    pub root_fields: BTreeSet<String>,
    pub depth: u32,
    pub aliases: u32,
}

impl GraphQlOperation {
    pub fn new(kind: OperationType, name: Option<&str>, root_fields: &[&str], depth: u32, aliases: u32) -> Self {
        Self {
            kind,
            name: name.map(str::to_string),
            root_fields: root_fields.iter().map(|f| f.to_string()).collect(),
            depth,
            aliases,
        }
    }

    /// For the journal: `query GetViewer [viewer]`.
    pub fn describe(&self) -> String {
        let mut text = self.kind.wire().to_string();
        if let Some(name) = &self.name {
            text.push(' ');
            text.push_str(name);
        }
        format!("{text} [{}]", self.root_fields.iter().cloned().collect::<Vec<_>>().join(","))
    }
}

/// What a request to a GraphQL endpoint asks for. Empty is a request that could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQlCall {
    pub operations: Vec<GraphQlOperation>,
    pub batch: bool,
}

const DESCRIPTION_LIMIT: usize = 300;

impl GraphQlCall {
    pub fn of(operation: GraphQlOperation) -> Self {
        Self { operations: vec![operation], batch: false }
    }

    pub fn unread() -> Self {
        Self { operations: Vec::new(), batch: false }
    }

    pub fn unreadable(&self) -> bool {
        self.operations.is_empty()
    }

    pub fn reads_only(&self) -> bool {
        !self.operations.is_empty() && self.operations.iter().all(|o| o.kind == OperationType::Query)
    }

    pub fn writes(&self) -> bool {
        self.operations.is_empty() || self.operations.iter().any(|o| o.kind == OperationType::Mutation)
    }

    pub fn subscribes(&self) -> bool {
        self.operations.iter().any(|o| o.kind == OperationType::Subscription)
    }

    pub fn governing_type(&self) -> OperationType {
        if self.writes() {
            OperationType::Mutation
        } else if self.subscribes() {
            OperationType::Subscription
        } else {
            OperationType::Query
        }
    }

    pub fn describe(&self) -> String {
        if self.operations.is_empty() {
            return "graphql, persisted query not read".into();
        }
        let text = format!(
            "graphql {}",
            self.operations.iter().map(GraphQlOperation::describe).collect::<Vec<_>>().join("; ")
        );
        if text.chars().count() <= DESCRIPTION_LIMIT {
            text
        } else {
            format!("{}…", text.chars().take(DESCRIPTION_LIMIT - 1).collect::<String>())
        }
    }

    /// The shape of the call, for remembering which identity it answers to.
    pub fn shape(&self) -> String {
        self.operations
            .iter()
            .map(|o| format!("{}:{}", o.kind.wire(), o.root_fields.iter().cloned().collect::<Vec<_>>().join(",")))
            .collect::<Vec<_>>()
            .join(";")
    }
}

/// Whether anything depends on reading the document (`GraphQlScope.enforcing`).
pub fn enforcing(provider: &Provider, scope: &GrantScope) -> bool {
    scope.narrows_graphql() || provider.graphql_max_depth > 0 || provider.graphql_max_aliases > 0
}

/// Applies a grant's GraphQL ceiling to a call that has been read (`GraphQlScope.check`).
pub fn check_scope(scope: &GrantScope, call: &GraphQlCall) -> Result<(), Failure> {
    if !scope.narrows_graphql() {
        return Ok(());
    }
    let forbidden = |code, detail: String| Failure::denied(StatusCode::FORBIDDEN, code, detail);
    if call.unreadable() {
        return Err(forbidden(
            ErrorCode::GraphqlOperationNotGranted,
            "This grant narrows GraphQL, and the operation could not be read".into(),
        ));
    }
    for operation in &call.operations {
        if !scope.admits_operation(operation.kind) {
            return Err(forbidden(
                ErrorCode::GraphqlOperationNotGranted,
                format!("This grant does not admit a {} on this API", operation.kind.wire()),
            ));
        }
        for field in &operation.root_fields {
            if !scope.admits_root_field(field) {
                return Err(forbidden(
                    ErrorCode::GraphqlFieldNotGranted,
                    format!("This grant does not admit the root field {field}"),
                ));
            }
        }
    }
    Ok(())
}

/// `GraphQlEndpoint.matches`: generous about case and a trailing slash, as the servers are.
pub fn endpoint_matches(endpoint_path: Option<&str>, decoded_path: &str) -> bool {
    let Some(endpoint) = endpoint_path else { return false };
    trimmed(endpoint).eq_ignore_ascii_case(trimmed(decoded_path))
}

pub const MAX_ENDPOINT_PATH: usize = 200;

/// `GraphQlEndpoint.normalise`.
pub fn normalise_endpoint(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else { return Ok(None) };
    let mut path = value.trim().to_string();
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    if path.encode_utf16().count() > MAX_ENDPOINT_PATH {
        return Err(format!("GraphQL endpoint path is longer than {MAX_ENDPOINT_PATH} characters"));
    }
    if path.contains(['?', '#']) {
        return Err("GraphQL endpoint path is a path: it carries no query and no fragment".into());
    }
    if path.contains("//") || path.contains("..") {
        return Err("GraphQL endpoint path must not contain empty or traversal segments".into());
    }
    if path.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f || c == '\\') {
        return Err("GraphQL endpoint path contains a character no path may carry".into());
    }
    Ok(Some(trimmed(&path).to_string()))
}

fn trimmed(path: &str) -> &str {
    let mut result = path;
    while result.len() > 1 && result.ends_with('/') {
        result = &result[..result.len() - 1];
    }
    result
}

/// What a GraphQL answer says about itself (`GraphQlResponses.Summary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    pub errors: u32,
    pub refused: bool,
}

const REFUSALS: &[&str] =
    &["UNAUTHENTICATED", "FORBIDDEN", "UNAUTHORIZED", "ACCESS_DENIED", "INVALID-JWT", "ACCESS-DENIED"];
const MAX_READ_BYTES: usize = 2 * 1024 * 1024;

/// `GraphQlResponses.read`.
pub fn summarise(headers: &HeaderMap, body: &[u8]) -> Summary {
    if body.is_empty() || body.len() > MAX_READ_BYTES {
        return Summary::default();
    }
    match media::content_type(headers) {
        Ok(Some(t)) if t.is_json() => {}
        _ => return Summary::default(),
    }
    let Some(document) = crate::util::read_json(body) else { return Summary::default() };
    let answers: Vec<&Value> = match &document {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut errors = 0u32;
    let mut every_refused = true;
    let mut any = false;
    for answer in answers {
        let Value::Object(map) = answer else { continue };
        any = true;
        let list = map.get("errors").and_then(Value::as_array);
        let here = list.map_or(0, |l| l.len() as u32);
        errors += here;
        let no_data = matches!(map.get("data"), None | Some(Value::Null));
        let all_refusals = list.is_some_and(|l| {
            l.iter().all(|e| {
                e.pointer("/extensions/code")
                    .and_then(Value::as_str)
                    .is_some_and(|c| REFUSALS.contains(&c.to_uppercase().as_str()))
            })
        });
        every_refused &= here > 0 && no_data && all_refusals;
    }
    Summary { errors, refused: any && every_refused }
}

/// Measures and checks one parsed document (`GraphQlInspector.analyse`).
pub fn analyse(query: &str, operation_name: Option<&str>, provider: &Provider) -> Result<GraphQlOperation, Failure> {
    use parser::{Definition, Selection};
    use std::collections::{HashMap, HashSet};

    let document = parser::parse(query).map_err(Failure::graphql_invalid)?;
    let mut operations = Vec::new();
    let mut fragments: HashMap<&str, &Vec<Selection<'_>>> = HashMap::new();
    for definition in &document {
        match definition {
            Definition::Operation { kind, name, selection } => operations.push((*kind, *name, selection)),
            Definition::Fragment { name, selection } => {
                if fragments.insert(name, selection).is_some() {
                    return Err(Failure::graphql_invalid(format!("The fragment {name} is defined twice")));
                }
            }
            Definition::TypeSystem => {
                return Err(Failure::graphql_invalid(
                    "A request carries operations and fragments, not type definitions",
                ));
            }
        }
    }
    if operations.is_empty() {
        return Err(Failure::graphql_invalid("The document defines no operation"));
    }
    let (kind, name, selection) = match operation_name.filter(|n| !n.trim().is_empty()) {
        Some(wanted) => *operations
            .iter()
            .find(|(_, n, _)| *n == Some(wanted))
            .ok_or_else(|| Failure::graphql_invalid(format!("The document defines no operation named {wanted}")))?,
        None if operations.len() > 1 => {
            return Err(Failure::graphql_invalid(
                "The document defines several operations and operationName names none of them",
            ));
        }
        None => operations[0],
    };

    struct Walk<'d, 'a> {
        fragments: HashMap<&'a str, &'d Vec<Selection<'a>>>,
        depths: HashMap<&'a str, u32>,
        alias_counts: HashMap<&'a str, u64>,
        visiting: HashSet<&'a str>,
    }

    impl<'d, 'a> Walk<'d, 'a> {
        fn fragment(&self, name: &str) -> Result<&'d Vec<Selection<'a>>, Failure> {
            self.fragments.get(name).copied().ok_or_else(|| {
                Failure::graphql_invalid(format!("The document spreads a fragment named {name} and defines none"))
            })
        }

        fn enter(&mut self, name: &'a str) -> Result<(), Failure> {
            if !self.visiting.insert(name) {
                return Err(Failure::graphql_invalid(format!("The fragment {name} spreads itself")));
            }
            Ok(())
        }

        fn roots(
            &self,
            selection: &'d [Selection<'a>],
            out: &mut BTreeSet<String>,
            seen: &mut HashSet<&'a str>,
        ) -> Result<(), Failure> {
            for item in selection {
                match item {
                    Selection::Field { name, .. } => {
                        if *name != "__typename" {
                            out.insert(name.to_string());
                        }
                    }
                    Selection::Inline { selection } => self.roots(selection, out, seen)?,
                    Selection::Spread { name } => {
                        if seen.insert(name) {
                            let fragment = self.fragment(name)?;
                            self.roots(fragment, out, seen)?;
                        }
                    }
                }
            }
            Ok(())
        }

        fn depth(&mut self, selection: &'d [Selection<'a>]) -> Result<u32, Failure> {
            let mut deepest = 0;
            for item in selection {
                let depth = match item {
                    Selection::Field { selection, .. } => {
                        1 + match selection {
                            Some(s) => self.depth(s)?,
                            None => 0,
                        }
                    }
                    Selection::Inline { selection } => self.depth(selection)?,
                    Selection::Spread { name } => self.fragment_depth(name)?,
                };
                deepest = deepest.max(depth);
            }
            Ok(deepest)
        }

        fn fragment_depth(&mut self, name: &'a str) -> Result<u32, Failure> {
            if let Some(known) = self.depths.get(name) {
                return Ok(*known);
            }
            self.enter(name)?;
            let fragment = self.fragment(name)?;
            let depth = self.depth(fragment)?;
            self.visiting.remove(name);
            self.depths.insert(name, depth);
            Ok(depth)
        }

        fn aliases(&mut self, selection: &'d [Selection<'a>]) -> Result<u64, Failure> {
            let mut count: u64 = 0;
            for item in selection {
                let here = match item {
                    Selection::Field { alias, selection, .. } => {
                        u64::from(alias.is_some())
                            + match selection {
                                Some(s) => self.aliases(s)?,
                                None => 0,
                            }
                    }
                    Selection::Inline { selection } => self.aliases(selection)?,
                    Selection::Spread { name } => self.fragment_aliases(name)?,
                };
                count = (count + here).min(i32::MAX as u64);
            }
            Ok(count)
        }

        fn fragment_aliases(&mut self, name: &'a str) -> Result<u64, Failure> {
            if let Some(known) = self.alias_counts.get(name) {
                return Ok(*known);
            }
            self.enter(name)?;
            let fragment = self.fragment(name)?;
            let count = self.aliases(fragment)?;
            self.visiting.remove(name);
            self.alias_counts.insert(name, count);
            Ok(count)
        }
    }

    let mut walk = Walk { fragments, depths: HashMap::new(), alias_counts: HashMap::new(), visiting: HashSet::new() };
    let mut root_fields = BTreeSet::new();
    walk.roots(selection, &mut root_fields, &mut HashSet::new())?;
    let depth = walk.depth(selection)?;
    let aliases = walk.aliases(selection)? as u32;
    let result =
        GraphQlOperation { kind: OperationType::of(kind), name: name.map(str::to_string), root_fields, depth, aliases };
    if provider.graphql_max_depth > 0 && result.depth > provider.graphql_max_depth as u32 {
        return Err(Failure::graphql_too_complex(format!(
            "This operation nests {} levels deep, and this API accepts {}",
            result.depth, provider.graphql_max_depth
        )));
    }
    if provider.graphql_max_aliases > 0 && result.aliases > provider.graphql_max_aliases as u32 {
        return Err(Failure::graphql_too_complex(format!(
            "This operation aliases {} fields, and this API accepts {}",
            result.aliases, provider.graphql_max_aliases
        )));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderValue, header};

    fn json() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        h
    }

    #[test]
    fn matches_the_endpoint_whatever_its_case_and_trailing_slash() {
        assert!(endpoint_matches(Some("/graphql"), "/graphql"));
        assert!(endpoint_matches(Some("/graphql"), "/GraphQL/"));
        assert!(!endpoint_matches(Some("/graphql"), "/graphql/extra"));
        assert!(!endpoint_matches(None, "/graphql"));
    }

    #[test]
    fn normalises_a_declared_path_and_refuses_one_that_could_be_read_two_ways() {
        assert_eq!(normalise_endpoint(Some("graphql/")).unwrap().as_deref(), Some("/graphql"));
        assert_eq!(normalise_endpoint(Some("/")).unwrap().as_deref(), Some("/"));
        assert_eq!(normalise_endpoint(Some("  ")).unwrap(), None);
        assert!(normalise_endpoint(Some("/v1/../graphql")).is_err());
        assert!(normalise_endpoint(Some("/graphql?x=1")).is_err());
    }

    fn read(body: &str) -> Summary {
        summarise(&json(), body.as_bytes())
    }

    #[test]
    fn reads_what_an_answer_says() {
        let s = read("{\"data\":{\"a\":1},\"errors\":[{\"message\":\"x\"},{\"message\":\"y\"}]}");
        assert_eq!(s, Summary { errors: 2, refused: false });
        assert!(
            read("{\"data\":null,\"errors\":[{\"message\":\"no\",\"extensions\":{\"code\":\"UNAUTHENTICATED\"}}]}")
                .refused
        );
        assert!(
            !read("{\"data\":{\"a\":1},\"errors\":[{\"message\":\"no\",\"extensions\":{\"code\":\"FORBIDDEN\"}}]}")
                .refused
        );
        let mut html = HeaderMap::new();
        html.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
        assert_eq!(summarise(&html, b"<html>errors</html>"), Summary::default());
        assert_eq!(read("[{\"data\":{},\"errors\":[{}]},{\"data\":{},\"errors\":[{},{}]}]").errors, 3);
    }

    fn call(kind: OperationType, fields: &[&str]) -> GraphQlCall {
        GraphQlCall::of(GraphQlOperation::new(kind, None, fields, 1, 0))
    }

    #[test]
    fn applies_the_grants_ceiling() {
        let read_only = GrantScope::of(None, None, true, Some("QUERY"), None);
        assert!(check_scope(&read_only, &call(OperationType::Query, &["viewer"])).is_ok());
        let refused = check_scope(&read_only, &call(OperationType::Mutation, &["wipe"])).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::GraphqlOperationNotGranted);
        assert!(check_scope(&read_only, &GraphQlCall::unread()).is_err());

        let fields = GrantScope::of(None, None, true, None, Some("viewer,repository"));
        assert!(check_scope(&fields, &call(OperationType::Query, &["viewer"])).is_ok());
        let refused = check_scope(&fields, &call(OperationType::Query, &["viewer", "organization"])).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::GraphqlFieldNotGranted);

        assert!(check_scope(&GrantScope::everything(), &call(OperationType::Mutation, &["wipe"])).is_ok());
        assert!(check_scope(&GrantScope::everything(), &GraphQlCall::unread()).is_ok());
    }

    #[test]
    fn describes_a_call_for_the_journal_and_for_the_identity_memory() {
        let call = GraphQlCall {
            operations: vec![
                GraphQlOperation::new(OperationType::Query, Some("Viewer"), &["viewer"], 2, 0),
                GraphQlOperation::new(OperationType::Mutation, None, &["wipe"], 1, 0),
            ],
            batch: true,
        };
        assert_eq!(call.describe(), "graphql query Viewer [viewer]; mutation [wipe]");
        assert_eq!(call.shape(), "query:viewer;mutation:wipe");
        assert_eq!(call.governing_type(), OperationType::Mutation);
        assert!(GraphQlCall::unread().describe().contains("not read"));
        assert_eq!(OperationType::parse(" query ").unwrap(), OperationType::Query);
    }
}
