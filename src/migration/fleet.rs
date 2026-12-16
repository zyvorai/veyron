// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Batch live migration: select Machines, plan (dry run), confirm with the plan hash, run with a
//! concurrency limit, abort, resume after a restart, and keep a rollback record.
//!
//! Everything here is logic over two traits, so it is tested against a fake cluster:
//! [`Cluster`] (what Kairon has and can start) and [`BatchStore`] (where the run is kept; a
//! ConfigMap in production, see `fleet_kube`). The run is advanced by [`advance`], which is safe
//! to call again at any time: it reads the stored record and the cluster, and only starts a
//! migration for a Machine that has none active. A restarted veyron-api just keeps calling it.
//!
//! Verification: unit tests with a fake cluster only. A real live migration needs two nodes and
//! has not been run through this code (see [`VERIFIED`]).

use std::collections::{BTreeMap, HashMap};
use std::future::Future;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::kairon::maintenance::{MigrationOutcome, NodeCap, migration_outcome};
use crate::kube::migration_guard::MigrationBlocker;

/// Shown in every response and in the console.
pub const VERIFIED: &str = "mock-only";
pub const NOTE: &str = "Not verified on hardware: this batch logic is tested against a fake cluster. \
The demo cluster has one node, so a real live migration has not been run through it.";

pub const DEFAULT_CONCURRENCY: usize = 2;
pub const MAX_CONCURRENCY: usize = 5;
pub const MAX_MACHINES: usize = 200;
/// A target keeps this share of its free memory unclaimed (the same rule as node maintenance).
const TARGET_HEADROOM: f64 = 0.90;

// ── Request ────────────────────────────────────────────────────────

/// Which Machines to move, where, and how. Select by `machines`, or by `labels` and/or
/// `source_node` (all given filters must match, `namespace` narrows them).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    /// `namespace/name` entries.
    #[serde(default)]
    pub machines: Vec<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub namespace: Option<String>,
    /// Move every selected Machine currently on this node.
    #[serde(default)]
    pub source_node: Option<String>,
    /// Send everything here. Without it each Machine goes to the node with the most free memory.
    #[serde(default)]
    pub target_node: Option<String>,
    /// `live` (default), `auto` or `cold`. Kairon has no other strategy.
    #[serde(default)]
    pub strategy: Option<String>,
    /// How many migrations may run at once (1 to 5, default 2).
    #[serde(default)]
    pub concurrency: Option<usize>,
    /// Only for `POST /migrations/batch`: the hash the dry run returned.
    #[serde(default)]
    pub plan_hash: Option<String>,
}

#[derive(Debug)]
pub enum FleetError {
    /// The request itself is wrong (400).
    Invalid(String),
    /// The fleet changed since the plan was made (409); carries the plan as it is now.
    Stale(Box<Plan>),
    /// Nothing in the plan can be migrated (409).
    Nothing(Box<Plan>),
    /// Another batch is still running (409).
    Active(String),
    NotFound(String),
    /// The batch is already over (409).
    Finished(String),
    Cluster(String),
    Store(StoreError),
}

impl std::fmt::Display for FleetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FleetError::Invalid(m)
            | FleetError::Active(m)
            | FleetError::NotFound(m)
            | FleetError::Finished(m)
            | FleetError::Cluster(m) => f.write_str(m),
            FleetError::Stale(_) => f.write_str(
                "the fleet changed since the plan was made; review the new plan and confirm its hash",
            ),
            FleetError::Nothing(_) => f.write_str("no Machine in the plan can be migrated"),
            FleetError::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FleetError {}

#[derive(Debug)]
pub enum StoreError {
    NotFound(String),
    Conflict(String),
    Other(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound(m) | StoreError::Conflict(m) | StoreError::Other(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for StoreError {}

impl From<StoreError> for FleetError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound(m) => FleetError::NotFound(m),
            other => FleetError::Store(other),
        }
    }
}

// ── What the cluster looks like ────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct MachineInfo {
    pub namespace: String,
    pub name: String,
    pub labels: BTreeMap<String, String>,
    /// Node it runs on now (`status.nodeName`).
    pub node: Option<String>,
    pub memory_mib: u64,
    pub running: bool,
    /// Holds passthrough devices (cannot live-migrate).
    pub passthrough: bool,
    /// `spec.nodeName` pins it to a node.
    pub pinned: bool,
    pub control_lost: bool,
    pub deleting: bool,
    pub phase: String,
}

impl MachineInfo {
    pub fn key(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }
}

#[derive(Debug, Clone, Default)]
pub struct MigInfo {
    pub namespace: String,
    pub machine: String,
    pub name: String,
    pub phase: Option<String>,
    pub message: Option<String>,
    pub created: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub machines: Vec<MachineInfo>,
    pub nodes: Vec<NodeCap>,
    pub migrations: Vec<MigInfo>,
}

impl Snapshot {
    fn machine(&self, ns: &str, name: &str) -> Option<&MachineInfo> {
        self.machines
            .iter()
            .find(|m| m.namespace == ns && m.name == name)
    }

    fn active_for(&self, ns: &str, name: &str) -> Option<&MigInfo> {
        self.migrations.iter().find(|m| {
            m.namespace == ns
                && m.machine == name
                && migration_outcome(m.phase.as_deref()) == MigrationOutcome::Active
        })
    }
}

pub trait Cluster: Send + Sync {
    fn snapshot(&self) -> impl Future<Output = Result<Snapshot, String>> + Send;
    /// Create the `MachineMigration`; returns its name. An error is the reason it was refused.
    fn start(
        &self,
        namespace: &str,
        name: &str,
        target: &str,
        strategy: &str,
    ) -> impl Future<Output = Result<String, String>> + Send;
}

