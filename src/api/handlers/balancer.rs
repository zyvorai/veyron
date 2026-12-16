// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! DRS-style balancer: suggest first, optional automation with a cooldown.
//!
//! * `GET  /balancer/status`                    per-node load, imbalance score, settings, recent moves
//! * `GET  /balancer/suggestions`               ranked Machine moves with reason, gain and safety verdict
//! * `POST /balancer/suggestions/:id/apply`     one move through the normal migration path (Admin). `dry_run`
//!   defaults to true; a real run needs `confirm` equal to the id.
//! * `POST /balancer/settings`                  mode off|suggest|auto, threshold, cooldown, hourly cap, exclusions. Admin.
//!
//! Settings live in the ConfigMap `veyron-balancer` and move history in `veyron-balancer-state`, both in
//! `veyron-system`, so a restart loses nothing. The decision logic is `kairon::balancer`; this file collects
//! the snapshot, starts migrations and runs the `auto` worker.
//!
//! The auto worker starts at most one move per cooldown and per the hourly cap, waits for each migration to
//! finish, and stops (until an admin resumes it) on the first failure. Every move and every stop is a SOC audit
//! event. Run one veyron-api replica: two would each act.
//!
//! Verification: logic is tested with fixtures; it has not been run on a multi-node cluster.

#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use k8s_openapi::api::core::v1::{ConfigMap, Node, PersistentVolumeClaim};
use kube::api::{Api, ListParams, Patch, PatchParams};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::api::state_records::STATE_NS;
use crate::api::vm_backend::{MigrateRequest, MigrationBlocked, VmBackend};
use crate::finops::utilisation::{PrometheusSource, UtilisationSource};
use crate::kairon::balancer::{
    self as engine, MachineFacts, Mode, MoveRecord, NodeIn, Pending, Report, Settings,
    State as Hist, Suggestion,
};
use crate::kairon::maintenance::{MigrationOutcome, migration_outcome};
use crate::kairon::{Machine, MachineMigration, parse_quantity_bytes};
use crate::kube::KubeClient;

pub const SETTINGS_CM: &str = "veyron-balancer";
pub const STATE_CM: &str = "veyron-balancer-state";
const SETTINGS_KEY: &str = "settings.json";
const STATE_KEY: &str = "state.json";
/// Live utilisation is averaged over this many hours.
const USAGE_WINDOW_HOURS: u32 = 1;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/balancer/status", get(status_route))
        .route("/balancer/suggestions", get(suggestions_route))
        .route("/balancer/suggestions/:id/apply", post(apply_route))
        .route("/balancer/settings", post(settings_route))
        .with_state(state)
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

// ── Stored settings and history ────────────────────────────────────

async fn read_cm<T: serde::de::DeserializeOwned + Default>(
    c: &kube::Client,
    name: &str,
    key: &str,
) -> Result<T, String> {
    let cm = Api::<ConfigMap>::namespaced(c.clone(), STATE_NS)
        .get_opt(name)
        .await
        .map_err(|e| format!("reading {name}: {e}"))?;
    let Some(raw) = cm.and_then(|cm| cm.data).and_then(|d| d.get(key).cloned()) else {
        return Ok(T::default());
    };
    serde_json::from_str(&raw).map_err(|e| format!("{name} holds invalid JSON: {e}"))
}

async fn write_cm<T: serde::Serialize>(
    c: &kube::Client,
    name: &str,
    key: &str,
    value: &T,
) -> Result<(), String> {
    let body = json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": { "name": name, "namespace": STATE_NS, "labels": { "veyron.io/type": "balancer" } },
        "data": { key: serde_json::to_string_pretty(value).map_err(|e| e.to_string())? },
    });
    Api::<ConfigMap>::namespaced(c.clone(), STATE_NS)
        .patch(
            name,
            &PatchParams::apply("veyron-balancer").force(),
            &Patch::Apply(&body),
        )
        .await
        .map_err(|e| format!("writing {name}: {e}"))?;
    Ok(())
}

pub async fn load_settings(c: &kube::Client) -> Result<Settings, String> {
    read_cm(c, SETTINGS_CM, SETTINGS_KEY).await
}

pub async fn save_settings(c: &kube::Client, s: &Settings) -> Result<(), String> {
    write_cm(c, SETTINGS_CM, SETTINGS_KEY, s).await
}

pub async fn load_state(c: &kube::Client) -> Result<Hist, String> {
    read_cm(c, STATE_CM, STATE_KEY).await
}

