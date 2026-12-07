// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Node maintenance with evacuation, and applying the migration advisor.
//!
//! * `GET  /nodes/:name/maintenance/plan?allow_cold=` which VMs move, how and where
//! * `GET  /nodes/:name/maintenance`                  live progress
//! * `POST /nodes/:name/maintenance`                  cordon, then evacuate (`dry_run` returns the plan)
//! * `POST /nodes/:name/maintenance/exit`             uncordon and clear the marker
//! * `POST /kairon/advice/migrations/apply`           run the advisor's suggestions (`dry_run` defaults to true)
//!
//! State lives in the cluster, not in this process: the node carries a
//! `veyron.io/maintenance` annotation and progress is derived from the Machines and
//! `MachineMigration`s, so a restart loses nothing and repeating a POST resumes the drain
//! without starting a migration twice. Mutations are Admin-only (`auth_context`) and are
//! audited by the global SOC audit middleware like every other mutating route.

// The Err side is a ready-to-send HTTP response, returned straight to the client.
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use k8s_openapi::api::core::v1::Node;
use kube::api::{Api, ListParams, Patch, PatchParams};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::http_server::web::SharedState;
use crate::api::vm_backend::{MigrateRequest, MigrationBlocked, VmBackend};
use crate::kairon::maintenance::{
    self as planner, Action, MigrationOutcome, NodeCap, Plan, PlanOptions, VmOnNode,
};
use crate::kairon::rebalance::{self, RebalanceCtx};
use crate::kairon::{Machine, MachineMigration, parse_quantity_bytes};

pub const ANNOTATION: &str = "veyron.io/maintenance";
const POLL: Duration = Duration::from_secs(5);
const DRIVER_MAX: Duration = Duration::from_secs(4 * 3600);

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/nodes/:name/maintenance/plan", get(plan_route))
        .route(
            "/nodes/:name/maintenance",
            get(status_route).post(start_route),
        )
        .route("/nodes/:name/maintenance/exit", post(exit_route))
        .route("/kairon/advice/migrations/apply", post(apply_advice))
        .with_state(state)
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn kube_err(e: impl std::fmt::Display) -> Response {
    err(StatusCode::BAD_GATEWAY, e.to_string())
}

async fn kairon_client(state: &SharedState) -> Result<crate::kube::KubeClient, Response> {
    if !crate::api::vm_backend::is_kairon() {
        return Err(err(
            StatusCode::NOT_IMPLEMENTED,
            "node maintenance and rebalancing move VMs through Kairon MachineMigrations and need the Kairon backend; the KubeVirt backend should use its own eviction (cordon, then drain)",
        ));
    }
    Ok(state.read().await.kube_client.clone())
}

// ── Cluster snapshot ───────────────────────────────────────────────

struct Marker {
    started_at: String,
    total: usize,
    allow_cold: bool,
    max_parallel: usize,
}

impl Marker {
    fn parse(node: &Node) -> Option<Marker> {
        let raw = node.metadata.annotations.as_ref()?.get(ANNOTATION)?;
        let v: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
        Some(Marker {
            started_at: v["startedAt"].as_str().unwrap_or_default().to_string(),
            total: v["total"].as_u64().unwrap_or(0) as usize,
            allow_cold: v["allowCold"].as_bool().unwrap_or(false),
            max_parallel: rebalance::clamp_parallel(v["maxParallel"].as_u64().map(|n| n as usize)),
        })
    }
}

struct Snapshot {
    nodes: Vec<Node>,
    machines: Vec<Machine>,
    migrations: Vec<MachineMigration>,
}

impl Snapshot {
    async fn take(c: &kube::Client) -> Result<Snapshot, Response> {
        let lp = ListParams::default();
        Ok(Snapshot {
            nodes: Api::<Node>::all(c.clone())
                .list(&lp)
                .await
                .map_err(kube_err)?
                .items,
            machines: Api::<Machine>::all(c.clone())
                .list(&lp)
                .await
                .map_err(kube_err)?
                .items,
            migrations: Api::<MachineMigration>::all(c.clone())
                .list(&lp)
                .await
                .map_err(kube_err)?
                .items,
        })
    }

