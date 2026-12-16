// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Guided restore with a server-side re-preview.
//!
//! * `POST /restore/preview`          what will be created, what exists, blockers, warnings, `preview_hash`
//! * `POST /restore/start`            needs the `preview_hash`; re-runs the preview now; 409 with the fresh
//!   preview on any blocker or a changed hash
//! * `GET  /restore/runs`             restores, newest first
//! * `GET  /restore/runs/:id`         one restore with its phases and timestamps
//! * `POST /restore/runs/:id/abort`   best effort (see `guided_restore_core::ABORT_NOTE`)
//!
//! The restore always creates a new Machine, through Kairon's own mechanism: a `MachineSnapshotRestore`
//! per volume plus a new Machine for a disk snapshot, or a new halted Machine plus a
//! `MachineBackupRestore` into it for a backup. Preview is a Write action; start and abort are Admin
//! (`min_role_for_route`). A restore is a ConfigMap in the veyron-api namespace advanced by a worker,
//! so a restart resumes it. There is no unattended restore: every start needs a person's hash.
//!
//! Every response says `verified: "mock-only"`: the logic is tested against fakes. The backup path
//! (a new Machine plus a restore into it) has not been run against a real Kairon yet.

use std::collections::BTreeMap;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use k8s_openapi::api::core::v1::{
    ConfigMap, Namespace, Node, PersistentVolumeClaim, ResourceQuota,
};
use k8s_openapi::api::storage::v1::StorageClass;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};
use serde_json::{Value, json};

use super::guided_restore_core::{
    self as core, Engine, MachineFacts, NodeFacts, Norm, Progress, QuotaFacts, RestoreError,
    RestoreRequest, Run, RunStore, SourceFacts, StoreError, VolumeFact, World,
};
use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::api::kairon_ops;
use crate::kairon::{
    LABEL_MANAGED_BY, Machine, MachineBackup, MachineBackupRestore, MachineBackupRestoreSpec,
    MachineSnapshot, MachineSnapshotRestore, POWER_HALTED, POWER_RUNNING, parse_cpu,
    parse_quantity_bytes,
};
use crate::notifications::channels::NetPolicy;
use crate::notifications::worker::{self, Transition};

type Failure = (StatusCode, Json<Value>);

const TYPE_LABEL: &str = "veyron.io/type";
const RUN_TYPE: &str = "restore-run";
const MAINTENANCE_ANNOTATION: &str = "veyron.io/maintenance";

pub fn cm_name(id: &str) -> String {
    format!("veyron-restore-{id}")
}

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/restore/preview", post(preview))
        .route("/restore/start", post(start))
        .route("/restore/runs", get(list))
        .route("/restore/runs/:id", get(show))
        .route("/restore/runs/:id/abort", post(abort))
        .with_state(state)
}

/// Status, error tag and body. A blocked or changed restore carries the fresh preview.
pub fn failure(e: &RestoreError) -> (StatusCode, &'static str, Value) {
    let (code, tag) = match e {
        RestoreError::Invalid(m) if m.starts_with("preview_hash is required") => {
            (StatusCode::BAD_REQUEST, "PREVIEW_HASH_REQUIRED")
        }
        RestoreError::Invalid(_) => (StatusCode::BAD_REQUEST, "INVALID_RESTORE"),
        RestoreError::Blocked(_) => (StatusCode::CONFLICT, "RESTORE_BLOCKED"),
        RestoreError::Changed(_) => (StatusCode::CONFLICT, "PREVIEW_CHANGED"),
        RestoreError::NotFound(_) => (StatusCode::NOT_FOUND, "RESTORE_NOT_FOUND"),
        RestoreError::Finished(_) => (StatusCode::CONFLICT, "RESTORE_FINISHED"),
        RestoreError::Cluster(_) => (StatusCode::BAD_GATEWAY, "CLUSTER_UNAVAILABLE"),
        RestoreError::Store(StoreError::Conflict(_)) => (StatusCode::CONFLICT, "RESTORE_CHANGED"),
        RestoreError::Store(_) => (StatusCode::BAD_GATEWAY, "RESTORE_STORE_FAILED"),
    };
    let mut body = json!({ "error": tag, "message": e.to_string() });
    if let RestoreError::Blocked(p) | RestoreError::Changed(p) = e {
        body["preview"] = serde_json::to_value(p).unwrap_or(Value::Null);
    }
    (code, tag, body)
}

fn fail(e: RestoreError) -> Failure {
    let (code, _, body) = failure(&e);
    (code, Json(body))
}

async fn parts(state: &SharedState) -> (crate::kube::KubeClient, String) {
    let s = state.read().await;
    (s.kube_client.clone(), s.namespace.clone())
}

