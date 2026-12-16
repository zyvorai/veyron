// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Manual node fencing with a restart-priority order. Operator-driven, never automatic.
//!
//! * `GET  /fencing/nodes`: per node, the Ready condition, how long NotReady, and its machines
//!   (phase, restart priority, could it restart elsewhere)
//! * `POST /fencing/nodes/:node/plan`: dry run, the ordered restart plan and a `plan_hash`
//! * `POST /fencing/nodes/:node/fence`: needs the plan hash, the typed `FENCE <node>` and the
//!   attestation `node_is_powered_off: true`
//! * `POST /fencing/nodes/:node/unfence`: clears the mark and uncordons; needs `UNFENCE <node>`
//!
//! Why an attestation: Veyron cannot see whether a node is powered off. A node that is merely cut
//! off from the API still runs its machines, and starting a second copy of one of them is
//! split-brain (two writers on one disk). So the operator says the node is off, and Veyron refuses
//! to continue for a node that reports Ready.
//!
//! What a fence does, in order: record the fence in a ConfigMap (`veyron-fence-<node>`), cordon the
//! node, annotate it (`veyron.io/fenced-at`, `veyron.io/fenced-by`), then release each planned machine
//! in priority order (lowest number first, protected machines last, same priority together). A
//! group is released only when the previous group is running elsewhere, or has not been after
//! `VEYRON_FENCE_SETTLE_SECS` (default 300). "Release" is Kairon's own fence primitive, the same
//! change `kaironctl fence` makes: clear `spec.nodeName`, the assigned-node label, the runtime-cleanup
//! finalizer and the runtime status, and set the `Fenced` condition. kairon-controller then places
//! the machine again. It is refused for a machine whose `NodeUnreachable` condition is not True
//! (Kairon's own gate), so Veyron waits for it. The worker in veyron-api advances the record every
//! few seconds, so a restarted API resumes.
//!
//! Not verified on hardware: the logic is tested against a fake cluster. The demo cluster has one
//! node, and fencing it is refused (nothing to restart onto).

use std::collections::HashMap;
use std::future::Future;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::api::auth_context::AuthContext;
use crate::api::handlers::failover_headroom::{self as fo, NodeIn, VmIn};
use crate::api::http_server::web::SharedState;
pub use crate::migration::fleet::StoreError;

pub const PRIORITY_KEY: &str = "veyron.io/restart-priority";
pub const DEFAULT_PRIORITY: i64 = 100;
pub const FENCED_AT: &str = "veyron.io/fenced-at";
pub const FENCED_BY: &str = "veyron.io/fenced-by";
pub const PROTECTED_LABEL: &str = "veyron.io/protected";
pub const VERIFIED: &str = "mock-only";
pub const NOTE: &str = "Not verified on hardware: tested against a fake cluster only (the demo cluster has one node). Veyron cannot check that the node is powered off; you attest it.";
/// Longest wait for `NodeUnreachable=True` on a machine before its release is marked failed.
pub const MAX_WAIT_SECS: i64 = 600;
/// Release attempts per machine before it is marked failed.
pub const MAX_ATTEMPTS: u32 = 5;

type Failure = (StatusCode, Json<Value>);

// ── Inputs ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct NodeFacts {
    pub name: String,
    pub uid: String,
    /// `True`, `False`, `Unknown` or empty (no Ready condition).
    pub ready_status: String,
    pub ready_reason: Option<String>,
    pub ready_since: Option<DateTime<Utc>>,
    pub fenced_at: Option<String>,
    pub fenced_by: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MachineFacts {
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub phase: String,
    pub node: String,
    pub priority_raw: Option<String>,
    pub protected: bool,
    /// Kairon's `NodeUnreachable` condition is True.
    pub unreachable: bool,
    pub deleting: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub nodes: Vec<NodeIn>,
    pub node_facts: Vec<NodeFacts>,
    pub vms: Vec<VmIn>,
    pub facts: Vec<MachineFacts>,
    pub storage_note: Option<String>,
}

impl Snapshot {
    fn node(&self, name: &str) -> Option<(&NodeIn, &NodeFacts)> {
        let n = self.nodes.iter().find(|n| n.name == name)?;
        let f = self.node_facts.iter().find(|f| f.name == name)?;
        Some((n, f))
    }

    fn machine(&self, ns: &str, name: &str) -> Option<&MachineFacts> {
        self.facts
            .iter()
            .find(|m| m.namespace == ns && m.name == name)
    }

    /// Nodes other than `node` that are Ready and schedulable.
    fn survivors(&self, node: &str) -> usize {
        self.nodes
            .iter()
            .filter(|n| n.name != node && n.ready && n.schedulable)
            .count()
    }
}

// ── Priority ───────────────────────────────────────────────────────

/// The restart priority from `veyron.io/restart-priority` (an integer; lower restarts first).
/// A missing value is the default; an unreadable one is the default with a note, never an error.
pub fn parse_priority(raw: Option<&str>) -> (i64, Option<String>) {
    let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
        return (DEFAULT_PRIORITY, None);
    };
    match raw.parse::<i64>() {
        Ok(p) if (-1_000_000..=1_000_000).contains(&p) => (p, None),
        _ => (
            DEFAULT_PRIORITY,
            Some(format!(
                "{PRIORITY_KEY}='{}' is not an integer between -1000000 and 1000000; using {DEFAULT_PRIORITY}.",
                raw.chars().take(40).collect::<String>()
            )),
        ),
    }
}