    fn node(&self, name: &str) -> Option<&Node> {
        self.nodes
            .iter()
            .find(|n| n.metadata.name.as_deref() == Some(name))
    }

    /// Newest migration per Machine (`namespace/name`).
    fn latest_migrations(&self) -> HashMap<String, &MachineMigration> {
        let mut out: HashMap<String, &MachineMigration> = HashMap::new();
        for m in &self.migrations {
            let key = format!(
                "{}/{}",
                m.metadata.namespace.as_deref().unwrap_or("default"),
                m.spec.machine_name
            );
            let newer = out
                .get(&key)
                .is_none_or(|old| old.metadata.creation_timestamp <= m.metadata.creation_timestamp);
            if newer {
                out.insert(key, m);
            }
        }
        out
    }

    fn active_migrations(&self) -> Vec<&MachineMigration> {
        self.migrations
            .iter()
            .filter(|m| {
                planner::migration_outcome(m.status.as_ref().and_then(|s| s.phase.as_deref()))
                    == MigrationOutcome::Active
            })
            .collect()
    }

    fn caps(&self) -> Vec<NodeCap> {
        let active = self.active_migrations();
        self.nodes
            .iter()
            .map(|n| {
                let name = n.metadata.name.clone().unwrap_or_default();
                let mem_used: u64 = self
                    .machines
                    .iter()
                    .filter(|m| node_of(m) == Some(name.as_str()) && is_up(m))
                    .map(mem_mib)
                    .sum();
                let reserved: u64 = active
                    .iter()
                    .filter(|mig| migration_target(mig) == Some(name.as_str()))
                    .filter_map(|mig| {
                        self.machines.iter().find(|m| {
                            m.name() == mig.spec.machine_name
                                && Some(m.namespace()) == mig.metadata.namespace.as_deref()
                        })
                    })
                    .map(mem_mib)
                    .sum();
                let alloc = n
                    .status
                    .as_ref()
                    .and_then(|s| s.allocatable.as_ref())
                    .and_then(|a| a.get("memory"))
                    .and_then(|q| parse_quantity_bytes(&q.0))
                    .unwrap_or(0)
                    / (1024 * 1024);
                NodeCap {
                    schedulable: !n
                        .spec
                        .as_ref()
                        .and_then(|s| s.unschedulable)
                        .unwrap_or(false),
                    ready: n
                        .status
                        .as_ref()
                        .and_then(|s| s.conditions.as_ref())
                        .is_some_and(|c| {
                            c.iter().any(|c| c.type_ == "Ready" && c.status == "True")
                        }),
                    in_maintenance: Marker::parse(n).is_some(),
                    mem_allocatable_mib: alloc,
                    mem_used_mib: mem_used,
                    mem_reserved_mib: reserved,
                    name,
                }
            })
            .collect()
    }

    fn vms_on(&self, node: &str) -> Vec<VmOnNode> {
        let active = self.active_migrations();
        self.machines
            .iter()
            .filter(|m| node_of(m) == Some(node) && m.metadata.deletion_timestamp.is_none())
            .map(|m| {
                let in_flight = active.iter().find(|mig| {
                    mig.spec.machine_name == m.name()
                        && mig.metadata.namespace.as_deref() == Some(m.namespace())
                });
                VmOnNode {
                    namespace: m.namespace().to_string(),
                    name: m.name().to_string(),
                    memory_mib: mem_mib(m),
                    phase: m.phase().to_string(),
                    powered_off: matches!(m.power_state(), "Stopped" | "Halted"),
                    passthrough: m.has_device_claims(),
                    pinned: m.spec.node_name.as_deref().is_some_and(|n| n == node),
                    in_flight_to: in_flight.map(|mig| {
                        migration_target(mig)
                            .unwrap_or("(scheduler's choice)")
                            .to_string()
                    }),
                }
            })
            .collect()
    }
}

fn node_of(m: &Machine) -> Option<&str> {
    m.status
        .as_ref()
        .and_then(|s| s.node_name.as_deref())
        .filter(|n| !n.is_empty())
}

