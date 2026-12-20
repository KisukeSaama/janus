//! The administration chain (`SecurityConfig.admin`): session cookie or HTTP Basic, CSRF, the
//! sign-in throttle, CORS for the console, and the route authorization table. Everything not
//! explicitly permitted is denied.
//!
//! Order, as Spring ran it: session → CORS → CSRF → throttle → Basic → authorization → handler →
//! throttle bookkeeping. A caller who presented nothing is told to sign in (401 `not_signed_in`,
//! `WWW-Authenticate: Basic` unless the request came from a page, i.e. has `Sec-Fetch-Mode`); one
//! who is signed in without the role is refused (403 `forbidden`).

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;

use super::cors::{self, CorsOutcome, CorsPolicy};
use crate::audit::{AuditAction, AuditActor};
use crate::auth::session::{self, read_cookie};
use crate::auth::{AccountRole, ConsoleUser, accounts, csrf, delegation, delegation_refusal};
use crate::error::{ApiError, ErrorCode};
use crate::http::client_ip::{ClientIp, RequestSecure};
use crate::state::AppState;

const CHALLENGE: &str = "Basic realm=\"Janus\", charset=\"UTF-8\"";

/// Names, on a request made with HTTP Basic, the account (identifier or login) it acts for. A
/// console session chooses once instead, with `PUT /api/admin/session/acting-as`.
pub const ACT_AS_HEADER: &str = "x-janus-act-as";

/// `AdminAuthenticationEntryPoint`: 401 `not_signed_in`, with the Basic challenge only for callers
/// that are not a page.
pub fn not_signed_in(headers: &HeaderMap) -> ApiError {
    let e = ApiError::new(StatusCode::UNAUTHORIZED, ErrorCode::NotSignedIn, "Not signed in").without_instance();
    if headers.contains_key("sec-fetch-mode") { e } else { e.with_header(header::WWW_AUTHENTICATE, CHALLENGE) }
}

fn forbidden() -> ApiError {
    ApiError::forbidden().without_instance()
}

/// What the authorization table says about a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Permit,
    Authenticated,
    Roles(&'static [AccountRole]),
    Deny,
}

const ADMINS: &[AccountRole] = &[AccountRole::SuperAdmin, AccountRole::Admin];
const SUPER: &[AccountRole] = &[AccountRole::SuperAdmin];

/// `/x/**` in Spring matches `/x` and everything under it.
fn under(path: &str, prefix: &str) -> bool {
    path == prefix || path.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('/'))
}

/// The admin chain's `authorizeHttpRequests`, first match wins.
pub fn rule(method: &Method, path: &str) -> Rule {
    if under(path, "/actuator/health") {
        return Rule::Permit;
    }
    if path == "/api/admin/session" && (method == Method::GET || method == Method::POST) {
        return Rule::Permit;
    }
    if method == Method::GET && path == "/oauth/callback" {
        return Rule::Permit;
    }
    if under(path, "/actuator/metrics") {
        return Rule::Roles(SUPER);
    }
    if method == Method::DELETE && path == "/api/admin/gateway/cache" {
        return Rule::Roles(SUPER);
    }
    if under(path, "/api/admin/accounts") {
        return Rule::Roles(ADMINS);
    }
    if under(path, "/api/admin/providers")
        && (method == Method::POST || method == Method::PUT || method == Method::DELETE)
    {
        return Rule::Roles(ADMINS);
    }
    if method == Method::PUT && path == "/api/admin/settings" {
        return Rule::Roles(ADMINS);
    }
    if under(path, "/api/admin") {
        return Rule::Authenticated;
    }
    Rule::Deny
}

fn allows(rule: Rule, user: Option<&ConsoleUser>) -> bool {
    match rule {
        Rule::Permit => true,
        Rule::Authenticated => user.is_some(),
        Rule::Roles(roles) => user.is_some_and(|u| roles.contains(&u.effective_role())),
        Rule::Deny => false,
    }
}

/// `BasicAuthenticationConverter`: `None` without a Basic header, `Err` for one that cannot be read.
fn basic_credentials(headers: &HeaderMap) -> Option<Result<(String, String), ()>> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    if raw.len() < 5 || !raw[..5].eq_ignore_ascii_case("basic") {
        return None;
    }
    if raw.len() == 5 {
        return Some(Err(()));
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(raw[6..].trim()).map_err(|_| ());
    Some(decoded.and_then(|bytes| {
        let text = String::from_utf8(bytes).map_err(|_| ())?;
        let (user, pass) = text.split_once(':').ok_or(())?;
        Ok((user.to_string(), pass.to_string()))
    }))
}

