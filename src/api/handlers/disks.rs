// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

#[cfg(feature = "web")]
use super::namespace_scope::{self, DashboardNamespaceQuery};

/// Disk response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskResponse {
    pub name: String,
    pub vm_name: String,
    pub size: String,
    pub storage_class: Option<String>,
    pub access_mode: String,
    pub status: String,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/disks", get(list_disks))
        .route(
            "/disks/conversion/capabilities",
            get(conversion_capabilities),
        )
        .with_state(state)
}

/// Supported disk-image formats and the valid conversion pairs, from the
/// DiskConverter model. Execution (qemu-img) runs out-of-band as a CDI/import
/// Job — this reports what the platform can convert between.
#[cfg(feature = "web")]
async fn conversion_capabilities() -> Json<serde_json::Value> {
    use crate::disk_conversion::{DiskConverter, DiskFormat};
    let dc = DiskConverter::new();
    let formats: Vec<serde_json::Value> = dc
        .supported_formats
        .iter()
        .map(|f| serde_json::json!({ "format": format!("{f:?}").to_lowercase(), "extension": f.extension() }))
        .collect();
    let all = [
        DiskFormat::Raw,
        DiskFormat::Qcow2,
        DiskFormat::Vmdk,
        DiskFormat::Vdi,
        DiskFormat::Vhd,
    ];
    let mut matrix = Vec::new();
    for from in &all {
        let to: Vec<String> = all
            .iter()
            .filter(|t| dc.can_convert(from, t))
            .map(|t| format!("{t:?}").to_lowercase())
            .collect();
        matrix.push(serde_json::json!({ "from": format!("{from:?}").to_lowercase(), "to": to }));
    }
    Json(serde_json::json!({
        "supported_formats": formats,
        "conversions": matrix,
        "note": "execution runs as an out-of-band qemu-img job; this endpoint reports supported format pairs"
    }))
}

#[cfg(feature = "web")]
async fn list_disks(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<Vec<DiskResponse>> {
    let (kube_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &default_ns);
    let pvcs = kube_client.list_pvcs_for_scope(&scope).await;
    let owners = kube_client.pvc_machine_index(&scope).await;

    let results: Vec<DiskResponse> = pvcs
        .iter()
        .map(|pvc| {
            let meta = &pvc.metadata;
            let spec = pvc.spec.as_ref();
            let pvc_status = pvc.status.as_ref();

            let vm_name = owners
                .get(&(
                    meta.namespace.clone().unwrap_or_default(),
                    meta.name.clone().unwrap_or_default(),
                ))
                .cloned()
                .unwrap_or_default();

            let size = spec
                .and_then(|s| s.resources.as_ref())
                .and_then(|r| r.requests.as_ref())
                .and_then(|req| req.get("storage"))
                .map(|q| q.0.clone())
                .unwrap_or_default();

            let storage_class = spec.and_then(|s| s.storage_class_name.clone());

            let access_mode = spec
                .and_then(|s| s.access_modes.as_ref())
                .and_then(|modes| modes.first())
                .cloned()
                .unwrap_or_else(|| "ReadWriteOnce".to_string());

            let status = pvc_status
                .and_then(|s| s.phase.as_deref())
                .unwrap_or("Unknown")
                .to_string();

            DiskResponse {
                name: meta.name.clone().unwrap_or_default(),
                vm_name,
                size,
                storage_class,
                access_mode,
                status,
            }
        })
        .collect();

    Json(results)
}
