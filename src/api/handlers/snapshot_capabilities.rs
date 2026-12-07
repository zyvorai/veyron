// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `GET /storage/snapshot-capabilities[?namespace=ns|all]`: which snapshot mechanisms the cluster
//! and each Machine can use, what is missing, and install commands for the owner to run. The
//! decisions are pure functions in [`crate::api::snapshot_caps`]; this file only reads facts.

use crate::api::snapshot_caps::{
    self as caps, ClusterFacts, MachineFacts, SnapshotClassFact, StorageClassFact,
};
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::PersistentVolumeClaim;
use k8s_openapi::api::storage::v1::StorageClass;
use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition;
use kube::api::{Api, ApiResource, DynamicObject, ListParams};
use kube::core::GroupVersionKind;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::api::http_server::web::SharedState;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/storage/snapshot-capabilities", get(handler))
        .with_state(state)
}

#[derive(Deserialize)]
struct Q {
    namespace: Option<String>,
}

const DEFAULT_CLASS_ANNOTATION: &str = "storageclass.kubernetes.io/is-default-class";

/// Reads the cluster side of the facts. Anything unreadable stays `None`/empty.
pub async fn gather_cluster(client: &kube::Client) -> ClusterFacts {
    let mut f = ClusterFacts::default();
    let crds: Api<CustomResourceDefinition> = Api::all(client.clone());
    let mut all_present = Some(true);
    for name in [
        "volumesnapshots.snapshot.storage.k8s.io",
        "volumesnapshotcontents.snapshot.storage.k8s.io",
        "volumesnapshotclasses.snapshot.storage.k8s.io",
    ] {
        match crds.get_opt(name).await {
            Ok(Some(_)) => {}
            Ok(None) => all_present = Some(false),
            Err(_) => {
                if all_present == Some(true) {
                    all_present = None;
                }
            }
        }
    }
    f.crds_present = all_present;
    if let Ok(list) = Api::<StorageClass>::all(client.clone())
        .list(&ListParams::default())
        .await
    {
        f.storage_classes = list
            .items
            .iter()
            .map(|s| StorageClassFact {
                name: s.metadata.name.clone().unwrap_or_default(),
                provisioner: s.provisioner.clone(),
                default: s
                    .metadata
                    .annotations
                    .as_ref()
                    .and_then(|a| a.get(DEFAULT_CLASS_ANNOTATION))
                    .is_some_and(|v| v == "true"),
            })
            .collect();
    }
    if f.crds_present == Some(true) {
        let ar = ApiResource::from_gvk(&GroupVersionKind::gvk(
            "snapshot.storage.k8s.io",
            "v1",
            "VolumeSnapshotClass",
        ));
        if let Ok(list) = Api::<DynamicObject>::all_with(client.clone(), &ar)
            .list(&ListParams::default())
            .await
        {
            f.snapshot_classes = list
                .items
                .iter()
                .map(|o| SnapshotClassFact {
                    name: o.metadata.name.clone().unwrap_or_default(),
                    driver: o
                        .data
                        .get("driver")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                })
                .collect();
        }
    }
    if let Ok(list) = Api::<Deployment>::all(client.clone())
        .list(&ListParams::default())
        .await
    {
        f.controller_present = Some(list.items.iter().any(|d| {
            d.metadata
                .name
                .as_deref()
                .is_some_and(|n| n.contains("snapshot-controller"))
        }));
    }
    f
}

/// Claim -> StorageClass name for the PVCs in `ns` (or every namespace for `None`).
async fn claim_classes(
    client: &kube::Client,
    ns: Option<&str>,
) -> BTreeMap<(String, String), String> {
    let api: Api<PersistentVolumeClaim> = match ns {
        Some(n) => Api::namespaced(client.clone(), n),
        None => Api::all(client.clone()),
    };
    let mut out = BTreeMap::new();
    if let Ok(list) = api.list(&ListParams::default()).await {
        for p in list.items {
            if let Some(class) = p.spec.and_then(|s| s.storage_class_name) {
                out.insert(
                    (
                        p.metadata.namespace.unwrap_or_default(),
                        p.metadata.name.unwrap_or_default(),
                    ),
                    class,
                );
            }
        }
    }
    out
}

/// Facts for one Machine, resolving each claim's StorageClass.
pub async fn machine_facts_for(client: &kube::Client, m: &crate::kairon::Machine) -> MachineFacts {
    let classes = claim_classes(client, Some(m.namespace())).await;
    let ns = m.namespace().to_string();
    caps::machine_facts(m, &|claim| {
        classes.get(&(ns.clone(), claim.to_string())).cloned()
    })
}

pub fn cluster_json(c: &ClusterFacts) -> Value {
    let csi = caps::csi_cluster(c);
    json!({
        "csi_snapshots": csi,
        "checkpoints": caps::checkpoint_cluster(),
        "storage_classes": caps::storage_class_views(c),
        "snapshot_classes": c.snapshot_classes.iter().map(|s| json!({"name": s.name, "driver": s.driver})).collect::<Vec<_>>(),
    })
}

