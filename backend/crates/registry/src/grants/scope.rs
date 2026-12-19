//! `GrantScope.java`: how much of a destination's surface one grant admits.
//!
//! Empty by default, and empty means the whole of it. A prefix is compared segment-wise, never as
//! text, so `/v1/user` does not admit `/v1/users`. The GraphQL parts say the same thing in the terms
//! a GraphQL API is used in. The gateway reads its own copy of the stored columns; this one exists
//! so that what is stored is checked where it is written, and so the console reads back exactly
//! what it saved.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

/// `io.janus.gateway.graphql.OperationType`, in the order a reader expects them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OperationType {
    Query,
    Mutation,
    Subscription,
}

impl OperationType {
    pub const ALL: [OperationType; 3] = [Self::Query, Self::Mutation, Self::Subscription];

    /// The Java constant name, which is how a column and a response spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Query => "QUERY",
            Self::Mutation => "MUTATION",
            Self::Subscription => "SUBSCRIPTION",
        }
    }

    /// `OperationType.parse`: a stored or submitted value, refusing anything that is not one of the
    /// three.
    pub fn parse(value: &str) -> Result<Self, String> {
        let trimmed = value.trim();
        match trimmed.to_uppercase().as_str() {
            "QUERY" => Ok(Self::Query),
            "MUTATION" => Ok(Self::Mutation),
            "SUBSCRIPTION" => Ok(Self::Subscription),
            _ => Err(format!("'{trimmed}' is not a GraphQL operation type")),
        }
    }
}

impl fmt::Display for OperationType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OperationType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Self::parse(s)
    }
}

const MAX_PREFIX: usize = 512;
const MAX_ROOT_FIELDS: usize = 50;
const MAX_STORED_ROOT_FIELDS: usize = 1000;
/// Reaches nothing: admitted whatever a grant lists, because clients add it on their own.
const TYPENAME: &str = "__typename";
/// The methods the gateway forwards at all, in the order they are read in.
pub const KNOWN_METHODS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GrantScope {
    path_prefix: Option<String>,
    methods: BTreeSet<String>,
    admits_account_identity: bool,
    graphql_operations: BTreeSet<OperationType>,
    graphql_root_fields: BTreeSet<String>,
}

impl GrantScope {
    /// The whole destination, which is what a grant with nothing stated has always meant.
    pub fn everything() -> Self {
        Self { admits_account_identity: true, ..Self::default() }
    }

    /// The canonical constructor: normalises the prefix (refusing one two layers could read
    /// differently) and keeps the sets as given.
    pub fn new(
        path_prefix: Option<&str>,
        methods: impl IntoIterator<Item = String>,
        admits_account_identity: bool,
        graphql_operations: impl IntoIterator<Item = OperationType>,
        graphql_root_fields: impl IntoIterator<Item = String>,
    ) -> Result<Self, String> {
        Ok(Self {
            path_prefix: normalise(path_prefix)?,
            methods: methods.into_iter().collect(),
            admits_account_identity,
            graphql_operations: graphql_operations.into_iter().collect(),
            graphql_root_fields: graphql_root_fields.into_iter().collect(),
        })
    }

    /// `GrantScope.of`: reads what the columns hold, each list comma-separated.
    pub fn of(
        path_prefix: Option<&str>,
        methods: Option<&str>,
        admits_account_identity: bool,
        graphql_operations: Option<&str>,
        graphql_root_fields: Option<&str>,
    ) -> Result<Self, String> {
        if is_blank(path_prefix)
            && is_blank(methods)
            && admits_account_identity
            && is_blank(graphql_operations)
            && is_blank(graphql_root_fields)
        {
            return Ok(Self::everything());
        }
        let named: Vec<String> = split(methods).into_iter().map(|m| m.to_uppercase()).collect();
        let operations =
            split(graphql_operations).into_iter().map(|o| OperationType::parse(&o)).collect::<Result<Vec<_>, _>>()?;
        // Case kept: GraphQL names are case-sensitive, and `Viewer` is not `viewer`.
        let fields = split(graphql_root_fields);
        Self::new(path_prefix, named, admits_account_identity, operations, fields)
    }