fn is_up(m: &Machine) -> bool {
    m.is_running() || matches!(m.phase(), "Paused" | "Migrating")
}

fn mem_mib(m: &Machine) -> u64 {
    m.memory_bytes() / (1024 * 1024)
}

fn migration_target(m: &MachineMigration) -> Option<&str> {
    m.status
        .as_ref()
        .and_then(|s| s.target_node.as_deref())
        .or(m.spec.target_node.as_deref())
        .filter(|n| !n.is_empty())
}

// ── Routes ─────────────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct PlanQuery {
    #[serde(default)]
    allow_cold: bool,
}

async fn plan_route(
    State(state): State<SharedState>,
    Path(node): Path<String>,
    Query(q): Query<PlanQuery>,
) -> Response {
    let kube = match kairon_client(&state).await {
        Ok(k) => k,
        Err(r) => return r,
    };
    let snap = match Snapshot::take(&kube.client()).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    if snap.node(&node).is_none() {
        return err(StatusCode::NOT_FOUND, format!("node {node} not found"));
    }
    let plan = planner::plan(
        &node,
        &snap.caps(),
        &snap.vms_on(&node),
        PlanOptions {
            allow_cold: q.allow_cold,
        },
    );
    Json(json!({ "plan": plan, "cordoned": cordoned(&snap, &node) })).into_response()
}

fn cordoned(snap: &Snapshot, node: &str) -> bool {
    snap.node(node)
        .and_then(|n| n.spec.as_ref())
        .and_then(|s| s.unschedulable)
        .unwrap_or(false)
}

/// Progress derived purely from live objects; also what a restarted Veyron reports.
fn status_of(snap: &Snapshot, node: &str) -> Value {
    let marker = snap.node(node).and_then(Marker::parse);
    let opts = PlanOptions {
        allow_cold: marker.as_ref().is_some_and(|m| m.allow_cold),
    };
    let vms = snap.vms_on(node);
    let plan = planner::plan(node, &snap.caps(), &vms, opts);
    let latest = snap.latest_migrations();

    let mut in_flight = Vec::new();
    let mut failed = Vec::new();
    for vm in &vms {
        let key = format!("{}/{}", vm.namespace, vm.name);
        let Some(mig) = latest.get(&key) else {
            continue;
        };
        let ph = mig.status.as_ref().and_then(|s| s.phase.as_deref());
        let entry = json!({
            "vm": key,
            "migration": mig.metadata.name,
            "phase": ph,
            "target": migration_target(mig),
            "strategy": mig.status.as_ref().and_then(|s| s.effective_strategy.clone()).or(mig.spec.strategy.clone()),
            "ramTransferred": mig.status.as_ref().and_then(|s| s.ram_transferred),
            "ramTotal": mig.status.as_ref().and_then(|s| s.ram_total),
            "message": mig.status.as_ref().and_then(|s| s.message.clone()),
        });
        match planner::migration_outcome(ph) {
            MigrationOutcome::Active => in_flight.push(entry),
            MigrationOutcome::Failed if vm.phase == "Running" => failed.push(entry),
            _ => {}
        }
    }
    let remaining_running = vms
        .iter()
        .filter(|v| v.phase == "Running" && !v.powered_off)
        .count();
    let stuck = plan
        .items
        .iter()
        .filter(|i| i.action == Action::Blocked)
        .count()
        + failed.len();
    let state = planner::classify(marker.is_some(), remaining_running, in_flight.len(), stuck);
    let total = marker
        .as_ref()
        .map(|m| m.total)
        .unwrap_or(0)
        .max(remaining_running);
    json!({
        "node": node,
        "state": state,
        "cordoned": cordoned(snap, node),
        "startedAt": marker.as_ref().map(|m| m.started_at.clone()),
        "allowCold": opts.allow_cold,
        "total": total,
        "moved": total - remaining_running,
        "remaining": remaining_running,
        "inFlight": in_flight,
        "failed": failed,
        "plan": plan,
    })
}