// ── Plan ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanItem {
    pub namespace: String,
    pub name: String,
    pub source_node: Option<String>,
    pub target_node: Option<String>,
    pub memory_mib: u64,
    /// `ok` or `blocked`.
    pub verdict: String,
    pub blockers: Vec<MigrationBlocker>,
}

impl PlanItem {
    pub fn ok(&self) -> bool {
        self.verdict == "ok"
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanSummary {
    pub total: usize,
    pub ok: usize,
    pub blocked: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub dry_run: bool,
    pub strategy: String,
    pub concurrency: usize,
    pub items: Vec<PlanItem>,
    pub summary: PlanSummary,
    /// Pass this to `POST /migrations/batch`. It changes when any Machine, its node, a
    /// verdict or a target changes, so a stale confirmation is refused.
    pub plan_hash: String,
    pub verified: &'static str,
    pub note: &'static str,
}

fn blocker(code: &str, message: impl Into<String>, suggestion: Option<&str>) -> MigrationBlocker {
    MigrationBlocker {
        code: code.into(),
        message: message.into(),
        suggestion: suggestion.map(String::from),
    }
}

pub fn normalize(req: &PlanRequest) -> Result<(String, usize), FleetError> {
    let strategy = req.strategy.as_deref().unwrap_or("live");
    if !["live", "auto", "cold"].contains(&strategy) {
        return Err(FleetError::Invalid(format!(
            "strategy '{strategy}' is not supported: Kairon migrates with live, cold or auto"
        )));
    }
    let concurrency = req.concurrency.unwrap_or(DEFAULT_CONCURRENCY);
    if !(1..=MAX_CONCURRENCY).contains(&concurrency) {
        return Err(FleetError::Invalid(format!(
            "concurrency must be between 1 and {MAX_CONCURRENCY}"
        )));
    }
    let by_name = !req.machines.is_empty();
    let by_filter = !req.labels.is_empty() || req.source_node.is_some();
    if by_name && by_filter {
        return Err(FleetError::Invalid(
            "select Machines either by `machines` or by `labels`/`source_node`, not both".into(),
        ));
    }
    if !by_name && !by_filter {
        return Err(FleetError::Invalid(
            "select Machines by `machines` (namespace/name), `labels` or `source_node`".into(),
        ));
    }
    for m in &req.machines {
        if m.split_once('/')
            .is_none_or(|(a, b)| a.is_empty() || b.is_empty() || b.contains('/'))
        {
            return Err(FleetError::Invalid(format!(
                "machine '{m}' must be written namespace/name"
            )));
        }
    }
    Ok((strategy.to_string(), concurrency))
}

fn select<'a>(req: &PlanRequest, snap: &'a Snapshot) -> Vec<Result<&'a MachineInfo, String>> {
    if !req.machines.is_empty() {
        let mut names: Vec<&String> = req.machines.iter().collect();
        names.sort();
        names.dedup();
        return names
            .into_iter()
            .map(|n| {
                let (ns, name) = n.split_once('/').unwrap_or_default();
                snap.machine(ns, name).ok_or_else(|| n.clone())
            })
            .collect();
    }
    let mut out: Vec<&MachineInfo> = snap
        .machines
        .iter()
        .filter(|m| req.namespace.as_deref().is_none_or(|n| n == m.namespace))
        .filter(|m| {
            req.labels
                .iter()
                .all(|(k, v)| m.labels.get(k).is_some_and(|x| x == v))
        })
        .filter(|m| {
            req.source_node
                .as_deref()
                .is_none_or(|n| m.node.as_deref() == Some(n))
        })
        .collect();
    out.sort_by_key(|m| m.key());
    out.into_iter().map(Ok).collect()
}

fn free_mib(n: &NodeCap) -> u64 {
    n.mem_allocatable_mib
        .saturating_sub(n.mem_used_mib)
        .saturating_sub(n.mem_reserved_mib)
}

/// Verdict for one Machine given the strategy (does not look at the target).
fn machine_blockers(m: &MachineInfo, strategy: &str, snap: &Snapshot) -> Vec<MigrationBlocker> {
    let mut b = Vec::new();
    if m.deleting {
        b.push(blocker(
            "DELETING",
            format!("'{}' is being deleted", m.name),
            None,
        ));
    }
    if !m.running {
        b.push(blocker(
            "NOT_RUNNING",
            format!("Machine '{}' is not running (phase {})", m.name, m.phase),
            Some("start the Machine first"),
        ));
    }
    if m.passthrough && strategy != "cold" {
        b.push(blocker(
            "DEVICE_CLAIMS_NOT_MIGRATABLE",
            format!(
                "Machine '{}' holds passthrough devices and cannot live-migrate",
                m.name
            ),
            Some("use strategy \"cold\": the Machine is stopped and started on another node"),
        ));
    }
    if m.control_lost {
        b.push(blocker(
            "CONTROL_LOST",
            format!("Machine '{}' has lost its runtime control socket", m.name),
            Some("repair the Machine before migrating it"),
        ));
    }
    if m.pinned {
        b.push(blocker(
            "PINNED_TO_NODE",
            format!("Machine '{}' is pinned with spec.nodeName", m.name),
            Some("remove the pin first"),
        ));
    }
    if m.node.is_none() {
        b.push(blocker(
            "NODE_UNKNOWN",
            format!("Machine '{}' reports no node", m.name),
            None,
        ));
    }
    if snap.active_for(&m.namespace, &m.name).is_some() {
        b.push(blocker(
            "MIGRATION_IN_FLIGHT",
            format!("Machine '{}' already has a migration running", m.name),
            None,
        ));
    }
    b
}