// ── Plan ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanOptions {
    /// Leave `veyron.io/protected` machines out instead of restarting them last.
    #[serde(default)]
    pub exclude_protected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanItem {
    pub order: usize,
    /// Machines with the same group number are released together.
    pub group: usize,
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub priority: i64,
    pub protected: bool,
    pub phase: String,
    /// Where the headroom check would put it. kairon-controller decides in the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Skipped {
    pub namespace: String,
    pub name: String,
    pub phase: String,
    pub priority: i64,
    pub protected: bool,
    /// `no_other_node`, `pinned`, `passthrough_device`, `local_storage`, `cpu`, `memory`,
    /// `node_selector`, `architecture`, `taint`, `protected` or `not_running`.
    pub reason_code: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub node: String,
    pub node_uid: String,
    pub ready_status: String,
    pub not_ready_seconds: Option<i64>,
    /// Ready, schedulable nodes other than this one.
    pub other_nodes: usize,
    pub exclude_protected: bool,
    pub items: Vec<PlanItem>,
    pub skipped: Vec<Skipped>,
    pub plan_hash: String,
    pub verified: &'static str,
    pub note: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage_note: Option<String>,
}

#[derive(Debug)]
pub enum FenceError {
    /// 400: a missing or wrong confirmation, attestation or hash. `(code, message)`.
    Invalid(&'static str, String),
    NoSuchNode(String),
    /// The node reports Ready: refuse, a live node is a split-brain risk.
    NodeReady(String),
    /// The node is the only one that could run machines.
    NoOtherNode(String),
    AlreadyFenced(String),
    Active(String),
    NotFenced(String),
    /// The plan changed since the dry run.
    Stale(Box<Plan>),
    Cluster(String),
    Store(StoreError),
}

impl std::fmt::Display for FenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FenceError::Invalid(_, m)
            | FenceError::NoSuchNode(m)
            | FenceError::NodeReady(m)
            | FenceError::NoOtherNode(m)
            | FenceError::AlreadyFenced(m)
            | FenceError::Active(m)
            | FenceError::NotFenced(m)
            | FenceError::Cluster(m) => f.write_str(m),
            FenceError::Stale(_) => f.write_str(
                "the plan changed since the dry run (a machine moved, stopped, appeared or disappeared, or a node changed); review the new plan and confirm its plan_hash",
            ),
            FenceError::Store(e) => write!(f, "{e}"),
        }
    }
}

impl From<StoreError> for FenceError {
    fn from(e: StoreError) -> Self {
        FenceError::Store(e)
    }
}

pub fn confirm_text(node: &str) -> String {
    format!("FENCE {node}")
}

pub fn unconfirm_text(node: &str) -> String {
    format!("UNFENCE {node}")
}

fn seconds_since(since: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<i64> {
    since.map(|s| (now - s).num_seconds().max(0))
}

/// Refuse a node that must not be fenced; `Ok` carries its facts.
fn check_fenceable<'a>(
    snap: &'a Snapshot,
    node: &str,
) -> Result<(&'a NodeIn, &'a NodeFacts), FenceError> {
    let (n, f) = snap
        .node(node)
        .ok_or_else(|| FenceError::NoSuchNode(format!("node {node} was not found")))?;
    if snap.survivors(node) == 0 {
        return Err(FenceError::NoOtherNode(format!(
            "no other node to restart onto: {node} is the only Ready, schedulable node, so fencing it would leave its machines nowhere to run"
        )));
    }
    if n.ready {
        return Err(FenceError::NodeReady(format!(
            "node {node} reports Ready. A node that is up is not fenced: its machines are running, and a second copy of any of them would write the same disk. Power it off (or wait until it is NotReady) first."
        )));
    }
    Ok((n, f))
}

/// The ordered restart plan for `node`. Pure: reads the snapshot only.
pub fn build_plan(
    snap: &Snapshot,
    node: &str,
    opts: &PlanOptions,
    now: DateTime<Utc>,
) -> Result<Plan, FenceError> {
    let (_, nf) = check_fenceable(snap, node)?;
    let loss = fo::node_loss(&snap.nodes, &snap.vms, node);
    let verdicts: HashMap<(&str, &str), &fo::VmVerdict> = loss
        .machines
        .iter()
        .map(|v| ((v.namespace.as_str(), v.name.as_str()), v))
        .collect();

    let mut items: Vec<PlanItem> = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();
    let mut on_node: Vec<&MachineFacts> = snap.facts.iter().filter(|m| m.node == node).collect();
    on_node.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    for m in on_node {
        let (priority, prio_note) = parse_priority(m.priority_raw.as_deref());
        let mut notes: Vec<String> = prio_note.into_iter().collect();
        let skip = |code: &str, reason: String| Skipped {
            namespace: m.namespace.clone(),
            name: m.name.clone(),
            phase: m.phase.clone(),
            priority,
            protected: m.protected,
            reason_code: code.to_string(),
            reason,
        };
        if m.deleting {
            skipped.push(skip("deleting", "The machine is being deleted.".into()));
            continue;
        }
        let Some(v) = verdicts.get(&(m.namespace.as_str(), m.name.as_str())) else {
            skipped.push(skip(
                "not_running",
                format!(
                    "Phase is {}; only running machines are restarted. Start it yourself once the node is fenced.",
                    if m.phase.is_empty() { "unknown" } else { &m.phase }
                ),
            ));
            continue;
        };
        if v.verdict != "restartable" {
            skipped.push(skip(
                v.reason_code.unwrap_or("blocked"),
                v.reason.clone().unwrap_or_default(),
            ));
            continue;
        }
        if m.protected && opts.exclude_protected {
            skipped.push(skip(
                "protected",
                format!("Labelled {PROTECTED_LABEL}=true and excluded from this plan."),
            ));
            continue;
        }
        if !m.unreachable {
            notes.push("kairon-controller has not marked it NodeUnreachable yet; the release waits for it.".into());
        }
        notes.extend(v.notes.iter().cloned());
        items.push(PlanItem {
            order: 0,
            group: 0,
            namespace: m.namespace.clone(),
            name: m.name.clone(),
            uid: m.uid.clone(),
            priority,
            protected: m.protected,
            phase: m.phase.clone(),
            target_hint: v.target.clone(),
            notes,
        });
    }
    // Lowest number first; protected machines after everything else.
    items.sort_by(|a, b| {
        (a.protected, a.priority, &a.namespace, &a.name).cmp(&(
            b.protected,
            b.priority,
            &b.namespace,
            &b.name,
        ))
    });
    let mut group = 0usize;
    let mut last: Option<(bool, i64)> = None;
    for (i, it) in items.iter_mut().enumerate() {
        let key = (it.protected, it.priority);
        if last.is_some_and(|l| l != key) {
            group += 1;
        }
        last = Some(key);
        it.order = i + 1;
        it.group = group;
    }
    skipped.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    let mut plan = Plan {
        node: node.to_string(),
        node_uid: nf.uid.clone(),
        ready_status: nf.ready_status.clone(),
        not_ready_seconds: seconds_since(nf.ready_since, now),
        other_nodes: snap.survivors(node),
        exclude_protected: opts.exclude_protected,
        items,
        skipped,
        plan_hash: String::new(),
        verified: VERIFIED,
        note: NOTE,
        storage_note: snap.storage_note.clone(),
    };
    plan.plan_hash = hash_plan(&plan);
    Ok(plan)
}