async fn status_route(State(state): State<SharedState>, Path(node): Path<String>) -> Response {
    let kube = match kairon_client(&state).await {
        Ok(k) => k,
        Err(r) => return r,
    };
    let snap = match Snapshot::take(&kube.client()).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    if snap.node(&node).is_none() {
        return err(StatusCode::NOT_FOUND, format!("node {node} not found"));
    }
    Json(status_of(&snap, &node)).into_response()
}

#[derive(Debug, Default, Deserialize)]
struct StartBody {
    #[serde(default)]
    allow_cold: bool,
    /// Go ahead although some VMs cannot be moved (they stay and are listed as remaining).
    #[serde(default)]
    accept_blocked: bool,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    max_parallel: Option<usize>,
}

async fn start_route(
    State(state): State<SharedState>,
    Path(node): Path<String>,
    body: Option<Json<StartBody>>,
) -> Response {
    let body = body.map(|b| b.0).unwrap_or_default();
    let kube = match kairon_client(&state).await {
        Ok(k) => k,
        Err(r) => return r,
    };
    let c = kube.client();
    let snap = match Snapshot::take(&c).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let Some(node_obj) = snap.node(&node) else {
        return err(StatusCode::NOT_FOUND, format!("node {node} not found"));
    };
    let existing = Marker::parse(node_obj);
    // Resuming keeps the options the drain started with unless the caller sets them again.
    let allow_cold = body.allow_cold || existing.as_ref().is_some_and(|m| m.allow_cold);
    let max_parallel = rebalance::clamp_parallel(
        body.max_parallel
            .or(existing.as_ref().map(|m| m.max_parallel)),
    );
    let plan = planner::plan(
        &node,
        &snap.caps(),
        &snap.vms_on(&node),
        PlanOptions { allow_cold },
    );
    if body.dry_run {
        return Json(json!({ "dry_run": true, "plan": plan, "cordoned": cordoned(&snap, &node) }))
            .into_response();
    }
    if !plan.capacity_ok {
        return refuse(
            "no node has the capacity to take these VMs; nothing was moved and the node was not cordoned",
            &plan,
        );
    }
    if plan.blocked > 0 && !body.accept_blocked {
        return refuse(
            "some VMs cannot be moved; resolve them, allow cold migration, or set accept_blocked to evacuate the rest",
            &plan,
        );
    }

    if let Err(e) = kube.set_node_schedulable(&node, false).await {
        return kube_err(format!("cordon failed: {e}"));
    }
    let total = existing.as_ref().map(|m| m.total).unwrap_or_else(|| {
        plan.items
            .iter()
            .filter(|i| matches!(i.action, Action::Live | Action::Cold | Action::InFlight))
            .count()
    });
    let marker = json!({
        "startedAt": existing.map(|m| m.started_at).filter(|s| !s.is_empty()).unwrap_or_else(|| chrono::Utc::now().to_rfc3339()),
        "total": total,
        "allowCold": allow_cold,
        "maxParallel": max_parallel,
    });
    let patch = json!({ "metadata": { "annotations": { ANNOTATION: marker.to_string() } } });
    if let Err(e) = Api::<Node>::all(c.clone())
        .patch(&node, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        return kube_err(format!("recording maintenance on the node failed: {e}"));
    }

    let outcome = advance(&kube, &node, true).await;
    spawn_driver(kube.clone(), node.clone());
    let snap = match Snapshot::take(&c).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let mut status = status_of(&snap, &node);
    status["started"] = json!(outcome.started);
    status["errors"] = json!(outcome.errors);
    (StatusCode::ACCEPTED, Json(status)).into_response()
}

fn refuse(msg: &str, plan: &Plan) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": msg, "plan": plan })),
    )
        .into_response()
}