pub async fn save_state(c: &kube::Client, s: &Hist) -> Result<(), String> {
    write_cm(c, STATE_CM, STATE_KEY, s).await
}

// ── Snapshot to engine input ───────────────────────────────────────

struct Snap {
    nodes: Vec<Node>,
    machines: Vec<Machine>,
    migrations: Vec<MachineMigration>,
    /// `namespace/claim` of volumes that cannot follow a Machine to another node.
    local_claims: HashSet<String>,
}

async fn snapshot(c: &kube::Client) -> Result<Snap, String> {
    let lp = ListParams::default();
    let e = |what: &str, e: kube::Error| format!("listing {what}: {e}");
    let pvcs = Api::<PersistentVolumeClaim>::all(c.clone())
        .list(&lp)
        .await
        .map_err(|x| e("volume claims", x))?
        .items;
    let local_claims = pvcs
        .iter()
        .filter(|p| {
            let class = p
                .spec
                .as_ref()
                .and_then(|s| s.storage_class_name.as_deref());
            let selected = p
                .metadata
                .annotations
                .as_ref()
                .is_some_and(|a| a.contains_key("volume.kubernetes.io/selected-node"));
            engine::is_local_class(class, selected)
        })
        .map(|p| {
            format!(
                "{}/{}",
                p.metadata.namespace.as_deref().unwrap_or("default"),
                p.metadata.name.as_deref().unwrap_or("")
            )
        })
        .collect();
    Ok(Snap {
        nodes: Api::<Node>::all(c.clone())
            .list(&lp)
            .await
            .map_err(|x| e("nodes", x))?
            .items,
        machines: Api::<Machine>::all(c.clone())
            .list(&lp)
            .await
            .map_err(|x| e("machines", x))?
            .items,
        migrations: Api::<MachineMigration>::all(c.clone())
            .list(&lp)
            .await
            .map_err(|x| e("migrations", x))?
            .items,
        local_claims,
    })
}

/// CPU quantity (`8`, `7910m`) in cores, fractions kept.
fn cpu_cores(q: &str) -> Option<f64> {
    let q = q.trim();
    match q.strip_suffix('m') {
        Some(m) => m.parse::<f64>().ok().map(|v| v / 1000.0),
        None => q.parse::<f64>().ok(),
    }
}

fn node_in(n: &Node) -> NodeIn {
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
        in_maintenance: n
            .metadata
            .annotations
            .as_ref()
            .is_some_and(|a| a.contains_key(super::maintenance::ANNOTATION)),
        cpu_alloc: alloc
            .and_then(|a| a.get("cpu"))
            .and_then(|q| cpu_cores(&q.0))
            .unwrap_or(0.0),
        mem_alloc_mib: alloc
            .and_then(|a| a.get("memory"))
            .and_then(|q| parse_quantity_bytes(&q.0))
            .unwrap_or(0)
            / (1024 * 1024),
    }
}

fn facts(snap: &Snap, usage: &HashMap<(String, String), f64>) -> Vec<MachineFacts> {
    let in_flight: HashSet<(String, String)> = snap
        .migrations
        .iter()
        .filter(|m| {
            migration_outcome(m.status.as_ref().and_then(|s| s.phase.as_deref()))
                == MigrationOutcome::Active
        })
        .map(|m| {
            (
                m.metadata.namespace.clone().unwrap_or_default(),
                m.spec.machine_name.clone(),
            )
        })
        .collect();
    snap.machines
        .iter()
        .filter(|m| m.metadata.deletion_timestamp.is_none())
        .filter_map(|m| {
            let node = m
                .status
                .as_ref()?
                .node_name
                .clone()
                .filter(|n| !n.is_empty())?;
            let ns = m.namespace().to_string();
            let hostname_pin = m
                .spec
                .placement
                .as_ref()
                .is_some_and(|p| p.node_selector.contains_key("kubernetes.io/hostname"));
            Some(MachineFacts {
                name: m.name().to_string(),
                running: m.is_running(),
                up: m.is_running() || matches!(m.phase(), "Paused" | "Migrating"),
                control_lost: m.control_lost(),
                device_claims: m.has_device_claims(),
                pinned: m.spec.node_name.as_deref().is_some_and(|n| !n.is_empty()) || hostname_pin,
                local_storage: m
                    .claim_names()
                    .into_iter()
                    .filter(|c| snap.local_claims.contains(&format!("{ns}/{c}")))
                    .collect(),
                in_flight: in_flight.contains(&(ns.clone(), m.name().to_string())),
                labels: m.metadata.labels.clone().unwrap_or_default(),
                annotations: m.metadata.annotations.clone().unwrap_or_default(),
                vcpus: m.vcpus() as f64,
                mem_mib: m.memory_bytes() / (1024 * 1024),
                cpu_live: usage.get(&(ns.clone(), m.name().to_string())).copied(),
                namespace: ns,
                node,
            })
        })
        .collect()
}