/// Covers the node, which machines are restarted and in what order, and which are left behind.
/// Not the elapsed NotReady time, which changes every second.
fn hash_plan(p: &Plan) -> String {
    let items: Vec<Value> = p
        .items
        .iter()
        .map(|i| {
            json!([
                i.namespace,
                i.name,
                i.uid,
                i.priority,
                i.protected,
                i.group,
                i.target_hint
            ])
        })
        .collect();
    let skipped: Vec<(&str, &str, &str)> = p
        .skipped
        .iter()
        .map(|s| {
            (
                s.namespace.as_str(),
                s.name.as_str(),
                s.reason_code.as_str(),
            )
        })
        .collect();
    let canonical = serde_json::to_string(&json!([
        p.node,
        p.node_uid,
        p.exclude_protected,
        items,
        skipped
    ]))
    .unwrap_or_default();
    hex::encode(Sha256::digest(canonical.as_bytes()))
}

// ── Overview ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct MachineRow {
    pub namespace: String,
    pub name: String,
    pub phase: String,
    pub priority: i64,
    pub protected: bool,
    pub node_unreachable: bool,
    pub local_storage: bool,
    /// `restartable`, `blocked` or `not_running`.
    pub verdict: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeRow {
    pub node: String,
    pub ready_status: String,
    pub ready_reason: Option<String>,
    pub not_ready_seconds: Option<i64>,
    pub schedulable: bool,
    pub fenced_at: Option<String>,
    pub fenced_by: Option<String>,
    /// Status of the stored fence record, if any.
    pub fence_status: Option<FenceStatus>,
    /// Whether a plan can be made now; when not, why.
    pub can_plan: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    pub machines: Vec<MachineRow>,
    pub restartable: usize,
    pub blocked: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub nodes: Vec<NodeRow>,
    pub verified: &'static str,
    pub note: &'static str,
}

pub fn overview(snap: &Snapshot, records: &[Record], now: DateTime<Utc>) -> Overview {
    let mut nodes = Vec::new();
    for n in &snap.nodes {
        let Some(nf) = snap.node_facts.iter().find(|f| f.name == n.name) else {
            continue;
        };
        let loss = fo::node_loss(&snap.nodes, &snap.vms, &n.name);
        let verdicts: HashMap<(&str, &str), &fo::VmVerdict> = loss
            .machines
            .iter()
            .map(|v| ((v.namespace.as_str(), v.name.as_str()), v))
            .collect();
        let mut machines = Vec::new();
        for m in snap.facts.iter().filter(|m| m.node == n.name) {
            let vm = snap
                .vms
                .iter()
                .find(|v| v.namespace == m.namespace && v.name == m.name);
            let local_storage = vm.is_some_and(|v| !v.local_volumes.is_empty());
            let (priority, _) = parse_priority(m.priority_raw.as_deref());
            let v = verdicts.get(&(m.namespace.as_str(), m.name.as_str()));
            let (verdict, reason_code, reason, target_hint) = match v {
                Some(v) => (v.verdict, v.reason_code, v.reason.clone(), v.target.clone()),
                None => ("not_running", None, None, None),
            };
            machines.push(MachineRow {
                namespace: m.namespace.clone(),
                name: m.name.clone(),
                phase: m.phase.clone(),
                priority,
                protected: m.protected,
                node_unreachable: m.unreachable,
                local_storage,
                verdict,
                reason_code,
                reason,
                target_hint,
            });
        }
        machines.sort_by(|a, b| {
            (a.priority, &a.namespace, &a.name).cmp(&(b.priority, &b.namespace, &b.name))
        });
        let restartable = machines
            .iter()
            .filter(|m| m.verdict == "restartable")
            .count();
        let blocked = machines.iter().filter(|m| m.verdict == "blocked").count();
        let refusal = check_fenceable(snap, &n.name).err().map(|e| e.to_string());
        nodes.push(NodeRow {
            node: n.name.clone(),
            ready_status: nf.ready_status.clone(),
            ready_reason: nf.ready_reason.clone(),
            not_ready_seconds: if n.ready {
                None
            } else {
                seconds_since(nf.ready_since, now)
            },
            schedulable: n.schedulable,
            fenced_at: nf.fenced_at.clone(),
            fenced_by: nf.fenced_by.clone(),
            fence_status: records.iter().find(|r| r.node == n.name).map(|r| r.status),
            can_plan: refusal.is_none(),
            refusal,
            machines,
            restartable,
            blocked,
        });
    }
    Overview {
        nodes,
        verified: VERIFIED,
        note: NOTE,
    }
}

