// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Backup and restore of Veyron's own configuration. See `crate::state_backup` and
//! `docs/state-backup.md`.
//!
//! * `GET  /state-backup`           what a backup holds (names only) and the allow-list
//! * `POST /state-backup`           `{include_secrets, passphrase}` returns the bundle (JSON)
//! * `POST /state-backup/preview`   `{bundle, passphrase?, overwrite?}` diff against the live cluster
//! * `POST /state-backup/restore`   preview body plus `preview_hash` and `confirm: true`
//!
//! Everything here is Admin only, including the GET (`min_role_for_route`). The passphrase is read
//! from the body and never logged or put in an error; the audit event carries counts only.

use axum::{
    Extension, Json, Router,
    extract::State,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::state_backup::{self as sb, BackupError, Bundle, KubeStore};

type Failure = (StatusCode, Json<Value>);

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/state-backup", get(show).post(create))
        .route("/state-backup/preview", post(preview))
        .route("/state-backup/restore", post(restore))
        .with_state(state)
}

pub fn failure(e: &BackupError) -> (StatusCode, &'static str) {
    match e {
        BackupError::Invalid(_) => (StatusCode::BAD_REQUEST, "INVALID_BUNDLE"),
        BackupError::Passphrase(_) => (StatusCode::BAD_REQUEST, "PASSPHRASE"),
        BackupError::Tampered(_) => (StatusCode::BAD_REQUEST, "BUNDLE_TAMPERED"),
        BackupError::Cluster(_) => (StatusCode::BAD_GATEWAY, "CLUSTER_UNAVAILABLE"),
        BackupError::Changed(_) => (StatusCode::CONFLICT, "PREVIEW_CHANGED"),
    }
}

fn fail(e: BackupError) -> Failure {
    let (code, tag) = failure(&e);
    (
        code,
        Json(json!({ "error": tag, "message": e.to_string() })),
    )
}

fn bad(tag: &str, msg: &str) -> Failure {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": tag, "message": msg })),
    )
}

async fn store(state: &SharedState) -> (KubeStore, crate::kube::KubeClient, String) {
    let s = state.read().await;
    // Configuration lives on the home cluster, whichever cluster is being shown.
    let kube = s.kube_client.clone();
    let ns = s.namespace.clone();
    drop(s);
    let home = kube.home_or_self().await;
    (KubeStore::new(home.client(), &ns), home, ns)
}

async fn show(State(state): State<SharedState>) -> Result<Json<Value>, Failure> {
    let (store, _, ns) = store(&state).await;
    let with = sb::listing(&store, true).await.map_err(fail)?;
    Ok(Json(json!({
        "format": sb::FORMAT,
        "namespace": ns,
        "objects": with,
        "allow_list": {
            "configmap_types": sb::ALLOWED_CONFIGMAP_TYPES,
            "configmap_names": sb::ALLOWED_CONFIGMAP_NAMES,
            "secret_types": sb::ALLOWED_SECRET_TYPES,
            "secret_names": sb::ALLOWED_SECRET_NAMES,
            "never": sb::EXCLUDED_NAMES,
        },
        "min_passphrase_length": sb::MIN_PASSPHRASE_LEN,
        "note": "Secrets are exported only when include_secrets is true and a passphrase is given; the bundle is then encrypted. Restore creates and updates; it deletes nothing.",
    })))
}

#[derive(Deserialize, Default)]
struct ExportRequest {
    #[serde(default)]
    include_secrets: bool,
    #[serde(default)]
    passphrase: Option<String>,
}

async fn create(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<ExportRequest>,
) -> Result<Response, Failure> {
    let (store, home, ns) = store(&state).await;
    let now = chrono::Utc::now();
    let bundle = sb::export(
        &store,
        &ns,
        req.include_secrets,
        req.passphrase.as_deref(),
        now,
    )
    .await
    .map_err(fail)?;
    let by = auth.map(|a| a.0.subject).unwrap_or_default();
    audit_export(&home, &ns, &by, &bundle.manifest).await;
    let file = format!("veyron-state-{}.json", now.format("%Y%m%dT%H%M%SZ"));
    let mut resp = Json(bundle).into_response();
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{file}\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Deserialize)]
struct RestoreRequest {
    bundle: Bundle,
    #[serde(default)]
    passphrase: Option<String>,
    #[serde(default)]
    overwrite: bool,
    #[serde(default)]
    preview_hash: Option<String>,
    #[serde(default)]
    confirm: bool,
}