/// Dry run: nothing is created. Deterministic for a given snapshot and request.
pub fn plan(req: &PlanRequest, snap: &Snapshot) -> Result<Plan, FleetError> {
    let (strategy, concurrency) = normalize(req)?;
    let selected = select(req, snap);
    if selected.len() > MAX_MACHINES {
        return Err(FleetError::Invalid(format!(
            "{} Machines selected; a batch is limited to {MAX_MACHINES}",
            selected.len()
        )));
    }
    if let Some(t) = &req.target_node
        && !snap.nodes.iter().any(|n| &n.name == t)
    {
        return Err(FleetError::Invalid(format!(
            "target node '{t}' does not exist"
        )));
    }
    let mut free: Vec<(String, u64)> = snap
        .nodes
        .iter()
        .filter(|n| n.schedulable && n.ready && !n.in_maintenance)
        .map(|n| {
            (
                n.name.clone(),
                (free_mib(n) as f64 * TARGET_HEADROOM) as u64,
            )
        })
        .collect();
    free.sort();

    // Largest first, so big Machines get the roomy nodes; ties by name keep it deterministic.
    let mut order: Vec<&Result<&MachineInfo, String>> = selected.iter().collect();
    order.sort_by(|a, b| {
        let key = |r: &&Result<&MachineInfo, String>| match r {
            Ok(m) => (std::cmp::Reverse(m.memory_mib), m.key()),
            Err(n) => (std::cmp::Reverse(0), n.clone()),
        };
        key(a).cmp(&key(b))
    });

    let mut items = Vec::new();
    for entry in order {
        let m = match entry {
            Ok(m) => *m,
            Err(n) => {
                let (ns, name) = n.split_once('/').unwrap_or_default();
                items.push(PlanItem {
                    namespace: ns.into(),
                    name: name.into(),
                    source_node: None,
                    target_node: None,
                    memory_mib: 0,
                    verdict: "blocked".into(),
                    blockers: vec![blocker(
                        "MACHINE_NOT_FOUND",
                        format!("Machine '{n}' does not exist"),
                        None,
                    )],
                });
                continue;
            }
        };
        let mut blockers = machine_blockers(m, &strategy, snap);
        let mut target = None;
        if blockers.is_empty() {
            let source = m.node.clone().unwrap_or_default();
            let candidates = free.iter_mut().filter(|(n, _)| *n != source);
            target = match &req.target_node {
                Some(t) => candidates.into_iter().find(|(n, _)| n == t),
                None => candidates.max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))),
            }
            .filter(|c| c.1 >= m.memory_mib)
            .map(|c| {
                c.1 -= m.memory_mib;
                c.0.clone()
            });
            if target.is_none() {
                blockers.push(match &req.target_node {
                    Some(t) if *t == source => blocker(
                        "SAME_NODE",
                        format!("'{}' already runs on {t}", m.name),
                        None,
                    ),
                    Some(t) => blocker(
                        "TARGET_UNAVAILABLE",
                        format!(
                            "node {t} is not schedulable and ready, or has no room for {} MiB (after earlier Machines in this plan)",
                            m.memory_mib
                        ),
                        Some("pick another node or a smaller batch"),
                    ),
                    None => blocker(
                        "NO_CAPACITY",
                        format!("no other node has {} MiB free", m.memory_mib),
                        Some("free memory elsewhere or migrate fewer Machines"),
                    ),
                });
            }
        }
        items.push(PlanItem {
            namespace: m.namespace.clone(),
            name: m.name.clone(),
            source_node: m.node.clone(),
            target_node: target,
            memory_mib: m.memory_mib,
            verdict: if blockers.is_empty() { "ok" } else { "blocked" }.into(),
            blockers,
        });
    }
    items.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    let ok = items.iter().filter(|i| i.ok()).count();
    let plan_hash = hash(&strategy, concurrency, &items);
    Ok(Plan {
        dry_run: true,
        strategy,
        concurrency,
        summary: PlanSummary {
            total: items.len(),
            ok,
            blocked: items.len() - ok,
        },
        items,
        plan_hash,
        verified: VERIFIED,
        note: NOTE,
    })
}

fn hash(strategy: &str, concurrency: usize, items: &[PlanItem]) -> String {
    #[derive(Serialize)]
    struct Item<'a> {
        ns: &'a str,
        name: &'a str,
        from: &'a Option<String>,
        to: &'a Option<String>,
        verdict: &'a str,
        blockers: Vec<&'a str>,
    }
    let rows: Vec<Item> = items
        .iter()
        .map(|i| Item {
            ns: &i.namespace,
            name: &i.name,
            from: &i.source_node,
            to: &i.target_node,
            verdict: &i.verdict,
            blockers: i.blockers.iter().map(|b| b.code.as_str()).collect(),
        })
        .collect();
    let canonical = serde_json::to_string(&(strategy, concurrency, rows)).unwrap_or_default();
    hex::encode(Sha256::digest(canonical.as_bytes()))
}

// ── The stored run ─────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Pending,
    Running,
    Succeeded,
    Failed,
    /// Blocked in the plan; never attempted.
    Skipped,
    /// Not started because the batch was aborted.
    Aborted,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    Running,
    Completed,
    CompletedWithFailures,
    Aborted,
}

