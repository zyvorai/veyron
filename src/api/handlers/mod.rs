// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(all(feature = "web", feature = "kairon"))]
pub mod agent_sessions;
pub mod alerts;
#[cfg(feature = "web")]
pub mod atlas;
pub mod audit;
pub mod auth;
pub mod autoscaler;
pub mod backups;
pub mod capacity;
pub mod catalog;
pub mod chaos_engineering;
pub mod cilium;
pub mod clones;
pub mod clusters;
pub mod compliance;
pub mod compute;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod containers;
pub mod copilot;
pub mod costs;
pub mod custom_dashboards;
pub mod custom_resources;
pub mod dependencies;
pub mod disks;
pub mod dr;
#[cfg(feature = "web")]
pub mod enterprise;
pub mod events;
pub mod experience;
pub mod feature_context;
pub mod forecasting;
pub mod gitops;
pub mod gpus;
#[cfg(feature = "web")]
pub mod gryvia;
pub mod guest_ops;
pub mod health;
pub mod health_checks;
pub mod heatmap;
pub mod helm;
pub mod hpa;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod image_capture;
pub mod images;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod import_events;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod import_lifecycle;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod import_mappings;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod import_plans;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod import_validate;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod imports;
pub mod incidents;
pub mod ingress;
pub mod instance_types;
pub mod integrations;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod kairon_ext;
pub mod kryton;
pub mod logs;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod machine_images;
pub mod machine_yaml;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod maintenance;
pub mod metrics;
pub mod migration_policies;
pub mod migrations;
pub mod monitoring;
pub mod multus;
pub mod namespace_scope;
pub mod namespaces;
#[cfg(feature = "web")]
pub mod netra;
pub mod network;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod network_access;
pub mod network_policies;
pub mod nodes;
pub mod notifications;
pub mod observability;
pub mod operators;
#[cfg(feature = "web")]
pub mod paqtra;
pub mod performance;
pub mod pods;
pub mod quota_edit;
pub mod quotas;
pub mod rbac;
pub mod rdp;
pub mod recommendations;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod relay_ops;
pub mod scheduling;
pub mod search;
pub mod security;
pub mod self_healing;
pub mod setup;
pub mod slo;
#[cfg(feature = "web")]
pub mod snapshot_capabilities;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod snapshot_policy;
pub mod snapshots;
pub mod soc;
pub mod storage;
pub mod templates;
pub mod tenants;
pub mod topology;
pub mod traces;
pub mod velero;
#[cfg(feature = "kairon")]
pub mod vm_fork;
pub mod vm_manifest;
#[cfg(feature = "kairon")]
pub mod vm_media;
#[cfg(all(feature = "web", feature = "kairon"))]
pub mod vm_resize;
pub mod vmis;
pub mod webhooks;
pub mod windows;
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
        // Real K8s data handlers (wired to KubeClient via SharedState)
        // NOTE: pods, nodes, events, namespaces, snapshots, templates are served from
        // `http_server.rs` under `/api/v1/...` (ApiResponse envelope); do not merge here or routes duplicate after nest.
        .merge(vmis::router(state.clone()))
        .merge(search::router(state.clone()))
        .merge(metrics::router(state.clone()))
        .merge(costs::router(state.clone()))
        .merge(crds::router(state.clone()))
        .merge(logs::router(state.clone()))
        .merge(gpus::router(state.clone()))
        .merge(migrations::router(state.clone()))
        .merge(migration_policies::router(state.clone()))
        .merge(storage::router(state.clone()))
        .merge(disks::router(state.clone()))
        .merge(network::router(state.clone()))
        .merge(topology::router(state.clone()))
        .merge(dependencies::router(state.clone()))
        // K8s-wired handlers (Phase 2)
        .merge(clones::router(state.clone()))
        .merge(rbac::router(state.clone()))
        .merge(quotas::router(state.clone()))
        .merge(quota_edit::router(state.clone()))
        .merge(network_policies::router(state.clone()))
        .merge(workloads::router(state.clone()))
        .merge(ingress::router(state.clone()))
        .merge(hpa::router(state.clone()))
        .merge(backups::router(state.clone()))
        .merge(atlas::router(state.clone()))
        .merge(kryton::router(state.clone()))
        .merge(compute::router(state.clone()))
        .merge(guest_ops::router(state.clone()))
        .merge(capacity::router(state.clone()))
        .merge(self_healing::router(state.clone()))
        .merge(catalog::router(state.clone()))
        .merge(experience::router(state.clone()))
        .merge(copilot::router(state.clone()))
        .merge(crate::ai::api::router(state.clone()))
        .merge(security::router(state.clone()))
        .merge(soc::router(state.clone()))
        .merge(compliance::router(state.clone()))
        .merge(monitoring::router(state.clone()))
        // K8s-wired handlers (Phase 2 batch 2)
        .merge(autoscaler::router(state.clone()))
        .merge(forecasting::router(state.clone()))
        .merge(alerts::router(state.clone()))
        .merge(audit::router(state.clone()))
        .merge(notifications::router(state.clone()))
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
        .merge(incidents::router(state.clone()))
        .merge(traces::router(state.clone()))
        // RDP (VM discovery + config, proxy requires external gateway)
        .merge(rdp::router(state.clone()))
        .merge(dr::router(state.clone()))
        .merge(windows::router())
        .merge(tenants::router(state.clone()))
        .merge(enterprise::router(state.clone()))
        .merge(multus::router(state.clone()))
        .merge(images::router(state.clone()))
        .merge(velero::router(state.clone()))
        .merge(setup::router(state.clone()))
        .merge(health_checks::router(state.clone()))
        .merge(clusters::router(state.clone()))
        .merge(integrations::router(state.clone()))
        .merge(netra::router(state.clone()))
        .merge(paqtra::router(state.clone()))
        .merge(gryvia::router(state.clone()));
    #[cfg(feature = "kairon")]
    let router = router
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
        .merge(instance_types::router(state.clone()))
        .merge(snapshot_policy::router(state.clone()))
        .merge(snapshot_capabilities::router(state.clone()))
        .merge(containers::router(state.clone()))
        .merge(vm_media::router(state.clone()))
        .merge(vm_fork::router(state.clone()))
        .merge(agent_sessions::router(state.clone()));
    router
}
