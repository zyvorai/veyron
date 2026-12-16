// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! VM autoscaler API: policies (ConfigMaps in the Veyron namespace), a dry-run evaluation that
//! shows the numbers, the decision history and pause. Writes are Admin (`min_role_for_route`).
//! The worker in `crate::autoscaler::worker` does the enforcing.
//!
//! This replaces the earlier read-only route that listed Kubernetes HorizontalPodAutoscalers;
//! those scale Pods and have nothing to do with Kairon Machines (see `/hpa`).

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::http_server::web::SharedState;
use crate::autoscaler::store::{self, StoreError};
use crate::autoscaler::worker::{self, UsageCache};
use crate::autoscaler::{BlockKind, Mode, Policy};

type Reply = Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)>;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/autoscaler/status", get(status))
        .route("/autoscaler/policies", get(list).post(create))
        .route(
            "/autoscaler/policies/:name",
            get(show).put(update).delete(remove),
        )
        .route("/autoscaler/policies/:name/evaluate", get(evaluate))
        .route("/autoscaler/policies/:name/pause", post(pause))
        .route("/autoscaler/history", get(history))
        .with_state(state)
}

fn err(code: StatusCode, tag: &str, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        code,
        Json(json!({ "error": tag, "message": message.into() })),
    )
}

fn store_err(e: StoreError) -> (StatusCode, Json<Value>) {
    let (code, tag) = match &e {
        StoreError::NotFound(_) => (StatusCode::NOT_FOUND, "NOT_FOUND"),
        StoreError::Conflict(_) => (StatusCode::CONFLICT, "CONFLICT"),
        StoreError::Other(_) => (StatusCode::BAD_GATEWAY, "AUTOSCALER_STORE_FAILED"),
    };
    err(code, tag, e.to_string())
}

fn ok(code: StatusCode, v: impl serde::Serialize) -> Reply {
    Ok((code, Json(serde_json::to_value(v).unwrap_or(Value::Null))))
}

async fn ctx(state: &SharedState) -> (kube::Client, String) {
    let s = state.read().await;
    (s.kube_client.client(), s.namespace.clone())
}

/// Validate a policy and check its target exists and can do what the policy asks.
async fn check(client: &kube::Client, p: &Policy) -> Result<(), (StatusCode, Json<Value>)> {
    p.validate()
        .map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, "INVALID_POLICY", m))?;
    let observed = worker::observe(client, p)
        .await
        .map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, "TARGET_UNAVAILABLE", m))?;
    p.check_target(&observed)
        .map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, "RESIZE_UNSUPPORTED", m))
}

/// Whether utilisation can be read, without querying it.
async fn status(State(_): State<SharedState>) -> Reply {
    let src = crate::finops::utilisation::PrometheusSource::from_env();
    let interval = std::env::var("VEYRON_AUTOSCALER_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60);
    ok(
        StatusCode::OK,
        json!({
            "utilisation_source": src.as_ref().map(|_| "prometheus:kairon_machine_resource_usage").ok(),
            "utilisation_available": src.is_ok(),
            "utilisation_reason": src.err().map(|e| e.reason),
            "worker_interval_secs": interval,
            "worker_enabled": interval > 0,
            "min_samples_for_scale_down": crate::autoscaler::MIN_SAMPLES_FOR_DOWN,
            "predictive": false,
            "note": "Signals are CPU and memory utilisation of the target's Machines from Prometheus. Schedule windows work without it. Trend/predictive scaling is not built.",
        }),
    )
}

async fn list(State(state): State<SharedState>) -> Reply {
    let (client, ns) = ctx(&state).await;
    ok(
        StatusCode::OK,
        store::list(client, &ns).await.map_err(store_err)?,
    )
}

async fn show(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
    let (client, ns) = ctx(&state).await;
    ok(
        StatusCode::OK,
        store::get(client, &ns, &name).await.map_err(store_err)?,
    )
}

async fn create(State(state): State<SharedState>, Json(mut p): Json<Policy>) -> Reply {
    let (client, ns) = ctx(&state).await;
    p.created_at = chrono::Utc::now().to_rfc3339();
    check(&client, &p).await?;
    store::create(client, &ns, &p).await.map_err(store_err)?;
    ok(StatusCode::CREATED, p)
}

async fn update(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(mut p): Json<Policy>,
) -> Reply {
    let (client, ns) = ctx(&state).await;
    if p.name != name {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "NAME_MISMATCH",
            "the name in the body must match the path",
        ));
    }
    let old = store::get(client.clone(), &ns, &name)
        .await
        .map_err(store_err)?;
    if old.target != p.target {
        return Err(err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "TARGET_CHANGE",
            "a policy's target cannot change; delete it and create a new one",
        ));
    }
    p.created_at = old.created_at;
    check(&client, &p).await?;
    store::replace(client, &ns, &p).await.map_err(store_err)?;
    ok(StatusCode::OK, p)
}

async fn remove(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
    let (client, ns) = ctx(&state).await;
    store::delete(client, &ns, &name).await.map_err(store_err)?;
    ok(StatusCode::OK, json!({ "deleted": name }))
}

/// A dry-run decision with the numbers it used. Changes nothing and is not recorded. With no
/// utilisation source and a signal policy the answer is 503 with the decision and the reason.
async fn evaluate(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
    let (client, ns) = ctx(&state).await;
    let p = store::get(client.clone(), &ns, &name)
        .await
        .map_err(store_err)?;
    let d = worker::evaluate(&client, &ns, &p, &mut UsageCache::new())
        .await
        .map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, "TARGET_UNAVAILABLE", m))?;
    let no_metrics = d
        .blocked
        .as_ref()
        .is_some_and(|b| b.kind == BlockKind::NoMetrics);
    let code = if no_metrics {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    let mut body = serde_json::to_value(&d).unwrap_or(Value::Null);
    body["paused"] = json!(p.paused);
    body["would_run"] = json!(
        !p.paused
            && p.mode == Mode::Enforce
            && !matches!(d.action, crate::autoscaler::Action::None)
    );
    if no_metrics {
        body["error"] = json!("UTILISATION_UNAVAILABLE");
        body["message"] = json!(d.reason);
    }
    ok(code, body)
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct PauseBody {
    /// `true` (default) pauses, `false` resumes.
    paused: Option<bool>,
}

async fn pause(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    body: Option<Json<PauseBody>>,
) -> Reply {
    let (client, ns) = ctx(&state).await;
    let mut p = store::get(client.clone(), &ns, &name)
        .await
        .map_err(store_err)?;
    p.paused = body.and_then(|b| b.0.paused).unwrap_or(true);
    store::replace(client, &ns, &p).await.map_err(store_err)?;
    ok(StatusCode::OK, p)
}

#[derive(Deserialize)]
struct HistoryQuery {
    policy: Option<String>,
    limit: Option<usize>,
}

async fn history(State(state): State<SharedState>, Query(q): Query<HistoryQuery>) -> Reply {
    let (client, ns) = ctx(&state).await;
    let mut h = store::history(client, &ns, q.policy.as_deref())
        .await
        .map_err(store_err)?;
    h.truncate(q.limit.unwrap_or(100).min(500));
    ok(StatusCode::OK, h)
}
