// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Failover headroom: "if this node failed, could every running machine on it restart on
//! another node?" Read-only; nothing is moved or created.
//!
//! * `GET /failover/headroom`            every node, one at a time (and the N+1 answer)
//! * `GET /failover/headroom?node=NAME`  just that node
//!
//! The decision logic is plain functions over [`NodeIn`] and [`VmIn`], so it is tested with
//! fixtures. It has been exercised with fixtures only, not on a multi-node cluster. A single
//! node cluster answers honestly: there is no other node, so nothing can restart.
//!
//! What is checked, per running machine on the failed node, against each surviving node
//! (Ready and schedulable): a pin by `spec.nodeName`, device (GPU/SR-IOV) claims, node
//! selector, CPU architecture, taints the machine does not tolerate, volumes on a local
//! PersistentVolume that lives on the failed node, and free CPU and memory (allocatable minus
//! the requests of the running machines already there, 1 vCPU per core, no overcommit).
//! What is not checked: affinity and anti-affinity terms, topology spread, whether a device
//! claim could be satisfied elsewhere, storage-class attach limits, and network reachability.
//! Machines with such terms carry a note.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::kairon::{Machine, parse_quantity_bytes};

pub const VERIFICATION: &str = "Logic verified with fixtures, not on a multi-node cluster.";
pub const BASIS: &str = "Allocatable node CPU and memory against the requested vCPUs and memory of running machines (no overcommit). Affinity and anti-affinity, topology spread and device availability on other nodes are not evaluated.";

// ── Inputs ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct Taint {
    pub key: String,
    pub value: Option<String>,
    pub effect: String,
}

