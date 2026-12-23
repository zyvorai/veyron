// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Custom templates (the cluster's own VM size presets, stored in the `veyron-templates` ConfigMap).
//!
//! * `GET /custom-templates`, `GET /custom-templates/:name` (ReadOnly)
//! * `POST /custom-templates`, `DELETE /custom-templates/:name` (Admin)
//!
//! Validation is the bundle import's: no unknown fields. A built-in template's name cannot be used. VM
//! creation (`POST /vms {template}`), blueprint plans and `GET /templates` see them, marked `custom`.
//! A custom template with an `image` (a container disk reference) boots it; without one a VM from it gets the size and one blank disk.
//! Tested with fakes, not verified on a live cluster.

use crate::api::auth_context::AuthContext;
use crate::api::handlers::compliance_fw::ClusterBackend;
use crate::api::http_server::web::SharedState;
use crate::content_library::NOTICE;
use crate::content_library::store::{self, StoreError};
use crate::content_library::templates::{self as ctpl, CustomTemplate};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};

pub const CUSTOM_NOTE: &str = "Custom template: a size preset. With an image, a VM made from it boots that container disk; without one it gets these vCPUs, this memory and one blank disk, and you attach installation media or an image afterwards.";

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/custom-templates", get(list).post(create))
        .route("/custom-templates/:name", get(show).delete(remove))
        .with_state(state)
}

fn reply(e: StoreError) -> Response {
    let code = match &e {
        StoreError::BadRequest(_) => StatusCode::BAD_REQUEST,
        StoreError::NotFound(_) => StatusCode::NOT_FOUND,
        StoreError::Conflict(_) => StatusCode::CONFLICT,
        StoreError::Unavailable(_) => StatusCode::NOT_IMPLEMENTED,
        StoreError::Cluster(_) => StatusCode::BAD_GATEWAY,
    };
    (
        code,
        Json(json!({ "error": e.to_string(), "notice": NOTICE })),
    )
        .into_response()
}

async fn backend(state: &SharedState) -> ClusterBackend {
    let s = state.read().await;
    ClusterBackend::new(&s.kube_client, &s.namespace)
}

/// The custom templates, or the reason they cannot be read.
pub async fn custom_list(state: &SharedState) -> Result<Vec<CustomTemplate>, StoreError> {
    ctpl::list(&backend(state).await).await
}

/// One row of the template list, for `GET /templates` and this module.
pub fn row(t: &CustomTemplate) -> Value {
    json!({
        "name": t.name,
        "description": t.description,
        "os_type": t.os_type,
        "cpu": t.cpus, "default_cpus": t.cpus,
        "memory": t.memory, "default_memory": t.memory,
        "disk": t.disk_size, "default_disk_size": t.disk_size,
        "tags": t.tags,
        "image": t.image,
        "custom": true,
        "note": CUSTOM_NOTE,
    })
}

async fn list(State(state): State<SharedState>) -> Response {
    match custom_list(&state).await {
        Ok(c) => Json(json!({
            "notice": NOTICE, "note": CUSTOM_NOTE,
            "templates": c.iter().map(row).collect::<Vec<_>>(),
            "builtinNamesAreReserved": true,
        }))
        .into_response(),
        Err(e) => reply(e),
    }
}

async fn show(State(state): State<SharedState>, Path(name): Path<String>) -> Response {
    match custom_list(&state).await {
        Ok(c) => match c.iter().find(|t| t.name == name) {
            Some(t) => Json(json!({ "template": row(t), "notice": NOTICE })).into_response(),
            None => reply(StoreError::NotFound(format!("no custom template '{name}'"))),
        },
        Err(e) => reply(e),
    }
}

async fn create(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(v): Json<Value>,
) -> Response {
    let b = backend(&state).await;
    let who = auth
        .map(|a| a.0.subject)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    match ctpl::parse_template(v) {
        Ok(t) => match store::create_item(&b, t, &who).await {
            Ok(t) => (StatusCode::CREATED, Json(json!({ "template": row(&t) }))).into_response(),
            Err(e) => reply(e),
        },
        Err(e) => reply(StoreError::BadRequest(e)),
    }
}

async fn remove(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
) -> Response {
    let b = backend(&state).await;
    let who = auth
        .map(|a| a.0.subject)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    match store::delete_item::<_, CustomTemplate>(&b, &name, &who).await {
        Ok(()) => Json(json!({ "deleted": name })).into_response(),
        Err(e) => reply(e),
    }
}
