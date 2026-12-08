// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{Json, Router, extract::State, routing::get};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

#[cfg(feature = "web")]
use kube::{Api, api::ListParams};

/// Migration response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationResponse {
    pub id: String,
    #[serde(default)]
    pub namespace: String,
    pub vm_name: String,
    pub source_node: String,
    pub target_node: String,
    pub status: String,
    pub migration_type: String,
    pub progress_percent: u8,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    /// Kairon's reason for the phase (why it failed or is blocked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/migrations", get(list_migrations))
        .with_state(state)
}

/// Row for a Kairon `MachineMigration`, in the shape the Migrations page renders.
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
        namespace: m.metadata.namespace.clone().unwrap_or_default(),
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
        message: st
            .and_then(|s| s.message.clone())
            .filter(|m| !m.trim().is_empty()),
    }
}

/// All `MachineMigration`s, newest first. A missing CRD (404) is an empty list.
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
    Json(list_kairon_migrations(s.client().client()).await)
}

#[cfg(test)]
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
