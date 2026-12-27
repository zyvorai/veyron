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
#[cfg(feature = "web")]
use k8s_openapi::{
    api::apps::v1::Deployment, api::core::v1::Node, api::storage::v1::StorageClass,
    apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition,
};

/// Operator response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperatorResponse {
    pub name: String,
    pub namespace: String,
    pub version: String,
    pub status: String,
    pub managed_resources: Vec<String>,
    pub installed_at: String,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/operators", get(list_operators))
        .route("/platform/versions", get(platform_versions))
        .route("/platform/capabilities", get(platform_capabilities))
        .with_state(state)
}

/// Report which Day-2 operations the **target cluster** actually supports, based
/// on KubeVirt feature gates and installed components. Prevents version-gated ops
/// (live hotplug, storage-class migration) from silently failing at a customer
/// site — the dashboard/CLI/preflight can gate on this.
#[cfg(feature = "web")]
async fn platform_capabilities(State(state): State<SharedState>) -> Json<serde_json::Value> {
    use kube::api::{Api, ApiResource, DynamicObject};
    use kube::core::GroupVersionKind;

    let client = { state.read().await.kube_client.client().clone() };

    // Component presence. NOTE: a servable API type is NOT the same as a usable
    // component — an installed-but-empty snapshot CRD would greenlight a cluster
    // that cannot actually snapshot anything. Only use this for control-plane CRs
    // (Kairon, Velero); capability claims below are gated on real *objects*.
    let crd_exists = |group: &str, version: &str, kind: &str| {
        let ar = ApiResource::from_gvk(&GroupVersionKind::gvk(group, version, kind));
        let cl = client.clone();
        async move {
            let api: Api<DynamicObject> = Api::all_with(cl, &ar);
            api.list(&kube::api::ListParams::default().limit(1))
                .await
                .is_ok()
        }
    };
    let kairon_present = crd_exists("kairon.zyvor.dev", "v1beta1", "Machine").await;
    let velero_present = crd_exists("velero.io", "v1", "Backup").await;
    // Same "API type servable != usable" trap the comment above already
    // calls out for snapshots (see snapshots_usable) — velero_present alone
    // just missed it. Reproduced live: velero_present was true (CRDs
    // installed) with no Velero controller and no BackupStorageLocation at
    // all running on the cluster; every backup created then sat with an
    // empty status forever. day2_ops.velero_backups is what customers/tests
    // gate real backup attempts on, so it needs the real-object check.
    let velero_functional =
        velero_present && super::velero::velero_backups_functional(client.clone()).await;

    // --- StorageClasses: which exist, which is default, and is it node-local? ---
    let sc_api: Api<StorageClass> = Api::all(client.clone());
    let sc_list = sc_api.list(&Default::default()).await.ok();
    let storage_classes: Vec<serde_json::Value> = sc_list
        .as_ref()
        .map(|l| {
            l.items
                .iter()
                .map(|sc| {
                    let name = sc.metadata.name.clone().unwrap_or_default();
                    let is_default = sc
                        .metadata
                        .annotations
                        .as_ref()
                        .and_then(|a| a.get(DEFAULT_SC_ANNOTATION))
                        .map(|v| v == "true")
                        .unwrap_or(false);
                    serde_json::json!({
                        "name": name,
                        "provisioner": sc.provisioner,
                        "default": is_default,
                        "node_local": is_node_local_provisioner(&sc.provisioner),
                        "rwx_capable": is_rwx_capable_provisioner(&sc.provisioner),
                        "allow_expansion": sc.allow_volume_expansion.unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let default_sc = storage_classes
        .iter()
        .find(|sc| sc["default"] == serde_json::json!(true));
    let default_storage_class = default_sc
        .and_then(|sc| sc["name"].as_str())
        .map(String::from);
    // The §7 trap: a default StorageClass that pins every VM disk to one node.
    let default_storage_class_node_local = default_sc
        .map(|sc| sc["node_local"] == serde_json::json!(true))
        .unwrap_or(false);
    let rwx_capable = storage_classes
        .iter()
        .any(|sc| sc["rwx_capable"] == serde_json::json!(true));
    // A class VM disks can actually live on (shared, not node-pinned).
    let shared_storage_class_present = storage_classes
        .iter()
        .any(|sc| sc["node_local"] == serde_json::json!(false));

    // --- VolumeSnapshotClasses: real objects, not just the CRD. ---
    let vsc_ar = ApiResource::from_gvk(&GroupVersionKind::gvk(
        "snapshot.storage.k8s.io",
        "v1",
        "VolumeSnapshotClass",
    ));
    let vsc_api: Api<DynamicObject> = Api::all_with(client.clone(), &vsc_ar);
    let vsc_list = vsc_api.list(&Default::default()).await.ok();
    let snapshot_class_crd_present = vsc_list.is_some();
    let volume_snapshot_classes: Vec<serde_json::Value> = vsc_list
        .as_ref()
        .map(|l| {
            l.items
                .iter()
                .map(|o| {
                    serde_json::json!({
                        "name": o.metadata.name.clone().unwrap_or_default(),
                        "driver": o.data.get("driver").and_then(|d| d.as_str()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // Snapshots need a *class*, not merely the API type.
    let snapshots_usable = !volume_snapshot_classes.is_empty();
    // A snapshot class is only useful if its driver matches a StorageClass provisioner.
    let snapshot_drivers_matched = volume_snapshot_classes.iter().any(|vsc| {
        vsc["driver"].as_str().is_some_and(|d| {
            storage_classes
                .iter()
                .any(|sc| sc["provisioner"].as_str() == Some(d))
        })
    });

    // --- Nodes ---
    let node_api: Api<Node> = Api::all(client.clone());
    let nodes = node_api.list(&Default::default()).await.ok();
    let node_count = nodes.as_ref().map(|l| l.items.len()).unwrap_or(0);

    // --- GPUs: device-plugin extended resources actually advertised by nodes. ---
    use crate::kube::gpu_inventory::{GpuResourceKind, node_gpu_resources};
    let mut gpu_nodes = 0usize;
    let mut gpu_resource_totals: std::collections::BTreeMap<String, i64> = Default::default();
    let mut vgpu_resource_present = false;
    if let Some(ref l) = nodes {
        for n in &l.items {
            let res = node_gpu_resources(n);
            if res.iter().any(|r| r.allocatable > 0) {
                gpu_nodes += 1;
            }
            for r in res {
                *gpu_resource_totals.entry(r.name.clone()).or_insert(0) += r.allocatable;
                if r.kind == GpuResourceKind::Vgpu && r.allocatable > 0 {
                    vgpu_resource_present = true;
                }
            }
        }
    }
    let gpu_allocatable_total: i64 = gpu_resource_totals.values().sum();
    // Kairon hands GPUs to Machines through DRA ResourceClaims (`spec.deviceClaims`).
    let gpu_passthrough = gpu_allocatable_total > 0;
    let _ = vgpu_resource_present;

    // --- Derived, first-class capability flags ---
    // Live migration needs somewhere to migrate *to* and shared RWX storage.
    let live_migration = node_count >= 2 && rwx_capable;

    Json(serde_json::json!({
        "engine": "kairon",
        "live_migration": live_migration,
        "machine_backups": velero_functional || snapshots_usable,
        "machine_fork": kairon_present,
        "gpu_passthrough": gpu_passthrough,
        "persistent_tpm_efi": kairon_present,
        "day2_ops": {
            "snapshots": snapshots_usable,
            "velero_backups": velero_functional,
            "live_migration": live_migration,
            "gpu_passthrough": gpu_passthrough,
            "node_cordon": true, "bulk_actions": true,
            "self_healing": true, "guest_ops_if_agent": true
        },
        "gpus": { "resource_totals": gpu_resource_totals },
        "components": {
            "kairon": kairon_present, "velero": velero_present,
            "volume_snapshot_class": snapshot_class_crd_present
        },
        "storage": {
            "storage_classes": storage_classes,
            "default_storage_class": default_storage_class,
            "default_storage_class_node_local": default_storage_class_node_local,
            "shared_storage_class_present": shared_storage_class_present,
            "rwx_capable": rwx_capable,
            "volume_snapshot_classes": volume_snapshot_classes,
            "snapshot_drivers_matched": snapshot_drivers_matched
        },
        "nodes": {
            "count": node_count,
            "gpu_capable": gpu_nodes
        },
        "note": "guest ops (patch/reclaim/app-consistent) additionally require a guest agent in the VM image"
    }))
}

/// Marks the cluster-wide default StorageClass.
#[cfg(feature = "web")]
const DEFAULT_SC_ANNOTATION: &str = "storageclass.kubernetes.io/is-default-class";

/// StorageClass provisioner classification lives in `kube::storage_caps` so the
/// migration eligibility guard shares the exact same notion of "migratable".
#[cfg(feature = "web")]
use crate::kube::storage_caps::{is_node_local_provisioner, is_rwx_capable_provisioner};

#[cfg(feature = "web")]
/// A component's image tag, else why there is none: `not found` when the workloads were read and held
/// no such component (or no readable tag), `unknown` when they could not be read.
fn component_version(tag: Option<String>, listed: bool) -> String {
    tag.unwrap_or_else(|| if listed { "not found" } else { "unknown" }.to_string())
}

/// Installed Kairon platform versions, read from the kairon-controller Deployment and the
/// kairon-node DaemonSet image tags. Read-only.
#[cfg(feature = "web")]
async fn platform_versions(State(state): State<SharedState>) -> Json<serde_json::Value> {
    use k8s_openapi::api::apps::v1::{DaemonSet, Deployment};
    use kube::api::{Api, ListParams};

    let client = { state.read().await.kube_client.client().clone() };
    let deployments: Api<Deployment> = Api::all(client.clone());
    let daemonsets: Api<DaemonSet> = Api::all(client);
    let tag_of = |containers: Option<&Vec<k8s_openapi::api::core::v1::Container>>| {
        containers
            .and_then(|c| c.first())
            .and_then(|c| c.image.as_deref())
            .and_then(extract_image_tag)
    };
    let deployments = deployments.list(&ListParams::default()).await;
    let daemonsets = daemonsets.list(&ListParams::default()).await;
    let (deployments_read, daemonsets_read) = (deployments.is_ok(), daemonsets.is_ok());
    let controller = deployments
        .ok()
        .and_then(|l| {
            l.items.into_iter().find(|d| {
                d.metadata
                    .name
                    .as_deref()
                    .is_some_and(|n| n.contains("kairon-controller"))
            })
        })
        .and_then(|d| tag_of(d.spec?.template.spec.as_ref().map(|s| &s.containers)));
    let node = daemonsets
        .ok()
        .and_then(|l| {
            l.items.into_iter().find(|d| {
                d.metadata
                    .name
                    .as_deref()
                    .is_some_and(|n| n.contains("kairon-node"))
            })
        })
        .and_then(|d| tag_of(d.spec?.template.spec.as_ref().map(|s| &s.containers)));
    Json(serde_json::json!({
        "kairon": controller.clone().or_else(|| node.clone()),
        "kairon_controller": component_version(controller, deployments_read),
        "kairon_node": component_version(node, daemonsets_read),
    }))
}

/// Discover operators by listing Deployments with common operator name patterns.
#[cfg(feature = "web")]
async fn list_operators(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<Vec<OperatorResponse>> {
    let s = state.read().await;
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &s.namespace);
    let client = s.client().client();
    let mut results = Vec::new();
    let crd_api: kube::api::Api<CustomResourceDefinition> = kube::api::Api::all(client.clone());
    let crds = crd_api
        .list(&kube::api::ListParams::default())
        .await
        .map(|l| l.items)
        .unwrap_or_default();

    let namespaces: Vec<String> = if namespace_scope::is_all_namespaces(&scope) {
        let mut ns = vec![
            "kubevirt".to_string(),
            "olm".to_string(),
            "operators".to_string(),
            "veyron-system".to_string(),
        ];
        if let Ok(all) = s.client().list_namespaces().await {
            for n in all.into_iter().filter_map(|n| n.metadata.name) {
                if !ns.contains(&n) {
                    ns.push(n);
                }
            }
        }
        ns
    } else {
        vec![
            "kubevirt".to_string(),
            "olm".to_string(),
            "operators".to_string(),
            "veyron-system".to_string(),
            scope.clone(),
        ]
    };

    for ns in &namespaces {
        let api: kube::api::Api<Deployment> =
            kube::api::Api::namespaced(client.clone(), ns.as_str());
        if let Ok(deploys) = api.list(&kube::api::ListParams::default()).await {
            for d in &deploys.items {
                let name = d.metadata.name.as_deref().unwrap_or("");
                // Heuristic: operators typically have "operator", "controller", or "manager" in name
                if name.contains("operator")
                    || name.contains("controller")
                    || name.contains("manager")
                {
                    let ready = d
                        .status
                        .as_ref()
                        .and_then(|s| s.ready_replicas)
                        .unwrap_or(0);
                    let desired = d.spec.as_ref().and_then(|s| s.replicas).unwrap_or(1);

                    results.push(OperatorResponse {
                        name: name.to_string(),
                        namespace: ns.clone(),
                        version: infer_operator_version(d),
                        status: if ready >= desired {
                            "Running".to_string()
                        } else {
                            "Degraded".to_string()
                        },
                        managed_resources: infer_managed_resources(name, &crds),
                        installed_at: d
                            .metadata
                            .creation_timestamp
                            .as_ref()
                            .map(|t| t.0.to_rfc3339())
                            .unwrap_or_default(),
                    });
                }
            }
        }
    }

    Json(results)
}

#[cfg(feature = "web")]
fn infer_operator_version(deployment: &Deployment) -> String {
    if let Some(labels) = deployment.metadata.labels.as_ref() {
        for key in ["app.kubernetes.io/version", "version"] {
            if let Some(version) = labels.get(key) {
                return version.clone();
            }
        }
    }

    deployment
        .spec
        .as_ref()
        .and_then(|s| s.template.spec.as_ref())
        .and_then(|spec| spec.containers.first())
        .and_then(|container| container.image.as_deref())
        .and_then(extract_image_tag)
        .unwrap_or_default()
}

#[cfg(feature = "web")]
fn extract_image_tag(image: &str) -> Option<String> {
    let without_digest = image.split('@').next().unwrap_or(image);
    let last_segment = without_digest.rsplit('/').next().unwrap_or(without_digest);
    let colon_count = last_segment.matches(':').count();
    if colon_count == 1 {
        return last_segment
            .rsplit_once(':')
            .map(|(_, tag)| tag.to_string())
            .filter(|tag| !tag.is_empty());
    }
    None
}

#[cfg(feature = "web")]
fn infer_managed_resources(operator_name: &str, crds: &[CustomResourceDefinition]) -> Vec<String> {
    let tokens = operator_tokens(operator_name);
    let mut managed = Vec::new();

    for crd in crds {
        let spec = &crd.spec;
        let haystacks = [
            crd.metadata.name.as_deref().unwrap_or(""),
            spec.group.as_str(),
            spec.names.kind.as_str(),
            spec.names.plural.as_str(),
        ];

        if tokens
            .iter()
            .any(|token| haystacks.iter().any(|h| h.to_lowercase().contains(token)))
        {
            managed.push(spec.names.kind.clone());
        }
    }

    managed.sort();
    managed.dedup();
    managed
}

#[cfg(feature = "web")]
fn operator_tokens(name: &str) -> Vec<String> {
    let ignored = [
        "operator",
        "controller",
        "manager",
        "deployment",
        "system",
        "app",
        "cluster",
    ];

    name.split(|c: char| !c.is_ascii_alphanumeric())
        .map(|part| part.to_lowercase())
        .filter(|part| part.len() > 2 && !ignored.contains(&part.as_str()))
        .collect()
}

#[cfg(all(test, feature = "web"))]
mod tests {
    use super::*;

    #[test]
    fn extract_image_tag_reads_container_tag() {
        assert_eq!(
            extract_image_tag("quay.io/example/veyron-operator:v0.2.0"),
            Some("v0.2.0".to_string())
        );
        assert_eq!(
            extract_image_tag("quay.io/example/image@sha256:deadbeef"),
            None
        );
    }

    #[test]
    fn operator_tokens_drops_generic_words() {
        assert_eq!(operator_tokens("veyron-operator-manager"), vec!["veyron"]);
    }
}
