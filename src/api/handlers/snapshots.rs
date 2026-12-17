// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

#[cfg(feature = "web")]
use super::namespace_scope::{self, DashboardNamespaceQuery};

/// Snapshot response
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SnapshotResponse {
    pub id: String,
    pub name: String,
    pub vm_name: String,
    pub namespace: String,
    pub status: String,
    #[serde(rename = "ready")]
    pub ready_to_use: bool,
    pub size_bytes: Option<u64>,
    pub created_at: String,
    #[serde(default)]
    pub age: String,
}

/// Create snapshot request
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[schemars(rename = "CreateSnapshotWithVmRequest")]
pub struct CreateSnapshotRequest {
    /// Namespace containing the VM (required when API default is `all`).
    #[serde(default)]
    pub namespace: Option<String>,
    pub vm_name: String,
    pub name: Option<String>,
    pub description: Option<String>,
    /// Require a guest filesystem freeze: refused when none can be requested, and Kairon fails
    /// the snapshot if it is not confirmed (an older CRD may fall back to crash-consistent).
    #[serde(default)]
    pub app_consistent: bool,
}

/// Restore snapshot request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreSnapshotRequest {
    pub target_vm: Option<String>,
}

#[cfg(feature = "web")]
pub async fn create_snapshot(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
    Json(req): Json<CreateSnapshotRequest>,
) -> Result<Json<SnapshotResponse>, (StatusCode, Json<serde_json::Value>)> {
    let s = state.read().await;
    let ns =
        namespace_scope::resolve_opt(req.namespace.clone().or(q.namespace.clone()), &s.namespace);
    if namespace_scope::is_all_namespaces(&ns) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(
                serde_json::json!({ "error": "namespace 'all' is not valid for snapshot creation" }),
            ),
        ));
    }
    let kube = s.kube_client.clone();
    let soc_ns = s.namespace.clone();
    drop(s);
    return match crate::api::kairon_ops::create_snapshot_with(
        &kube,
        &ns,
        &req.vm_name,
        req.name.as_deref().filter(|n| !n.trim().is_empty()),
        req.app_consistent,
        Some(crate::api::kairon_ops::checkpoint_reply_window()),
    )
    .await
    {
        Ok(rec) => {
            crate::api::kairon_ops::audit(
                &kube,
                &soc_ns,
                "api",
                "snapshot.create",
                "success",
                format!("{} '{}' of {ns}/{}", rec.type_label, rec.name, req.vm_name),
            )
            .await;
            Ok(Json(SnapshotResponse {
                id: rec.name.clone(),
                name: rec.name,
                vm_name: rec.vm_name,
                namespace: rec.namespace,
                status: rec.status,
                ready_to_use: rec.ready,
                size_bytes: None,
                age: rec.age,
                created_at: rec.created.unwrap_or_default(),
            }))
        }
        Err(e) => {
            let (code, msg) = match e.downcast_ref::<crate::api::kairon_ops::SnapshotRefusal>() {
                Some(r) => (
                    StatusCode::from_u16(r.status).unwrap_or(StatusCode::CONFLICT),
                    r.message(),
                ),
                None => {
                    let m = format!("{e:#}");
                    let l = m.to_lowercase();
                    let c = if l.contains("not found") {
                        StatusCode::NOT_FOUND
                    } else if l.contains("already exists") || l.contains("(conflict)") {
                        StatusCode::CONFLICT
                    } else if l.contains("(invalid)") {
                        StatusCode::BAD_REQUEST
                    } else {
                        StatusCode::INTERNAL_SERVER_ERROR
                    };
                    (c, m)
                }
            };
            Err((code, Json(serde_json::json!({ "error": msg }))))
        }
    };
}

#[cfg(feature = "web")]
pub async fn export_snapshots(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let s = state.read().await;
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &s.namespace);
    let kube = s.kube_client.clone();
    drop(s);

    let snapshots = crate::api::kairon_ops::list_snapshots(&kube, &scope, None)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;

    Ok(Json(serde_json::json!({
        "namespace": scope,
        "count": snapshots.len(),
        "snapshots": snapshots,
        "export_format": "kairon_snapshot_list",
    })))
}