async fn preview(
    State(state): State<SharedState>,
    Json(req): Json<RestoreRequest>,
) -> Result<Json<core::Preview>, Failure> {
    let (kube, ns) = parts(&state).await;
    let store = CmStore::new(kube.client(), &ns);
    let engine = KubeEngine::new(kube, &ns);
    core::make_preview(&engine, &store, &req, &ns, chrono::Utc::now())
        .await
        .map(Json)
        .map_err(fail)
}

async fn start(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<RestoreRequest>,
) -> Result<(StatusCode, Json<Run>), Failure> {
    let (kube, ns) = parts(&state).await;
    let store = CmStore::new(kube.client(), &ns);
    let engine = KubeEngine::new(kube, &ns);
    let by = auth.map(|a| a.0.subject).unwrap_or_default();
    let now = chrono::Utc::now();
    let run = core::start(&engine, &store, &req, &ns, &by, now)
        .await
        .map_err(fail)?;
    // Create the Kairon objects now instead of at the worker's next tick; if that fails the
    // worker retries, and the record already exists.
    let run = core::advance(&engine, &store, &run.id, now)
        .await
        .unwrap_or(run);
    Ok((StatusCode::ACCEPTED, Json(run)))
}

async fn list(State(state): State<SharedState>) -> Result<Json<Vec<Run>>, Failure> {
    let (kube, ns) = parts(&state).await;
    RunStore::list(&CmStore::new(kube.client(), &ns))
        .await
        .map(Json)
        .map_err(|e| fail(e.into()))
}

