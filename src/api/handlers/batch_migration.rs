// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Batch live migration.
//!
//! * `POST /migrations/batch/plan`       dry run: per-Machine verdicts, target capacity, `plan_hash`
//! * `POST /migrations/batch`            start; needs the `plan_hash` of a dry run (409 if the fleet changed)
//! * `GET  /migrations/batch`            batches, newest first
//! * `GET  /migrations/batch/:id`        one batch with per-Machine results and rollback records
//! * `POST /migrations/batch/:id/abort`  stop starting new ones; running ones finish
//!
//! Run and abort are Admin only (`min_role_for_route`); the plan is a Write action. The batch is a
//! ConfigMap in the veyron-api namespace, advanced by a worker, so a restart resumes it. Every
//! response says `verified: "mock-only"`: the logic is tested against a fake cluster, not on
//! hardware (the demo cluster has one node).

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::migration::fleet::{self, FleetError, PlanRequest};
use crate::migration::fleet_kube::{CmStore, KubeCluster};

type Failure = (StatusCode, Json<Value>);

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/migrations/batch/plan", post(plan))
        .route("/migrations/batch", get(list).post(run))
        .route("/migrations/batch/:id", get(show))
        .route("/migrations/batch/:id/abort", post(abort))
        .with_state(state)
}

/// Status, error tag and body for a failure. A stale or empty plan carries the current plan so a
/// caller can review it and confirm the new hash.
pub fn failure(e: &FleetError) -> (StatusCode, &'static str, Value) {
    let (code, tag) = match e {
        FleetError::Invalid(m) if m.starts_with("plan_hash is required") => {
            (StatusCode::BAD_REQUEST, "PLAN_HASH_REQUIRED")
        }
        FleetError::Invalid(_) => (StatusCode::BAD_REQUEST, "INVALID_BATCH"),
        FleetError::Stale(_) => (StatusCode::CONFLICT, "PLAN_CHANGED"),
        FleetError::Nothing(_) => (StatusCode::CONFLICT, "NOTHING_TO_MIGRATE"),
        FleetError::Active(_) => (StatusCode::CONFLICT, "BATCH_ACTIVE"),
        FleetError::Finished(_) => (StatusCode::CONFLICT, "BATCH_FINISHED"),
        FleetError::NotFound(_) => (StatusCode::NOT_FOUND, "BATCH_NOT_FOUND"),
        FleetError::Cluster(_) => (StatusCode::BAD_GATEWAY, "CLUSTER_UNAVAILABLE"),
        FleetError::Store(fleet::StoreError::Conflict(_)) => {
            (StatusCode::CONFLICT, "BATCH_CHANGED")
        }
        FleetError::Store(_) => (StatusCode::BAD_GATEWAY, "BATCH_STORE_FAILED"),
    };
    let mut body = json!({ "error": tag, "message": e.to_string() });
    if let FleetError::Stale(p) | FleetError::Nothing(p) = e {
        body["plan"] = serde_json::to_value(p).unwrap_or(Value::Null);
    }
    (code, tag, body)
}

fn fail(e: FleetError) -> Failure {
    let (code, _, body) = failure(&e);
    (code, Json(body))
}

async fn parts(state: &SharedState) -> (crate::kube::KubeClient, String) {
    let s = state.read().await;
    (s.kube_client.clone(), s.namespace.clone())
}

async fn plan(
    State(state): State<SharedState>,
    Json(req): Json<PlanRequest>,
) -> Result<Json<fleet::Plan>, Failure> {
    let (kube, _) = parts(&state).await;
    let snap = fleet::Cluster::snapshot(&KubeCluster(kube))
        .await
        .map_err(|m| fail(FleetError::Cluster(m)))?;
    fleet::plan(&req, &snap).map(Json).map_err(fail)
}

async fn run(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<PlanRequest>,
) -> Result<(StatusCode, Json<fleet::Batch>), Failure> {
    let (kube, ns) = parts(&state).await;
    let store = CmStore::new(kube.client(), &ns);
    let cluster = KubeCluster(kube);
    let by = auth.map(|a| a.0.subject).unwrap_or_default();
    let now = chrono::Utc::now();
    let batch = fleet::create(&cluster, &store, &req, &by, now)
        .await
        .map_err(fail)?;
    // Start the first migrations now instead of at the worker's next tick; if that fails the
    // worker retries, and the record already exists.
    let batch = fleet::advance(&cluster, &store, &batch.id, now)
        .await
        .unwrap_or(batch);
    Ok((StatusCode::ACCEPTED, Json(batch)))
}

async fn list(State(state): State<SharedState>) -> Result<Json<Vec<fleet::Batch>>, Failure> {
    let (kube, ns) = parts(&state).await;
    let all = fleet::BatchStore::list(&CmStore::new(kube.client(), &ns))
        .await
        .map_err(|e| fail(e.into()))?;
    Ok(Json(all))
}

async fn show(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<fleet::Batch>, Failure> {
    let (kube, ns) = parts(&state).await;
    fleet::BatchStore::get(&CmStore::new(kube.client(), &ns), &id)
        .await
        .map(Json)
        .map_err(|e| fail(e.into()))
}

async fn abort(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<fleet::Batch>, Failure> {
    let (kube, ns) = parts(&state).await;
    fleet::abort(&CmStore::new(kube.client(), &ns), &id, chrono::Utc::now())
        .await
        .map(Json)
        .map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_to_clear_statuses() {
        let stale = FleetError::Stale(Box::new(
            fleet::plan(
                &PlanRequest {
                    source_node: Some("n1".into()),
                    ..Default::default()
                },
                &fleet::Snapshot::default(),
            )
            .unwrap(),
        ));
        let (code, tag, body) = failure(&stale);
        assert_eq!((code, tag), (StatusCode::CONFLICT, "PLAN_CHANGED"));
        assert!(body["plan"]["plan_hash"].is_string());
        assert_eq!(
            failure(&FleetError::Invalid(
                "plan_hash is required: run the dry run first".into()
            ))
            .1,
            "PLAN_HASH_REQUIRED"
        );
        assert_eq!(
            failure(&FleetError::Invalid("x".into())).0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            failure(&FleetError::NotFound("x".into())).0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            failure(&FleetError::Finished("x".into())).0,
            StatusCode::CONFLICT
        );
    }
}