/// What an operator needs to put a Machine back where it was. Nothing runs it automatically.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Rollback {
    pub machine: String,
    /// The node the Machine ran on before this batch.
    pub migrate_back_to: String,
    pub moved_to: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub namespace: String,
    pub name: String,
    pub source_node: Option<String>,
    pub target_node: Option<String>,
    pub state: ItemState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Set once a migration was started for it (also when it then failed: the outcome may be
    /// ambiguous, and this says where it started).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback: Option<Rollback>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    pub id: String,
    pub created_at: String,
    pub created_by: String,
    pub plan_hash: String,
    pub strategy: String,
    pub concurrency: usize,
    pub status: BatchStatus,
    #[serde(default)]
    pub abort_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// What was selected, for the record.
    pub request: PlanRequest,
    pub items: Vec<Item>,
    pub verified: String,
    pub note: String,
    /// Store bookkeeping (ConfigMap resourceVersion); not part of the record.
    #[serde(skip)]
    pub version: Option<String>,
}

impl Batch {
    pub fn count(&self, s: ItemState) -> usize {
        self.items.iter().filter(|i| i.state == s).count()
    }
}

pub trait BatchStore: Send + Sync {
    fn create(&self, b: &Batch) -> impl Future<Output = Result<(), StoreError>> + Send;
    fn get(&self, id: &str) -> impl Future<Output = Result<Batch, StoreError>> + Send;
    /// Newest first.
    fn list(&self) -> impl Future<Output = Result<Vec<Batch>, StoreError>> + Send;
    /// Fails with `Conflict` when the record changed since it was read.
    fn save(&self, b: &Batch) -> impl Future<Output = Result<(), StoreError>> + Send;
}

