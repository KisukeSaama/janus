//! The console's own session (`SessionController.java` + `SessionService.java`):
//!
//! - `GET /api/admin/session` — who is signed in; 401 when nobody. Reachable anonymously, which is
//!   also what puts the CSRF cookie in place before sign-in.
//! - `POST /api/admin/session` `{"username","password"}` — signs in, throttled per address.
//! - `DELETE /api/admin/session` — signs out (204).
//!
//! The 401 and 429 here are `SessionController`'s own handlers: plain `ProblemDetail`s without
//! `code`, `correlationId` or `X-Janus-Error` ([`ApiError::bare`]).

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::session::{self, read_cookie};
use super::{AccountRole, ConsoleUser, accounts};
use crate::audit::{AuditAction, AuditActor};
use crate::error::{ApiError, ApiResult};
use crate::extract::ApiJson;
use crate::http::client_ip::ClientIp;
use crate::state::AppState;
use crate::validation::Validator;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/admin/session", get(current).post(sign_in).delete(sign_out))
}

/// `SessionService.Identity`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: AccountRole,
}

impl From<&ConsoleUser> for Identity {
    fn from(user: &ConsoleUser) -> Self {
        Self { id: user.id, username: user.username.clone(), display_name: user.display_name.clone(), role: user.role }
    }
}

#[derive(Debug, Deserialize)]
pub struct Credentials {
    pub username: Option<String>,
    pub password: Option<String>,
}

fn unauthenticated() -> ApiError {
    ApiError::bare(StatusCode::UNAUTHORIZED, "Not signed in")
}

async fn current(user: Option<ConsoleUser>) -> ApiResult<ApiJson<Identity>> {
    let user = user.ok_or_else(unauthenticated)?;
    Ok(ApiJson(Identity::from(&user)))
}

async fn sign_in(
    State(state): State<AppState>,
    ClientIp(client): ClientIp,
    headers: HeaderMap,
    ApiJson(credentials): ApiJson<Credentials>,
) -> Result<Response, ApiError> {
    let mut v = Validator::new();
    v.not_blank("username", credentials.username.as_deref()).not_blank("password", credentials.password.as_deref());
    v.finish()?;
    let (username, password) = (credentials.username.unwrap_or_default(), credentials.password.unwrap_or_default());

    // Keyed by address, not by username: locking an account by name hands anybody a denial of
    // service against a colleague whose login they know.
    let throttle_key = format!("admin:{client}");
    if state.throttle.is_blocked(&throttle_key) {
        return Err(ApiError::bare(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many failed sign-in attempts. Wait before trying again.",
        ));
    }

    let Some(user) = accounts::authenticate(&state.db, &state.passwords, &username, &password).await? else {
        state.throttle.record_failure(&throttle_key);
        // Disabled, unknown, wrong password: one answer for all three.
        state
            .audit
            .record_authentication_denied(
                AuditActor::Admin,
                AuditAction::AdminAuthentication,
                "POST",
                "/api/admin/session",
                401,
                "Invalid console credentials",
            )
            .await?;
        return Err(unauthenticated());
    };

    state.throttle.record_success(&throttle_key);
    // A session fixed before the sign-in is not the one that ends up authenticated.
    if let Some(existing) = read_cookie(&headers, session::COOKIE_NAME) {
        state.sessions.invalidate(&existing);
    }
    let session_id = state.sessions.create(&user);
    accounts::mark_signed_in(&state.db, user.id, chrono::Utc::now()).await?;
    state.audit.record_admin(Some(&user), AuditAction::AccountSignedIn, None, Some(&user.username)).await?;

    let mut response = ApiJson(Identity::from(&user)).into_response();
    if let Ok(cookie) = HeaderValue::from_str(&state.sessions.cookie(&session_id)) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(response)
}

async fn sign_out(State(state): State<AppState>, user: Option<ConsoleUser>, req: Request) -> ApiResult<StatusCode> {
    if let Some(user) = &user {
        state.audit.record_admin(Some(user), AuditAction::AccountSignedOut, None, Some(&user.username)).await?;
    }
    if let Some(id) = read_cookie(req.headers(), session::COOKIE_NAME) {
        state.sessions.invalidate(&id);
    }
    Ok(StatusCode::NO_CONTENT)
}