    /// For callers written before a grant could narrow a GraphQL API.
    pub fn of_surface(
        path_prefix: Option<&str>,
        methods: Option<&str>,
        admits_account_identity: bool,
    ) -> Result<Self, String> {
        Self::of(path_prefix, methods, admits_account_identity, None, None)
    }

    pub fn path_prefix(&self) -> Option<&str> {
        self.path_prefix.as_deref()
    }

    pub fn admits_account_identity(&self) -> bool {
        self.admits_account_identity
    }

    /// Whether anything at all is narrowed.
    pub fn narrows(&self) -> bool {
        self.path_prefix.is_some()
            || !self.methods.is_empty()
            || !self.admits_account_identity
            || self.narrows_graphql()
    }

    pub fn narrows_graphql(&self) -> bool {
        !self.graphql_operations.is_empty() || !self.graphql_root_fields.is_empty()
    }

    /// Whether a decoded request path falls under the prefix, compared segment-wise.
    pub fn admits_path(&self, decoded_path: Option<&str>) -> bool {
        let Some(prefix) = &self.path_prefix else { return true };
        let Some(path) = decoded_path else { return false };
        let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
        let under = if prefix.ends_with('/') { prefix.clone() } else { format!("{prefix}/") };
        path == *prefix || path.starts_with(&under)
    }

    pub fn admits_method(&self, method: &str) -> bool {
        self.methods.is_empty() || self.methods.contains(&method.to_uppercase())
    }

    pub fn admits_operation(&self, operation: OperationType) -> bool {
        self.graphql_operations.is_empty() || self.graphql_operations.contains(&operation)
    }

    pub fn admits_root_field(&self, field: &str) -> bool {
        self.graphql_root_fields.is_empty() || self.graphql_root_fields.contains(field) || field == TYPENAME
    }

    pub fn stored_prefix(&self) -> Option<String> {
        self.path_prefix.clone()
    }

    /// The methods, always in the gateway's order, so a stored value and a response agree.
    pub fn ordered_methods(&self) -> Vec<String> {
        KNOWN_METHODS.iter().filter(|m| self.methods.contains(**m)).map(|m| m.to_string()).collect()
    }

    pub fn stored_methods(&self) -> Option<String> {
        if self.methods.is_empty() { None } else { Some(self.ordered_methods().join(",")) }
    }

    pub fn ordered_operations(&self) -> Vec<OperationType> {
        OperationType::ALL.iter().copied().filter(|o| self.graphql_operations.contains(o)).collect()
    }

    pub fn stored_operations(&self) -> Option<String> {
        if self.graphql_operations.is_empty() {
            None
        } else {
            Some(self.ordered_operations().iter().map(|o| o.as_str()).collect::<Vec<_>>().join(","))
        }
    }

    /// Alphabetical, so the same list reads the same way however it was typed.
    pub fn ordered_root_fields(&self) -> Vec<String> {
        let mut fields: Vec<String> = self.graphql_root_fields.iter().cloned().collect();
        // Java sorts by UTF-16 code unit; root fields that pass validation are ASCII, where the two
        // orders agree.
        fields.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        fields
    }

    pub fn stored_root_fields(&self) -> Option<String> {
        if self.graphql_root_fields.is_empty() { None } else { Some(self.ordered_root_fields().join(",")) }
    }

    /// Refuses what the gateway could never match, so a typo is reported where it is written.
    pub fn validate(&self) -> Result<(), String> {
        for method in &self.methods {
            if !KNOWN_METHODS.contains(&method.as_str()) {
                return Err(format!("'{method}' is not a method the gateway forwards"));
            }
        }
        if self.graphql_root_fields.len() > MAX_ROOT_FIELDS {
            return Err(format!("A grant names at most {MAX_ROOT_FIELDS} root fields"));
        }
        for field in &self.graphql_root_fields {
            if !is_field_name(field) {
                return Err(format!("'{field}' is not a GraphQL field name"));
            }
        }
        if let Some(stored) = self.stored_root_fields()
            && stored.encode_utf16().count() > MAX_STORED_ROOT_FIELDS
        {
            return Err(format!("The root fields are longer than {MAX_STORED_ROOT_FIELDS} characters"));
        }
        Ok(())
    }
}