async fn show(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Run>, Failure> {
    let (kube, ns) = parts(&state).await;
    RunStore::get(&CmStore::new(kube.client(), &ns), &id)
        .await
        .map(Json)
        .map_err(|e| fail(e.into()))
}

async fn abort(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Result<Json<Run>, Failure> {
    let (kube, ns) = parts(&state).await;
    let store = CmStore::new(kube.client(), &ns);
    let engine = KubeEngine::new(kube, &ns);
    let by = auth.map(|a| a.0.subject).unwrap_or_default();
    core::abort(&engine, &store, &id, &by, chrono::Utc::now())
        .await
        .map(Json)
        .map_err(fail)
}

// ------------------------------------------------------------------ facts from Kairon objects

fn mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

/// A Kubernetes CPU quantity in millicores (`"2"`, `"1500m"`).
pub fn cpu_millis(q: &str) -> u64 {
    let q = q.trim();
    match q.strip_suffix('m') {
        Some(m) => m.parse().unwrap_or(0),
        None => q.parse::<f64>().map(|v| (v * 1000.0) as u64).unwrap_or(0),
    }
}

pub fn machine_facts(m: &Machine) -> MachineFacts {
    let net = m.spec.network.as_ref();
    let image = m
        .spec
        .image
        .catalog_name
        .clone()
        .or_else(|| m.spec.image.image_ref.clone())
        .or_else(|| m.spec.image.path.clone())
        .filter(|s| !s.is_empty());
    MachineFacts {
        vcpus: m.vcpus(),
        memory_mib: mib(m.memory_bytes()),
        root_disk: m.spec.image.disk_size.clone(),
        volumes: m
            .spec
            .volumes
            .iter()
            .map(|v| VolumeFact {
                name: v.name.clone(),
                storage_class: None,
            })
            .collect(),
        data_disks: m.spec.disks.iter().map(|d| d.name.clone()).collect(),
        network: net
            .and_then(|n| n.mode.clone())
            .unwrap_or_else(|| "user".into()),
        image,
        port_forwards: net.map(|n| n.forwards.len()).unwrap_or(0),
        device_claims: m.has_device_claims(),
    }
}

/// CPU and memory limits and use of one ResourceQuota; `None` when it limits neither.
pub fn quota_facts(q: &ResourceQuota) -> Option<QuotaFacts> {
    let st = q.status.as_ref();
    let get =
        |m: Option<&BTreeMap<String, k8s_openapi::apimachinery::pkg::api::resource::Quantity>>,
         keys: &[&str]| {
            keys.iter()
                .find_map(|k| m.and_then(|m| m.get(*k)).map(|q| q.0.clone()))
        };
    let hard = st
        .and_then(|s| s.hard.as_ref())
        .or(q.spec.as_ref().and_then(|s| s.hard.as_ref()));
    let used = st.and_then(|s| s.used.as_ref());
    let cpu_hard = get(hard, &["requests.cpu", "cpu"]).map(|v| cpu_millis(&v));
    let mem_hard = get(hard, &["requests.memory", "memory"])
        .and_then(|v| parse_quantity_bytes(&v))
        .map(mib);
    if cpu_hard.is_none() && mem_hard.is_none() {
        return None;
    }
    Some(QuotaFacts {
        name: q.metadata.name.clone().unwrap_or_default(),
        cpu_hard_m: cpu_hard,
        cpu_used_m: get(used, &["requests.cpu", "cpu"])
            .map(|v| cpu_millis(&v))
            .unwrap_or(0),
        mem_hard_mib: mem_hard,
        mem_used_mib: get(used, &["requests.memory", "memory"])
            .and_then(|v| parse_quantity_bytes(&v))
            .map(mib)
            .unwrap_or(0),
    })
}

fn backup_node(b: &MachineBackup) -> Option<String> {
    b.status
        .as_ref()
        .and_then(|s| s.extra.get("nodeName"))
        .and_then(|v| v.as_str())
        .filter(|n| !n.is_empty())
        .map(String::from)
}

/// The Machine a backup restore starts from: the source's settings with a new identity, powered off
/// (`Halted`, so Kairon will restore disks into it), on the node that holds the backup. It carries
/// none of the source's data disks, MAC address, port forwards or device claims.
pub fn backup_clone(src: &Machine, new_name: &str, node: Option<&str>, run_id: &str) -> Machine {
    let mut spec = src.spec.clone();
    spec.node_name = node
        .map(String::from)
        .or_else(|| src.spec.node_name.clone());
    spec.power_state = Some(POWER_HALTED.to_string());
    spec.disks.clear();
    spec.volumes.clear();
    spec.device_claims.clear();
    if let Some(net) = spec.network.as_mut() {
        net.mac = None;
        net.forwards.clear();
    }
    if let Some(ci) = spec.cloud_init.as_mut() {
        ci.hostname = Some(new_name.to_string());
    }
    let mut m = Machine::new(new_name, spec);
    m.metadata.namespace = Some(src.namespace().to_string());
    let labels = m.metadata.labels.get_or_insert_with(Default::default);
    labels.insert(LABEL_MANAGED_BY.to_string(), "veyron".to_string());
    labels.insert(
        "veyron.io/restored-from".to_string(),
        src.name().to_string(),
    );
    m.metadata
        .annotations
        .get_or_insert_with(Default::default)
        .insert("veyron.io/restore-run".to_string(), run_id.to_string());
    m
}

fn restore_name(target: &str, run_id: &str) -> String {
    format!("{target}-restore-{run_id}")
}

// ------------------------------------------------------------------ the real Engine

pub struct KubeEngine {
    kube: crate::kube::KubeClient,
    /// Veyron's own namespace: where runs, audit events and notification channels live.
    ns: String,
}

impl KubeEngine {
    pub fn new(kube: crate::kube::KubeClient, ns: &str) -> Self {
        KubeEngine {
            kube,
            ns: ns.to_string(),
        }
    }

    fn c(&self) -> kube::Client {
        self.kube.client()
    }

    async fn source_facts(&self, n: &Norm) -> Result<Option<SourceFacts>, String> {
        let c = self.c();
        let err = |e: kube::Error| format!("could not read the {}: {e}", n.kind);
        if n.kind == "backup" {
            let Some(b) = Api::<MachineBackup>::namespaced(c, &n.source_ns)
                .get_opt(&n.source_name)
                .await
                .map_err(err)?
            else {
                return Ok(None);
            };
            let j = kairon_ops::backup_json(&b);
            let status = j["status"].as_str().unwrap_or("Pending").to_string();
            return Ok(Some(SourceFacts {
                ready: status == "Succeeded",
                status,
                created: b.metadata.creation_timestamp.as_ref().map(|t| t.0),
                machine: b.spec.machine_name.clone(),
                node: backup_node(&b),
                crash_consistent: j["consistency"]
                    .as_str()
                    .is_some_and(|c| c.starts_with("Crash")),
                message: b.status.as_ref().and_then(|s| s.message.clone()),
                ..Default::default()
            }));
        }
        if let Some(s) = Api::<MachineSnapshot>::namespaced(c, &n.source_ns)
            .get_opt(&n.source_name)
            .await
            .map_err(err)?
        {
            let rec = kairon_ops::disk_record(&s);
            return Ok(Some(SourceFacts {
                status: rec.status.clone(),
                ready: rec.ready,
                created: s.metadata.creation_timestamp.as_ref().map(|t| t.0),
                machine: rec.vm_name,
                covered_volumes: s
                    .status
                    .as_ref()
                    .map(|st| {
                        st.volume_snapshots
                            .iter()
                            .map(|v| v.volume_name.clone())
                            .collect()
                    })
                    .unwrap_or_default(),
                crash_consistent: rec.consistency == Some("crash-consistent"),
                message: rec.reason,
                ..Default::default()
            }));
        }
        // Not a disk snapshot: it may be a VM-state checkpoint, which only restores in place.
        let all = kairon_ops::list_snapshots(&self.kube, &n.source_ns, None)
            .await
            .map_err(|e| format!("could not list snapshots: {e:#}"))?;
        Ok(all
            .into_iter()
            .find(|r| r.name == n.source_name && r.kind == kairon_ops::KIND_VM_STATE)
            .map(|r| SourceFacts {
                status: r.status,
                ready: r.ready,
                machine: r.vm_name,
                in_place_only: true,
                ..Default::default()
            }))
    }

    async fn nodes(&self) -> Vec<NodeFacts> {
        let c = self.c();
        let lp = ListParams::default();
        let (Ok(nodes), Ok(machines)) = (
            Api::<Node>::all(c.clone()).list(&lp).await,
            Api::<Machine>::all(c).list(&lp).await,
        ) else {
            return vec![];
        };
        nodes
            .items
            .iter()
            .map(|nd| {
                let name = nd.metadata.name.clone().unwrap_or_default();
                let st = nd.status.as_ref();
                let alloc = |k: &str| {
                    st.and_then(|s| s.allocatable.as_ref())
                        .and_then(|a| a.get(k))
                        .map(|q| q.0.clone())
                };
                let up: Vec<&Machine> = machines
                    .items
                    .iter()
                    .filter(|m| m.node() == Some(name.as_str()))
                    .filter(|m| m.is_running() || matches!(m.phase(), "Paused" | "Migrating"))
                    .collect();
                let used_mem: u64 = up.iter().map(|m| mib(m.memory_bytes())).sum();
                NodeFacts {
                    ready: st.and_then(|s| s.conditions.as_ref()).is_some_and(|c| {
                        c.iter().any(|c| c.type_ == "Ready" && c.status == "True")
                    }),
                    schedulable: !nd
                        .spec
                        .as_ref()
                        .and_then(|s| s.unschedulable)
                        .unwrap_or(false),
                    maintenance: nd
                        .metadata
                        .annotations
                        .as_ref()
                        .is_some_and(|a| a.contains_key(MAINTENANCE_ANNOTATION)),
                    cpu_total: alloc("cpu").map(|q| parse_cpu(&q)).unwrap_or(0),
                    cpu_used: up.iter().map(|m| m.vcpus()).sum(),
                    mem_free_mib: alloc("memory")
                        .and_then(|q| parse_quantity_bytes(&q))
                        .map(mib)
                        .unwrap_or(0)
                        .saturating_sub(used_mem),
                    name,
                }
            })
            .collect()
    }

    async fn restores_of(&self, run: &Run) -> Result<Vec<MachineSnapshotRestore>, String> {
        let prefix = format!("{}-", run.target_name);
        Ok(
            Api::<MachineSnapshotRestore>::namespaced(self.c(), &run.target_namespace)
                .list(&ListParams::default())
                .await
                .map_err(|e| format!("could not list restore requests: {e}"))?
                .items
                .into_iter()
                .filter(|r| r.spec.target_claim_name.starts_with(&prefix))
                .collect(),
        )
    }
}

fn phase_of(status: Option<&str>) -> &str {
    status.filter(|p| !p.is_empty()).unwrap_or("Pending")
}

impl Engine for KubeEngine {
    async fn gather(&self, n: &Norm) -> Result<World, String> {
        let c = self.c();
        let lp = ListParams::default();
        let namespace_exists = Api::<Namespace>::all(c.clone())
            .get_opt(&n.target_ns)
            .await
            .map_err(|e| format!("could not read namespace {}: {e}", n.target_ns))?
            .is_some();
        let source = self.source_facts(n).await?;
        let machines = Api::<Machine>::namespaced(c.clone(), &n.source_ns);
        let mut machine = match &source {
            Some(s) if !s.machine.is_empty() => machines
                .get_opt(&s.machine)
                .await
                .map_err(|e| format!("could not read Machine {}: {e}", s.machine))?
                .map(|m| (machine_facts(&m), m)),
            _ => None,
        };
        if let (Some((facts, m)), Some(_)) = (machine.as_mut(), &source) {
            let pvcs = Api::<PersistentVolumeClaim>::namespaced(c.clone(), &n.source_ns);
            for (v, mv) in facts.volumes.iter_mut().zip(m.spec.volumes.iter()) {
                v.storage_class = pvcs
                    .get_opt(&mv.claim_name)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|p| p.spec.and_then(|s| s.storage_class_name));
            }
        }
        let target_machine_exists = Api::<Machine>::namespaced(c.clone(), &n.target_ns)
            .get_opt(&n.target_name)
            .await
            .map_err(|e| format!("could not read Machine {}: {e}", n.target_name))?
            .is_some();
        let existing_claims = Api::<PersistentVolumeClaim>::namespaced(c.clone(), &n.target_ns)
            .list(&lp)
            .await
            .map(|l| {
                l.items
                    .into_iter()
                    .filter_map(|p| p.metadata.name)
                    .collect()
            })
            .unwrap_or_default();
        let quotas = Api::<ResourceQuota>::namespaced(c.clone(), &n.target_ns)
            .list(&lp)
            .await
            .map(|l| l.items.iter().filter_map(quota_facts).collect())
            .unwrap_or_default();
        let storage_classes = Api::<StorageClass>::all(c).list(&lp).await.ok().map(|l| {
            l.items
                .into_iter()
                .filter_map(|s| s.metadata.name)
                .collect()
        });
        Ok(World {
            namespace_exists,
            source,
            machine: machine.map(|(f, _)| f),
            target_machine_exists,
            existing_claims,
            quotas,
            nodes: self.nodes().await,
            storage_classes,
            active_runs: vec![],
        })
    }

    async fn begin(&self, run: &Run) -> Result<Vec<String>, String> {
        let (ns, target) = (&run.target_namespace, &run.target_name);
        if run.kind == "snapshot" {
            let out = kairon_ops::restore_snapshot_with(
                &self.kube,
                &run.source_namespace,
                &run.source_name,
                Some(target),
                run.start_machine,
                None,
            )
            .await
            .map_err(|e| format!("{e:#}"))?;
            if out["in_place"] == true {
                return Err("Kairon restored in place; this is not what a guided restore does. Check the source Machine.".into());
            }
            let mut objects = vec![format!("Machine/{target}")];
            if let Some(claims) = out["claims"].as_object() {
                objects.extend(
                    claims
                        .values()
                        .filter_map(|v| v.as_str())
                        .map(|c| format!("PersistentVolumeClaim/{c}")),
                );
            }
            return Ok(objects);
        }
        let c = self.c();
        let b = Api::<MachineBackup>::namespaced(c.clone(), &run.source_namespace)
            .get(&run.source_name)
            .await
            .map_err(|e| format!("could not read the backup: {e}"))?;
        let machines = Api::<Machine>::namespaced(c.clone(), ns);
        let src = machines
            .get(&b.spec.machine_name)
            .await
            .map_err(|e| format!("could not read Machine {}: {e}", b.spec.machine_name))?;
        let clone = backup_clone(&src, target, backup_node(&b).as_deref(), &run.id);
        machines
            .create(&PostParams::default(), &clone)
            .await
            .map_err(|e| format!("creating Machine {ns}/{target}: {e}"))?;
        let name = restore_name(target, &run.id);
        let mut r = MachineBackupRestore::new(
            &name,
            MachineBackupRestoreSpec {
                backup_name: run.source_name.clone(),
                machine_name: Some(target.clone()),
                storage_class_name: None,
            },
        );
        r.metadata.namespace = Some(ns.clone());
        Api::<MachineBackupRestore>::namespaced(c, ns)
            .create(&PostParams::default(), &r)
            .await
            .map_err(|e| {
                format!(
                    "The new Machine {ns}/{target} was created (powered off) but the restore request failed: {e}. Delete the Machine or start again with another name."
                )
            })?;
        Ok(vec![
            format!("Machine/{target}"),
            format!("MachineBackupRestore/{name}"),
        ])
    }

    async fn poll(&self, run: &Run) -> Result<Progress, String> {
        let (ns, target) = (&run.target_namespace, &run.target_name);
        let machines = Api::<Machine>::namespaced(self.c(), ns);
        if run.kind == "snapshot" {
            let mine = self.restores_of(run).await?;
            if mine.is_empty() {
                return Ok(Progress::Failed(
                    "Kairon has no restore requests for the new Machine's volumes.".into(),
                ));
            }
            let phase = |r: &MachineSnapshotRestore| {
                phase_of(r.status.as_ref().and_then(|s| s.phase.as_deref())).to_string()
            };
            if let Some(bad) = mine.iter().find(|r| phase(r) == "Failed") {
                return Ok(Progress::Failed(format!(
                    "Restoring volume claim {} failed: {}",
                    bad.spec.target_claim_name,
                    bad.status
                        .as_ref()
                        .and_then(|s| s.message.clone())
                        .unwrap_or_default()
                )));
            }
            let done = mine.iter().filter(|r| phase(r) == "Succeeded").count();
            if done < mine.len() {
                return Ok(Progress::Phase {
                    name: "Restoring volumes".into(),
                    message: Some(format!("{done} of {} volumes restored", mine.len())),
                });
            }
        } else {
            let restore = Api::<MachineBackupRestore>::namespaced(self.c(), ns)
                .get_opt(&restore_name(target, &run.id))
                .await
                .map_err(|e| format!("could not read the restore request: {e}"))?;
            let Some(r) = restore else {
                return Ok(Progress::Failed(
                    "The Kairon restore request was deleted before it finished.".into(),
                ));
            };
            let st = r.status.as_ref();
            let msg = st.and_then(|s| s.message.clone()).or_else(|| {
                st.and_then(|s| s.extra.get("disk"))
                    .and_then(|d| d["message"].as_str())
                    .map(String::from)
            });
            match phase_of(st.and_then(|s| s.phase.as_deref())) {
                "Failed" => {
                    return Ok(Progress::Failed(format!(
                        "Restoring the disks failed: {}",
                        msg.unwrap_or_default()
                    )));
                }
                "Succeeded" => {}
                "Running" => {
                    return Ok(Progress::Phase {
                        name: "Restoring disks".into(),
                        message: msg,
                    });
                }
                _ => {
                    return Ok(Progress::Phase {
                        name: "Waiting for the new Machine to halt".into(),
                        message: msg,
                    });
                }
            }
        }
        let Some(m) = machines
            .get_opt(target)
            .await
            .map_err(|e| format!("could not read Machine {target}: {e}"))?
        else {
            return Ok(Progress::Failed(format!(
                "The new Machine {ns}/{target} no longer exists."
            )));
        };
        if !run.start_machine {
            return Ok(Progress::Complete(Some(format!(
                "Machine {ns}/{target} restored from {} '{}' and left powered off.",
                run.kind, run.source_name
            ))));
        }
        if m.power_state() != POWER_RUNNING {
            machines
                .patch(
                    target,
                    &PatchParams::default(),
                    &Patch::Merge(json!({ "spec": { "powerState": POWER_RUNNING } })),
                )
                .await
                .map_err(|e| format!("could not power on {target}: {e}"))?;
        }
        if m.is_running() {
            Ok(Progress::Complete(None))
        } else {
            Ok(Progress::Phase {
                name: "Starting machine".into(),
                message: Some(format!("Machine phase: {}", m.phase())),
            })
        }
    }

    async fn cancel(&self, run: &Run) -> Result<String, String> {
        let ns = &run.target_namespace;
        let mut deleted = 0;
        if run.kind == "snapshot" {
            let api = Api::<MachineSnapshotRestore>::namespaced(self.c(), ns);
            for r in self.restores_of(run).await? {
                let ph = phase_of(r.status.as_ref().and_then(|s| s.phase.as_deref()));
                if !matches!(ph, "Succeeded" | "Failed")
                    && let Some(name) = &r.metadata.name
                    && api.delete(name, &DeleteParams::default()).await.is_ok()
                {
                    deleted += 1;
                }
            }
        } else {
            let api = Api::<MachineBackupRestore>::namespaced(self.c(), ns);
            let name = restore_name(&run.target_name, &run.id);
            if let Some(r) = api.get_opt(&name).await.map_err(|e| e.to_string())? {
                let ph = phase_of(r.status.as_ref().and_then(|s| s.phase.as_deref()));
                if !matches!(ph, "Succeeded" | "Failed")
                    && api.delete(&name, &DeleteParams::default()).await.is_ok()
                {
                    deleted += 1;
                }
            }
        }
        Ok(format!(
            "Aborted. Deleted {deleted} unfinished Kairon restore request(s). A disk copy that was already running on a node is not interrupted by Kairon. \
Machine {ns}/{} and anything restored so far were left in place and the Machine was not powered on; delete them if you do not want them.",
            run.target_name
        ))
    }

    async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String) {
        kairon_ops::audit(&self.kube, &self.ns, actor, action, outcome, detail).await;
    }

    async fn notify(&self, run: &Run) {
        let ok = run.status == core::RunStatus::Succeeded;
        let name = match run.status {
            core::RunStatus::Succeeded => "Restore completed",
            core::RunStatus::Aborted => "Restore aborted",
            _ => "Restore failed",
        };
        let ev = crate::notifications::channels::Event {
            id: format!("restore-{}", run.id),
            name: name.into(),
            severity: match run.status {
                core::RunStatus::Succeeded => "info",
                core::RunStatus::Aborted => "warning",
                _ => "critical",
            }
            .into(),
            message: format!(
                "{} '{}' into new Machine {}/{}: {}",
                run.kind,
                run.source_name,
                run.target_namespace,
                run.target_name,
                run.message.clone().unwrap_or_default()
            ),
            object_kind: "Machine".into(),
            object_name: run.target_name.clone(),
            namespace: run.target_namespace.clone(),
            source: "restore".into(),
            fired_at: chrono::Utc::now().to_rfc3339(),
        };
        // A completed restore goes out as "resolved", a failed or aborted one as "triggered", so any
        // channel that takes alerts takes these.
        let t = if ok {
            Transition::Resolved(ev)
        } else {
            Transition::Triggered(ev)
        };
        let client = self.c();
        let records = worker::recipients(&client, &self.ns).await;
        if records.iter().any(|r| r.channel.enabled) {
            worker::dispatch(&client, &self.ns, &records, &t, NetPolicy::from_env()).await;
        }
    }
}

