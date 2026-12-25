// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

pub mod access_review;
#[cfg(feature = "web")]
pub mod agent_sessions;
pub mod alerts;
#[cfg(feature = "web")]
pub mod app_expiry;
#[cfg(feature = "web")]
pub mod apps;
#[cfg(feature = "web")]
pub mod atlas;
pub mod audit;
pub mod auth;
pub mod autoscaler;
pub mod backups;
#[cfg(feature = "web")]
pub mod balancer;
pub mod batch_migration;
#[cfg(feature = "web")]
pub mod blast_radius;
#[cfg(feature = "web")]
pub mod blast_radius_core;
pub mod break_glass;
pub mod capacity;
pub mod capacity_what_if;
pub mod catalog;
pub mod change_requests;
pub mod chaos_engineering;
pub mod cilium;
pub mod clusters;
pub mod compliance;
pub mod compliance_fw;
pub mod compute;
#[cfg(feature = "web")]
pub mod containers;
pub mod content_library;
pub mod copilot;
pub mod cost_ops;
pub mod costs;
#[cfg(feature = "web")]
pub mod create_preflight;
pub mod create_preflight_core;
pub mod custom_dashboards;
pub mod custom_resources;
pub mod custom_templates;
pub mod dependencies;
pub mod digest;
pub mod discovery;
pub mod disks;
pub mod dr_plans;
pub mod dr_tests;
pub mod dr_watch;
#[cfg(feature = "web")]
pub mod enterprise;
pub mod events;
pub mod experience;
#[cfg(feature = "web")]
pub mod failover_headroom;
pub mod feature_context;
pub mod fleet;
pub mod forecasting;
pub mod gitops;
pub mod gpus;
#[cfg(feature = "web")]
pub mod gryvia;
pub mod guest_ops;
pub mod guided_restore;
pub mod guided_restore_core;
pub mod health;
pub mod health_checks;
pub mod heatmap;
pub mod helm;
pub mod hpa;
#[cfg(feature = "web")]
pub mod identity_admin;
#[cfg(feature = "web")]
pub mod image_capture;
#[cfg(feature = "web")]
pub mod import_events;
#[cfg(feature = "web")]
pub mod import_lifecycle;
#[cfg(feature = "web")]
pub mod import_mappings;
#[cfg(feature = "web")]
pub mod import_plans;
#[cfg(feature = "web")]
pub mod import_validate;
#[cfg(feature = "web")]
pub mod imports;
pub mod incidents;
pub mod ingress;
pub mod instance_types;
pub mod integrations;
#[cfg(feature = "web")]
pub mod kairon_ext;
pub mod kryton;
pub mod logs;
pub mod machine_compare;
pub mod machine_groups;
#[cfg(feature = "web")]
pub mod machine_health;
pub mod machine_images;
pub mod machine_leases;
pub mod machine_offhours;
pub mod machine_sets;
pub mod machine_yaml;
#[cfg(feature = "web")]
pub mod maintenance;
pub mod maintenance_windows;
pub mod metrics;
#[cfg(feature = "web")]
pub mod mfa;
pub mod migrations;
pub mod monitoring;
pub mod multus;
pub mod namespace_scope;
pub mod namespaces;
#[cfg(feature = "web")]
pub mod netra;
pub mod network;
#[cfg(feature = "web")]
pub mod network_access;
pub mod network_policies;
pub mod node_fencing;
pub mod node_fencing_kube;
pub mod nodes;
pub mod notification_channels;
pub mod notifications;
pub mod observability;
pub mod operators;
#[cfg(feature = "web")]
pub mod paqtra;
#[cfg(feature = "web")]
pub mod patch_center;
pub mod performance;
pub mod pods;
pub mod power_schedules;
#[cfg(feature = "web")]
pub mod protection_report;
pub mod quota_edit;
pub mod quotas;
pub mod rbac;
pub mod rdp;
pub mod recommendations;
#[cfg(feature = "web")]
pub mod relay_ops;
pub mod remediation;
pub mod remediation_kube;
pub mod scheduling;
#[cfg(feature = "web")]
pub mod scim;
pub mod search;
pub mod security;
pub mod self_healing;
pub mod setup;
#[cfg(feature = "web")]
pub mod show_command;
pub mod sla;
pub mod slo;
#[cfg(feature = "web")]
pub mod snapshot_capabilities;
#[cfg(feature = "web")]
pub mod snapshot_policy;
pub mod snapshots;
pub mod soc;
#[cfg(feature = "web")]
pub mod sso;
pub mod state_api;
pub mod state_backup;
pub mod storage;
pub mod templates;
pub mod tenants;
#[cfg(feature = "web")]
pub mod timeline;
pub mod topology;
pub mod traces;
#[cfg(feature = "web")]
pub mod upgrade_check;
pub mod velero;
pub mod vm_fork;
pub mod vm_manifest;
pub mod vm_media;
#[cfg(feature = "web")]
pub mod vm_resize;
#[cfg(feature = "web")]
pub mod webauthn;
pub mod webhooks;
#[cfg(feature = "web")]
pub mod why_stuck;
#[cfg(feature = "web")]
pub mod why_stuck_core;
pub mod window_guard;
pub mod windows;
pub mod workload_actions;
pub mod workloads;