#[derive(Debug, Clone, Default)]
pub struct Toleration {
    pub key: Option<String>,
    pub operator: Option<String>,
    pub value: Option<String>,
    pub effect: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct NodeIn {
    pub name: String,
    pub ready: bool,
    pub schedulable: bool,
    pub labels: BTreeMap<String, String>,
    pub taints: Vec<Taint>,
    pub cpu_milli: u64,
    pub mem_bytes: u64,
}

/// A volume that only some nodes can reach (a local or hostPath PersistentVolume).
#[derive(Debug, Clone, Default)]
pub struct LocalVolume {
    pub claim: String,
    pub nodes: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct VmIn {
    pub namespace: String,
    pub name: String,
    pub running: bool,
    pub node: String,
    pub cpu_milli: u64,
    pub mem_bytes: u64,
    pub node_selector: BTreeMap<String, String>,
    pub tolerations: Vec<Toleration>,
    pub architecture: Option<String>,
    /// `spec.nodeName` names the node the machine is on.
    pub pinned: bool,
    pub devices: Vec<String>,
    pub local_volumes: Vec<LocalVolume>,
    pub notes: Vec<String>,
}

// ── Outputs ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VmVerdict {
    pub namespace: String,
    pub name: String,
    pub cpu_cores: f64,
    pub memory_gib: f64,
    /// `restartable` or `blocked`.
    pub verdict: &'static str,
    /// Machine-readable cause when blocked: `no_other_node`, `pinned`, `passthrough_device`,
    /// `node_selector`, `architecture`, `taint`, `local_storage`, `cpu`, `memory`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Where the first-fit plan puts it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NodeResult {
    pub node: String,
    pub running_machines: usize,
    pub restartable: usize,
    pub blocked: usize,
    pub required_cpu_cores: f64,
    pub required_memory_gib: f64,
    /// Free CPU and memory on the surviving nodes before any restart.
    pub survivor_free_cpu_cores: f64,
    pub survivor_free_memory_gib: f64,
    pub survivors: usize,
    /// Every running machine on the node would restart elsewhere.
    pub survivable: bool,
    pub machines: Vec<VmVerdict>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Fleet {
    pub nodes: usize,
    pub ready_nodes: usize,
    pub running_machines: usize,
    pub free_cpu_cores: f64,
    pub free_memory_gib: f64,
    /// Whether losing any one node leaves every running machine restartable.
    pub n_plus_1: bool,
    pub summary: String,
    /// Nodes whose loss would strand at least one machine.
    pub at_risk_nodes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub fleet: Fleet,
    pub nodes: Vec<NodeResult>,
    pub basis: &'static str,
    pub verification: &'static str,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn gib(bytes: u64) -> f64 {
    round2(bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

fn cores(milli: u64) -> f64 {
    round2(milli as f64 / 1000.0)
}

// ── Decision logic ─────────────────────────────────────────────────

fn tolerates(t: &Toleration, taint: &Taint) -> bool {
    if let Some(effect) = t.effect.as_deref().filter(|e| !e.is_empty())
        && effect != taint.effect
    {
        return false;
    }
    let op = t.operator.as_deref().unwrap_or("Equal");
    match t.key.as_deref().filter(|k| !k.is_empty()) {
        // An empty key with `Exists` tolerates everything.
        None => op == "Exists",
        Some(k) if k != taint.key => false,
        Some(_) => {
            op == "Exists"
                || (op == "Equal"
                    && t.value.as_deref().unwrap_or("") == taint.value.as_deref().unwrap_or(""))
        }
    }
}

/// Why `vm` may not start on `node`, or `None`. The code is the machine-readable cause.
fn rejection(vm: &VmIn, node: &NodeIn) -> Option<(&'static str, String)> {
    for (k, v) in &vm.node_selector {
        if node.labels.get(k) != Some(v) {
            return Some((
                "node_selector",
                format!("{}: node selector {k}={v} does not match", node.name),
            ));
        }
    }
    if let Some(arch) = vm.architecture.as_deref().filter(|a| !a.is_empty()) {
        let have = node.labels.get("kubernetes.io/arch").map(String::as_str);
        if have.is_some_and(|h| h != arch) {
            return Some((
                "architecture",
                format!(
                    "{}: needs {arch}, the node is {}",
                    node.name,
                    have.unwrap_or("unknown")
                ),
            ));
        }
    }
    for taint in &node.taints {
        if taint.effect == "PreferNoSchedule" {
            continue;
        }
        if !vm.tolerations.iter().any(|t| tolerates(t, taint)) {
            return Some((
                "taint",
                format!(
                    "{}: taint {}{} ({}) is not tolerated",
                    node.name,
                    taint.key,
                    taint
                        .value
                        .as_deref()
                        .filter(|v| !v.is_empty())
                        .map(|v| format!("={v}"))
                        .unwrap_or_default(),
                    taint.effect
                ),
            ));
        }
    }
    for vol in &vm.local_volumes {
        if !vol.nodes.iter().any(|n| n == &node.name) {
            return Some((
                "local_storage",
                format!(
                    "{}: volume {} is local to {}",
                    node.name,
                    vol.claim,
                    vol.nodes.join(", ")
                ),
            ));
        }
    }
    None
}

fn blocked(vm: &VmIn, code: &'static str, reason: String, notes: Vec<String>) -> VmVerdict {
    VmVerdict {
        namespace: vm.namespace.clone(),
        name: vm.name.clone(),
        cpu_cores: cores(vm.cpu_milli),
        memory_gib: gib(vm.mem_bytes),
        verdict: "blocked",
        reason_code: Some(code),
        reason: Some(reason),
        target: None,
        notes,
    }
}

/// What happens to the running machines on `failed` if it went down.
pub fn node_loss(nodes: &[NodeIn], vms: &[VmIn], failed: &str) -> NodeResult {
    let survivors: Vec<&NodeIn> = nodes
        .iter()
        .filter(|n| n.name != failed && n.ready && n.schedulable)
        .collect();
    // Free CPU and memory per survivor: allocatable minus what runs there now.
    let mut free: HashMap<&str, (i64, i64)> = survivors
        .iter()
        .map(|n| {
            let (c, m) = vms
                .iter()
                .filter(|v| v.running && v.node == n.name)
                .fold((0u64, 0u64), |a, v| (a.0 + v.cpu_milli, a.1 + v.mem_bytes));
            (
                n.name.as_str(),
                (n.cpu_milli as i64 - c as i64, n.mem_bytes as i64 - m as i64),
            )
        })
        .collect();
    let free_cpu: i64 = free.values().map(|f| f.0.max(0)).sum();
    let free_mem: i64 = free.values().map(|f| f.1.max(0)).sum();

    let mut stranded: Vec<&VmIn> = vms
        .iter()
        .filter(|v| v.running && v.node == failed)
        .collect();
    // Biggest first so the plan does not strand a large machine behind small ones.
    stranded.sort_by(|a, b| {
        b.mem_bytes
            .cmp(&a.mem_bytes)
            .then(a.namespace.cmp(&b.namespace))
            .then(a.name.cmp(&b.name))
    });

    let mut machines = Vec::new();
    for vm in &stranded {
        let notes = vm.notes.clone();
        if survivors.is_empty() {
            machines.push(blocked(
                vm,
                "no_other_node",
                "There is no other Ready, schedulable node: nothing can restart.".into(),
                notes,
            ));
            continue;
        }
        if vm.pinned {
            machines.push(blocked(
                vm,
                "pinned",
                format!("Pinned to {failed} by spec.nodeName; it will not be rescheduled."),
                notes,
            ));
            continue;
        }
        if !vm.devices.is_empty() {
            machines.push(blocked(
                vm,
                "passthrough_device",
                format!(
                    "Device claims ({}) tie it to hardware; Veyron cannot see a free matching device on another node.",
                    vm.devices.join(", ")
                ),
                notes,
            ));
            continue;
        }
        let mut rejected: Vec<(&'static str, String)> = Vec::new();
        let mut eligible: Vec<&NodeIn> = Vec::new();
        for n in &survivors {
            match rejection(vm, n) {
                Some(r) => rejected.push(r),
                None => eligible.push(n),
            }
        }
        if eligible.is_empty() {
            let code = rejected[0].0;
            let detail: Vec<&str> = rejected.iter().take(3).map(|r| r.1.as_str()).collect();
            machines.push(blocked(
                vm,
                code,
                format!("No surviving node qualifies. {}", detail.join("; ")),
                notes,
            ));
            continue;
        }
        // Most free memory first, so restarts spread out.
        eligible.sort_by_key(|n| std::cmp::Reverse(free[n.name.as_str()].1));
        let fit = eligible.iter().find(|n| {
            let f = free[n.name.as_str()];
            f.0 >= vm.cpu_milli as i64 && f.1 >= vm.mem_bytes as i64
        });
        match fit {
            Some(n) => {
                let f = free.get_mut(n.name.as_str()).expect("survivor");
                f.0 -= vm.cpu_milli as i64;
                f.1 -= vm.mem_bytes as i64;
                machines.push(VmVerdict {
                    namespace: vm.namespace.clone(),
                    name: vm.name.clone(),
                    cpu_cores: cores(vm.cpu_milli),
                    memory_gib: gib(vm.mem_bytes),
                    verdict: "restartable",
                    reason_code: None,
                    reason: None,
                    target: Some(n.name.clone()),
                    notes,
                });
            }
            None => {
                let best = eligible
                    .iter()
                    .map(|n| free[n.name.as_str()])
                    .fold((0i64, 0i64), |a, f| (a.0.max(f.0), a.1.max(f.1)));
                let cpu_short = best.0 < vm.cpu_milli as i64;
                let (code, text) = if cpu_short {
                    (
                        "cpu",
                        format!(
                            "Needs {} cores; the most free on one qualifying node is {}.",
                            cores(vm.cpu_milli),
                            cores(best.0.max(0) as u64)
                        ),
                    )
                } else {
                    (
                        "memory",
                        format!(
                            "Needs {} GiB; the most free on one qualifying node is {} GiB.",
                            gib(vm.mem_bytes),
                            gib(best.1.max(0) as u64)
                        ),
                    )
                };
                machines.push(blocked(vm, code, text, notes));
            }
        }
    }

    let restartable = machines
        .iter()
        .filter(|m| m.verdict == "restartable")
        .count();
    let (req_cpu, req_mem) = stranded
        .iter()
        .fold((0u64, 0u64), |a, v| (a.0 + v.cpu_milli, a.1 + v.mem_bytes));
    NodeResult {
        node: failed.to_string(),
        running_machines: machines.len(),
        restartable,
        blocked: machines.len() - restartable,
        required_cpu_cores: cores(req_cpu),
        required_memory_gib: gib(req_mem),
        survivor_free_cpu_cores: cores(free_cpu.max(0) as u64),
        survivor_free_memory_gib: gib(free_mem.max(0) as u64),
        survivors: survivors.len(),
        survivable: restartable == machines.len(),
        machines,
    }
}

/// The whole report. `only` limits the per-node what-if to one node.
pub fn assess(nodes: &[NodeIn], vms: &[VmIn], only: Option<&str>) -> Report {
    let results: Vec<NodeResult> = nodes
        .iter()
        .filter(|n| only.is_none_or(|o| o == n.name))
        .map(|n| node_loss(nodes, vms, &n.name))
        .collect();
    let (mut fc, mut fm) = (0i64, 0i64);
    for n in nodes.iter().filter(|n| n.ready && n.schedulable) {
        let (c, m) = vms
            .iter()
            .filter(|v| v.running && v.node == n.name)
            .fold((0u64, 0u64), |a, v| (a.0 + v.cpu_milli, a.1 + v.mem_bytes));
        fc += (n.cpu_milli as i64 - c as i64).max(0);
        fm += (n.mem_bytes as i64 - m as i64).max(0);
    }
    let at_risk: Vec<String> = results
        .iter()
        .filter(|r| !r.survivable)
        .map(|r| r.node.clone())
        .collect();
    let running = vms.iter().filter(|v| v.running).count();
    let n_plus_1 = nodes.len() >= 2 && at_risk.is_empty();
    let summary = if nodes.is_empty() {
        "No nodes were reported.".to_string()
    } else if nodes.len() == 1 {
        format!(
            "Single node: there is no other node, so nothing on {} can restart if it fails.",
            nodes[0].name
        )
    } else if n_plus_1 {
        "N+1: losing any one node leaves every running machine restartable.".to_string()
    } else {
        format!(
            "Not N+1: losing {} would strand machines.",
            at_risk.join(", ")
        )
    };
    Report {
        fleet: Fleet {
            nodes: nodes.len(),
            ready_nodes: nodes.iter().filter(|n| n.ready).count(),
            running_machines: running,
            free_cpu_cores: cores(fc as u64),
            free_memory_gib: gib(fm as u64),
            n_plus_1,
            summary,
            at_risk_nodes: at_risk,
        },
        nodes: results,
        basis: BASIS,
        verification: VERIFICATION,
    }
}

// ── Reading the cluster ────────────────────────────────────────────

fn parse_cpu_milli(q: &str) -> u64 {
    let q = q.trim();
    if let Some(m) = q.strip_suffix('m') {
        return m.parse::<f64>().map(|v| v.max(0.0) as u64).unwrap_or(0);
    }
    q.parse::<f64>()
        .map(|v| (v.max(0.0) * 1000.0) as u64)
        .unwrap_or(0)
}

pub fn node_in(n: &k8s_openapi::api::core::v1::Node) -> NodeIn {
    let alloc = n.status.as_ref().and_then(|s| s.allocatable.as_ref());
    NodeIn {
        name: n.metadata.name.clone().unwrap_or_default(),
        ready: n
            .status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .is_some_and(|c| c.iter().any(|c| c.type_ == "Ready" && c.status == "True")),
        schedulable: !n
            .spec
            .as_ref()
            .and_then(|s| s.unschedulable)
            .unwrap_or(false),
        labels: n.metadata.labels.clone().unwrap_or_default(),
        taints: n
            .spec
            .as_ref()
            .and_then(|s| s.taints.as_ref())
            .map(|t| {
                t.iter()
                    .map(|t| Taint {
                        key: t.key.clone(),
                        value: t.value.clone(),
                        effect: t.effect.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        cpu_milli: alloc
            .and_then(|a| a.get("cpu"))
            .map(|q| parse_cpu_milli(&q.0))
            .unwrap_or(0),
        mem_bytes: alloc
            .and_then(|a| a.get("memory"))
            .and_then(|q| parse_quantity_bytes(&q.0))
            .unwrap_or(0),
    }
}

/// `(namespace, claim)` to the nodes a local PersistentVolume is reachable from.
pub type LocalClaims = HashMap<(String, String), Vec<String>>;

/// Which claims sit on local or hostPath volumes, and on which node. A local volume with no
/// readable node affinity is left out of the map and handled by the caller as "unknown".
pub fn local_claims(
    pvcs: &[k8s_openapi::api::core::v1::PersistentVolumeClaim],
    pvs: &[k8s_openapi::api::core::v1::PersistentVolume],
) -> (LocalClaims, Vec<(String, String)>) {
    let mut out = LocalClaims::new();
    let mut unknown = Vec::new();
    for pvc in pvcs {
        let Some(vol) = pvc.spec.as_ref().and_then(|s| s.volume_name.as_deref()) else {
            continue;
        };
        let Some(pv) = pvs.iter().find(|p| p.metadata.name.as_deref() == Some(vol)) else {
            continue;
        };
        let Some(spec) = pv.spec.as_ref() else {
            continue;
        };
        let is_local = spec.local.is_some() || spec.host_path.is_some();
        let nodes: Vec<String> = spec
            .node_affinity
            .as_ref()
            .and_then(|a| a.required.as_ref())
            .map(|r| {
                r.node_selector_terms
                    .iter()
                    .flat_map(|t| {
                        t.match_expressions
                            .iter()
                            .flatten()
                            .filter(|e| e.key == "kubernetes.io/hostname" && e.operator == "In")
                            .flat_map(|e| e.values.clone().unwrap_or_default())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let key = (
            pvc.metadata.namespace.clone().unwrap_or_default(),
            pvc.metadata.name.clone().unwrap_or_default(),
        );
        if !nodes.is_empty() {
            out.insert(key, nodes);
        } else if is_local {
            unknown.push(key);
        }
    }
    (out, unknown)
}

pub fn vm_in(m: &Machine, local: &LocalClaims, local_unknown: &[(String, String)]) -> VmIn {
    let node = m.node().unwrap_or("").to_string();
    let placement = m.spec.placement.as_ref();
    let mut notes = Vec::new();
    if placement.is_some_and(|p| {
        !p.affinity.is_empty()
            || !p.anti_affinity.is_empty()
            || !p.topology_spread_constraints.is_empty()
    }) {
        notes.push(
            "Affinity, anti-affinity or topology spread is set and was not evaluated.".into(),
        );
    }
    let mut local_volumes = Vec::new();
    for claim in m.claim_names() {
        let key = (m.namespace().to_string(), claim.clone());
        if let Some(nodes) = local.get(&key) {
            local_volumes.push(LocalVolume {
                claim,
                nodes: nodes.clone(),
            });
        } else if local_unknown.contains(&key) {
            // A local volume whose node is not readable: assume it lives where the machine runs.
            local_volumes.push(LocalVolume {
                claim,
                nodes: vec![node.clone()],
            });
        }
    }
    VmIn {
        namespace: m.namespace().to_string(),
        name: m.name().to_string(),
        running: m.is_running(),
        node: node.clone(),
        cpu_milli: m.vcpus() as u64 * 1000,
        mem_bytes: m.memory_bytes(),
        node_selector: placement
            .map(|p| p.node_selector.clone())
            .unwrap_or_default(),
        tolerations: placement
            .map(|p| {
                p.tolerations
                    .iter()
                    .map(|t| {
                        let s = |k: &str| t.get(k).and_then(|v| v.as_str()).map(str::to_string);
                        Toleration {
                            key: s("key"),
                            operator: s("operator"),
                            value: s("value"),
                            effect: s("effect"),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        architecture: placement.and_then(|p| p.architecture.clone()),
        pinned: m
            .spec
            .node_name
            .as_deref()
            .is_some_and(|n| !n.is_empty() && n == node),
        devices: m
            .spec
            .device_claims
            .iter()
            .map(|d| d.name.clone())
            .collect(),
        local_volumes,
        notes,
    }
}

#[derive(Debug)]
pub enum Error {
    NoSuchNode(String),
    Kube(String),
}

/// Nodes and machines as the placement simulation sees them, plus a note when PersistentVolumes
/// could not be read. `only` must name an existing node, or the call fails with `NoSuchNode`.
pub async fn read_cluster(
    client: &kube::Client,
    only: Option<&str>,
) -> Result<(Vec<NodeIn>, Vec<VmIn>, Option<String>), Error> {
    use k8s_openapi::api::core::v1::{Node, PersistentVolume, PersistentVolumeClaim};
    use kube::api::{Api, ListParams};
    let lp = ListParams::default();
    let kube_err = |e: kube::Error| Error::Kube(e.to_string());
    let nodes = Api::<Node>::all(client.clone())
        .list(&lp)
        .await
        .map_err(kube_err)?
        .items;
    let machines = Api::<Machine>::all(client.clone())
        .list(&lp)
        .await
        .map_err(kube_err)?
        .items;
    if let Some(o) = only
        && !nodes.iter().any(|n| n.metadata.name.as_deref() == Some(o))
    {
        return Err(Error::NoSuchNode(o.to_string()));
    }
    let pvcs = Api::<PersistentVolumeClaim>::all(client.clone())
        .list(&lp)
        .await;
    let pvs = Api::<PersistentVolume>::all(client.clone()).list(&lp).await;
    let (local, unknown, note) = match (pvcs, pvs) {
        (Ok(c), Ok(p)) => {
            let (l, u) = local_claims(&c.items, &p.items);
            (l, u, None)
        }
        _ => (
            LocalClaims::new(),
            Vec::new(),
            Some("Storage locality is unknown: PersistentVolumes or claims could not be read, so local volumes were not checked.".to_string()),
        ),
    };
    let nodes: Vec<NodeIn> = nodes.iter().map(node_in).collect();
    let vms: Vec<VmIn> = machines
        .iter()
        .map(|m| vm_in(m, &local, &unknown))
        .collect();
    Ok((nodes, vms, note))
}

/// Read the cluster and build the report. `storage_note` is set when PersistentVolumes could not be read.
pub async fn build(
    client: &kube::Client,
    only: Option<&str>,
) -> Result<(Report, Option<String>), Error> {
    let (nodes, vms, note) = read_cluster(client, only).await?;
    Ok((assess(&nodes, &vms, only), note))
}

// ── HTTP ───────────────────────────────────────────────────────────

use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::get,
};
use serde::Deserialize;

use crate::api::http_server::web::SharedState;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/failover/headroom", get(headroom))
        .with_state(state)
}

#[derive(Debug, Deserialize)]
struct HeadroomQuery {
    node: Option<String>,
}

async fn headroom(
    State(state): State<SharedState>,
    Query(q): Query<HeadroomQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let client = { state.read().await.kube_client.client() };
    let only = q.node.as_deref().filter(|n| !n.is_empty());
    match build(&client, only).await {
        Ok((report, note)) => {
            let mut v = serde_json::to_value(&report).unwrap_or_default();
            if let Some(note) = note {
                v["storage_note"] = serde_json::Value::String(note);
            }
            Ok(Json(v))
        }
        Err(Error::NoSuchNode(n)) => Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("Node '{n}' was not found.") })),
        )),
        Err(Error::Kube(e)) => {
            log::error!("failover headroom: {e}");
            Err((
                StatusCode::BAD_GATEWAY,
                Json(
                    serde_json::json!({ "error": "The cluster could not be read; see the Veyron server log." }),
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: u64 = 1024 * 1024 * 1024;

    fn node(name: &str, cpu: u64, mem_gib: u64) -> NodeIn {
        NodeIn {
            name: name.into(),
            ready: true,
            schedulable: true,
            cpu_milli: cpu * 1000,
            mem_bytes: mem_gib * G,
            ..Default::default()
        }
    }

    fn vm(name: &str, node: &str, cpu: u64, mem_gib: u64) -> VmIn {
        VmIn {
            namespace: "default".into(),
            name: name.into(),
            running: true,
            node: node.into(),
            cpu_milli: cpu * 1000,
            mem_bytes: mem_gib * G,
            ..Default::default()
        }
    }

    fn verdict<'a>(r: &'a NodeResult, name: &str) -> &'a VmVerdict {
        r.machines.iter().find(|m| m.name == name).unwrap()
    }

    #[test]
    fn single_node_cannot_restart_anything() {
        let nodes = [node("a", 8, 32)];
        let vms = [vm("x", "a", 2, 4)];
        let r = assess(&nodes, &vms, None);
        assert!(!r.fleet.n_plus_1);
        assert!(r.fleet.summary.contains("no other node"));
        let v = verdict(&r.nodes[0], "x");
        assert_eq!(v.reason_code, Some("no_other_node"));
        assert!(!r.nodes[0].survivable);
        assert!(r.verification.contains("fixtures"));
    }

    #[test]
    fn two_nodes_with_room_are_n_plus_1() {
        let nodes = [node("a", 8, 32), node("b", 8, 32)];
        let vms = [vm("x", "a", 2, 4), vm("y", "b", 2, 4)];
        let r = assess(&nodes, &vms, None);
        assert!(r.fleet.n_plus_1);
        assert_eq!(r.nodes.len(), 2);
        assert_eq!(verdict(&r.nodes[0], "x").target.as_deref(), Some("b"));
        assert_eq!(r.fleet.free_cpu_cores, 12.0);
        assert_eq!(r.fleet.free_memory_gib, 56.0);
    }

    #[test]
    fn memory_shortage_is_named() {
        let nodes = [node("a", 8, 32), node("b", 8, 8)];
        let vms = [vm("big", "a", 2, 16), vm("small", "b", 1, 2)];
        let r = assess(&nodes, &vms, Some("a"));
        let v = verdict(&r.nodes[0], "big");
        assert_eq!(v.verdict, "blocked");
        assert_eq!(v.reason_code, Some("memory"));
        assert!(!r.fleet.n_plus_1);
        assert_eq!(r.fleet.at_risk_nodes, vec!["a"]);
    }

    #[test]
    fn cpu_shortage_is_named() {
        let nodes = [node("a", 8, 32), node("b", 2, 32)];
        let vms = [vm("busy", "a", 4, 4)];
        let r = node_loss(&nodes, &vms, "a");
        assert_eq!(verdict(&r, "busy").reason_code, Some("cpu"));
    }

    #[test]
    fn placements_consume_capacity_in_order() {
        // b can take one of the two 6 GiB machines, not both.
        let nodes = [node("a", 8, 32), node("b", 8, 8)];
        let vms = [vm("one", "a", 1, 6), vm("two", "a", 1, 6)];
        let r = node_loss(&nodes, &vms, "a");
        assert_eq!(r.restartable, 1);
        assert_eq!(r.blocked, 1);
    }

    #[test]
    fn selectors_taints_and_architecture() {
        let mut b = node("b", 8, 32);
        b.labels.insert("zone".into(), "west".into());
        b.labels.insert("kubernetes.io/arch".into(), "amd64".into());
        b.taints.push(Taint {
            key: "dedicated".into(),
            value: Some("db".into()),
            effect: "NoSchedule".into(),
        });
        let nodes = [node("a", 8, 32), b];

        let mut sel = vm("sel", "a", 1, 1);
        sel.node_selector.insert("zone".into(), "east".into());
        let mut arch = vm("arch", "a", 1, 1);
        arch.architecture = Some("arm64".into());
        let plain = vm("plain", "a", 1, 1);
        let mut tol = vm("tol", "a", 1, 1);
        tol.tolerations.push(Toleration {
            key: Some("dedicated".into()),
            operator: Some("Equal".into()),
            value: Some("db".into()),
            effect: Some("NoSchedule".into()),
        });
        let mut any = vm("any", "a", 1, 1);
        any.tolerations.push(Toleration {
            operator: Some("Exists".into()),
            ..Default::default()
        });
        let r = node_loss(&nodes, &[sel, arch, plain, tol, any], "a");
        assert_eq!(verdict(&r, "sel").reason_code, Some("node_selector"));
        // The taint is checked after the selector and architecture; arch mismatch is reported first.
        assert_eq!(verdict(&r, "arch").reason_code, Some("architecture"));
        assert_eq!(verdict(&r, "plain").reason_code, Some("taint"));
        assert_eq!(verdict(&r, "tol").verdict, "restartable");
        assert_eq!(verdict(&r, "any").verdict, "restartable");
    }

    #[test]
    fn local_storage_pin_and_devices_block() {
        let nodes = [node("a", 8, 32), node("b", 8, 32)];
        let mut local = vm("local", "a", 1, 1);
        local.local_volumes.push(LocalVolume {
            claim: "data".into(),
            nodes: vec!["a".into()],
        });
        let mut pinned = vm("pinned", "a", 1, 1);
        pinned.pinned = true;
        let mut gpu = vm("gpu", "a", 1, 1);
        gpu.devices.push("gpu-claim".into());
        let mut shared = vm("shared", "a", 1, 1);
        shared.local_volumes.push(LocalVolume {
            claim: "d".into(),
            nodes: vec!["a".into(), "b".into()],
        });
        let r = node_loss(&nodes, &[local, pinned, gpu, shared], "a");
        assert_eq!(verdict(&r, "local").reason_code, Some("local_storage"));
        assert_eq!(verdict(&r, "pinned").reason_code, Some("pinned"));
        assert_eq!(verdict(&r, "gpu").reason_code, Some("passthrough_device"));
        assert_eq!(verdict(&r, "shared").verdict, "restartable");
    }

    #[test]
    fn not_ready_or_cordoned_nodes_do_not_count_as_survivors() {
        let mut b = node("b", 8, 32);
        b.schedulable = false;
        let mut c = node("c", 8, 32);
        c.ready = false;
        let nodes = [node("a", 8, 32), b, c];
        let r = node_loss(&nodes, &[vm("x", "a", 1, 1)], "a");
        assert_eq!(r.survivors, 0);
        assert_eq!(verdict(&r, "x").reason_code, Some("no_other_node"));
    }

    #[test]
    fn stopped_machines_are_ignored_and_empty_nodes_survive() {
        let nodes = [node("a", 8, 32), node("b", 8, 32)];
        let mut off = vm("off", "a", 1, 1);
        off.running = false;
        let r = assess(&nodes, &[off], None);
        assert!(r.fleet.n_plus_1);
        assert_eq!(r.nodes[0].running_machines, 0);
        assert!(r.nodes[0].survivable);
    }

    #[test]
    fn cpu_quantities_parse() {
        assert_eq!(parse_cpu_milli("8"), 8000);
        assert_eq!(parse_cpu_milli("7910m"), 7910);
        assert_eq!(parse_cpu_milli("x"), 0);
    }

    #[test]
    fn exists_toleration_with_effect_must_match_effect() {
        let t = Toleration {
            key: Some("k".into()),
            operator: Some("Exists".into()),
            effect: Some("NoExecute".into()),
            ..Default::default()
        };
        let taint = Taint {
            key: "k".into(),
            value: None,
            effect: "NoSchedule".into(),
        };
        assert!(!tolerates(&t, &taint));
    }

    #[test]
    fn route_needs_only_a_read_role() {
        use crate::api::auth_context::min_role_for_route;
        use crate::api::http_server::web::ApiRole;
        assert_eq!(
            min_role_for_route(&axum::http::Method::GET, "/api/v1/failover/headroom"),
            ApiRole::ReadOnly
        );
    }
}