/// Live CPU per Machine in cores, or the reason it is unavailable.
async fn live_cpu() -> (HashMap<(String, String), f64>, Value) {
    let src = match PrometheusSource::from_env() {
        Ok(s) => s,
        Err(u) => {
            return (
                HashMap::new(),
                json!({ "available": false, "reason": u.reason }),
            );
        }
    };
    match src.usage(USAGE_WINDOW_HOURS).await {
        Ok(rows) => {
            let map: HashMap<(String, String), f64> = rows
                .into_iter()
                .filter_map(|r| Some(((r.namespace, r.machine), r.cpu_avg_percent? / 100.0)))
                .collect();
            (
                map,
                json!({ "available": true, "source": src.name(), "windowHours": USAGE_WINDOW_HOURS,
                        "note": "CPU is an average since each Machine started, so bursts show slowly." }),
            )
        }
        Err(u) => (
            HashMap::new(),
            json!({ "available": false, "reason": u.reason }),
        ),
    }
}

pub struct Computed {
    pub settings: Settings,
    pub state: Hist,
    pub report: Report,
    pub utilisation: Value,
}

/// Everything the routes, CLI and worker need, from one cluster read.
pub async fn compute(c: &kube::Client) -> Result<Computed, String> {
    let settings = load_settings(c).await?;
    let state = load_state(c).await?;
    let snap = snapshot(c).await?;
    let (usage, utilisation) = live_cpu().await;
    let nodes: Vec<NodeIn> = snap.nodes.iter().map(node_in).collect();
    let mut report = engine::assess(&nodes, &facts(&snap, &usage), &settings);
    if settings.mode == Mode::Off {
        // Load is still shown; moves are not proposed until the balancer is switched on.
        report.suggestions.clear();
        report.skipped.clear();
        report.message = format!(
            "Balancer is off: set the mode to suggest to see moves. {}",
            report.message
        );
    }
    Ok(Computed {
        settings,
        state,
        report,
        utilisation,
    })
}

pub fn status_json(c: &Computed, now: chrono::DateTime<chrono::Utc>) -> Value {
    json!({
        "mode": c.settings.mode,
        "settings": c.settings,
        "state": c.report.state,
        "message": c.report.message,
        "score": c.report.score,
        "threshold": c.report.threshold,
        "nodes": c.report.nodes,
        "utilisation": c.utilisation,
        "auto": {
            "halted": c.state.halted,
            "pending": c.state.pending,
            "cooldownRemainingSeconds": c.state.cooldown_remaining(&c.settings, now),
            "movesLastHour": c.state.moves_last_hour(now),
            "maxMovesPerHour": c.settings.max_moves_per_hour,
        },
        "recentMoves": c.state.moves.iter().rev().take(10).collect::<Vec<_>>(),
        "verification": engine::VERIFICATION,
    })
}

pub fn suggestions_json(c: &Computed) -> Value {
    json!({
        "mode": c.settings.mode,
        "state": c.report.state,
        "message": c.report.message,
        "score": c.report.score,
        "threshold": c.report.threshold,
        "suggestions": c.report.suggestions,
        "skipped": c.report.skipped,
        "verification": engine::VERIFICATION,
    })
}

// ── Carrying out a move ────────────────────────────────────────────

/// Start the live migration for one suggestion through the normal migration path.
pub async fn start_move(kube: &KubeClient, s: &Suggestion) -> Result<String, String> {
    let req = MigrateRequest {
        target_node: Some(s.to.clone()),
        strategy: Some("live".into()),
        force: false,
        options: Default::default(),
    };
    VmBackend::for_client(kube)
        .migrate(&s.namespace, &s.name, &req)
        .await
        .map_err(|e| match e.downcast_ref::<MigrationBlocked>() {
            Some(b) => format!("blocked: {}", b.0),
            None => format!("{e:#}"),
        })
}

