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
    #[serde(default)]
    pub message: Option<String>,
    /// Where the copy is, when Kairon has reported it.
    #[serde(default)]
    pub stored_on: Option<String>,
    #[serde(default)]
    pub consistency: Option<String>,
}

/// Create backup request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateBackupRequest {
    pub vm_name: String,
    /// The machine's namespace; the server's own when omitted.
    pub namespace: Option<String>,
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
        .route(
            "/backup-schedules",
            get(list_schedules).post(create_schedule),
        )
        .route("/backup-schedules/:ns/:name", delete(delete_schedule))
        .route("/backup-schedules/credentials", post(create_credentials))
        .with_state(state)
}

/// Backups are implemented as VirtualMachineSnapshots with backup labels.
#[cfg(feature = "web")]
async fn list_backups(
    State(state): State<SharedState>,
    Query(query): Query<BackupQuery>,
) -> Result<Json<Vec<BackupResponse>>, StatusCode> {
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
    Ok(Json(
        items
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect(),
    ))
}

#[cfg(feature = "web")]
async fn create_backup(
    State(state): State<SharedState>,
    Json(req): Json<CreateBackupRequest>,
) -> Result<Json<BackupResponse>, (StatusCode, Json<serde_json::Value>)> {
    let s = state.read().await;
    let ns = req.namespace.unwrap_or_else(|| s.namespace.clone());

    let snapshot_name = req.name.unwrap_or_else(|| {
        format!(
            "backup-{}-{}",
            req.vm_name,
            chrono::Utc::now().format("%Y%m%d%H%M%S")
        )
    });

    return match crate::api::kairon_ops::create_backup(
        s.client(),
        &ns,
        &req.vm_name,
        &snapshot_name,
    )
    .await
    {
        Ok(v) => serde_json::from_value(v)
            .map(Json)
            .map_err(|e| backup_error(&e.into())),
        Err(e) => {
            log::error!("Failed to create backup: {e:#}");
            Err(backup_error(&e))
        }
    };
}

#[cfg(feature = "web")]
async fn restore_backup(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(query): Query<BackupQuery>,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    let s = state.read().await;
    let ns = query.namespace.unwrap_or_else(|| s.namespace.clone());
    return match crate::api::kairon_ops::restore_backup(s.client(), &ns, &id).await {
        Ok(_) => Ok(StatusCode::OK),
        Err(e) => {
            log::error!("Failed to restore backup '{id}': {e:#}");
            Err(backup_error(&e))
        }
    };
}

#[cfg(feature = "web")]
async fn delete_backup(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(query): Query<BackupQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let s = state.read().await;
    let ns = query.namespace.unwrap_or_else(|| s.namespace.clone());
    return match crate::api::kairon_ops::delete_backup(s.client(), &ns, &id).await {
        Ok(()) => Ok(Json(serde_json::json!({
            "status": "deleted",
            "id": id,
            "namespace": ns,
        }))),
        Err(e) => Err(backup_error(&e)),
    };
}

#[cfg(feature = "web")]
type ApiError = (StatusCode, Json<serde_json::Value>);

/// Like [`backup_error`], and also passes on what was wrong with a request or why the
/// API server refused it.
#[cfg(feature = "web")]
fn schedule_error(e: &anyhow::Error) -> ApiError {
    let text = format!("{e:#}");
    let reply = |status, message: String| (status, Json(serde_json::json!({ "error": message })));
    if let Some(message) = text.strip_suffix(" (invalid)") {
        return reply(StatusCode::UNPROCESSABLE_ENTITY, message.to_string());
    }
    if let Some(message) = text.strip_suffix(" (conflict)") {
        return reply(StatusCode::CONFLICT, message.to_string());
    }
    if let Some(kube::Error::Api(ae)) = e.downcast_ref::<kube::Error>() {
        let status = match ae.code {
            400 | 422 => StatusCode::UNPROCESSABLE_ENTITY,
            403 => StatusCode::FORBIDDEN,
            404 => StatusCode::NOT_FOUND,
            409 => StatusCode::CONFLICT,
            _ => StatusCode::BAD_GATEWAY,
        };
        return reply(status, ae.message.clone());
    }
    log::error!("backup schedule request failed: {text}");
    reply(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The request failed; see the Veyron server log.".to_string(),
    )
}

#[cfg(feature = "web")]
async fn list_schedules(
    State(state): State<SharedState>,
    Query(query): Query<BackupQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let s = state.read().await;
    let scope = query.namespace.unwrap_or_else(|| s.namespace.clone());
    crate::api::kairon_backup_schedules::list(s.client(), &scope)
        .await
        .map(Json)
        .map_err(|e| schedule_error(&e))
}

#[cfg(feature = "web")]
async fn create_schedule(
    State(state): State<SharedState>,
    Json(req): Json<crate::api::kairon_backup_schedules::ScheduleRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let client = state.read().await.kube_client.clone();
    crate::api::kairon_backup_schedules::create(&client, &req)
        .await
        .map(|row| (StatusCode::CREATED, Json(row)))
        .map_err(|e| schedule_error(&e))
}

/// Admin only, like every `/backup-schedules` write. The keys are never logged or returned.
#[cfg(feature = "web")]
async fn create_credentials(
    State(state): State<SharedState>,
    Json(req): Json<crate::api::kairon_backup_schedules::CredentialsRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let client = state.read().await.kube_client.clone();
    crate::api::kairon_backup_schedules::create_credentials(&client, &req)
        .await
        .map(|v| (StatusCode::CREATED, Json(v)))
        .map_err(|e| schedule_error(&e))
}

#[cfg(feature = "web")]
async fn delete_schedule(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let client = state.read().await.kube_client.clone();
    crate::api::kairon_backup_schedules::delete(&client, &ns, &name)
        .await
        .map(|()| Json(serde_json::json!({ "status": "deleted", "name": name, "namespace": ns })))
        .map_err(|e| schedule_error(&e))
}

/// The status plus, for the refusals a user can act on, the reason in words.
#[cfg(feature = "web")]
fn backup_error(e: &anyhow::Error) -> (StatusCode, Json<serde_json::Value>) {
    let status = backup_error_status(e);
    let message = match status {
        StatusCode::CONFLICT => format!("{e:#}").replace(" (conflict)", ""),
        StatusCode::NOT_FOUND => "The machine or backup was not found.".to_string(),
        _ => "The backup request failed; see the Veyron server log.".to_string(),
    };
    (status, Json(serde_json::json!({ "error": message })))
}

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
