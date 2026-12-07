// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `GET /vms/:ns/:name/snapshot-policy`: which Kairon `MachineSnapshotSchedule`s cover a
//! VM, its recent snapshots and the newest restorable one, for the VM panel's Protection card.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;

use crate::api::http_server::web::SharedState;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/vms/:ns/:name/snapshot-policy", get(policy))
        .with_state(state)
}

async fn policy(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    if !crate::api::vm_backend::is_kairon() {
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({ "error": "snapshot policy is read from Kairon MachineSnapshotSchedules and needs the Kairon backend" })),
        )
            .into_response();
    }
    let kube = { state.read().await.kube_client.clone() };
    match crate::api::kairon_snapshot_schedules::policy_for(&kube, &ns, &name).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            let msg = format!("{e:#}");
            let code = if msg.contains("NotFound") || msg.to_lowercase().contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_GATEWAY
            };
            (code, Json(json!({ "error": msg }))).into_response()
        }
    }
}
