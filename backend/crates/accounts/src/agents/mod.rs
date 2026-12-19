//! `GET /api/admin/agent-file` (`io.janus.agents`): `JANUS.md` for one of the caller's services,
//! written from what the gateway would do right now.
//!
//! Only what would be forwarded is listed: an API behind a disabled grant, service, destination or
//! credential is one the file would promise and the gateway would refuse.

pub mod file;

use axum::extract::State;
use chrono::{DateTime, Utc};
use janus_core::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// `AgentFileService.Rendered`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rendered {
    pub file_name: String,
    pub content: String,
    /// How many APIs the file lists, which is what the console says about it.
    pub api_count: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderQuery {
    /// Read as text so that an empty value means "none", as Spring's UUID conversion has it.
    application_id: Option<String>,
}

pub async fn render_handler(
    State(state): State<AppState>,
    user: ConsoleUser,
    ApiQuery(query): ApiQuery<RenderQuery>,
) -> ApiResult<ApiJson<Rendered>> {
    let application_id =
        match query.application_id.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(raw) => Some(Uuid::parse_str(raw).map_err(|_| {
                ApiError::parameter("Parameter 'applicationId' has an unusable value")
            })?),
        };
    Ok(ApiJson(
        render(&state, &user, application_id, Utc::now()).await?,
    ))
}

/// The file for one service, or the placeholder when none is named. `now` dates it (UTC day).
pub async fn render(
    state: &AppState,
    user: &ConsoleUser,
    application_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> ApiResult<Rendered> {
    let today = now.date_naive();
    let origin = origin(&state.config.public_url);
    let Some(application_id) = application_id else {
        return Ok(rendered(file::placeholder(&origin, today)));
    };
    let owner = user.owner_filter();
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM applications WHERE id = $1 AND owner_id = $2")
            .bind(application_id)
            .bind(owner)
            .fetch_optional(&state.db)
            .await?;
    let Some(name) = name else {
        return Err(ApiError::not_found("Application not found"));
    };
    let rows = sqlx::query_as::<_, LiveGrant>(
        "SELECT p.name, p.slug, p.normalize_json, p.graphql_path, g.path_prefix, g.allowed_methods, \
                g.graphql_operations, g.graphql_root_fields, (c.authorized_at IS NOT NULL) AS connected \
           FROM grants g \
           JOIN applications a ON a.id = g.application_id \
           JOIN providers p ON p.id = g.provider_id \
           JOIN credentials c ON c.id = g.credential_id \
          WHERE a.owner_id = $1 AND g.application_id = $2 \
            AND g.enabled AND a.enabled AND p.enabled AND c.enabled",
    )
    .bind(owner)
    .bind(application_id)
    .fetch_all(&state.db)
    .await?;
    let mut apis: Vec<file::Api> = rows.into_iter().map(LiveGrant::into_api).collect();
    // String.CASE_INSENSITIVE_ORDER; the sort is stable, as a Java stream's is.
    apis.sort_by(|a, b| case_insensitive(&a.name, &b.name));
    Ok(rendered(file::Target {
        origin,
        service_name: name,
        application_id: application_id.to_string(),
        apis,
        as_of: today,
    }))
}

fn rendered(target: file::Target) -> Rendered {
    Rendered {
        file_name: file::FILE_NAME.to_string(),
        content: file::render(&target),
        api_count: target.apis.len(),
    }
}

/// `janus.public-url` without its trailing slash.
fn origin(public_url: &str) -> String {
    public_url
        .strip_suffix('/')
        .unwrap_or(public_url)
        .to_string()
}

/// `String.CASE_INSENSITIVE_ORDER`: character by character, upper-cased then lower-cased.
fn case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    let fold = |c: char| {
        c.to_uppercase()
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let left = a.chars().map(fold);
    let right = b.chars().map(fold);
    left.cmp(right)
}

#[derive(sqlx::FromRow)]
struct LiveGrant {
    name: String,
    slug: String,
    normalize_json: bool,
    graphql_path: Option<String>,
    path_prefix: Option<String>,
    allowed_methods: Option<String>,
    graphql_operations: Option<String>,
    graphql_root_fields: Option<String>,
    connected: bool,
}

/// `GrantScope.orderedMethods`: the known methods, in this order.
const KNOWN_METHODS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
/// `OperationType` declaration order.
const OPERATIONS: [&str; 3] = ["QUERY", "MUTATION", "SUBSCRIPTION"];

impl LiveGrant {
    fn into_api(self) -> file::Api {
        let methods: Vec<String> = split(self.allowed_methods.as_deref())
            .iter()
            .map(|m| m.to_uppercase())
            .collect();
        let operations: Vec<String> = split(self.graphql_operations.as_deref())
            .iter()
            .map(|o| o.to_uppercase())
            .collect();
        let mut root_fields: Vec<String> = split(self.graphql_root_fields.as_deref());
        root_fields.sort();
        root_fields.dedup();
        file::Api {
            name: self.name,
            slug: self.slug,
            normalize_json: self.normalize_json,
            path_prefix: self.path_prefix.filter(|p| !p.trim().is_empty()),
            methods: KNOWN_METHODS
                .iter()
                .filter(|k| methods.iter().any(|m| m == *k))
                .map(|k| k.to_string())
                .collect(),
            connected: self.connected,
            graphql_path: self.graphql_path,
            graphql_operations: OPERATIONS
                .iter()
                .filter(|k| operations.iter().any(|o| o == *k))
                .map(|k| k.to_string())
                .collect(),
            graphql_root_fields: root_fields,
        }
    }
}

/// `GrantScope.split`: comma separated, blanks dropped, each part trimmed.
fn split(value: Option<&str>) -> Vec<String> {
    value
        .map(|v| {
            v.split(',')
                .filter(|p| !p.trim().is_empty())
                .map(|p| p.trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_reads_its_scope_in_the_order_java_kept() {
        let api = LiveGrant {
            name: "GitHub".into(),
            slug: "github".into(),
            normalize_json: false,
            graphql_path: Some("/graphql".into()),
            path_prefix: Some(" ".into()),
            allowed_methods: Some("delete, get,,HEAD".into()),
            graphql_operations: Some("SUBSCRIPTION,QUERY".into()),
            graphql_root_fields: Some("viewer,repository,viewer".into()),
            connected: false,
        }
        .into_api();
        assert_eq!(api.path_prefix, None);
        assert_eq!(api.methods, ["GET", "HEAD", "DELETE"]);
        assert_eq!(api.graphql_operations, ["QUERY", "SUBSCRIPTION"]);
        assert_eq!(api.graphql_root_fields, ["repository", "viewer"]);
    }

    #[test]
    fn names_sort_without_regard_to_case() {
        let mut names = vec!["spotify", "GitHub", "apple", "Twitch"];
        names.sort_by(|a, b| case_insensitive(a, b));
        assert_eq!(names, ["apple", "GitHub", "spotify", "Twitch"]);
        assert_eq!(origin("https://j.example.com/"), "https://j.example.com");
    }
}
