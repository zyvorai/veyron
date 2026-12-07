// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get},
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;
#[cfg(feature = "web")]
use crate::kube::MigrateVmOptions;

#[cfg(feature = "web")]
use kube::{
    Api,
    api::{DeleteParams, ListParams},
};

#[cfg(feature = "web")]
use crate::kube::types::VirtualMachineInstanceMigration;

/// Migration response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationResponse {
    pub id: String,
    pub vm_name: String,
    pub source_node: String,
    pub target_node: String,
    pub status: String,
    pub migration_type: String,
    pub progress_percent: u8,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
}

/// Create migration request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateMigrationRequest {
    pub vm_name: String,
    pub target_node: Option<String>,
    pub migration_type: Option<String>,
    /// Bypass the eligibility gate (KubeVirt still enforces its own rules).
    #[serde(default)]
    pub force: bool,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/migrations", get(list_migrations).post(create_migration))
        .route("/migrations/:id", delete(cancel_migration))
        .with_state(state)
}

/// Row for a Kairon `MachineMigration`, in the shape the Migrations page renders.
#[cfg(feature = "kairon")]
pub(crate) fn kairon_migration_row(m: &crate::kairon::MachineMigration) -> MigrationResponse {
    let st = m.status.as_ref();
    let phase = st
        .and_then(|s| s.phase.clone())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "Pending".to_string());
    let progress = match (
        st.and_then(|s| s.ram_transferred),
        st.and_then(|s| s.ram_total),
    ) {
        (Some(done), Some(total)) if total > 0 => ((done.min(total) * 100) / total) as u8,
        _ => match phase.as_str() {
            "Succeeded" | "Completed" => 100,
            _ => 0,
        },
    };
    let progress = if matches!(phase.as_str(), "Succeeded" | "Completed") {
        100
    } else {
        progress
    };
    let created = m
        .metadata
        .creation_timestamp
        .as_ref()
        .map(|t| t.0.to_rfc3339());
    let finished = matches!(
        phase.as_str(),
        "Succeeded" | "Completed" | "Failed" | "Cancelled" | "Canceled" | "Aborted"
    );
    MigrationResponse {
        id: m.metadata.name.clone().unwrap_or_default(),
        vm_name: m.spec.machine_name.clone(),
        source_node: st.and_then(|s| s.source_node.clone()).unwrap_or_default(),
        target_node: st
            .and_then(|s| s.target_node.clone())
            .or_else(|| m.spec.target_node.clone())
            .unwrap_or_default(),
        status: phase,
        migration_type: st
            .and_then(|s| s.effective_strategy.clone())
            .or_else(|| m.spec.strategy.clone())
            .unwrap_or_else(|| "auto".to_string()),
        progress_percent: progress,
        started_at: created,
        completed_at: finished
            .then(|| {
                st.and_then(|s| s.total_time_ms).and_then(|ms| {
                    m.metadata
                        .creation_timestamp
                        .as_ref()
                        .map(|t| (t.0 + chrono::Duration::milliseconds(ms as i64)).to_rfc3339())
                })
            })
            .flatten(),
    }
}

/// All `MachineMigration`s, newest first. A missing CRD (404) is an empty list.
#[cfg(feature = "kairon")]
async fn list_kairon_migrations(client: kube::Client) -> Vec<MigrationResponse> {
    let api: Api<crate::kairon::MachineMigration> = Api::all(client);
    match api.list(&ListParams::default()).await {
        Ok(list) => {
            let mut items = list.items;
            items.sort_by(|a, b| {
                b.metadata
                    .creation_timestamp
                    .cmp(&a.metadata.creation_timestamp)
            });
            items.iter().map(kairon_migration_row).collect()
        }
        Err(e) => {
            let _ = e; // CRD absent or unreadable: nothing in flight.
            vec![]
        }
    }
}

#[cfg(feature = "web")]
async fn list_migrations(State(state): State<SharedState>) -> Json<Vec<MigrationResponse>> {
    let s = state.read().await;
    #[cfg(feature = "kairon")]
    if crate::api::vm_backend::is_kairon() {
        return Json(list_kairon_migrations(s.client().client()).await);
    }
    let api: Api<VirtualMachineInstanceMigration> =
        Api::namespaced(s.client().client(), &s.namespace);

    match api.list(&ListParams::default()).await {
        Ok(list) => {
            let results: Vec<MigrationResponse> = list
                .items
                .iter()
                .map(|m| {
                    let meta = &m.metadata;
                    let status = m.status.as_ref();
                    let migration_state = status.and_then(|s| s.migration_state.as_ref());

                    let phase = status
                        .and_then(|s| s.phase.as_deref())
                        .unwrap_or("Unknown")
                        .to_string();

                    let progress = match phase.as_str() {
                        "Succeeded" => 100,
                        "Failed" => 0,
                        "Running" => {
                            // Use target_node_address presence as a proxy for ~75% progress
                            if migration_state
                                .and_then(|ms| ms.target_node_address.as_ref())
                                .is_some()
                            {
                                75
                            } else {
                                25
                            }
                        }
                        "Preparing" | "Scheduling" => 10,
                        _ => 0,
                    };

                    MigrationResponse {
                        id: meta.name.clone().unwrap_or_default(),
                        vm_name: m.spec.vmi_name.clone().unwrap_or_default(),
                        source_node: migration_state
                            .and_then(|ms| ms.source_node.clone())
                            .unwrap_or_default(),
                        target_node: migration_state
                            .and_then(|ms| ms.target_node.clone())
                            .unwrap_or_default(),
                        status: phase,
                        migration_type: "LiveMigration".to_string(),
                        progress_percent: progress,
                        started_at: migration_state.and_then(|ms| ms.start_timestamp.clone()),
                        completed_at: migration_state.and_then(|ms| ms.end_timestamp.clone()),
                    }
                })
                .collect();

            Json(results)
        }
        Err(_) => Json(vec![]),
    }
}