// ------------------------------------------------------------------ the run store (ConfigMaps)

pub struct CmStore {
    api: Api<ConfigMap>,
    namespace: String,
}

impl CmStore {
    pub fn new(client: kube::Client, namespace: &str) -> Self {
        CmStore {
            api: Api::namespaced(client, namespace),
            namespace: namespace.to_string(),
        }
    }

    fn parse(cm: &ConfigMap) -> Option<Run> {
        let raw = cm.data.as_ref()?.get("record")?;
        let mut r: Run = serde_json::from_str(raw).ok()?;
        r.version = cm.metadata.resource_version.clone();
        Some(r)
    }

    fn object(&self, r: &Run) -> Result<ConfigMap, StoreError> {
        run_object(&self.namespace, r)
    }
}

fn run_object(namespace: &str, r: &Run) -> Result<ConfigMap, StoreError> {
    let record = serde_json::to_string(r).map_err(|e| StoreError::Other(e.to_string()))?;
    Ok(ConfigMap {
        metadata: ObjectMeta {
            name: Some(cm_name(&r.id)),
            namespace: Some(namespace.to_string()),
            labels: Some(BTreeMap::from([(
                TYPE_LABEL.to_string(),
                RUN_TYPE.to_string(),
            )])),
            resource_version: r.version.clone(),
            ..Default::default()
        },
        data: Some(BTreeMap::from([("record".to_string(), record)])),
        ..Default::default()
    })
}