async fn preview(
    State(state): State<SharedState>,
    Json(req): Json<RestoreRequest>,
) -> Result<Json<sb::Preview>, Failure> {
    let (store, _, _) = store(&state).await;
    let objects = sb::open(&req.bundle, req.passphrase.as_deref()).map_err(fail)?;
    let (pv, _) = sb::preview(&store, &req.bundle, &objects, req.overwrite)
        .await
        .map_err(fail)?;
    Ok(Json(pv))
}

async fn restore(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<RestoreRequest>,
) -> Result<Json<Value>, Failure> {
    if !req.confirm {
        return Err(bad(
            "CONFIRM_REQUIRED",
            "restore needs confirm: true and the preview_hash of a preview of this bundle",
        ));
    }
    let Some(hash) = req.preview_hash.as_deref().filter(|h| !h.is_empty()) else {
        return Err(bad(
            "PREVIEW_HASH_REQUIRED",
            "preview_hash is required: run the preview first",
        ));
    };
    let (store, home, ns) = store(&state).await;
    let by = auth.map(|a| a.0.subject).unwrap_or_default();
    let out = sb::restore(
        &store,
        &req.bundle,
        req.passphrase.as_deref(),
        req.overwrite,
        hash,
    )
    .await
    .map_err(fail)?;
    audit_restore(&home, &ns, &by, &out).await;
    Ok(Json(json!({ "restored": out })))
}

/// SOC audit event for an export: counts only.
pub async fn audit_export(
    client: &crate::kube::KubeClient,
    ns: &str,
    actor: &str,
    m: &sb::Manifest,
) {
    audit(
        client,
        ns,
        actor,
        "state-backup.export",
        &format!(
            "exported Veyron state: {} objects{}",
            m.objects.len(),
            if m.includes_secrets {
                ", including Secrets (encrypted)"
            } else {
                ""
            }
        ),
    )
    .await;
}

/// SOC audit event for a restore: counts only, never object names, values or the passphrase.
pub async fn audit_restore(
    client: &crate::kube::KubeClient,
    ns: &str,
    actor: &str,
    o: &sb::Outcome,
) {
    audit(
        client,
        ns,
        actor,
        "state-backup.restore",
        &format!(
            "restored Veyron state: {} created, {} updated, {} merged, {} unchanged, {} skipped, {} failed",
            o.created, o.updated, o.merged, o.unchanged, o.skipped, o.failed
        ),
    )
    .await;
}

async fn audit(client: &crate::kube::KubeClient, ns: &str, actor: &str, action: &str, msg: &str) {
    log::info!("audit: {actor} {action}: {msg}");
    let ev = crate::soc::event::SecurityEvent::new("audit", "high", "veyron", msg.to_string())
        .with_actor(actor)
        .with_action(action)
        .with_target("state-backup")
        .with_outcome("success");
    crate::soc::store::append_events(&client.client(), ns, vec![ev]).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_to_clear_statuses() {
        let code = |e: BackupError| failure(&e);
        assert_eq!(
            code(BackupError::Tampered("x".into())),
            (StatusCode::BAD_REQUEST, "BUNDLE_TAMPERED")
        );
        assert_eq!(
            code(BackupError::Changed("x".into())),
            (StatusCode::CONFLICT, "PREVIEW_CHANGED")
        );
        assert_eq!(
            code(BackupError::Passphrase("x".into())).0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            code(BackupError::Cluster("x".into())).0,
            StatusCode::BAD_GATEWAY
        );
    }

    #[test]
    fn a_restore_request_without_the_confirmation_fields_parses_but_is_refused_later() {
        let r: RestoreRequest = serde_json::from_value(json!({
            "bundle": { "manifest": {
                "format": "veyron-state-backup/v1", "veyron_version": "0", "created_at": "t",
                "namespace": "n", "encrypted": false, "includes_secrets": false, "objects": []
            }, "objects": [] }
        }))
        .unwrap();
        assert!(!r.confirm && r.preview_hash.is_none() && !r.overwrite);
    }
}