#[cfg(feature = "web")]
async fn create_migration(
    State(state): State<SharedState>,
    Json(req): Json<CreateMigrationRequest>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let s = state.read().await;
    // Eligibility gate: passthrough-GPU / non-migratable VMs get a structured
    // 409 instead of a doomed migration object. Probe failure never blocks.
    if !req.force {
        if let Ok(elig) = s
            .client()
            .migration_eligibility(
                &s.namespace,
                &req.vm_name,
                crate::kube::migration_guard::ClusterMigrationCaps::from_env(),
            )
            .await
        {
            if !elig.eligible {
                let summary = elig
                    .blockers
                    .iter()
                    .map(|b| b.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");
                let suggestion = elig.blockers.iter().find_map(|b| b.suggestion.clone());
                return (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({
                        "error": {
                            "code": "MIGRATION_BLOCKED",
                            "message": format!("VM '{}' cannot live-migrate: {}", req.vm_name, summary),
                            "details": suggestion.clone(),
                        },
                        "blockers": elig.blockers,
                        "warnings": elig.warnings,
                        "suggestion": suggestion,
                    })),
                )
                    .into_response();
            }
        }
    }
    // Look up the current node of the VMI before triggering migration
    let source_node = s
        .client()
        .get_vmi(&s.namespace, &req.vm_name)
        .await
        .ok()
        .and_then(|vmi| vmi.status.as_ref().and_then(|st| st.node_name.clone()))
        .unwrap_or_default();

    let mopts = if let Some(ref tn) = req.target_node {
        if !tn.is_empty() {
            Some(MigrateVmOptions {
                added_node_selector: Some(std::collections::BTreeMap::from([(
                    "kubernetes.io/hostname".to_string(),
                    tn.clone(),
                )])),
                priority: None,
            })
        } else {
            None
        }
    } else {
        None
    };

    match s
        .client()
        .migrate_vm(&s.namespace, &req.vm_name, mopts)
        .await
    {
        Ok(()) => Json(MigrationResponse {
            id: format!(
                "{}-migration-{}",
                req.vm_name,
                chrono::Utc::now().format("%Y%m%d%H%M%S")
            ),
            vm_name: req.vm_name,
            source_node,
            target_node: req.target_node.unwrap_or_default(),
            status: "Pending".to_string(),
            migration_type: req
                .migration_type
                .unwrap_or_else(|| "LiveMigration".to_string()),
            progress_percent: 0,
            started_at: Some(chrono::Utc::now().to_rfc3339()),
            completed_at: None,
        })
        .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[cfg(feature = "web")]
async fn cancel_migration(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let s = state.read().await;
    let api: Api<VirtualMachineInstanceMigration> =
        Api::namespaced(s.client().client(), &s.namespace);

    match api.delete(&id, &DeleteParams::default()).await {
        Ok(_) => Ok(Json(serde_json::json!({"cancelled": id}))),
        Err(_) => Err(StatusCode::NOT_FOUND),
    }
}

#[cfg(all(test, feature = "kairon"))]
mod kairon_tests {
    use super::*;
    use crate::kairon::{MachineMigration, MachineMigrationSpec, MachineMigrationStatus};

    fn mig(phase: Option<&str>) -> MachineMigration {
        let mut m = MachineMigration::new(
            "web-mig",
            MachineMigrationSpec {
                machine_name: "web".into(),
                target_node: Some("n2".into()),
                strategy: Some("live".into()),
                ..Default::default()
            },
        );
        m.status = phase.map(|p| MachineMigrationStatus {
            phase: Some(p.into()),
            source_node: Some("n1".into()),
            ram_transferred: Some(250),
            ram_total: Some(1000),
            ..Default::default()
        });
        m
    }

    #[test]
    fn maps_running_migration() {
        let r = kairon_migration_row(&mig(Some("Running")));
        assert_eq!(r.id, "web-mig");
        assert_eq!(r.vm_name, "web");
        assert_eq!(r.source_node, "n1");
        assert_eq!(r.target_node, "n2");
        assert_eq!(r.status, "Running");
        assert_eq!(r.migration_type, "live");
        assert_eq!(r.progress_percent, 25);
        assert!(r.completed_at.is_none());
    }

    #[test]
    fn pending_without_status_and_succeeded_progress() {
        let r = kairon_migration_row(&mig(None));
        assert_eq!(r.status, "Pending");
        assert_eq!(r.progress_percent, 0);
        assert_eq!(r.target_node, "n2");
        assert_eq!(
            kairon_migration_row(&mig(Some("Succeeded"))).progress_percent,
            100
        );
    }
}