pub async fn admin_chain(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let headers = req.headers().clone();
    let secure = req.extensions().get::<RequestSecure>().copied().unwrap_or_default().0;
    let client = req.extensions().get::<ClientIp>().map(|c| c.0.clone()).unwrap_or_default();

    // The session, if the cookie names a live one.
    let mut principal = read_cookie(&headers, session::COOKIE_NAME).and_then(|id| state.sessions.get(&id));

    // CORS, configured for /api/admin/** only.
    let policy = under(&path, "/api/admin").then(|| CorsPolicy::admin(&state.config.cors_origins));
    let cors_headers = match cors::process(policy.as_ref(), &method, &headers, secure) {
        CorsOutcome::Respond(response) => return response,
        CorsOutcome::Continue(h) => h,
    };

    // CSRF. The token is "loaded" (and its cookie written when new) by the check, or later by the
    // cookie filter that runs once Basic has passed.
    let existing = read_cookie(&headers, csrf::COOKIE_NAME).filter(|t| !t.is_empty());
    let token = existing.clone().unwrap_or_else(csrf::new_token);
    let mut write_csrf_cookie = false;
    let presented_authorization = headers.contains_key(header::AUTHORIZATION);
    let finish = |mut response: Response, write_cookie: bool| {
        if write_cookie
            && existing.is_none()
            && let Ok(v) = HeaderValue::from_str(&csrf::cookie(&token, secure))
        {
            response.headers_mut().append(header::SET_COOKIE, v);
        }
        cors::finish(&mut response, cors_headers.clone());
        response
    };
    if csrf::requires_protection(&method) && !csrf::is_exempt(&headers) {
        write_csrf_cookie = true;
        if !csrf::matches(&token, csrf::presented(&headers)) {
            let refusal = if principal.is_some() { forbidden() } else { not_signed_in(&headers) };
            return finish(refusal.into_response(), true);
        }
    }

    // The sign-in throttle: a blocked address is refused before any password is compared.
    //
    // Health is exempt, as it already is from the per-address volume ceiling. It compares no
    // password, so there is nothing for a block to protect there; and the address being blocked is
    // often the one the orchestrator probes from — the reverse proxy, a shared NAT — so refusing it
    // turned somebody's failed sign-ins into a container reported unhealthy and restarted.
    let throttle_key = format!("admin:{client}");
    let blocked = if under(&path, "/actuator/health") { 0 } else { state.throttle.blocked_for_seconds(&throttle_key) };
    if blocked > 0 {
        let refusal = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::AuthenticationThrottled,
            "Too many failed sign-in attempts",
        )
        .retry_after(blocked)
        .without_instance();
        return finish(refusal.into_response(), write_csrf_cookie);
    }

    // HTTP Basic.
    let mut response = None;
    match basic_credentials(&headers) {
        None => {}
        Some(Err(())) => response = Some(not_signed_in(&headers).into_response()),
        // `BasicAuthenticationFilter.authenticationIsRequired`: a session already holding this
        // user is not re-checked.
        Some(Ok((username, password))) if principal.as_ref().is_none_or(|p| p.username != username) => {
            match accounts::authenticate(&state.db, &state.passwords, &username, &password).await {
                Ok(Some(user)) => principal = Some(user),
                Ok(None) => {
                    principal = None;
                    response = Some(not_signed_in(&headers).into_response());
                }
                Err(err) => {
                    tracing::error!("Console authentication failed: {err}");
                    principal = None;
                    response = Some(not_signed_in(&headers).into_response());
                }
            }
        }
        Some(Ok(_)) => {}
    }

    let response = match response {
        Some(r) => r,
        None => match act_for(&state, principal.as_mut(), &headers, presented_authorization, &method, &path).await {
            Err(refusal) => {
                write_csrf_cookie = true;
                refusal.into_response()
            }
            Ok(()) => {
                write_csrf_cookie = true;
                let rule = rule(&method, &path);
                if !allows(rule, principal.as_ref()) {
                    if principal.is_none() {
                        not_signed_in(&headers).into_response()
                    } else {
                        forbidden().into_response()
                    }
                } else {
                    if let Some(user) = principal {
                        req.extensions_mut().insert(user);
                    }
                    next.run(req).await
                }
            }
        },
    };

    // Only requests that carried credentials count: most 401s are expired sessions.
    if presented_authorization {
        if response.status() == StatusCode::UNAUTHORIZED {
            state.throttle.record_failure(&throttle_key);
            if let Err(err) = state
                .audit
                .record_authentication_denied(
                    AuditActor::Admin,
                    AuditAction::AdminAuthentication,
                    method.as_str(),
                    &path,
                    401,
                    "Invalid administrator credentials",
                )
                .await
            {
                tracing::error!("Failed to record a refused sign-in: {err}");
            }
        } else {
            state.throttle.record_success(&throttle_key);
        }
    }
    finish(response, write_csrf_cookie)
}

