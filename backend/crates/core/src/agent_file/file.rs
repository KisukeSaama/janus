//! `JANUS.md`, the file a coding agent reads before it writes a call (`AgentFile.java`).
//!
//! The prose is Java's text blocks, extracted verbatim into `template.txt`, `conversion_note.txt` and
//! `graphql_note.txt` (incidental indentation and trailing spaces stripped, as `javac` does), so the
//! console download and the MCP tool keep describing the gateway in the same words. Its numbered
//! `%N$s` placeholders are filled in one pass, like `String.formatted`.

use chrono::NaiveDate;

pub const FILE_NAME: &str = "JANUS.md";
pub const PLACEHOLDER_SERVICE: &str = "your-service";

const TEMPLATE: &str = include_str!("template.txt");
const CONVERSION_NOTE: &str = include_str!("conversion_note.txt");
const GRAPHQL_NOTE: &str = include_str!("graphql_note.txt");

/// One API the service may call (`AgentFile.Api`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Api {
    pub name: String,
    pub slug: String,
    pub normalize_json: bool,
    /// The path this service may call under, when its grant names one.
    pub path_prefix: Option<String>,
    /// The methods it may use, when its grant names any; empty is all of them.
    pub methods: Vec<String>,
    /// Whether somebody has connected an account here, so calls must say whom they speak for.
    pub connected: bool,
    /// Where its GraphQL endpoint is, when it is a GraphQL API.
    pub graphql_path: Option<String>,
    /// `QUERY`, `MUTATION`, `SUBSCRIPTION`, in that order.
    pub graphql_operations: Vec<String>,
    pub graphql_root_fields: Vec<String>,
}

/// Whom the file is written for (`AgentFile.Target`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Where Janus answers.
    pub origin: String,
    /// The calling service this file is written for.
    pub service_name: String,
    /// The id it presents.
    pub application_id: String,
    /// Every API that service may already call.
    pub apis: Vec<Api>,
    /// The day the grants were read, which is what dates the file in the repository.
    pub as_of: NaiveDate,
}

/// The file for no service in particular.
pub fn placeholder(origin: &str, as_of: NaiveDate) -> Target {
    Target {
        origin: origin.to_string(),
        service_name: PLACEHOLDER_SERVICE.to_string(),
        application_id: "00000000-0000-0000-0000-000000000000".to_string(),
        apis: Vec::new(),
        as_of,
    }
}

pub fn render(target: &Target) -> String {
    let service = if target.service_name == PLACEHOLDER_SERVICE {
        "this service".to_string()
    } else {
        format!("`{}`", target.service_name)
    };
    let values = [
        target.origin.clone(),
        target.application_id.clone(),
        target.service_name.clone(),
        api_list(&target.apis),
        conversion_note(&target.apis).to_string(),
        graphql_note(&target.apis).to_string(),
        service,
        target.as_of.format("%Y-%m-%d").to_string(),
    ];
    format_positional(TEMPLATE, &values)
}

/// One line per API: its name, the gateway path its routes hang off, and what a caller cannot
/// infer — how much of it this service may reach, and whether it must say whom a call speaks for.
pub fn api_list(apis: &[Api]) -> String {
    if apis.is_empty() {
        return "None yet. Follow the next section before writing any call.".to_string();
    }
    apis.iter()
        .map(|api| {
            let mut notes: Vec<String> = Vec::new();
            if api.normalize_json {
                notes.push("**JSON**".into());
            }
            if let Some(prefix) = api.path_prefix.as_deref().filter(|p| has_text(p)) {
                notes.push(format!("only `{prefix}` and under"));
            }
            if !api.methods.is_empty() {
                notes.push(format!("only {}", api.methods.join(", ")));
            }
            if let Some(path) = api.graphql_path.as_deref().filter(|p| has_text(p)) {
                notes.push(format!("**GraphQL** at `{path}`"));
            }
            if !api.graphql_operations.is_empty() {
                let lowered: Vec<String> = api
                    .graphql_operations
                    .iter()
                    .map(|o| o.to_lowercase())
                    .collect();
                notes.push(format!("only {}", lowered.join(", ")));
            }
            if !api.graphql_root_fields.is_empty() {
                notes.push(format!(
                    "root fields {}",
                    api.graphql_root_fields.join(", ")
                ));
            }
            if api.connected {
                notes.push("app **and** account".into());
            }
            let suffix = if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join(", "))
            };
            format!("- **{}**: `/gateway/{}/…`{suffix}", api.name, api.slug)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Written only when something is actually converted.
pub fn conversion_note(apis: &[Api]) -> &'static str {
    if apis.iter().any(|a| a.normalize_json) {
        CONVERSION_NOTE
    } else {
        ""
    }
}

/// Written only when a listed API is a GraphQL one.
pub fn graphql_note(apis: &[Api]) -> &'static str {
    if apis
        .iter()
        .any(|a| a.graphql_path.as_deref().is_some_and(has_text))
    {
        GRAPHQL_NOTE
    } else {
        ""
    }
}

/// `String.isBlank` negated: Java's notion of whitespace is close enough to Unicode's here.
fn has_text(value: &str) -> bool {
    !value.trim().is_empty()
}