/// `[_A-Za-z][_0-9A-Za-z]*`.
fn is_field_name(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Refuses a prefix that two layers could read differently, rather than storing one that would
/// never match anything.
fn normalise(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else { return Ok(None) };
    let mut prefix = java_trim(value).to_string();
    if !prefix.starts_with('/') {
        prefix.insert(0, '/');
    }
    if prefix.encode_utf16().count() > MAX_PREFIX {
        return Err(format!("Path prefix is longer than {MAX_PREFIX} characters"));
    }
    if prefix.contains('?') || prefix.contains('#') {
        return Err("Path prefix is a path: it carries no query and no fragment".into());
    }
    if prefix.contains("//") || prefix.contains("..") {
        return Err("Path prefix must not contain empty or traversal segments".into());
    }
    while prefix.len() > 1 && prefix.ends_with('/') {
        prefix.pop();
    }
    Ok(if prefix == "/" { None } else { Some(prefix) })
}

/// `String.trim()`: strips code points up to U+0020.
pub(crate) fn java_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c <= ' ')
}

/// Java's `isBlank`: empty or whitespace only.
fn is_blank(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim().is_empty())
}

fn split(value: Option<&str>) -> Vec<String> {
    if is_blank(value) {
        return Vec::new();
    }
    value
        .unwrap_or_default()
        .split(',')
        .filter(|part| !part.trim().is_empty())
        .map(|part| java_trim(part).to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    //! `GrantScopeTest.java` and `GrantScopeGraphQlTest.java`.
    use super::*;

    fn of(prefix: Option<&str>, methods: Option<&str>, account: bool) -> GrantScope {
        GrantScope::of_surface(prefix, methods, account).unwrap()
    }

    #[test]
    fn a_grant_that_says_nothing_admits_the_whole_destination() {
        let scope = of(None, None, true);
        assert!(!scope.narrows());
        assert!(scope.admits_path(Some("/v1/anything/at/all")));
        assert!(scope.admits_method("DELETE"));
    }

    #[test]
    fn a_prefix_admits_itself_and_what_is_under_it() {
        let scope = of(Some("/library/sections"), None, true);
        assert!(scope.admits_path(Some("/library/sections")));
        assert!(scope.admits_path(Some("/library/sections/3/all")));
    }

    #[test]
    fn a_prefix_does_not_admit_a_path_that_merely_starts_with_its_letters() {
        let scope = of(Some("/v1/user"), None, true);
        assert!(!scope.admits_path(Some("/v1/users")));
        assert!(!scope.admits_path(Some("/v1/user-settings")));
        assert!(scope.admits_path(Some("/v1/user/settings")));
    }

    #[test]
    fn a_path_outside_the_prefix_is_refused() {
        let scope = of(Some("/library"), None, true);
        assert!(!scope.admits_path(Some("/status/sessions")));
        assert!(!scope.admits_path(Some("/")));
    }

    #[test]
    fn the_root_is_the_same_as_having_said_nothing() {
        let scope = of(Some("/"), None, true);
        assert!(!scope.narrows());
        assert_eq!(scope.stored_prefix(), None);
    }

    #[test]
    fn a_trailing_slash_is_not_a_distinction_anybody_meant() {
        assert_eq!(of(Some("/library/sections/"), None, true).stored_prefix().as_deref(), Some("/library/sections"));
    }

    #[test]
    fn a_prefix_written_without_its_leading_slash_is_read_as_a_path() {
        assert_eq!(of(Some("library"), None, true).stored_prefix().as_deref(), Some("/library"));
    }

    #[test]
    fn a_prefix_that_could_be_read_two_ways_is_refused_where_it_is_written() {
        for bad in ["/library/../admin", "/library//sections", "/library?token=x", "/library#top"] {
            assert!(GrantScope::of_surface(Some(bad), None, true).is_err(), "{bad}");
        }
    }

    #[test]
    fn named_methods_admit_themselves_and_nothing_else() {
        let scope = of(None, Some("GET,HEAD"), true);
        assert!(scope.narrows());
        assert!(scope.admits_method("GET"));
        assert!(scope.admits_method("get"));
        assert!(!scope.admits_method("DELETE"));
    }

    #[test]
    fn methods_are_stored_and_returned_in_one_order_however_they_were_written() {
        let scope = of(None, Some("delete, get"), true);
        assert_eq!(scope.stored_methods().as_deref(), Some("GET,DELETE"));
        assert_eq!(scope.ordered_methods(), vec!["GET", "DELETE"]);
    }

    #[test]
    fn a_method_the_gateway_does_not_forward_is_refused() {
        let scope = GrantScope::new(None, ["TRACE".to_string()], true, [], []).unwrap();
        let err = scope.validate().unwrap_err();
        assert!(err.contains("TRACE"), "{err}");
    }

    #[test]
    fn what_is_stored_is_what_is_read_back() {
        let stored = of(Some("/library/sections"), Some("GET,HEAD"), true);
        let reread =
            of(stored.stored_prefix().as_deref(), stored.stored_methods().as_deref(), stored.admits_account_identity());
        assert_eq!(reread, stored);
        assert_eq!(reread.ordered_methods(), vec!["GET", "HEAD"]);
    }

    #[test]
    fn the_account_identity_is_admitted_unless_a_grant_says_otherwise() {
        assert!(GrantScope::everything().admits_account_identity());
        assert_eq!(of(None, None, true), GrantScope::everything());
        let app_only = of(None, None, false);
        assert!(!app_only.admits_account_identity());
        assert!(app_only.narrows());
        assert!(app_only.admits_path(Some("/v1/anything")));
        assert!(app_only.admits_method("DELETE"));
    }

    #[test]
    fn names_the_operations_and_root_fields_it_admits() {
        let scope = GrantScope::of(None, None, true, Some("query"), Some("viewer, repository")).unwrap();
        assert!(scope.narrows_graphql());
        assert!(scope.narrows());
        assert!(scope.admits_operation(OperationType::Query));
        assert!(!scope.admits_operation(OperationType::Mutation));
        assert!(scope.admits_root_field("viewer"));
        assert!(!scope.admits_root_field("organization"));
    }

    #[test]
    fn always_admits_typename() {
        assert!(GrantScope::of(None, None, true, None, Some("viewer")).unwrap().admits_root_field("__typename"));
    }

    #[test]
    fn reads_the_same_way_whatever_order_it_was_written_in() {
        let scope = GrantScope::of(None, None, true, Some("SUBSCRIPTION,QUERY"), Some("viewer,repository")).unwrap();
        assert_eq!(scope.stored_operations().as_deref(), Some("QUERY,SUBSCRIPTION"));
        assert_eq!(scope.stored_root_fields().as_deref(), Some("repository,viewer"));
        let reread = GrantScope::of(
            None,
            None,
            true,
            scope.stored_operations().as_deref(),
            scope.stored_root_fields().as_deref(),
        )
        .unwrap();
        assert_eq!(reread, scope);
    }

    #[test]
    fn keeps_the_case_of_a_root_field() {
        assert!(!GrantScope::of(None, None, true, None, Some("viewer")).unwrap().admits_root_field("Viewer"));
    }

    #[test]
    fn refuses_what_could_never_match() {
        assert!(GrantScope::of(None, None, true, Some("DELETE"), None).is_err());
        assert!(GrantScope::of(None, None, true, None, Some("not-a-name")).unwrap().validate().is_err());
    }

    #[test]
    fn nothing_stated_is_still_the_whole_destination() {
        assert_eq!(GrantScope::of(None, None, true, None, None).unwrap(), GrantScope::everything());
        assert!(!GrantScope::everything().narrows_graphql());
        assert!(GrantScope::everything().admits_operation(OperationType::Mutation));
    }
}