async fn exit_route(State(state): State<SharedState>, Path(node): Path<String>) -> Response {
    let kube = match kairon_client(&state).await {
        Ok(k) => k,
        Err(r) => return r,
    };
    let c = kube.client();
    let snap = match Snapshot::take(&c).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    if snap.node(&node).is_none() {
        return err(StatusCode::NOT_FOUND, format!("node {node} not found"));
    }
    let was = Marker::parse(snap.node(&node).unwrap()).is_some();
    if let Err(e) = kube.set_node_schedulable(&node, true).await {
        return kube_err(format!("uncordon failed: {e}"));
    }
    // A merge patch with null removes the annotation; the driver notices and stops.
    let patch = json!({ "metadata": { "annotations": { ANNOTATION: null } } });
    if let Err(e) = Api::<Node>::all(c)
        .patch(&node, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        return kube_err(format!("clearing the maintenance marker failed: {e}"));
    }
    Json(json!({
        "node": node,
        "state": "none",
        "cordoned": false,
        "was_in_maintenance": was,
        "note": "VMs that were moved stay where they are; run a rebalance to spread load again.",
    }))
    .into_response()
}

// ── Execution ──────────────────────────────────────────────────────

#[derive(Default)]
struct Advance {
    started: Vec<Value>,
    errors: Vec<Value>,
}

fn advance_lock() -> &'static tokio::sync::Mutex<()> {
    static L: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    L.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// One pass: re-plan from live state and start as many migrations as the parallel budget
/// allows. VMs with an active migration are skipped by the planner, so repeating this is
/// safe. A VM whose latest migration failed is retried only when `retry_failed`.
async fn advance(kube: &crate::kube::KubeClient, node: &str, retry_failed: bool) -> Advance {
    let _g = advance_lock().lock().await;
    let mut out = Advance::default();
    let snap = match Snapshot::take(&kube.client()).await {
        Ok(s) => s,
        Err(_) => {
            out.errors
                .push(json!({ "error": "could not read cluster state" }));
            return out;
        }
    };
    let Some(marker) = snap.node(node).and_then(Marker::parse) else {
        return out;
    };
    let plan = planner::plan(
        node,
        &snap.caps(),
        &snap.vms_on(node),
        PlanOptions {
            allow_cold: marker.allow_cold,
        },
    );
    let latest = snap.latest_migrations();
    let in_flight = plan
        .items
        .iter()
        .filter(|i| i.action == Action::InFlight)
        .count();
    let mut budget = planner::start_budget(marker.max_parallel, in_flight);
    for item in plan.moves() {
        if budget == 0 {
            break;
        }
        let key = format!("{}/{}", item.namespace, item.name);
        let failed_before = latest.get(&key).is_some_and(|m| {
            planner::migration_outcome(m.status.as_ref().and_then(|s| s.phase.as_deref()))
                == MigrationOutcome::Failed
        });
        if failed_before && !retry_failed {
            continue;
        }
        let strategy = if item.action == Action::Cold {
            "cold"
        } else {
            "live"
        };
        let req = MigrateRequest {
            target_node: item.target.clone(),
            strategy: Some(strategy.to_string()),
            force: false,
            options: Default::default(),
        };
        match VmBackend::for_client(kube)
            .migrate(&item.namespace, &item.name, &req)
            .await
        {
            Ok(mig) => {
                budget -= 1;
                out.started.push(json!({ "vm": key, "migration": mig, "strategy": strategy, "target": item.target }));
            }
            Err(e) => {
                let msg = match e.downcast_ref::<MigrationBlocked>() {
                    Some(b) => format!("blocked: {}", b.0),
                    None => format!("{e:#}"),
                };
                out.errors.push(json!({ "vm": key, "error": msg }));
            }
        }
    }
    out
}

fn running_drivers() -> &'static Mutex<HashSet<String>> {
    static R: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Keep feeding migrations until the node is empty, the marker is removed, or it stalls.