fn store_err(e: kube::Error) -> StoreError {
    match e {
        kube::Error::Api(ref r) if r.code == 404 => StoreError::NotFound(r.message.clone()),
        kube::Error::Api(ref r) if r.code == 409 => StoreError::Conflict(r.message.clone()),
        other => StoreError::Other(other.to_string()),
    }
}

impl RunStore for CmStore {
    async fn create(&self, r: &Run) -> Result<(), StoreError> {
        let mut cm = self.object(r)?;
        cm.metadata.resource_version = None;
        self.api
            .create(&PostParams::default(), &cm)
            .await
            .map(|_| ())
            .map_err(store_err)
    }

    async fn get(&self, id: &str) -> Result<Run, StoreError> {
        let cm = self
            .api
            .get(&cm_name(id))
            .await
            .map_err(|e| match store_err(e) {
                StoreError::NotFound(_) => StoreError::NotFound(format!("restore {id} not found")),
                other => other,
            })?;
        Self::parse(&cm).ok_or_else(|| StoreError::Other(format!("restore {id} is unreadable")))
    }

    async fn list(&self) -> Result<Vec<Run>, StoreError> {
        let list = self
            .api
            .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={RUN_TYPE}")))
            .await
            .map_err(store_err)?;
        let mut out: Vec<Run> = list.items.iter().filter_map(Self::parse).collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        Ok(out)
    }

