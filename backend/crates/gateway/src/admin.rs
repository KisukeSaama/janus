//! `GET /api/admin/gateway/traffic` and `DELETE /api/admin/gateway/cache`
//! (`GatewayTrafficAdminController.java`), and the gateway timer in the Actuator format.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use janus_core::audit::AuditAction;
use janus_core::auth::ConsoleUser;
use janus_core::error::{ApiError, ErrorCode};
use janus_core::state::AppState;
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::response_cache::CacheStatus;
use crate::traffic::Gateway;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheReport {
    pub enabled: bool,
    pub entries: usize,
    pub bytes: u64,
    pub max_entries: u32,
    pub max_bytes: u64,
    pub stores: u64,
    pub evictions: u64,
    pub outcomes: BTreeMap<String, u64>,
    pub hit_ratio: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizationReport {
    pub enabled: bool,
    pub providers: usize,
    pub grants: usize,
    pub hit_ratio: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CooldownReport {
    pub provider_id: Uuid,
    pub provider_name: String,
    pub provider_slug: String,
    pub until: DateTime<Utc>,
    pub status: u16,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub cache: CacheReport,
    pub authorization: AuthorizationReport,
    pub cooldowns: Vec<CooldownReport>,
}

fn ratio(part: u64, whole: u64) -> f64 {
    if whole == 0 { 0.0 } else { part as f64 / whole as f64 }
}

/// What the gateway holds, and who is refusing traffic, soonest pause first.
pub async fn report(gateway: &Gateway) -> Result<Report, crate::failure::Failure> {
    let stats = gateway.cache.stats();
    let count = |status: CacheStatus| stats.outcomes.iter().find(|(n, _)| *n == status.name()).map_or(0, |(_, c)| *c);
    let spared = count(CacheStatus::Hit)
        + count(CacheStatus::Stale)
        + count(CacheStatus::Revalidated)
        + count(CacheStatus::Coalesced);
    let considered = spared + count(CacheStatus::Miss);
    let cache = CacheReport {
        enabled: stats.enabled,
        entries: stats.entries,
        bytes: stats.bytes,
        max_entries: stats.max_entries,
        max_bytes: stats.max_bytes,
        stores: stats.stores,
        evictions: stats.evictions,
        outcomes: stats.outcomes.iter().map(|(n, c)| (n.to_string(), *c)).collect(),
        hit_ratio: ratio(spared, considered),
    };
    let registry = gateway.authorizations.stats();
    let authorization = AuthorizationReport {
        enabled: registry.enabled,
        providers: registry.providers,
        grants: registry.grants,
        hit_ratio: ratio(registry.hits, registry.hits + registry.misses),
    };
    let mut pauses = gateway.cooldown.active();
    pauses.sort_by_key(|p| p.until);
    let ids: Vec<Uuid> = pauses.iter().map(|p| p.provider_id).collect();
    let names = gateway.registry.names(ids).await?;
    let cooldowns = pauses
        .into_iter()
        .filter_map(|pause| {
            let (name, slug) = names.get(&pause.provider_id)?.clone();
            Some(CooldownReport {
                provider_id: pause.provider_id,
                provider_name: name,
                provider_slug: slug,
                until: pause.until,
                status: pause.status,
            })
        })
        .collect();
    Ok(Report { cache, authorization, cooldowns })
}

pub async fn traffic(State(state): State<AppState>, _user: ConsoleUser) -> Response {
    match report(&state.ext::<Gateway>()).await {
        Ok(report) => Json(report).into_response(),
        Err(failure) => failure.into_response_with(&Default::default()),
    }
}

pub async fn purge(State(state): State<AppState>, user: ConsoleUser) -> Response {
    let dropped = state.ext::<Gateway>().purge_cache();
    let stated = format!("{dropped} entries");
    if let Err(err) = state.audit.record_admin(Some(&user), AuditAction::GatewayCachePurged, None, Some(&stated)).await
    {
        tracing::warn!(error = %err, "Could not journal a gateway cache purge");
    }
    Json(json!({"purged": dropped})).into_response()
}

/// `GET /actuator/metrics/janus.gateway.requests[?tag=name:value...]`.
pub async fn metric(State(state): State<AppState>, _user: ConsoleUser, RawQuery(query): RawQuery) -> Response {
    let mut filters = Vec::new();
    for (name, value) in crate::util::query_pairs(query.as_deref()).unwrap_or_default() {
        if name != "tag" {
            continue;
        }
        match value.split_once(':') {
            Some((k, v)) => filters.push((k.to_string(), v.to_string())),
            None => {
                return ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "Each tag must be name:value")
                    .into_response();
            }
        }
    }
    match state.ext::<Gateway>().metrics.actuator(&filters) {
        Some(body) => Json::<Value>(body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