// ── Record ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FenceStatus {
    /// Releasing machines.
    Fencing,
    /// Every step is settled (some may have failed or be stuck: read the steps).
    Fenced,
    /// Stopped on its own: the node reported Ready again or disappeared.
    Halted,
    Unfenced,
}

impl FenceStatus {
    pub fn active(self) -> bool {
        self == FenceStatus::Fencing
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    Pending,
    /// Kairon's fence primitive was applied; waiting for the machine to run elsewhere.
    Released,
    Placed,
    /// Released, but not running elsewhere after the settle time (no capacity, or kairon-controller is slow).
    Stuck,
    Failed,
    Cancelled,
}

impl StepState {
    fn settled(self) -> bool {
        !matches!(self, StepState::Pending | StepState::Released)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Step {
    pub order: usize,
    pub group: usize,
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub priority: i64,
    pub protected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_hint: Option<String>,
    pub state: StepState,
    #[serde(default)]
    pub attempts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub released_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placed_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LogEntry {
    pub at: String,
    pub event: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Attestation {
    pub node_is_powered_off: bool,
    pub by: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub node: String,
    pub node_uid: String,
    pub status: FenceStatus,
    pub requested_by: String,
    pub requested_at: String,
    #[serde(default)]
    pub reason: String,
    pub plan_hash: String,
    pub attestation: Attestation,
    /// The fence cordoned the node (it was schedulable before), so unfence uncordons it.
    #[serde(default)]
    pub we_cordoned: bool,
    #[serde(default)]
    pub marked: bool,
    pub steps: Vec<Step>,
    pub skipped: Vec<Skipped>,
    #[serde(default)]
    pub log: Vec<LogEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub verified: String,
    pub note: String,
    /// The ConfigMap's resourceVersion; never stored in the record itself.
    #[serde(skip)]
    pub version: Option<String>,
}

impl Record {
    fn log(&mut self, now: DateTime<Utc>, event: &str, detail: impl Into<String>) {
        self.log.push(LogEntry {
            at: stamp(now),
            event: event.to_string(),
            detail: detail.into(),
        });
        // The record lives in a ConfigMap (1 MiB); keep the log bounded.
        if self.log.len() > 200 {
            self.log.drain(..self.log.len() - 200);
        }
    }

    pub fn count(&self, s: StepState) -> usize {
        self.steps.iter().filter(|x| x.state == s).count()
    }
}

pub fn stamp(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

// ── Environment ────────────────────────────────────────────────────

/// Something to audit and tell the notification channels about.
#[derive(Debug, Clone, PartialEq)]
pub struct FenceEvent {
    /// `fence-started`, `node-cordoned`, `node-marked`, `machine-released`, `machine-failed`,
    /// `machine-placed`, `machine-stuck`, `fence-complete`, `fence-halted`, `unfence`.
    pub action: &'static str,
    /// `success`, `failure` or `warning`.
    pub outcome: &'static str,
    pub actor: String,
    pub node: String,
    pub detail: String,
    /// Tell the notification channels as well as the SOC log.
    pub notify: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReleaseError {
    /// Not yet: the reason. Retried on the next pass.
    Waiting(String),
    /// The machine is gone, recreated, or no longer on that node.
    Gone(String),
    Failed(String),
}

pub trait Env: Send + Sync {
    fn snapshot(&self) -> impl Future<Output = Result<Snapshot, String>> + Send;
    fn cordon(&self, node: &str, cordon: bool) -> impl Future<Output = Result<(), String>> + Send;
    /// `Some((at, by))` sets the fence annotations on the node, `None` removes them.
    fn set_mark(
        &self,
        node: &str,
        mark: Option<(&str, &str)>,
    ) -> impl Future<Output = Result<(), String>> + Send;
    /// Kairon's fence primitive for one machine (see the module doc).
    fn release(
        &self,
        namespace: &str,
        name: &str,
        uid: &str,
        node: &str,
        message: &str,
    ) -> impl Future<Output = Result<(), ReleaseError>> + Send;
    fn get(&self, node: &str) -> impl Future<Output = Result<Option<Record>, StoreError>> + Send;
    fn list(&self) -> impl Future<Output = Result<Vec<Record>, StoreError>> + Send;
    /// Create the record (`version` is `None`: `Conflict` if one exists) or replace it
    /// (`Conflict` if it changed since it was read).
    fn put(&self, rec: &Record) -> impl Future<Output = Result<(), StoreError>> + Send;
    fn emit(&self, ev: FenceEvent) -> impl Future<Output = ()> + Send;
}

fn settle_secs() -> i64 {
    std::env::var("VEYRON_FENCE_SETTLE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300)
}

// ── Fence ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FenceRequest {
    #[serde(default)]
    pub plan_hash: Option<String>,
    /// Must be `FENCE <node>`.
    #[serde(default)]
    pub confirm: Option<String>,
    /// The operator's statement that the node is powered off. Veyron cannot verify it.
    #[serde(default)]
    pub node_is_powered_off: bool,
    #[serde(default)]
    pub exclude_protected: bool,
    /// Free text kept with the record, for example the ticket number or how power was cut.
    #[serde(default)]
    pub reason: Option<String>,
}

pub async fn plan(
    env: &impl Env,
    node: &str,
    opts: &PlanOptions,
    now: DateTime<Utc>,
) -> Result<Plan, FenceError> {
    let snap = env.snapshot().await.map_err(FenceError::Cluster)?;
    build_plan(&snap, node, opts, now)
}

/// Validate, record the fence, and make the first pass. The worker carries on from there.
pub async fn start(
    env: &impl Env,
    node: &str,
    req: &FenceRequest,
    by: &str,
    now: DateTime<Utc>,
) -> Result<Record, FenceError> {
    if !req.node_is_powered_off {
        return Err(FenceError::Invalid(
            "ATTESTATION_REQUIRED",
            format!(
                "node_is_powered_off must be true. Veyron cannot check the node's power state; fencing is only safe once you have confirmed {node} is off (power switch, BMC or cloud console)."
            ),
        ));
    }
    let want = confirm_text(node);
    if req.confirm.as_deref() != Some(want.as_str()) {
        return Err(FenceError::Invalid(
            "CONFIRMATION_MISMATCH",
            format!("type the confirmation exactly: {want}"),
        ));
    }
    let Some(hash) = req.plan_hash.as_deref().filter(|h| !h.is_empty()) else {
        return Err(FenceError::Invalid(
            "PLAN_HASH_REQUIRED",
            "plan_hash is required: run the dry run first and pass its plan_hash".into(),
        ));
    };
    let snap = env.snapshot().await.map_err(FenceError::Cluster)?;
    let existing = env.get(node).await?;
    if let Some(r) = existing.as_ref().filter(|r| r.status.active()) {
        return Err(FenceError::Active(format!(
            "a fence of {node} started {} is still running",
            r.requested_at
        )));
    }
    if snap
        .node_facts
        .iter()
        .any(|f| f.name == node && f.fenced_at.is_some())
    {
        return Err(FenceError::AlreadyFenced(format!(
            "{node} already carries {FENCED_AT}; unfence it first if you want to fence it again"
        )));
    }
    let plan = build_plan(
        &snap,
        node,
        &PlanOptions {
            exclude_protected: req.exclude_protected,
        },
        now,
    )?;
    if plan.plan_hash != hash {
        return Err(FenceError::Stale(Box::new(plan)));
    }
    let mut rec = Record {
        node: node.to_string(),
        node_uid: plan.node_uid.clone(),
        status: FenceStatus::Fencing,
        requested_by: by.to_string(),
        requested_at: stamp(now),
        reason: req
            .reason
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(500)
            .collect(),
        plan_hash: plan.plan_hash.clone(),
        attestation: Attestation {
            node_is_powered_off: true,
            by: by.to_string(),
            at: stamp(now),
        },
        we_cordoned: false,
        marked: false,
        steps: plan
            .items
            .iter()
            .map(|i| Step {
                order: i.order,
                group: i.group,
                namespace: i.namespace.clone(),
                name: i.name.clone(),
                uid: i.uid.clone(),
                priority: i.priority,
                protected: i.protected,
                target_hint: i.target_hint.clone(),
                state: StepState::Pending,
                attempts: 0,
                released_at: None,
                placed_on: None,
                message: None,
            })
            .collect(),
        skipped: plan.skipped.clone(),
        log: Vec::new(),
        finished_at: None,
        verified: VERIFIED.to_string(),
        note: NOTE.to_string(),
        version: existing.and_then(|e| e.version),
    };
    rec.log(
        now,
        "fence-started",
        format!(
            "{by} attested {node} is powered off; {} machine(s) to restart, {} left as they are",
            rec.steps.len(),
            rec.skipped.len()
        ),
    );
    // A leftover finished record is replaced; a concurrent start loses with a conflict.
    env.put(&rec).await?;
    // Re-read for the new resourceVersion.
    let mut rec = env.get(node).await?.unwrap_or(rec);
    env.emit(FenceEvent {
        action: "fence-started",
        outcome: "success",
        actor: by.to_string(),
        node: node.to_string(),
        detail: format!(
            "node {node} attested powered off by {by}; restarting {} machine(s) elsewhere in priority order",
            rec.steps.len()
        ),
        notify: true,
    })
    .await;
    advance_record(env, &mut rec, now).await?;
    Ok(rec)
}

/// One pass over one record: ensure the node is cordoned and marked, observe, release the next
/// group. Safe to repeat; a crash between a change and the save is picked up on the next pass.
pub async fn advance(env: &impl Env, node: &str, now: DateTime<Utc>) -> Result<(), FenceError> {
    let Some(mut rec) = env.get(node).await? else {
        return Ok(());
    };
    if !rec.status.active() {
        return Ok(());
    }
    advance_record(env, &mut rec, now).await
}

pub async fn advance_all(env: &impl Env, now: DateTime<Utc>) {
    let Ok(all) = env.list().await else {
        return;
    };
    for r in all.iter().filter(|r| r.status.active()) {
        if let Err(e) = advance(env, &r.node, now).await {
            log::warn!("node fencing {}: {e}", r.node);
        }
    }
}

async fn advance_record(
    env: &impl Env,
    rec: &mut Record,
    now: DateTime<Utc>,
) -> Result<(), FenceError> {
    let node = rec.node.clone();
    let actor = rec.requested_by.clone();
    let snap = env.snapshot().await.map_err(FenceError::Cluster)?;
    let ev =
        |action: &'static str, outcome: &'static str, detail: String, notify: bool| FenceEvent {
            action,
            outcome,
            actor: actor.clone(),
            node: node.clone(),
            detail,
            notify,
        };

    // The attestation no longer holds: stop before anything else is released.
    let halt = match snap.node(&node) {
        None => Some(format!("node {node} no longer exists")),
        Some((n, f)) if n.ready || (!f.uid.is_empty() && f.uid != rec.node_uid) => Some(format!(
            "node {node} reports Ready again (or was replaced), which contradicts the power-off attestation"
        )),
        _ => None,
    };
    if let Some(why) = halt {
        for s in rec.steps.iter_mut().filter(|s| !s.state.settled()) {
            if s.state == StepState::Pending {
                s.state = StepState::Cancelled;
                s.message = Some("fence halted before this machine was released".into());
            }
        }
        rec.status = FenceStatus::Halted;
        rec.finished_at = Some(stamp(now));
        rec.log(now, "fence-halted", why.clone());
        env.put(rec).await?;
        env.emit(ev(
            "fence-halted",
            "failure",
            format!("{why}; no further machines are released"),
            true,
        ))
        .await;
        return Ok(());
    }

    let mut dirty = false;
    let (node_in, _) = snap.node(&node).expect("checked above");
    if node_in.schedulable {
        match env.cordon(&node, true).await {
            Ok(()) => {
                rec.we_cordoned = true;
                rec.log(now, "node-cordoned", format!("{node} cordoned"));
                dirty = true;
                env.emit(ev(
                    "node-cordoned",
                    "success",
                    format!("node {node} cordoned"),
                    false,
                ))
                .await;
            }
            Err(e) => {
                rec.log(now, "cordon-failed", e.clone());
                env.put(rec).await?;
                env.emit(ev("node-cordoned", "failure", e.clone(), true))
                    .await;
                return Err(FenceError::Cluster(format!("cordon failed: {e}")));
            }
        }
    }
    let marked = snap
        .node_facts
        .iter()
        .any(|f| f.name == node && f.fenced_at.is_some());
    if !marked {
        match env.set_mark(&node, Some((&stamp(now), &actor))).await {
            Ok(()) => {
                rec.marked = true;
                rec.log(
                    now,
                    "node-marked",
                    format!("{FENCED_AT} and {FENCED_BY} set on {node}"),
                );
                dirty = true;
                env.emit(ev(
                    "node-marked",
                    "success",
                    format!("node {node} marked fenced by {actor}"),
                    false,
                ))
                .await;
            }
            Err(e) => {
                rec.log(now, "mark-failed", e.clone());
                env.put(rec).await?;
                env.emit(ev("node-marked", "failure", e.clone(), true))
                    .await;
                return Err(FenceError::Cluster(format!("marking the node failed: {e}")));
            }
        }
    }

    // Observe released machines, then release the lowest group that is still pending, but only
    // once every earlier group has settled.
    let settle = settle_secs();
    for i in 0..rec.steps.len() {
        if rec.steps[i].state != StepState::Released {
            continue;
        }
        let (ns, name) = (rec.steps[i].namespace.clone(), rec.steps[i].name.clone());
        let placed = snap.machine(&ns, &name).and_then(|m| {
            (!m.node.is_empty() && m.node != node && m.phase == "Running").then(|| m.node.clone())
        });
        let released_at = rec.steps[i]
            .released_at
            .as_deref()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc));
        if let Some(on) = placed {
            rec.steps[i].state = StepState::Placed;
            rec.steps[i].placed_on = Some(on.clone());
            rec.steps[i].message = Some(format!("running on {on}"));
            rec.log(
                now,
                "machine-placed",
                format!("{ns}/{name} is running on {on}"),
            );
            dirty = true;
            env.emit(ev(
                "machine-placed",
                "success",
                format!("{ns}/{name} is running on {on}"),
                false,
            ))
            .await;
        } else if released_at.is_some_and(|t| (now - t).num_seconds() > settle) {
            let msg = format!(
                "{ns}/{name} was released {settle}s ago and is not running elsewhere yet (no capacity, or kairon-controller has not placed it)"
            );
            rec.steps[i].state = StepState::Stuck;
            rec.steps[i].message = Some(msg.clone());
            rec.log(now, "machine-stuck", msg.clone());
            dirty = true;
            env.emit(ev("machine-stuck", "warning", msg, true)).await;
        }
    }

    let current = rec
        .steps
        .iter()
        .filter(|s| !s.state.settled())
        .map(|s| s.group)
        .min();
    if let Some(g) = current {
        // Release only the pending machines of the lowest unsettled group; if one of that group is
        // still `Released` and unsettled we simply wait.
        for i in 0..rec.steps.len() {
            if rec.steps[i].group != g || rec.steps[i].state != StepState::Pending {
                continue;
            }
            dirty |= release_step(env, rec, i, &snap, now, &ev_ctx(&actor, &node)).await;
        }
    }

    if rec.steps.iter().all(|s| s.state.settled()) {
        rec.status = FenceStatus::Fenced;
        rec.finished_at = Some(stamp(now));
        let (placed, stuck, failed) = (
            rec.count(StepState::Placed),
            rec.count(StepState::Stuck),
            rec.count(StepState::Failed),
        );
        let detail = format!(
            "{} machine(s): {placed} running elsewhere, {stuck} not placed yet, {failed} failed; {} left on the node",
            rec.steps.len(),
            rec.skipped.len()
        );
        rec.log(now, "fence-complete", detail.clone());
        env.put(rec).await?;
        env.emit(ev(
            "fence-complete",
            if failed + stuck == 0 {
                "success"
            } else {
                "warning"
            },
            format!("fence of {node} finished: {detail}"),
            true,
        ))
        .await;
        return Ok(());
    }
    if dirty {
        env.put(rec).await?;
    }
    Ok(())
}

struct EvCtx {
    actor: String,
    node: String,
}

fn ev_ctx(actor: &str, node: &str) -> EvCtx {
    EvCtx {
        actor: actor.to_string(),
        node: node.to_string(),
    }
}

/// Try to release step `i`. Returns whether the record changed.
async fn release_step(
    env: &impl Env,
    rec: &mut Record,
    i: usize,
    snap: &Snapshot,
    now: DateTime<Utc>,
    cx: &EvCtx,
) -> bool {
    let (ns, name, uid) = (
        rec.steps[i].namespace.clone(),
        rec.steps[i].name.clone(),
        rec.steps[i].uid.clone(),
    );
    let node = cx.node.clone();
    let event =
        |action: &'static str, outcome: &'static str, detail: String, notify: bool| FenceEvent {
            action,
            outcome,
            actor: cx.actor.clone(),
            node: node.clone(),
            detail,
            notify,
        };
    // Gate on the cluster as it is now.
    let (state, msg): (Option<StepState>, Option<String>) = match snap.machine(&ns, &name) {
        None => (
            Some(StepState::Cancelled),
            Some("the machine no longer exists".into()),
        ),
        Some(m) if !uid.is_empty() && m.uid != uid => (
            Some(StepState::Cancelled),
            Some("the machine was deleted and recreated; it was not in the plan".into()),
        ),
        Some(m) if m.deleting => (
            Some(StepState::Cancelled),
            Some("the machine is being deleted".into()),
        ),
        Some(m) if m.node != node => {
            // Released before (a crash between the change and the save), or moved by hand.
            (
                Some(StepState::Released),
                Some(format!(
                    "no longer assigned to {node}; found already released"
                )),
            )
        }
        Some(m) if !m.unreachable => (
            None,
            Some("waiting for kairon-controller to mark the machine NodeUnreachable".into()),
        ),
        _ => (None, None),
    };
    if let Some(s) = state {
        rec.steps[i].state = s;
        rec.steps[i].message = msg.clone();
        if s == StepState::Released {
            rec.steps[i].released_at = Some(stamp(now));
        }
        rec.log(
            now,
            "machine-adopted",
            format!("{ns}/{name}: {}", msg.unwrap_or_default()),
        );
        return true;
    }
    if let Some(wait) = msg {
        return wait_or_fail(env, rec, i, now, wait, &event).await;
    }

    let message = format!(
        "fenced off node {node} by {}: operator attested the node is powered off (Veyron node fencing)",
        cx.actor
    );
    match env.release(&ns, &name, &uid, &node, &message).await {
        Ok(()) => {
            rec.steps[i].state = StepState::Released;
            rec.steps[i].released_at = Some(stamp(now));
            rec.steps[i].message =
                Some("released; waiting for kairon-controller to place it".into());
            rec.log(
                now,
                "machine-released",
                format!("{ns}/{name} released from {node}"),
            );
            env.emit(event(
                "machine-released",
                "success",
                format!(
                    "{ns}/{name} released from {node}; the scheduler will place it on another node"
                ),
                false,
            ))
            .await;
        }
        Err(ReleaseError::Gone(why)) => {
            rec.steps[i].state = StepState::Cancelled;
            rec.steps[i].message = Some(why.clone());
            rec.log(now, "machine-skipped", format!("{ns}/{name}: {why}"));
        }
        Err(ReleaseError::Waiting(why)) => {
            return wait_or_fail(env, rec, i, now, why, &event).await;
        }
        Err(ReleaseError::Failed(why)) => {
            rec.steps[i].attempts += 1;
            rec.steps[i].message = Some(why.clone());
            if rec.steps[i].attempts >= MAX_ATTEMPTS {
                rec.steps[i].state = StepState::Failed;
                rec.log(now, "machine-failed", format!("{ns}/{name}: {why}"));
                env.emit(event(
                    "machine-failed",
                    "failure",
                    format!("{ns}/{name} could not be released from {node}: {why}"),
                    true,
                ))
                .await;
            }
        }
    }
    true
}

/// A machine that cannot be released yet stays pending; after `MAX_WAIT_SECS` it fails.
async fn wait_or_fail(
    env: &impl Env,
    rec: &mut Record,
    i: usize,
    now: DateTime<Utc>,
    why: String,
    event: &impl Fn(&'static str, &'static str, String, bool) -> FenceEvent,
) -> bool {
    let (ns, name) = (rec.steps[i].namespace.clone(), rec.steps[i].name.clone());
    let started = DateTime::parse_from_rfc3339(&rec.requested_at)
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or(now);
    rec.steps[i].message = Some(why.clone());
    if (now - started).num_seconds() > MAX_WAIT_SECS {
        rec.steps[i].state = StepState::Failed;
        rec.log(now, "machine-failed", format!("{ns}/{name}: {why}"));
        env.emit(event(
            "machine-failed",
            "failure",
            format!("{ns}/{name} was not released: {why}"),
            true,
        ))
        .await;
    }
    true
}

// ── Unfence ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnfenceRequest {
    /// Must be `UNFENCE <node>`.
    #[serde(default)]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Unfenced {
    pub node: String,
    pub uncordoned: bool,
    pub node_ready: bool,
    pub note: String,
}

pub async fn unfence(
    env: &impl Env,
    node: &str,
    req: &UnfenceRequest,
    by: &str,
    now: DateTime<Utc>,
) -> Result<Unfenced, FenceError> {
    let want = unconfirm_text(node);
    if req.confirm.as_deref() != Some(want.as_str()) {
        return Err(FenceError::Invalid(
            "CONFIRMATION_MISMATCH",
            format!("type the confirmation exactly: {want}"),
        ));
    }
    let snap = env.snapshot().await.map_err(FenceError::Cluster)?;
    let (n, f) = snap
        .node(node)
        .ok_or_else(|| FenceError::NoSuchNode(format!("node {node} was not found")))?;
    let mut rec = env.get(node).await?;
    let marked = f.fenced_at.is_some();
    let active = rec.as_ref().is_some_and(|r| r.status.active());
    if !marked && !active {
        return Err(FenceError::NotFenced(format!(
            "{node} is not fenced (no {FENCED_AT} annotation)"
        )));
    }
    let node_ready = n.ready;
    let uncordon = rec.as_ref().is_some_and(|r| r.we_cordoned) && !n.schedulable;
    env.set_mark(node, None)
        .await
        .map_err(FenceError::Cluster)?;
    if uncordon {
        env.cordon(node, false).await.map_err(FenceError::Cluster)?;
    }
    if let Some(r) = rec.as_mut() {
        for s in r.steps.iter_mut().filter(|s| s.state == StepState::Pending) {
            s.state = StepState::Cancelled;
            s.message = Some("unfenced before this machine was released".into());
        }
        r.status = FenceStatus::Unfenced;
        r.finished_at = Some(stamp(now));
        r.log(now, "unfence", format!("{by} cleared the fence on {node}"));
        env.put(r).await?;
    }
    env.emit(FenceEvent {
        action: "unfence",
        outcome: "success",
        actor: by.to_string(),
        node: node.to_string(),
        detail: format!(
            "node {node} unfenced by {by}{}",
            if uncordon { " and uncordoned" } else { "" }
        ),
        notify: true,
    })
    .await;
    Ok(Unfenced {
        node: node.to_string(),
        uncordoned: uncordon,
        node_ready,
        note: if node_ready {
            "The node is Ready again. Machines that were restarted elsewhere stay there. Make sure the node does not boot copies of them: reinstall it or remove their runtime state first.".into()
        } else {
            "The node is still NotReady. Its fence mark is cleared; machines that were not restarted stay on it until it returns.".into()
        },
    })
}

// ── HTTP ───────────────────────────────────────────────────────────

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/fencing/nodes", get(list_route))
        .route("/fencing/nodes/:node", get(show_route))
        .route("/fencing/nodes/:node/plan", post(plan_route))
        .route("/fencing/nodes/:node/fence", post(fence_route))
        .route("/fencing/nodes/:node/unfence", post(unfence_route))
        .with_state(state)
}

pub fn failure(e: &FenceError) -> (StatusCode, &'static str, Value) {
    let (code, tag) = match e {
        FenceError::Invalid(tag, _) => (StatusCode::BAD_REQUEST, *tag),
        FenceError::NoSuchNode(_) => (StatusCode::NOT_FOUND, "NODE_NOT_FOUND"),
        FenceError::NodeReady(_) => (StatusCode::CONFLICT, "NODE_READY"),
        FenceError::NoOtherNode(_) => (StatusCode::CONFLICT, "NO_OTHER_NODE"),
        FenceError::AlreadyFenced(_) => (StatusCode::CONFLICT, "ALREADY_FENCED"),
        FenceError::Active(_) => (StatusCode::CONFLICT, "FENCE_ACTIVE"),
        FenceError::NotFenced(_) => (StatusCode::CONFLICT, "NOT_FENCED"),
        FenceError::Stale(_) => (StatusCode::CONFLICT, "PLAN_CHANGED"),
        FenceError::Cluster(_) => (StatusCode::BAD_GATEWAY, "CLUSTER_UNAVAILABLE"),
        FenceError::Store(StoreError::Conflict(_)) => (StatusCode::CONFLICT, "FENCE_CHANGED"),
        FenceError::Store(StoreError::NotFound(_)) => (StatusCode::NOT_FOUND, "FENCE_NOT_FOUND"),
        FenceError::Store(_) => (StatusCode::BAD_GATEWAY, "FENCE_STORE_FAILED"),
    };
    let mut body = json!({ "error": tag, "message": e.to_string() });
    if let FenceError::Stale(p) = e {
        body["plan"] = serde_json::to_value(p).unwrap_or(Value::Null);
    }
    (code, tag, body)
}

fn fail(e: FenceError) -> Failure {
    let (code, _, body) = failure(&e);
    (code, Json(body))
}

async fn parts(state: &SharedState) -> super::node_fencing_kube::KubeEnv {
    let s = state.read().await;
    super::node_fencing_kube::KubeEnv::new(s.kube_client.clone(), s.namespace.clone())
}

async fn list_route(State(state): State<SharedState>) -> Result<Json<Value>, Failure> {
    let env = parts(&state).await;
    let snap = env
        .snapshot()
        .await
        .map_err(|m| fail(FenceError::Cluster(m)))?;
    let records = env.list().await.map_err(|e| fail(e.into()))?;
    Ok(Json(
        serde_json::to_value(overview(&snap, &records, Utc::now())).unwrap_or_default(),
    ))
}

async fn show_route(
    State(state): State<SharedState>,
    Path(node): Path<String>,
) -> Result<Json<Value>, Failure> {
    let env = parts(&state).await;
    match env.get(&node).await.map_err(|e| fail(e.into()))? {
        Some(r) => Ok(Json(serde_json::to_value(r).unwrap_or_default())),
        None => Err(fail(FenceError::Store(StoreError::NotFound(format!(
            "no fence record for {node}"
        ))))),
    }
}

async fn plan_route(
    State(state): State<SharedState>,
    Path(node): Path<String>,
    body: Option<Json<PlanOptions>>,
) -> Result<Json<Plan>, Failure> {
    let env = parts(&state).await;
    let opts = body.map(|b| b.0).unwrap_or_default();
    plan(&env, &node, &opts, Utc::now())
        .await
        .map(Json)
        .map_err(fail)
}

async fn fence_route(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(node): Path<String>,
    Json(req): Json<FenceRequest>,
) -> Result<(StatusCode, Json<Record>), Failure> {
    let env = parts(&state).await;
    let by = auth.map(|a| a.0.subject).unwrap_or_default();
    start(&env, &node, &req, &by, Utc::now())
        .await
        .map(|r| (StatusCode::ACCEPTED, Json(r)))
        .map_err(fail)
}

async fn unfence_route(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(node): Path<String>,
    Json(req): Json<UnfenceRequest>,
) -> Result<Json<Unfenced>, Failure> {
    let env = parts(&state).await;
    let by = auth.map(|a| a.0.subject).unwrap_or_default();
    unfence(&env, &node, &req, &by, Utc::now())
        .await
        .map(Json)
        .map_err(fail)
}

#[cfg(test)]
mod tests;