/// Nothing depends on this task surviving: a restart is recovered by repeating the POST.
fn spawn_driver(kube: crate::kube::KubeClient, node: String) {
    if !running_drivers().lock().unwrap().insert(node.clone()) {
        return;
    }
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        loop {
            tokio::time::sleep(POLL).await;
            if started.elapsed() > DRIVER_MAX {
                break;
            }
            let Ok(snap) = Snapshot::take(&kube.client()).await else {
                continue;
            };
            let Some(marker) = snap.node(&node).and_then(Marker::parse) else {
                break; // exited maintenance
            };
            let vms = snap.vms_on(&node);
            let running = vms
                .iter()
                .filter(|v| v.phase == "Running" && !v.powered_off)
                .count();
            if running == 0 {
                break;
            }
            let _ = advance(&kube, &node, false).await;
            let snap = match Snapshot::take(&kube.client()).await {
                Ok(s) => s,
                Err(_) => continue,
            };
            let plan = planner::plan(
                &node,
                &snap.caps(),
                &snap.vms_on(&node),
                PlanOptions {
                    allow_cold: marker.allow_cold,
                },
            );
            let can_start = plan.moves().next().is_some();
            let busy = plan.items.iter().any(|i| i.action == Action::InFlight);
            if !can_start && !busy {
                break; // only blocked VMs left; an operator has to look
            }
        }
        running_drivers().lock().unwrap().remove(&node);
    });
}

// ── Rebalance ──────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ApplyBody {
    /// Defaults to true: nothing moves unless the caller says `dry_run: false`.
    #[serde(default = "yes")]
    dry_run: bool,
    /// `namespace/name` entries to restrict the run to.
    #[serde(default)]
    vms: Option<Vec<String>>,
    #[serde(default)]
    max_parallel: Option<usize>,
}

impl Default for ApplyBody {
    fn default() -> Self {
        ApplyBody {
            dry_run: true,
            vms: None,
            max_parallel: None,
        }
    }
}

fn yes() -> bool {
    true
}

async fn apply_advice(State(state): State<SharedState>, body: Option<Json<ApplyBody>>) -> Response {
    let body = body.map(|b| b.0).unwrap_or_default();
    let kube = match kairon_client(&state).await {
        Ok(k) => k,
        Err(r) => return r,
    };
    let c = kube.client();
    // Advice is recomputed here; a caller can only select among current suggestions,
    // never supply its own source or target.
    let (advice, nodes) = match super::kairon_ext::compute_advice(&c).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let snap = match Snapshot::take(&c).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let blocked_nodes: HashSet<String> = snap
        .caps()
        .into_iter()
        .filter(|n| !n.schedulable || !n.ready || n.in_maintenance)
        .map(|n| n.name)
        .collect();
    let active = snap.active_migrations();
    let ctx = RebalanceCtx {
        blocked_nodes,
        in_flight_vms: active
            .iter()
            .map(|m| {
                format!(
                    "{}/{}",
                    m.metadata.namespace.as_deref().unwrap_or("default"),
                    m.spec.machine_name
                )
            })
            .collect(),
        in_flight_total: active.len(),
        max_parallel: rebalance::clamp_parallel(body.max_parallel),
        only: body.vms.map(|v| v.into_iter().collect()),
    };
    let plan = rebalance::filter_advice(advice, &ctx);
    if body.dry_run {
        return Json(json!({ "dry_run": true, "plan": plan, "nodes": nodes, "max_parallel": ctx.max_parallel })).into_response();
    }
    let mut started = Vec::new();
    let mut failed = Vec::new();
    for a in &plan.accepted {
        let Some((ns, name)) = a.vm.split_once('/') else {
            continue;
        };
        let req = MigrateRequest {
            target_node: Some(a.to.clone()),
            strategy: Some("live".into()),
            force: false,
            options: Default::default(),
        };
        match VmBackend::for_client(&kube).migrate(ns, name, &req).await {
            Ok(mig) => {
                started.push(json!({ "vm": a.vm, "from": a.from, "to": a.to, "migration": mig }))
            }
            Err(e) => {
                let msg = match e.downcast_ref::<MigrationBlocked>() {
                    Some(b) => format!("blocked: {}", b.0),
                    None => format!("{e:#}"),
                };
                failed.push(json!({ "vm": a.vm, "error": msg }));
            }
        }
    }
    (
        StatusCode::ACCEPTED,
        Json(json!({ "dry_run": false, "plan": plan, "started": started, "failed": failed })),
    )
        .into_response()
}