/// Puts the workspace this request acts in on `principal`, and holds the request to what the
/// delegation allows there ([`delegation::permits`]). A session whose delegation ended is returned to
/// its own person; the request that found out is refused rather than carried out in the wrong
/// workspace, unless it was only asking about the session itself.
async fn act_for(
    state: &AppState,
    principal: Option<&mut ConsoleUser>,
    headers: &HeaderMap,
    basic: bool,
    method: &Method,
    path: &str,
) -> Result<(), ApiError> {
    let Some(user) = principal else { return Ok(()) };
    let named = headers.get(ACT_AS_HEADER).filter(|_| basic).map(|v| v.to_str().unwrap_or_default().to_string());
    let owner = match named {
        Some(named) => Some(delegation::owner_named(&state.db, &named).await?.unwrap_or(uuid::Uuid::nil())),
        None => user.session_id.as_deref().and_then(|id| state.sessions.acting_for(id)),
    };
    let Some(owner) = owner else { return Ok(()) };
    let acting = delegation::resolve(&state.db, user.id, owner).await?;
    if acting.ended()
        && let Some(id) = user.session_id.as_deref()
    {
        state.sessions.set_acting_for(id, None);
        if under(path, "/api/admin/session") {
            return Ok(());
        }
    }
    if !delegation::permits(acting.level, method, path) {
        // Out of every delegate's reach, not only this one's: saying which level would mislead.
        if !acting.ended() && !delegation::permits(Some(delegation::DelegationLevel::Manager), method, path) {
            let who = if acting.display_name.is_empty() { "somebody" } else { acting.display_name.as_str() };
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::DelegationInsufficient,
                format!("This is not available while acting for {who}; return to your own workspace first"),
            )
            .without_instance());
        }
        return Err(delegation_refusal(&acting).without_instance());
    }
    user.acting = Some(acting);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authorization_table_matches_security_config() {
        use Rule::*;
        assert_eq!(rule(&Method::GET, "/actuator/health"), Permit);
        assert_eq!(rule(&Method::GET, "/actuator/health/readiness"), Permit);
        assert_eq!(rule(&Method::GET, "/api/admin/session"), Permit);
        assert_eq!(rule(&Method::POST, "/api/admin/session"), Permit);
        assert_eq!(rule(&Method::DELETE, "/api/admin/session"), Authenticated);
        assert_eq!(rule(&Method::GET, "/actuator/metrics/janus.gateway.requests"), Roles(SUPER));
        assert_eq!(rule(&Method::DELETE, "/api/admin/gateway/cache"), Roles(SUPER));
        assert_eq!(rule(&Method::GET, "/api/admin/gateway/traffic"), Authenticated);
        assert_eq!(rule(&Method::GET, "/api/admin/accounts"), Roles(ADMINS));
        assert_eq!(rule(&Method::POST, "/api/admin/accounts/x/transfer"), Roles(ADMINS));
        assert_eq!(rule(&Method::GET, "/api/admin/providers"), Authenticated);
        assert_eq!(rule(&Method::POST, "/api/admin/providers/x/ping"), Roles(ADMINS));
        assert_eq!(rule(&Method::DELETE, "/api/admin/providers/x/cache"), Roles(ADMINS));
        assert_eq!(rule(&Method::PUT, "/api/admin/settings"), Roles(ADMINS));
        assert_eq!(rule(&Method::GET, "/api/admin/settings"), Authenticated);
        assert_eq!(rule(&Method::GET, "/api/admin"), Authenticated);
        assert_eq!(rule(&Method::GET, "/api/adminx"), Deny);
        assert_eq!(rule(&Method::GET, "/api/other"), Deny);
        assert_eq!(rule(&Method::GET, "/actuator/info"), Deny);
    }

    #[test]
    fn basic_headers_are_read_like_spring() {
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::AUTHORIZATION, v.parse().unwrap());
            m
        };
        assert_eq!(basic_credentials(&h("Basic YWRtaW46cHc6eA==")), Some(Ok(("admin".into(), "pw:x".into()))));
        assert_eq!(basic_credentials(&h("basic YWRtaW46cHc=")), Some(Ok(("admin".into(), "pw".into()))));
        assert_eq!(basic_credentials(&h("Basic")), Some(Err(())));
        assert_eq!(basic_credentials(&h("Basic !!!")), Some(Err(())));
        assert_eq!(basic_credentials(&h("Basic bm9jb2xvbg==")), Some(Err(())));
        assert_eq!(basic_credentials(&h("Bearer x")), None);
        assert_eq!(basic_credentials(&HeaderMap::new()), None);
    }

    #[test]
    fn the_challenge_is_withheld_from_pages() {
        let mut h = HeaderMap::new();
        let r = not_signed_in(&h).into_response();
        assert_eq!(r.headers()["www-authenticate"], CHALLENGE);
        h.insert("sec-fetch-mode", "cors".parse().unwrap());
        assert!(not_signed_in(&h).into_response().headers().get("www-authenticate").is_none());
    }
}