fn stamp(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Confirm a plan and start the run. The Machines are re-read here: if the plan no longer
/// hashes to `req.plan_hash`, nothing starts (`Stale`).
pub async fn create<C: Cluster, S: BatchStore>(
    cluster: &C,
    store: &S,
    req: &PlanRequest,
    by: &str,
    now: DateTime<Utc>,
) -> Result<Batch, FleetError> {
    let given = req
        .plan_hash
        .as_deref()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| {
            FleetError::Invalid(
                "plan_hash is required: run the dry run first and pass its plan_hash".into(),
            )
        })?;
    let snap = cluster.snapshot().await.map_err(FleetError::Cluster)?;
    let current = plan(req, &snap)?;
    if current.plan_hash != given {
        return Err(FleetError::Stale(Box::new(current)));
    }
    if current.summary.ok == 0 {
        return Err(FleetError::Nothing(Box::new(current)));
    }
    if let Some(running) = store
        .list()
        .await?
        .into_iter()
        .find(|b| b.status == BatchStatus::Running)
    {
        return Err(FleetError::Active(format!(
            "batch {} is still running; wait for it or abort it first",
            running.id
        )));
    }
    let items = current
        .items
        .iter()
        .map(|i| Item {
            namespace: i.namespace.clone(),
            name: i.name.clone(),
            source_node: i.source_node.clone(),
            target_node: i.target_node.clone(),
            state: if i.ok() {
                ItemState::Pending
            } else {
                ItemState::Skipped
            },
            migration: None,
            message: (!i.ok()).then(|| {
                i.blockers
                    .iter()
                    .map(|b| b.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            }),
            started_at: None,
            finished_at: None,
            rollback: None,
        })
        .collect();
    let mut stored_req = req.clone();
    stored_req.plan_hash = None;
    let batch = Batch {
        id: format!(
            "mb-{}-{}",
            now.format("%Y%m%d%H%M%S"),
            &current.plan_hash[..6]
        ),
        created_at: stamp(now),
        created_by: by.to_string(),
        plan_hash: current.plan_hash,
        strategy: current.strategy,
        concurrency: current.concurrency,
        status: BatchStatus::Running,
        abort_requested: false,
        finished_at: None,
        request: stored_req,
        items,
        verified: VERIFIED.into(),
        note: NOTE.into(),
        version: None,
    };
    store.create(&batch).await?;
    Ok(batch)
}

fn finish_if_done(b: &mut Batch, now: DateTime<Utc>) {
    if b.status != BatchStatus::Running
        || b.items
            .iter()
            .any(|i| matches!(i.state, ItemState::Pending | ItemState::Running))
    {
        return;
    }
    b.status = if b.abort_requested {
        BatchStatus::Aborted
    } else if b.count(ItemState::Failed) > 0 {
        BatchStatus::CompletedWithFailures
    } else {
        BatchStatus::Completed
    };
    b.finished_at = Some(stamp(now));
}

/// Stop starting new migrations; the ones already running finish by themselves.
pub async fn abort<S: BatchStore>(
    store: &S,
    id: &str,
    now: DateTime<Utc>,
) -> Result<Batch, FleetError> {
    let mut b = store.get(id).await?;
    if b.status != BatchStatus::Running {
        return Err(FleetError::Finished(format!(
            "batch {id} is already {}",
            serde_json::to_value(b.status)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default()
        )));
    }
    b.abort_requested = true;
    for i in b.items.iter_mut().filter(|i| i.state == ItemState::Pending) {
        i.state = ItemState::Aborted;
        i.message = Some("not started: the batch was aborted".into());
    }
    finish_if_done(&mut b, now);
    store.save(&b).await?;
    Ok(b)
}

fn rollback_for(i: &Item, target: &str) -> Option<Rollback> {
    let from = i.source_node.clone()?;
    Some(Rollback {
        machine: format!("{}/{}", i.namespace, i.name),
        command: format!(
            "veyron migrate {} --namespace {} --target-node {}",
            i.name, i.namespace, from
        ),
        migrate_back_to: from,
        moved_to: target.to_string(),
    })
}

/// One step of a running batch. Idempotent: call it as often as you like.
///
/// 1. record how running migrations ended;
/// 2. adopt a migration this batch started but did not get to record (a crash between the
///    create and the save), so no Machine is migrated twice;
/// 3. unless aborted, start more up to the concurrency limit, after re-checking each Machine;
/// 4. close the batch when nothing is pending or running.
pub async fn advance<C: Cluster, S: BatchStore>(
    cluster: &C,
    store: &S,
    id: &str,
    now: DateTime<Utc>,
) -> Result<Batch, FleetError> {
    let mut b = store.get(id).await?;
    if b.status != BatchStatus::Running {
        return Ok(b);
    }
    let snap = cluster.snapshot().await.map_err(FleetError::Cluster)?;
    let began = DateTime::parse_from_rfc3339(&b.created_at)
        .map(|t| t.with_timezone(&Utc))
        .ok();
    let by_name: HashMap<(&str, &str), &MigInfo> = snap
        .migrations
        .iter()
        .map(|m| ((m.namespace.as_str(), m.name.as_str()), m))
        .collect();

    for i in b.items.iter_mut() {
        match i.state {
            ItemState::Running => {
                let found = i
                    .migration
                    .as_deref()
                    .and_then(|n| by_name.get(&(i.namespace.as_str(), n)));
                match found {
                    None => {
                        i.state = ItemState::Failed;
                        i.finished_at = Some(stamp(now));
                        i.message = Some("the MachineMigration no longer exists".into());
                    }
                    Some(m) => match migration_outcome(m.phase.as_deref()) {
                        MigrationOutcome::Active => i.message = m.message.clone(),
                        MigrationOutcome::Succeeded => {
                            i.state = ItemState::Succeeded;
                            i.finished_at = Some(stamp(now));
                            i.message = m.message.clone();
                        }
                        MigrationOutcome::Failed => {
                            i.state = ItemState::Failed;
                            i.finished_at = Some(stamp(now));
                            i.message = Some(
                                m.message
                                    .clone()
                                    .or_else(|| m.phase.clone())
                                    .unwrap_or_else(|| "migration failed".into()),
                            );
                        }
                    },
                }
            }
            ItemState::Pending => {
                // A migration of ours that was created but never recorded.
                if let (Some(active), Some(began)) = (snap.active_for(&i.namespace, &i.name), began)
                    && active.created.is_some_and(|c| c >= began)
                {
                    i.state = ItemState::Running;
                    i.migration = Some(active.name.clone());
                    i.started_at = Some(stamp(now));
                    if let Some(t) = i.target_node.clone() {
                        i.rollback = rollback_for(i, &t);
                    }
                }
            }
            _ => {}
        }
    }

    if b.abort_requested {
        for i in b.items.iter_mut().filter(|i| i.state == ItemState::Pending) {
            i.state = ItemState::Aborted;
            i.message = Some("not started: the batch was aborted".into());
        }
    } else {
        let mut slots = b.concurrency.saturating_sub(b.count(ItemState::Running));
        let strategy = b.strategy.clone();
        for i in b.items.iter_mut() {
            if slots == 0 {
                break;
            }
            if i.state != ItemState::Pending {
                continue;
            }
            let fail = |i: &mut Item, why: String| {
                i.state = ItemState::Failed;
                i.finished_at = Some(stamp(now));
                i.message = Some(why);
            };
            let Some(m) = snap.machine(&i.namespace, &i.name) else {
                fail(i, "the Machine no longer exists".into());
                continue;
            };
            if m.node != i.source_node {
                fail(
                    i,
                    format!(
                        "the Machine moved from {} to {}; not migrating it",
                        i.source_node.as_deref().unwrap_or("?"),
                        m.node.as_deref().unwrap_or("?")
                    ),
                );
                continue;
            }
            let blockers = machine_blockers(m, &strategy, &snap);
            if let Some(first) = blockers.first() {
                fail(i, format!("no longer eligible: {}", first.message));
                continue;
            }
            let Some(target) = i.target_node.clone() else {
                fail(i, "the plan has no target node".into());
                continue;
            };
            match cluster
                .start(&i.namespace, &i.name, &target, &strategy)
                .await
            {
                Ok(mig) => {
                    i.state = ItemState::Running;
                    i.migration = Some(mig);
                    i.started_at = Some(stamp(now));
                    i.rollback = rollback_for(i, &target);
                    slots -= 1;
                }
                Err(why) => fail(i, why),
            }
        }
    }
    finish_if_done(&mut b, now);
    store.save(&b).await?;
    Ok(b)
}

/// Advance every running batch. Used by the worker after a restart as well as on its timer.
pub async fn advance_all<C: Cluster, S: BatchStore>(cluster: &C, store: &S, now: DateTime<Utc>) {
    let Ok(all) = store.list().await else { return };
    for b in all.into_iter().filter(|b| b.status == BatchStatus::Running) {
        match advance(cluster, store, &b.id, now).await {
            Ok(_) | Err(FleetError::Store(StoreError::Conflict(_))) => {}
            Err(e) => log::warn!("batch migration {}: {e}", b.id),
        }
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeCluster {
        pub snap: Mutex<Snapshot>,
        pub started: Mutex<Vec<(String, String)>>,
        pub refuse: Mutex<Vec<String>>,
    }

    impl Cluster for FakeCluster {
        async fn snapshot(&self) -> Result<Snapshot, String> {
            Ok(self.snap.lock().unwrap().clone())
        }
        async fn start(
            &self,
            ns: &str,
            name: &str,
            target: &str,
            _s: &str,
        ) -> Result<String, String> {
            if self.refuse.lock().unwrap().iter().any(|n| n == name) {
                return Err(format!("Kairon refused {name}"));
            }
            let mig = format!("{name}-mig-1");
            self.started
                .lock()
                .unwrap()
                .push((name.into(), target.into()));
            self.snap.lock().unwrap().migrations.push(MigInfo {
                namespace: ns.into(),
                machine: name.into(),
                name: mig.clone(),
                phase: Some("Running".into()),
                message: None,
                created: Some(Utc::now() + chrono::Duration::seconds(5)),
            });
            Ok(mig)
        }
    }

    #[derive(Default)]
    pub struct MemStore {
        pub rows: Mutex<BTreeMap<String, (Batch, u32)>>,
        /// Fail the next save with a conflict (simulates a concurrent writer).
        pub conflict_next: Mutex<bool>,
    }

    impl BatchStore for MemStore {
        async fn create(&self, b: &Batch) -> Result<(), StoreError> {
            let mut rows = self.rows.lock().unwrap();
            if rows.contains_key(&b.id) {
                return Err(StoreError::Conflict("exists".into()));
            }
            let mut c = b.clone();
            c.version = Some("1".into());
            rows.insert(b.id.clone(), (c, 1));
            Ok(())
        }
        async fn get(&self, id: &str) -> Result<Batch, StoreError> {
            self.rows
                .lock()
                .unwrap()
                .get(id)
                .map(|(b, v)| {
                    let mut b = b.clone();
                    b.version = Some(v.to_string());
                    b
                })
                .ok_or_else(|| StoreError::NotFound(format!("batch {id} not found")))
        }
        async fn list(&self) -> Result<Vec<Batch>, StoreError> {
            let mut all: Vec<Batch> = self
                .rows
                .lock()
                .unwrap()
                .values()
                .map(|(b, _)| b.clone())
                .collect();
            all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
            Ok(all)
        }
        async fn save(&self, b: &Batch) -> Result<(), StoreError> {
            if std::mem::take(&mut *self.conflict_next.lock().unwrap()) {
                return Err(StoreError::Conflict("changed".into()));
            }
            let mut rows = self.rows.lock().unwrap();
            let slot = rows
                .get_mut(&b.id)
                .ok_or_else(|| StoreError::NotFound("gone".into()))?;
            if b.version.as_deref() != Some(&slot.1.to_string()) {
                return Err(StoreError::Conflict("changed".into()));
            }
            slot.1 += 1;
            slot.0 = b.clone();
            Ok(())
        }
    }

    pub fn node(name: &str, alloc: u64, used: u64) -> NodeCap {
        NodeCap {
            name: name.into(),
            schedulable: true,
            ready: true,
            in_maintenance: false,
            mem_allocatable_mib: alloc,
            mem_used_mib: used,
            mem_reserved_mib: 0,
        }
    }

    pub fn vm(name: &str, node: &str, mem: u64) -> MachineInfo {
        MachineInfo {
            namespace: "ns".into(),
            name: name.into(),
            labels: [("tier".to_string(), "web".to_string())].into(),
            node: Some(node.into()),
            memory_mib: mem,
            running: true,
            phase: "Running".into(),
            ..Default::default()
        }
    }

    pub fn two_nodes(vms: Vec<MachineInfo>) -> Snapshot {
        Snapshot {
            machines: vms,
            nodes: vec![node("n1", 16000, 4000), node("n2", 16000, 1000)],
            migrations: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    fn req(machines: &[&str]) -> PlanRequest {
        PlanRequest {
            machines: machines.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn plan_checks_each_machine_against_the_guard_and_capacity() {
        let mut gpu = vm("gpu", "n1", 1024);
        gpu.passthrough = true;
        let mut off = vm("off", "n1", 1024);
        off.running = false;
        off.phase = "Stopped".into();
        let big = vm("big", "n1", 14000);
        let snap = two_nodes(vec![vm("web", "n1", 2048), gpu, off, big]);
        let p = plan(
            &req(&["ns/web", "ns/gpu", "ns/off", "ns/big", "ns/ghost"]),
            &snap,
        )
        .unwrap();
        let by = |n: &str| p.items.iter().find(|i| i.name == n).unwrap();
        assert_eq!(by("web").verdict, "ok");
        assert_eq!(by("web").target_node.as_deref(), Some("n2"));
        assert_eq!(by("gpu").blockers[0].code, "DEVICE_CLAIMS_NOT_MIGRATABLE");
        assert_eq!(by("off").blockers[0].code, "NOT_RUNNING");
        assert_eq!(by("big").blockers[0].code, "NO_CAPACITY");
        assert_eq!(by("ghost").blockers[0].code, "MACHINE_NOT_FOUND");
        assert_eq!((p.summary.ok, p.summary.blocked), (1, 4));
        assert_eq!(p.verified, "mock-only");
        assert!(p.dry_run);
    }

    #[test]
    fn passthrough_machine_may_cold_move() {
        let mut gpu = vm("gpu", "n1", 1024);
        gpu.passthrough = true;
        let snap = two_nodes(vec![gpu]);
        let mut r = req(&["ns/gpu"]);
        r.strategy = Some("cold".into());
        assert_eq!(plan(&r, &snap).unwrap().items[0].verdict, "ok");
    }

    #[test]
    fn capacity_is_claimed_across_the_plan() {
        // n2 has 15000 free, 90% usable = 13500: two 7000 MiB Machines do not both fit.
        let snap = two_nodes(vec![vm("a", "n1", 7000), vm("b", "n1", 7000)]);
        let mut r = req(&["ns/a", "ns/b"]);
        r.target_node = Some("n2".into());
        let p = plan(&r, &snap).unwrap();
        assert_eq!(p.summary.ok, 1);
        assert!(
            p.items
                .iter()
                .any(|i| i.blockers.iter().any(|b| b.code == "TARGET_UNAVAILABLE"))
        );
    }

    #[test]
    fn selection_by_labels_and_node_and_bad_input_refused() {
        let mut other = vm("db", "n2", 512);
        other.labels.clear();
        let snap = two_nodes(vec![vm("web", "n1", 512), other]);
        let r = PlanRequest {
            labels: [("tier".to_string(), "web".to_string())].into(),
            source_node: Some("n1".into()),
            ..Default::default()
        };
        let p = plan(&r, &snap).unwrap();
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].name, "web");

        for bad in [
            PlanRequest::default(),
            PlanRequest {
                strategy: Some("storage".into()),
                ..req(&["ns/a"])
            },
            PlanRequest {
                concurrency: Some(0),
                ..req(&["ns/a"])
            },
            PlanRequest {
                concurrency: Some(6),
                ..req(&["ns/a"])
            },
            PlanRequest {
                source_node: Some("n1".into()),
                ..req(&["ns/a"])
            },
            req(&["noslash"]),
            PlanRequest {
                target_node: Some("nope".into()),
                ..req(&["ns/a"])
            },
        ] {
            assert!(
                matches!(plan(&bad, &snap), Err(FleetError::Invalid(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn plan_hash_is_stable_and_changes_with_the_fleet() {
        let snap = two_nodes(vec![vm("a", "n1", 512), vm("b", "n1", 512)]);
        let r = req(&["ns/a", "ns/b"]);
        let h1 = plan(&r, &snap).unwrap().plan_hash;
        assert_eq!(h1, plan(&r, &snap).unwrap().plan_hash);
        let mut moved = snap.clone();
        moved.machines[0].node = Some("n2".into());
        assert_ne!(h1, plan(&r, &moved).unwrap().plan_hash);
        let mut c = r.clone();
        c.concurrency = Some(3);
        assert_ne!(h1, plan(&c, &snap).unwrap().plan_hash);
    }

    async fn confirmed(c: &FakeCluster, s: &MemStore, r: &PlanRequest) -> Batch {
        let snap = c.snapshot().await.unwrap();
        let mut r = r.clone();
        r.plan_hash = Some(plan(&r, &snap).unwrap().plan_hash);
        create(c, s, &r, "admin", Utc::now()).await.unwrap()
    }

    #[tokio::test]
    async fn run_requires_the_plan_hash_and_refuses_a_changed_fleet() {
        let c = FakeCluster::default();
        *c.snap.lock().unwrap() = two_nodes(vec![vm("a", "n1", 512), vm("b", "n1", 512)]);
        let s = MemStore::default();
        let r = req(&["ns/a", "ns/b"]);
        assert!(matches!(
            create(&c, &s, &r, "x", Utc::now()).await,
            Err(FleetError::Invalid(_))
        ));
        let mut stale = r.clone();
        stale.plan_hash = Some("deadbeef".into());
        match create(&c, &s, &stale, "x", Utc::now()).await {
            Err(FleetError::Stale(p)) => assert_eq!(p.items.len(), 2),
            other => panic!("{other:?}"),
        }
        assert!(s.rows.lock().unwrap().is_empty());
        assert!(c.started.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn nothing_to_do_and_second_active_batch_are_refused() {
        let c = FakeCluster::default();
        let mut off = vm("a", "n1", 512);
        off.running = false;
        *c.snap.lock().unwrap() = two_nodes(vec![off, vm("b", "n1", 512)]);
        let s = MemStore::default();
        let mut r = req(&["ns/a"]);
        r.plan_hash = Some(plan(&r, &c.snapshot().await.unwrap()).unwrap().plan_hash);
        assert!(matches!(
            create(&c, &s, &r, "x", Utc::now()).await,
            Err(FleetError::Nothing(_))
        ));
        confirmed(&c, &s, &req(&["ns/b"])).await;
        let mut again = req(&["ns/b"]);
        again.plan_hash = Some(
            plan(&again, &c.snapshot().await.unwrap())
                .unwrap()
                .plan_hash,
        );
        assert!(matches!(
            create(&c, &s, &again, "x", Utc::now()).await,
            Err(FleetError::Active(_))
        ));
    }

    fn finish_all(c: &FakeCluster, phase: &str) {
        for m in c.snap.lock().unwrap().migrations.iter_mut() {
            m.phase = Some(phase.into());
        }
    }

    #[tokio::test]
    async fn concurrency_limit_is_respected_and_the_batch_completes() {
        let c = FakeCluster::default();
        *c.snap.lock().unwrap() =
            two_nodes((0..5).map(|i| vm(&format!("vm{i}"), "n1", 256)).collect());
        let s = MemStore::default();
        let r = PlanRequest {
            labels: [("tier".to_string(), "web".to_string())].into(),
            concurrency: Some(2),
            ..Default::default()
        };
        let b = confirmed(&c, &s, &r).await;
        let id = b.id.clone();
        let b = advance(&c, &s, &id, Utc::now()).await.unwrap();
        assert_eq!(b.count(ItemState::Running), 2);
        assert_eq!(b.count(ItemState::Pending), 3);
        // Nothing finishes: no more start.
        let b = advance(&c, &s, &id, Utc::now()).await.unwrap();
        assert_eq!(b.count(ItemState::Running), 2);
        assert_eq!(c.started.lock().unwrap().len(), 2);
        // Machines moved by the (fake) controller: the batch keeps going.
        for _ in 0..6 {
            finish_all(&c, "Succeeded");
            // A succeeded migration moves the Machine; not needed for the fake.
            advance(&c, &s, &id, Utc::now()).await.unwrap();
        }
        let b = s.get(&id).await.unwrap();
        assert_eq!(b.status, BatchStatus::Completed);
        assert_eq!(b.count(ItemState::Succeeded), 5);
        assert_eq!(c.started.lock().unwrap().len(), 5);
        assert!(b.finished_at.is_some());
    }

    #[tokio::test]
    async fn abort_stops_new_starts_and_lets_running_finish() {
        let c = FakeCluster::default();
        *c.snap.lock().unwrap() =
            two_nodes((0..4).map(|i| vm(&format!("vm{i}"), "n1", 256)).collect());
        let s = MemStore::default();
        let b = confirmed(
            &c,
            &s,
            &PlanRequest {
                source_node: Some("n1".into()),
                concurrency: Some(1),
                ..Default::default()
            },
        )
        .await;
        advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        let a = abort(&s, &b.id, Utc::now()).await.unwrap();
        assert!(a.abort_requested);
        assert_eq!(a.status, BatchStatus::Running, "one is still running");
        assert_eq!(a.count(ItemState::Aborted), 3);
        finish_all(&c, "Succeeded");
        let done = advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        assert_eq!(done.status, BatchStatus::Aborted);
        assert_eq!(done.count(ItemState::Succeeded), 1);
        assert_eq!(c.started.lock().unwrap().len(), 1);
        assert!(matches!(
            abort(&s, &b.id, Utc::now()).await,
            Err(FleetError::Finished(_))
        ));
        assert!(matches!(
            abort(&s, "mb-none", Utc::now()).await,
            Err(FleetError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn rollback_record_names_the_source_node() {
        let c = FakeCluster::default();
        *c.snap.lock().unwrap() = two_nodes(vec![vm("a", "n1", 256)]);
        let s = MemStore::default();
        let b = confirmed(&c, &s, &req(&["ns/a"])).await;
        let b = advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        let rb = b.items[0].rollback.clone().unwrap();
        assert_eq!(rb.migrate_back_to, "n1");
        assert_eq!(rb.moved_to, "n2");
        assert_eq!(
            rb.command,
            "veyron migrate a --namespace ns --target-node n1"
        );
    }

    #[tokio::test]
    async fn a_refused_start_fails_that_item_and_the_batch_continues() {
        let c = FakeCluster::default();
        *c.snap.lock().unwrap() = two_nodes(vec![vm("a", "n1", 256), vm("b", "n1", 256)]);
        c.refuse.lock().unwrap().push("a".into());
        let s = MemStore::default();
        let b = confirmed(&c, &s, &req(&["ns/a", "ns/b"])).await;
        advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        finish_all(&c, "Succeeded");
        let b = advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        assert_eq!(b.status, BatchStatus::CompletedWithFailures);
        assert_eq!(b.items[0].state, ItemState::Failed);
        assert!(b.items[0].message.as_deref().unwrap().contains("refused"));
        assert!(b.items[0].rollback.is_none());
        assert_eq!(b.items[1].state, ItemState::Succeeded);
    }

    #[tokio::test]
    async fn failed_migration_is_recorded_with_kairons_reason() {
        let c = FakeCluster::default();
        *c.snap.lock().unwrap() = two_nodes(vec![vm("a", "n1", 256)]);
        let s = MemStore::default();
        let b = confirmed(&c, &s, &req(&["ns/a"])).await;
        advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        for m in c.snap.lock().unwrap().migrations.iter_mut() {
            m.phase = Some("Failed".into());
            m.message = Some("destination unreachable".into());
        }
        let b = advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        assert_eq!(b.items[0].state, ItemState::Failed);
        assert_eq!(
            b.items[0].message.as_deref(),
            Some("destination unreachable")
        );
        assert!(
            b.items[0].rollback.is_some(),
            "an ambiguous outcome keeps its record"
        );
    }

    #[tokio::test]
    async fn a_restart_resumes_without_migrating_anything_twice() {
        let c = FakeCluster::default();
        *c.snap.lock().unwrap() = two_nodes(vec![vm("a", "n1", 256), vm("b", "n1", 256)]);
        let s = MemStore::default();
        let b = confirmed(&c, &s, &req(&["ns/a", "ns/b"])).await;
        // Crash between starting a migration and saving the record.
        *s.conflict_next.lock().unwrap() = true;
        assert!(advance(&c, &s, &b.id, Utc::now()).await.is_err());
        assert_eq!(c.started.lock().unwrap().len(), 2);
        assert_eq!(s.get(&b.id).await.unwrap().count(ItemState::Pending), 2);
        // The restarted worker: adopts the two, starts nothing new.
        let b2 = advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        assert_eq!(b2.count(ItemState::Running), 2);
        assert_eq!(c.started.lock().unwrap().len(), 2);
        finish_all(&c, "Succeeded");
        advance_all(&c, &s, Utc::now()).await;
        assert_eq!(s.get(&b.id).await.unwrap().status, BatchStatus::Completed);
    }

    #[tokio::test]
    async fn a_machine_that_moved_or_broke_since_the_plan_is_not_migrated() {
        let c = FakeCluster::default();
        *c.snap.lock().unwrap() = two_nodes(vec![vm("a", "n1", 256), vm("b", "n1", 256)]);
        let s = MemStore::default();
        let b = confirmed(
            &c,
            &s,
            &PlanRequest {
                concurrency: Some(2),
                ..req(&["ns/a", "ns/b"])
            },
        )
        .await;
        {
            let mut snap = c.snap.lock().unwrap();
            snap.machines[0].node = Some("n2".into());
            snap.machines[1].passthrough = true;
        }
        let b = advance(&c, &s, &b.id, Utc::now()).await.unwrap();
        assert_eq!(b.count(ItemState::Failed), 2);
        assert!(c.started.lock().unwrap().is_empty());
        assert_eq!(b.status, BatchStatus::CompletedWithFailures);
    }
}