pub fn machine_json(c: &ClusterFacts, m: &MachineFacts) -> Value {
    let csi = caps::csi_machine(c, m);
    let ckpt = caps::checkpoint_machine(m);
    let mechanism = caps::choose(&csi, &ckpt);
    json!({
        "namespace": m.namespace,
        "name": m.name,
        "phase": m.phase,
        "guest_agent": m.guest_agent,
        "mechanism": mechanism,
        "csi_snapshots": csi,
        "checkpoints": ckpt,
    })
}

/// The whole response body from facts (pure).
pub fn body(c: &ClusterFacts, machines: &[MachineFacts]) -> Value {
    let csi = caps::csi_cluster(c);
    let mut missing: Vec<&'static str> = csi.missing.clone();
    if machines
        .iter()
        .any(|m| caps::csi_machine(c, m).missing.contains(&caps::MISSING_PVC))
        && !missing.contains(&caps::MISSING_PVC)
    {
        missing.push(caps::MISSING_PVC);
    }
    let needs_fix = !csi.available;
    json!({
        "cluster": cluster_json(c),
        "machines": machines.iter().map(|m| machine_json(c, m)).collect::<Vec<_>>(),
        "fix": {
            "needed": needs_fix,
            "summary": caps::install_summary(),
            "snippet": if needs_fix { caps::install_snippet(&missing) } else { String::new() },
            "note": "Veyron never installs anything. Run these commands yourself. Machines that boot from node-local images must be recreated on a PVC-backed volume for disk snapshots; VM checkpoints work without any of this on a Running or Paused QEMU/FluxVM Machine.",
        },
    })
}

async fn handler(State(state): State<SharedState>, Query(q): Query<Q>) -> Json<Value> {
    let (kube, default_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let client = kube.client();
    let cluster = gather_cluster(&client).await;
    #[allow(unused_mut)]
    let mut machines: Vec<MachineFacts> = Vec::new();
    #[cfg(feature = "kairon")]
    if crate::api::vm_backend::is_kairon() {
        let scope = q.namespace.unwrap_or(default_ns);
        let api: Api<crate::kairon::Machine> = if scope == "all" {
            Api::all(client.clone())
        } else {
            Api::namespaced(client.clone(), &scope)
        };
        let classes = claim_classes(&client, (scope != "all").then_some(scope.as_str())).await;
        if let Ok(list) = api.list(&ListParams::default()).await {
            for m in &list.items {
                let ns = m.namespace().to_string();
                machines.push(caps::machine_facts(m, &|claim| {
                    classes.get(&(ns.clone(), claim.to_string())).cloned()
                }));
            }
        }
    }
    #[cfg(not(feature = "kairon"))]
    let _ = (q, default_ns);
    let mut out = body(&cluster, &machines);
    #[cfg(feature = "kairon")]
    let kairon = crate::api::vm_backend::is_kairon();
    #[cfg(not(feature = "kairon"))]
    let kairon = false;
    out["kairon"] = json!(kairon);
    Json(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k3s() -> ClusterFacts {
        ClusterFacts {
            crds_present: Some(false),
            controller_present: Some(false),
            storage_classes: vec![StorageClassFact {
                name: "local-path".into(),
                provisioner: "rancher.io/local-path".into(),
                default: true,
            }],
            snapshot_classes: vec![],
        }
    }

    fn m(name: &str, phase: &str) -> MachineFacts {
        MachineFacts {
            namespace: "default".into(),
            name: name.into(),
            phase: phase.into(),
            backend: "qemu".into(),
            claims: vec![],
            guest_agent: false,
        }
    }

    #[test]
    fn demo_host_shape() {
        let v = body(&k3s(), &[m("vdemo", "Running"), m("old", "Stopped")]);
        assert_eq!(v["cluster"]["csi_snapshots"]["available"], false);
        assert_eq!(v["cluster"]["checkpoints"]["available"], true);
        assert_eq!(
            v["cluster"]["storage_classes"][0]["snapshot_capable"],
            false
        );
        assert_eq!(v["cluster"]["storage_classes"][0]["default"], true);
        assert_eq!(v["machines"][0]["mechanism"], "checkpoint");
        assert_eq!(v["machines"][1]["mechanism"], "none");
        assert_eq!(
            v["machines"][0]["csi_snapshots"]["missing"],
            json!([
                "VolumeSnapshot CRDs",
                "snapshot-controller",
                "CSI driver with snapshot support",
                "Machine has no PVC-backed volume"
            ])
        );
        assert_eq!(v["fix"]["needed"], true);
        let snippet = v["fix"]["snippet"].as_str().unwrap();
        assert!(snippet.contains("external-snapshotter") && snippet.contains("recreate"));
    }

    #[test]
    fn no_fix_when_disk_snapshots_work() {
        let c = ClusterFacts {
            crds_present: Some(true),
            controller_present: Some(true),
            storage_classes: vec![StorageClassFact {
                name: "longhorn".into(),
                provisioner: "driver.longhorn.io".into(),
                default: false,
            }],
            snapshot_classes: vec![SnapshotClassFact {
                name: "s".into(),
                driver: "driver.longhorn.io".into(),
            }],
        };
        let v = body(&c, &[]);
        assert_eq!(v["fix"]["needed"], false);
        assert_eq!(v["fix"]["snippet"], "");
        assert_eq!(v["cluster"]["csi_snapshots"]["available"], true);
    }
}