    async fn save(&self, r: &Run) -> Result<(), StoreError> {
        if r.version.is_none() {
            return Err(StoreError::Other(
                "record has no version to save over".into(),
            ));
        }
        let cm = self.object(r)?;
        self.api
            .replace(&cm_name(&r.id), &PostParams::default(), &cm)
            .await
            .map(|_| ())
            .map_err(store_err)
    }
}

/// Follow running restores every few seconds. Run one veyron-api replica.
/// `VEYRON_RESTORE_INTERVAL_SECS=0` turns the worker off (a restore then only advances when its
/// start request or an abort calls for it).
pub fn spawn(kube_client: crate::kube::KubeClient, namespace: String) {
    let secs: u64 = std::env::var("VEYRON_RESTORE_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    if secs == 0 {
        log::info!("guided restore worker disabled (VEYRON_RESTORE_INTERVAL_SECS=0)");
        return;
    }
    tokio::spawn(async move {
        let store = CmStore::new(kube_client.client(), &namespace);
        let engine = KubeEngine::new(kube_client, &namespace);
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            core::advance_all(&engine, &store, chrono::Utc::now()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{MachineSpec, NetworkSpec, PortForward};

    fn source_machine() -> Machine {
        let mut spec = MachineSpec::default();
        spec.resources.cpu = "2".into();
        spec.resources.memory = "4Gi".into();
        spec.image.catalog_name = Some("ubuntu-24".into());
        spec.image.disk_size = Some("20Gi".into());
        spec.node_name = Some("n1".into());
        spec.power_state = Some("Running".into());
        spec.network = Some(NetworkSpec {
            mac: Some("52:54:00:aa:bb:cc".into()),
            forwards: vec![PortForward {
                host_port: 2222,
                guest_port: 22,
                protocol: None,
            }],
            ..Default::default()
        });
        let mut m = Machine::new("web", spec);
        m.metadata.namespace = Some("default".into());
        m
    }

    #[test]
    fn errors_map_to_clear_statuses_and_carry_the_preview() {
        let p = core::preview(
            &core::tests::norm("backup"),
            &core::World::default(),
            core::tests::now(),
        );
        let (code, tag, body) = failure(&RestoreError::Blocked(Box::new(p.clone())));
        assert_eq!((code, tag), (StatusCode::CONFLICT, "RESTORE_BLOCKED"));
        assert!(body["preview"]["preview_hash"].is_string());
        assert!(body["preview"]["blockers"].as_array().unwrap().len() > 1);
        let (code, tag, body) = failure(&RestoreError::Changed(Box::new(p)));
        assert_eq!((code, tag), (StatusCode::CONFLICT, "PREVIEW_CHANGED"));
        assert!(body["preview"].is_object());
        assert_eq!(
            failure(&RestoreError::Invalid(
                "preview_hash is required: run the preview first".into()
            ))
            .1,
            "PREVIEW_HASH_REQUIRED"
        );
        assert_eq!(
            failure(&RestoreError::Invalid("x".into())).0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            failure(&RestoreError::NotFound("x".into())).0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            failure(&RestoreError::Finished("x".into())).0,
            StatusCode::CONFLICT
        );
    }

    #[test]
    fn a_backup_clone_is_a_new_halted_machine_with_nothing_shared() {
        let src = source_machine();
        let m = backup_clone(&src, "web-copy", Some("n2"), "rr-1");
        assert_eq!(m.name(), "web-copy");
        assert_eq!(m.namespace(), "default");
        assert_eq!(m.spec.node_name.as_deref(), Some("n2"));
        assert_eq!(m.spec.power_state.as_deref(), Some("Halted"));
        let net = m.spec.network.as_ref().unwrap();
        assert!(net.mac.is_none() && net.forwards.is_empty());
        assert!(m.spec.disks.is_empty() && m.spec.volumes.is_empty());
        assert_eq!(
            m.metadata.labels.as_ref().unwrap()["veyron.io/restored-from"],
            "web"
        );
        assert_eq!(
            m.metadata.annotations.as_ref().unwrap()["veyron.io/restore-run"],
            "rr-1"
        );
        // The source is untouched, and with no node given the clone keeps the source's.
        assert_eq!(src.spec.power_state.as_deref(), Some("Running"));
        assert_eq!(
            backup_clone(&src, "x", None, "r").spec.node_name.as_deref(),
            Some("n1")
        );
    }

    #[test]
    fn machine_facts_describe_size_disks_and_network() {
        let f = machine_facts(&source_machine());
        assert_eq!((f.vcpus, f.memory_mib), (2, 4096));
        assert_eq!(f.root_disk.as_deref(), Some("20Gi"));
        assert_eq!(f.image.as_deref(), Some("ubuntu-24"));
        assert_eq!(f.port_forwards, 1);
        assert_eq!(f.network, "user");
    }

    #[test]
    fn quota_facts_read_cpu_and_memory() {
        use k8s_openapi::api::core::v1::{ResourceQuotaSpec, ResourceQuotaStatus};
        use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
        let q = |pairs: &[(&str, &str)]| -> BTreeMap<String, Quantity> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), Quantity(v.to_string())))
                .collect()
        };
        let rq = ResourceQuota {
            metadata: ObjectMeta {
                name: Some("compute".into()),
                ..Default::default()
            },
            spec: Some(ResourceQuotaSpec::default()),
            status: Some(ResourceQuotaStatus {
                hard: Some(q(&[("requests.cpu", "4"), ("requests.memory", "8Gi")])),
                used: Some(q(&[("requests.cpu", "1500m"), ("requests.memory", "2Gi")])),
            }),
        };
        let f = quota_facts(&rq).unwrap();
        assert_eq!((f.cpu_hard_m, f.cpu_used_m), (Some(4000), 1500));
        assert_eq!((f.mem_hard_mib, f.mem_used_mib), (Some(8192), 2048));
        let pods_only = ResourceQuota {
            status: Some(ResourceQuotaStatus {
                hard: Some(q(&[("pods", "10")])),
                used: None,
            }),
            ..Default::default()
        };
        assert!(quota_facts(&pods_only).is_none());
        assert_eq!(cpu_millis("500m"), 500);
        assert_eq!(cpu_millis("2"), 2000);
    }

    #[test]
    fn run_records_survive_a_round_trip_through_a_configmap() {
        let run: Run = serde_json::from_value(json!({
            "id": "rr-1", "status": "running", "kind": "backup", "source_name": "b", "source_namespace": "d",
            "target_name": "t", "target_namespace": "d", "start_machine": false, "preview_hash": "h",
            "requested_by": "u", "created_at": "c", "updated_at": "u", "finished_at": null, "phase": "Accepted",
            "phases": [], "objects": [], "message": null, "begun": false, "abort_requested": false,
            "announced": false, "abort_note": "", "verified": "mock-only", "note": ""
        }))
        .unwrap();
        let mut cm = run_object("veyron-system", &run).unwrap();
        assert_eq!(cm.metadata.name.as_deref(), Some("veyron-restore-rr-1"));
        assert_eq!(cm.metadata.labels.as_ref().unwrap()[TYPE_LABEL], RUN_TYPE);
        cm.metadata.resource_version = Some("42".into());
        let back = CmStore::parse(&cm).unwrap();
        assert_eq!(back.id, "rr-1");
        assert_eq!(back.version.as_deref(), Some("42"));
    }
}