fn record_of(s: &Suggestion, source: &str, migration: &str) -> MoveRecord {
    MoveRecord {
        at: chrono::Utc::now().to_rfc3339(),
        vm: s.vm.clone(),
        from: s.from.clone(),
        to: s.to.clone(),
        source: source.into(),
        migration: Some(migration.into()),
        id: s.id.clone(),
    }
}

async fn audit(
    kube: &KubeClient,
    ns: &str,
    actor: &str,
    action: &str,
    outcome: &str,
    detail: String,
) {
    crate::api::kairon_ops::audit(kube, ns, actor, action, outcome, detail).await;
}

// ── Routes ─────────────────────────────────────────────────────────

async fn ctx(state: &SharedState) -> (KubeClient, String) {
    let s = state.read().await;
    (s.kube_client.clone(), s.namespace.clone())
}

async fn status_route(State(state): State<SharedState>) -> Response {
    let (kube, _) = ctx(&state).await;
    match compute(&kube.client()).await {
        Ok(c) => Json(status_json(&c, chrono::Utc::now())).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, e),
    }
}

async fn suggestions_route(State(state): State<SharedState>) -> Response {
    let (kube, _) = ctx(&state).await;
    match compute(&kube.client()).await {
        Ok(c) => Json(suggestions_json(&c)).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ApplyBody {
    /// Defaults to true: nothing moves unless the caller says `false` and confirms.
    #[serde(default)]
    dry_run: Option<bool>,
    /// Must equal the suggestion id for a real run.
    #[serde(default)]
    confirm: Option<String>,
}

async fn apply_route(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    auth: Option<Extension<AuthContext>>,
    body: Option<Json<ApplyBody>>,
) -> Response {
    let body = body.map(|b| b.0).unwrap_or_default();
    let actor = auth.map(|a| a.0.subject).unwrap_or_else(|| "api".into());
    let (kube, audit_ns) = ctx(&state).await;
    match apply_suggestion(
        &kube,
        &audit_ns,
        &actor,
        &id,
        body.dry_run.unwrap_or(true),
        body.confirm.as_deref(),
    )
    .await
    {
        Ok((code, v)) => (code, Json(v)).into_response(),
        Err((code, e)) => err(code, e),
    }
}

/// Look the suggestion up again, then either describe the move (`dry_run`) or start it.
/// Shared by the route and the CLI.
pub async fn apply_suggestion(
    kube: &KubeClient,
    audit_ns: &str,
    actor: &str,
    id: &str,
    dry_run: bool,
    confirm: Option<&str>,
) -> Result<(StatusCode, Value), (StatusCode, String)> {
    let c = kube.client();
    let computed = compute(&c)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    // A caller can only pick among current suggestions, never supply its own source or target.
    let Some(s) = computed
        .report
        .suggestions
        .iter()
        .find(|s| s.id == id)
        .cloned()
    else {
        return Err((
            StatusCode::NOT_FOUND,
            format!(
                "suggestion {id} is not current (load changed, the balancer is off, or it was applied). Fetch the suggestions again."
            ),
        ));
    };
    if dry_run {
        return Ok((
            StatusCode::OK,
            json!({
                "dry_run": true,
                "suggestion": s,
                "wouldDo": format!("live-migrate {} from {} to {} through the normal migration path", s.vm, s.from, s.to),
                "toApply": { "dry_run": false, "confirm": s.id },
                "verification": engine::VERIFICATION,
            }),
        ));
    }
    if confirm != Some(s.id.as_str()) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "confirmation needed: send confirm \"{}\" with dry_run false",
                s.id
            ),
        ));
    }
    match start_move(kube, &s).await {
        Ok(mig) => {
            let mut st = computed.state;
            st.record(record_of(&s, "manual", &mig));
            if let Err(e) = save_state(&c, &st).await {
                log::warn!("balancer: could not record move: {e}");
            }
            audit(
                kube,
                audit_ns,
                actor,
                "balancer.move",
                "success",
                format!("{} {} -> {} (migration {mig}, manual)", s.vm, s.from, s.to),
            )
            .await;
            Ok((
                StatusCode::ACCEPTED,
                json!({ "dry_run": false, "started": s, "migration": mig }),
            ))
        }
        Err(e) => {
            audit(
                kube,
                audit_ns,
                actor,
                "balancer.move",
                "failure",
                format!("{} {} -> {}: {e}", s.vm, s.from, s.to),
            )
            .await;
            Err((StatusCode::CONFLICT, e))
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    pub mode: Option<String>,
    pub threshold: Option<f64>,
    pub cooldown_minutes: Option<u32>,
    pub max_moves_per_hour: Option<u32>,
    pub excluded_namespaces: Option<Vec<String>>,
    pub excluded_labels: Option<Vec<String>>,
    /// Clears the stop that follows a failed automatic move.
    #[serde(default)]
    pub resume: bool,
}

/// Apply a partial update to stored settings; the error is the message for the caller.
pub fn merge_settings(mut s: Settings, p: &SettingsPatch) -> Result<Settings, String> {
    if let Some(m) = &p.mode {
        s.mode = Mode::parse(m)
            .ok_or_else(|| format!("mode must be off, suggest or auto, not '{m}'"))?;
    }
    if let Some(v) = p.threshold {
        s.threshold = v;
    }
    if let Some(v) = p.cooldown_minutes {
        s.cooldown_minutes = v;
    }
    if let Some(v) = p.max_moves_per_hour {
        s.max_moves_per_hour = v;
    }
    if let Some(v) = &p.excluded_namespaces {
        s.excluded_namespaces = v
            .iter()
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect();
    }
    if let Some(v) = &p.excluded_labels {
        s.excluded_labels = v
            .iter()
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect();
    }
    s.validate()?;
    Ok(s)
}

/// Shared by the route and the CLI.
pub async fn update_settings(
    kube: &KubeClient,
    audit_ns: &str,
    actor: &str,
    p: &SettingsPatch,
) -> Result<Value, (StatusCode, String)> {
    let c = kube.client();
    let bad = |e: String| (StatusCode::BAD_REQUEST, e);
    let up = |e: String| (StatusCode::BAD_GATEWAY, e);
    let before = load_settings(&c).await.map_err(up)?;
    let after = merge_settings(before.clone(), p).map_err(bad)?;
    save_settings(&c, &after).await.map_err(up)?;
    let mut st = load_state(&c).await.map_err(up)?;
    if p.resume && st.halted.take().is_some() {
        save_state(&c, &st).await.map_err(up)?;
    }
    audit(
        kube,
        audit_ns,
        actor,
        "balancer.settings",
        "success",
        format!(
            "mode {:?} -> {:?}, threshold {}, cooldown {}m, max {}/h{}",
            before.mode,
            after.mode,
            after.threshold,
            after.cooldown_minutes,
            after.max_moves_per_hour,
            if p.resume { ", resumed" } else { "" }
        ),
    )
    .await;
    Ok(json!({ "settings": after, "halted": st.halted, "verification": engine::VERIFICATION }))
}

async fn settings_route(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(p): Json<SettingsPatch>,
) -> Response {
    let actor = auth.map(|a| a.0.subject).unwrap_or_else(|| "api".into());
    let (kube, audit_ns) = ctx(&state).await;
    match update_settings(&kube, &audit_ns, &actor, &p).await {
        Ok(v) => Json(v).into_response(),
        Err((code, e)) => err(code, e),
    }
}

// ── The auto worker ────────────────────────────────────────────────

const ACTOR: &str = "balancer-auto";

async fn halt(kube: &KubeClient, audit_ns: &str, st: &mut Hist, vm: &str, reason: String) {
    log::error!("balancer: stopping automatic mode: {reason}");
    st.pending = None;
    st.halted = Some(engine::Halted {
        at: chrono::Utc::now().to_rfc3339(),
        reason: reason.clone(),
    });
    audit(
        kube,
        audit_ns,
        ACTOR,
        "balancer.halt",
        "failure",
        format!("{vm}: {reason}"),
    )
    .await;
    if let Err(e) = save_state(&kube.client(), st).await {
        log::error!("balancer: could not record the stop: {e}");
    }
}

/// One pass of the automatic mode. Never starts more than one move.
pub async fn tick(kube: &KubeClient, audit_ns: &str) {
    let c = kube.client();
    let settings = match load_settings(&c).await {
        Ok(s) => s,
        Err(e) => return log::warn!("balancer: {e}"),
    };
    if settings.mode != Mode::Auto {
        return;
    }
    let mut st = match load_state(&c).await {
        Ok(s) => s,
        Err(e) => return log::warn!("balancer: {e}"),
    };
    if st.halted.is_some() {
        return;
    }
    if let Some(p) = st.pending.clone() {
        let found = Api::<MachineMigration>::namespaced(c.clone(), &p.namespace)
            .get_opt(&p.migration)
            .await;
        match found {
            Err(e) => return log::warn!("balancer: reading migration {}: {e}", p.migration),
            Ok(None) => {
                return halt(
                    kube,
                    audit_ns,
                    &mut st,
                    &p.vm,
                    format!(
                        "migration {} disappeared; its outcome is unknown",
                        p.migration
                    ),
                )
                .await;
            }
            Ok(Some(m)) => {
                let phase = m.status.as_ref().and_then(|s| s.phase.clone());
                match migration_outcome(phase.as_deref()) {
                    MigrationOutcome::Active => return,
                    MigrationOutcome::Succeeded => {
                        st.pending = None;
                        let _ = save_state(&c, &st).await;
                        audit(
                            kube,
                            audit_ns,
                            ACTOR,
                            "balancer.move",
                            "success",
                            format!("{} finished (migration {})", p.vm, p.migration),
                        )
                        .await;
                    }
                    MigrationOutcome::Failed => {
                        let why = m
                            .status
                            .as_ref()
                            .and_then(|s| s.message.clone())
                            .unwrap_or_default();
                        return halt(
                            kube,
                            audit_ns,
                            &mut st,
                            &p.vm,
                            format!(
                                "migration {} ended as {}: {why}",
                                p.migration,
                                phase.unwrap_or_default()
                            ),
                        )
                        .await;
                    }
                }
            }
        }
    }
    if let Err(why) = engine::gate(&settings, &st, chrono::Utc::now()) {
        return log::debug!("balancer: not moving: {why}");
    }
    let computed = match compute(&c).await {
        Ok(c) => c,
        Err(e) => return log::warn!("balancer: {e}"),
    };
    let Some(s) = computed.report.suggestions.first().cloned() else {
        return;
    };
    match start_move(kube, &s).await {
        Ok(mig) => {
            st.record(record_of(&s, "auto", &mig));
            st.pending = Some(Pending {
                namespace: s.namespace.clone(),
                migration: mig.clone(),
                vm: s.vm.clone(),
            });
            if let Err(e) = save_state(&c, &st).await {
                log::error!("balancer: could not record move: {e}");
            }
            audit(
                kube,
                audit_ns,
                ACTOR,
                "balancer.move",
                "started",
                format!(
                    "{} {} -> {} (migration {mig}, score {} -> {})",
                    s.vm, s.from, s.to, s.score_before, s.score_after
                ),
            )
            .await;
        }
        Err(e) => {
            halt(
                kube,
                audit_ns,
                &mut st,
                &s.vm,
                format!("could not start the move to {}: {e}", s.to),
            )
            .await
        }
    }
}

/// Starts the worker. `VEYRON_BALANCER_INTERVAL_SECS` (default 60, 0 disables it).
pub fn spawn(kube: KubeClient, audit_ns: String) {
    let secs: u64 = std::env::var("VEYRON_BALANCER_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    if secs == 0 {
        log::info!("balancer worker disabled (VEYRON_BALANCER_INTERVAL_SECS=0)");
        return;
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            tick(&kube, &audit_ns).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_patch_merges_and_validates() {
        let base = Settings::default();
        let p = SettingsPatch {
            mode: Some("auto".into()),
            threshold: Some(10.0),
            excluded_namespaces: Some(vec![" prod ".into(), "".into()]),
            ..Default::default()
        };
        let s = merge_settings(base.clone(), &p).unwrap();
        assert_eq!(s.mode, Mode::Auto);
        assert_eq!(s.threshold, 10.0);
        assert_eq!(s.cooldown_minutes, base.cooldown_minutes);
        assert_eq!(s.excluded_namespaces, vec!["prod".to_string()]);
        let bad = SettingsPatch {
            mode: Some("turbo".into()),
            ..Default::default()
        };
        assert!(merge_settings(base.clone(), &bad).is_err());
        let bad = SettingsPatch {
            threshold: Some(99.0),
            ..Default::default()
        };
        assert!(merge_settings(base, &bad).is_err());
    }

    #[test]
    fn cpu_quantities() {
        assert_eq!(cpu_cores("8"), Some(8.0));
        assert_eq!(cpu_cores("7910m"), Some(7.91));
        assert_eq!(cpu_cores("x"), None);
    }

    #[test]
    fn patch_rejects_unknown_fields() {
        assert!(serde_json::from_value::<SettingsPatch>(json!({"mode":"off","nope":1})).is_err());
        assert!(serde_json::from_value::<SettingsPatch>(json!({"resume":true})).is_ok());
    }
}