/// Veyron CRD management handlers (veyron.io/v1alpha1).
pub mod crds;

/// Map a failed upstream Kubernetes list/query into a `500` JSON error.
///
/// Convention (CLAUDE.md): handlers must never silently return `0`/empty where
/// real data is expected. Use `list.await.map_err(kube_list_error("VMs"))?`
/// instead of `unwrap_or_default()` so an apiserver outage / RBAC denial surfaces
/// as a 5xx rather than a healthy-looking empty result.
#[cfg(feature = "web")]
pub fn kube_list_error<E: std::fmt::Display>(
    resource: &'static str,
) -> impl FnOnce(E) -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
    move |e| {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({
                "error": "UPSTREAM_QUERY_FAILED",
                "message": format!("failed to list {resource}: {e}"),
            })),
        )
    }
}

/// Build the combined API router from all handler sub-routers.
///
/// Handlers receive SharedState and call into `KubeClient`. Some domains return
/// heuristic analytics (costs, forecasting, observability); core VM lifecycle data is live K8s.
///
/// NOTE: Authentication is NOT applied here. The parent router (see
/// `http_server::web::build_router`) is responsible for layering the
/// `auth_middleware` so that all merged routes are protected uniformly.
#[cfg(feature = "web")]
pub fn all_routes(
    state: std::sync::Arc<tokio::sync::RwLock<crate::api::http_server::web::WebState>>,
) -> axum::Router {
    let router = axum::Router::new()
        .merge(auth::router(state.clone()))
        .merge(identity_admin::router(state.clone()))
        .merge(sso::router(state.clone()))
        .merge(mfa::router(state.clone()))
        // Real K8s data handlers (wired to KubeClient via SharedState)
        // NOTE: pods, nodes, events, namespaces, snapshots, templates are served from
        // `http_server.rs` under `/api/v1/...` (ApiResponse envelope); do not merge here or routes duplicate after nest.
        .merge(search::router(state.clone()))
        .merge(metrics::router(state.clone()))
        .merge(costs::router(state.clone()))
        .merge(cost_ops::router(state.clone()))
        .merge(crds::router(state.clone()))
        .merge(logs::router(state.clone()))
        .merge(gpus::router(state.clone()))
        .merge(batch_migration::router(state.clone()))
        .merge(state_backup::router(state.clone()))
        .merge(guided_restore::router(state.clone()))
        .merge(create_preflight::router(state.clone()))
        .merge(migrations::router(state.clone()))
        .merge(storage::router(state.clone()))
        .merge(disks::router(state.clone()))
        .merge(network::router(state.clone()))
        .merge(topology::router(state.clone()))
        .merge(dependencies::router(state.clone()))
        // K8s-wired handlers (Phase 2)
        .merge(rbac::router(state.clone()))
        .merge(quotas::router(state.clone()))
        .merge(quota_edit::router(state.clone()))
        .merge(state_api::router(state.clone()))
        .merge(network_policies::router(state.clone()))
        .merge(workloads::router(state.clone()))
        .merge(workload_actions::router(state.clone()))
        .merge(why_stuck::router(state.clone()))
        .merge(blast_radius::router(state.clone()))
        .merge(digest::router(state.clone()))
        .merge(ingress::router(state.clone()))
        .merge(hpa::router(state.clone()))
        .merge(backups::router(state.clone()))
        .merge(atlas::router(state.clone()))
        .merge(kryton::router(state.clone()))
        .merge(compute::router(state.clone()))
        .merge(guest_ops::router(state.clone()))
        .merge(capacity::router(state.clone()))
        .merge(capacity_what_if::router(state.clone()))
        .merge(failover_headroom::router(state.clone()))
        .merge(patch_center::router(state.clone()))
        .merge(upgrade_check::router(state.clone()))
        .merge(timeline::router(state.clone()))
        .merge(node_fencing::router(state.clone()))
        .merge(remediation::router(state.clone()))
        .merge(protection_report::router(state.clone()))
        .merge(machine_leases::router(state.clone()))
        .merge(machine_offhours::router(state.clone()))
        .merge(machine_health::router(state.clone()))
        .merge(self_healing::router(state.clone()))
        .merge(power_schedules::router(state.clone()))
        .merge(machine_groups::router(state.clone()))
        .merge(dr_plans::router(state.clone()))
        .merge(access_review::router(state.clone()))
        .merge(break_glass::router(state.clone()))
        .merge(maintenance_windows::router(state.clone()))
        .merge(change_requests::router(state.clone()))
        .merge(machine_compare::router(state.clone()))
        .merge(catalog::router(state.clone()))
        .merge(experience::router(state.clone()))
        .merge(copilot::router(state.clone()))
        .merge(crate::ai::api::router(state.clone()))
        .merge(security::router(state.clone()))
        .merge(soc::router(state.clone()))
        .merge(compliance::router(state.clone()))
        .merge(compliance_fw::router(state.clone()))
        .merge(content_library::router(state.clone()))
        .merge(custom_templates::router(state.clone()))
        .merge(monitoring::router(state.clone()))
        // K8s-wired handlers (Phase 2 batch 2)
        .merge(autoscaler::router(state.clone()))
        .merge(forecasting::router(state.clone()))
        .merge(alerts::router(state.clone()))
        .merge(audit::router(state.clone()))
        .merge(notifications::router(state.clone()))
        .merge(notification_channels::router(state.clone()))
        .merge(gitops::router(state.clone()))
        .merge(vm_manifest::router(state.clone()))
        .merge(machine_yaml::router(state.clone()))
        .merge(scheduling::router(state.clone()))
        .merge(cilium::router(state.clone()))
        .merge(observability::router(state.clone()))
        .merge(performance::router(state.clone()))
        .merge(recommendations::router(state.clone()))
        .merge(heatmap::router(state.clone()))
        .merge(custom_dashboards::router(state.clone()))
        .merge(webhooks::router(state.clone()))
        .merge(helm::router(state.clone()))
        .merge(operators::router(state.clone()))
        .merge(custom_resources::router(state.clone()))
        .merge(chaos_engineering::router(state.clone()))
        .merge(slo::router(state.clone()))
        .merge(sla::router(state.clone()))
        .merge(incidents::router(state.clone()))
        .merge(traces::router(state.clone()))
        // RDP (VM discovery + config, proxy requires external gateway)
        .merge(rdp::router(state.clone()))
        .merge(windows::router())
        .merge(tenants::router(state.clone()))
        .merge(enterprise::router(state.clone()))
        .merge(multus::router(state.clone()))
        .merge(velero::router(state.clone()))
        .merge(setup::router(state.clone()))
        .merge(health_checks::router(state.clone()))
        .merge(clusters::router(state.clone()))
        .merge(fleet::router(state.clone()))
        .merge(integrations::router(state.clone()))
        .merge(netra::router(state.clone()))
        .merge(paqtra::router(state.clone()))
        .merge(gryvia::router(state.clone()));

    router
        .merge(imports::router(state.clone()))
        .merge(import_mappings::router(state.clone()))
        .merge(import_plans::router(state.clone()))
        .merge(machine_images::router(state.clone()))
        .merge(image_capture::router(state.clone()))
        .merge(network_access::router(state.clone()))
        .merge(relay_ops::router(state.clone()))
        .merge(kairon_ext::router(state.clone()))
        .merge(vm_resize::router(state.clone()))
        .merge(maintenance::router(state.clone()))
        .merge(balancer::router(state.clone()))
        .merge(instance_types::router(state.clone()))
        .merge(snapshot_policy::router(state.clone()))
        .merge(snapshot_capabilities::router(state.clone()))
        .merge(containers::router(state.clone()))
        .merge(apps::router(state.clone()))
        .merge(vm_media::router(state.clone()))
        .merge(vm_fork::router(state.clone()))
        .merge(agent_sessions::router(state.clone()))
        .merge(machine_sets::router(state.clone()))
        .merge(discovery::router(state.clone()))
}

