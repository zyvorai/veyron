// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

/// Backup response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupResponse {
    pub id: String,
    pub name: String,
    pub vm_name: String,
    pub namespace: String,
    pub backup_type: String,
    pub status: String,
    pub size_bytes: Option<u64>,
    pub compressed: bool,
    pub encrypted: bool,
    pub created_at: String,
    pub completed_at: Option<String>,
}

/// Create backup request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateBackupRequest {
    pub vm_name: String,
    pub name: Option<String>,
    pub backup_type: Option<String>,
    pub compress: bool,
    pub encrypt: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BackupQuery {
    pub namespace: Option<String>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/backups", get(list_backups).post(create_backup))
        .route("/backups/:id/restore", post(restore_backup))
        .route("/backups/:id", delete(delete_backup))
        .with_state(state)
}

/// Backups are implemented as VirtualMachineSnapshots with backup labels.
#[cfg(feature = "web")]
async fn list_backups(
    State(state): State<SharedState>,
    Query(query): Query<BackupQuery>,
) -> Result<Json<Vec<BackupResponse>>, StatusCode> {
    use crate::snapshots::crds::VirtualMachineSnapshot;
    use kube::api::{Api, ListParams};

    let s = state.read().await;
    let scope = query
        .namespace
        .clone()
        .unwrap_or_else(|| s.namespace.clone());
    let items = crate::api::kairon_ops::list_backups(s.client(), &scope)
        .await
        .map_err(|e| {
            log::error!("failed to list backups: {e}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
    return Ok(Json(
        items
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect(),
    ));
}

#[cfg(feature = "web")]
async fn create_backup(
    State(state): State<SharedState>,
    Json(req): Json<CreateBackupRequest>,
) -> Result<Json<BackupResponse>, StatusCode> {
    use crate::snapshots::{SnapshotConfig, SnapshotManager};

    let s = state.read().await;
    let manager = SnapshotManager::from_client(s.client().client(), &s.namespace);

    let snapshot_name = req.name.unwrap_or_else(|| {
        format!(
            "backup-{}-{}",
            req.vm_name,
            chrono::Utc::now().format("%Y%m%d%H%M%S")
        )
    });

    return match crate::api::kairon_ops::create_backup(
        s.client(),
        &s.namespace,
        &req.vm_name,
        &snapshot_name,
    )
    .await
    {
        Ok(v) => serde_json::from_value(v)
            .map(Json)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR),
        Err(e) => {
            log::error!("Failed to create backup: {e:#}");
            Err(backup_error_status(&e))
        }
    };
}

#[cfg(feature = "web")]
async fn restore_backup(State(state): State<SharedState>, Path(id): Path<String>) -> StatusCode {
    use crate::snapshots::SnapshotManager;
    use crate::snapshots::restore::RestoreManager;

    let s = state.read().await;
    return match crate::api::kairon_ops::restore_backup(s.client(), &s.namespace, &id).await {
        Ok(_) => StatusCode::OK,
        Err(e) => {
            log::error!("Failed to restore backup '{id}': {e:#}");
            backup_error_status(&e)
        }
    };
}

#[cfg(feature = "web")]
async fn delete_backup(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    use crate::snapshots::SnapshotManager;

    let s = state.read().await;
    let ns = s.namespace.clone();
    return match crate::api::kairon_ops::delete_backup(s.client(), &ns, &id).await {
        Ok(()) => Ok(Json(serde_json::json!({
            "status": "deleted",
            "id": id,
            "namespace": ns,
        }))),
        Err(e) => Err(backup_error_status(&e)),
    };
}

#[cfg(feature = "kairon")]
fn backup_error_status(e: &anyhow::Error) -> StatusCode {
    let msg = format!("{e:#}").to_ascii_lowercase();
    if msg.contains("notfound") || msg.contains("not found") {
        StatusCode::NOT_FOUND
    } else if msg.contains("(conflict)") || msg.contains("already exists") {
        StatusCode::CONFLICT
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

#[cfg(feature = "web")]
fn snapshot_to_backup(snapshot: crate::snapshots::crds::VirtualMachineSnapshot) -> BackupResponse {
    let created_at = snapshot
        .status
        .as_ref()
        .and_then(|s| s.creation_time.clone())
        .or_else(|| {
            snapshot
                .metadata
                .creation_timestamp
                .as_ref()
                .map(|t| t.0.to_rfc3339())
        })
        .unwrap_or_default();

    let ready_to_use = snapshot
        .status
        .as_ref()
        .and_then(|s| s.ready_to_use)
        .unwrap_or(false);

    let status = snapshot
        .status
        .as_ref()
        .and_then(|s| s.phase.clone())
        .unwrap_or_else(|| "Unknown".to_string());

    let vm_name = snapshot
        .metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get("veyron.io/vm"))
        .cloned()
        .unwrap_or_else(|| snapshot.spec.source.name.clone());

    BackupResponse {
        id: snapshot.metadata.name.clone().unwrap_or_default(),
        name: snapshot.metadata.name.unwrap_or_default(),
        vm_name,
        namespace: snapshot.metadata.namespace.unwrap_or_default(),
        backup_type: "snapshot".to_string(),
        status,
        size_bytes: None,
        compressed: false,
        encrypted: false,
        created_at: created_at.clone(),
        completed_at: ready_to_use.then_some(created_at),
    }
}