/// `String.formatted` for `%N$s` only: one pass, so a value is never itself read as a placeholder.
fn format_positional(template: &str, values: &[String]) -> String {
    let mut out = String::with_capacity(template.len() + 512);
    let mut rest = template;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let index = tail[..digits].parse::<usize>().ok();
        match index {
            Some(n) if n >= 1 && n <= values.len() && tail[digits..].starts_with("$s") => {
                out.push_str(&values[n - 1]);
                rest = &tail[digits + 2..];
            }
            _ => {
                out.push('%');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    //! `AgentFileTest.java`.
    use super::*;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 9, 22).unwrap()
    }

    fn api(name: &str, slug: &str) -> Api {
        Api {
            name: name.into(),
            slug: slug.into(),
            ..Api::default()
        }
    }

    #[test]
    fn the_placeholder_tells_the_agent_to_ask_first() {
        let file = render(&placeholder("https://janus.example.com", day()));
        assert!(file.starts_with("# Janus gateway\n"));
        assert!(file.contains("JANUS_URL=https://janus.example.com"));
        assert!(file.contains("None yet. Follow the next section before writing any call."));
        assert!(file.contains("**Registry → Applications**: on this service,"));
        assert!(!file.contains('%'));
    }

    #[test]
    fn the_file_is_dated_and_says_what_a_stale_one_looks_like() {
        let file = render(&placeholder("https://janus.example.com", day()));
        assert!(file.contains("Written 2026-09-22, and true that day."));
        assert!(file.contains("403 `grant_missing`"));
        assert!(file.contains("Do not work around"));
        assert!(file.contains("do not edit the list by hand"));
        assert!(!file.contains("add the new slug to this file"));
    }

    #[test]
    fn an_unlisted_api_names_both_ways_to_get_it() {
        let file = render(&placeholder("https://janus.example.com", day()));
        assert!(file.contains("`https://janus.example.com/mcp`"));
        assert!(file.contains("`create_grant`"));
        assert!(file.contains("Without those tools, ask the operator."));
        assert!(file.contains("never ask anyone for its key"));
    }

    #[test]
    fn a_service_fetches_its_own_key_and_never_logs_what_redeems_it() {
        let file = render(&placeholder("https://janus.example.com", day()));
        let bootstrap = &file[file.find("## Bootstrap").expect("a Bootstrap section")..file.find("## Calling").unwrap()];
        assert!(bootstrap.contains("POST $JANUS_URL/oauth/device_authorization"));
        assert!(bootstrap.contains("grant_type=urn:ietf:params:oauth:grant-type:device_code"));
        assert!(bootstrap.contains("Never log `device_code`"));
        assert!(bootstrap.contains("`approve_enrollment`"));
        for answer in ["authorization_pending", "slow_down", "access_denied", "expired_token"] {
            assert!(bootstrap.contains(answer), "{answer}");
        }
        assert!(file.contains("fetched by the service itself (Bootstrap)"));
        assert!(file.contains("`request_credential` gives"));
    }

    #[test]
    fn a_service_is_named_and_its_apis_listed() {
        let file = render(&Target {
            origin: "https://janus.example.com".into(),
            service_name: "orders".into(),
            application_id: "0f1e2d3c-0000-0000-0000-000000000000".into(),
            apis: vec![api("Spotify", "spotify")],
            as_of: day(),
        });
        assert!(file.contains(
            "JANUS_APPLICATION_ID=0f1e2d3c-0000-0000-0000-000000000000   # this service (orders)"
        ));
        assert!(file.contains("- **Spotify**: `/gateway/spotify/…`\n"));
        assert!(file.contains("on `orders`,"));
    }

    #[test]
    fn a_narrowed_grant_is_written_as_the_ceiling_it_is() {
        let line = api_list(&[Api {
            name: "GitHub".into(),
            slug: "github".into(),
            normalize_json: true,
            path_prefix: Some("/repos".into()),
            methods: vec!["GET".into(), "HEAD".into()],
            connected: true,
            graphql_path: Some("/graphql".into()),
            graphql_operations: vec!["QUERY".into()],
            graphql_root_fields: vec!["viewer".into()],
        }]);
        assert_eq!(
            line,
            "- **GitHub**: `/gateway/github/…` (**JSON**, only `/repos` and under, only GET, HEAD, \
             **GraphQL** at `/graphql`, only query, root fields viewer, app **and** account)"
        );
    }

    #[test]
    fn notes_appear_only_when_something_calls_for_them() {
        let plain = render(&placeholder("https://j", day()));
        assert!(!plain.contains("APIs marked **JSON**"));
        assert!(!plain.contains("APIs marked **GraphQL**"));

        let converted = Api {
            normalize_json: true,
            ..api("Plex", "plex")
        };
        assert!(conversion_note(&[converted]).contains("APIs marked **JSON**"));
    }

    /// The notes slot in between the API list's closing paragraph and the errors section, separated
    /// by blank lines exactly as Java's text blocks join.
    #[test]
    fn notes_are_spliced_with_the_blank_lines_java_wrote() {
        let plain = render(&placeholder("https://j", day()));
        assert!(plain.contains("is not reachable at all.\n\n## Errors\n"));
        let mut target = placeholder("https://j", day());
        target.apis = vec![Api {
            normalize_json: true,
            graphql_path: Some("/graphql".into()),
            ..api("Plex", "plex")
        }];
        let both = render(&target);
        assert!(both.contains("is not reachable at all.\n\nAPIs marked **JSON**"));
        assert!(both.contains("if you ever need it.\n\nAPIs marked **GraphQL**"));
        assert!(both.contains("says how many.\n\n## Errors\n"));
        assert!(both.ends_with("Then fetch this file again, with the new slug on it.\n"));
    }

    #[test]
    fn a_value_is_never_read_as_a_placeholder() {
        let mut target = placeholder("https://j", day());
        target.service_name = "odd%2$sname".into();
        let file = render(&target);
        assert!(file.contains("# this service (odd%2$sname)"));
    }
}