/// One-line failure text for a non-2xx reply from an integration we proxy to
/// (Netra, Paqtra). Those services answer `{"error":"..."}`; showing that
/// JSON verbatim ("returned 502 Bad Gateway: {\"error\":...") reads like a
/// Veyron bug, so use the message itself and keep the status for context.
pub(crate) fn upstream_failure(
    service: &str,
    status: impl std::fmt::Display,
    body: &str,
) -> String {
    let body = body.trim();
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            ["error", "message"]
                .iter()
                .find_map(|k| v.get(*k).and_then(|m| m.as_str()).map(str::to_string))
        })
        .unwrap_or_else(|| body.to_string());
    let message: String = message.trim().chars().take(200).collect();
    if message.is_empty() {
        format!("{service} returned {status}")
    } else {
        format!("{service} returned {status}: {message}")
    }
}

#[cfg(test)]
mod upstream_failure_tests {
    use super::upstream_failure;

    #[test]
    fn unwraps_json_error_field() {
        let got = upstream_failure(
            "Netra",
            "502 Bad Gateway",
            r#"{"error":"Hubble integration is disabled; enable it in the Netra settings"}"#,
        );
        assert_eq!(
            got,
            "Netra returned 502 Bad Gateway: Hubble integration is disabled; enable it in the Netra settings"
        );
    }

    #[test]
    fn falls_back_to_message_then_plain_text() {
        assert_eq!(
            upstream_failure("Paqtra", 500, r#"{"message":"db locked"}"#),
            "Paqtra returned 500: db locked"
        );
        assert_eq!(
            upstream_failure("Paqtra", 500, "  plain text body \n"),
            "Paqtra returned 500: plain text body"
        );
        assert_eq!(upstream_failure("Netra", 503, ""), "Netra returned 503");
    }

    #[test]
    fn truncates_long_messages() {
        let long = "x".repeat(500);
        let got = upstream_failure("Netra", 500, &long);
        assert_eq!(got.len(), "Netra returned 500: ".len() + 200);
    }
}
