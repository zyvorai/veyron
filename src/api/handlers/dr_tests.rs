// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! DR restore tests: restore the newest backup of each machine in a plan into a throwaway copy,
//! measure how long it takes to be ready, and delete the copy.
//!
//! * `POST /dr/plans/:name/test` : a dry run unless `"dryRun": false`; a real run also needs
//!   `"confirm": "<plan name>"` and an Admin. It answers 202 with the run, which carries on in the
//!   background (one machine at a time).
//! * `GET /dr/plans/:name/runs` : the recorded runs, newest first.
//!
//! How one machine is tested (Kairon restores a backup's disks into an **existing, Halted** machine, so
//! the test makes one):
//!
//! 1. Create `drtest-<plan>-<n>`, a copy of the source's spec pinned to the same node, with a new MAC and
//!    no port forwards, labelled `veyron.io/dr-test`. Wait for it to be Running, then Halt it.
//!    (`prepareSeconds`: shown, **not** part of the measured RTO.)
//! 2. Create a `MachineBackupRestore` of the newest successful backup targeting the copy and wait for it.
//!    (`restoreSeconds`)
//! 3. Power the copy on and wait until it is ready: phase Running, and a guest IP when the source
//!    reports one. (`startSeconds`)
//! 4. `measuredRtoSeconds` = restore + start. Then the restore object and the copy are deleted and the
//!    deletion is checked.
//!
//! The live machine and its backup are only read. A machine is refused (with the reason) when a copy
//! could not be isolated or Kairon cannot restore its backup this way: boot-from-volume machines,
//! data disks or device claims (a copy would share them), non-user-mode networking (the copy would
//! share the live machine's network), a non-FluxVM backend, a backup stored on another node, or
//! sandbox machines. Only copies this run created, recognised by label and name prefix, are deleted.
//! Leftover copies from an interrupted run are listed and block the next test until removed.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use super::dr_plans::{BackupIn, DrPlan, TestIn};
use crate::kairon::Machine;

pub const RUN_TYPE_VALUE: &str = "dr-run";
pub const PLAN_LABEL: &str = "veyron.io/dr-plan";
pub const TEST_LABEL: &str = "veyron.io/dr-test";
pub const SOURCE_ANNOTATION: &str = "veyron.io/dr-test-source";
pub const COPY_PREFIX: &str = "drtest-";
pub const KEEP_RUNS: usize = 20;
/// A run still `running` after this long was interrupted (its process went away).
pub const STALE_RUN_HOURS: i64 = 6;
pub const DEFAULT_TIMEOUT_SECONDS: u64 = 1800;
pub const MAX_TIMEOUT_SECONDS: u64 = 7200;
const CLEANUP_WAIT: Duration = Duration::from_secs(120);

pub const MEASURED_NOTE: &str = "measuredRtoSeconds is the real time from asking Kairon to restore the backup until the copy was ready (restore plus start). It excludes creating the empty copy (prepareSeconds) and any time a person would take to decide and act. It is one measurement on this cluster, not a guarantee.";

// ------------------------------------------------------------------ records

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct MachineRun {
    pub machine: String,
    /// `pending`, `running`, `passed`, `failed` or `refused`.
    pub outcome: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub backup: Option<String>,
    #[serde(default)]
    pub copy: Option<String>,
    #[serde(default)]
    pub prepare_seconds: Option<f64>,
    #[serde(default)]
    pub restore_seconds: Option<f64>,
    #[serde(default)]
    pub start_seconds: Option<f64>,
    #[serde(default)]
    pub measured_rto_seconds: Option<f64>,
    #[serde(default)]
    pub ready_basis: String,
    /// `deleted`, `failed` or `not-needed`.
    #[serde(default)]
    pub cleanup: String,
    #[serde(default)]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub plan: String,
    /// `running`, `completed` or `interrupted`.
    pub status: String,
    pub actor: String,
    pub started_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
    pub machines: Vec<MachineRun>,
    #[serde(default)]
    pub total_seconds: Option<f64>,
    /// Copies that could not be deleted, by name.
    #[serde(default)]
    pub leftovers: Vec<String>,
    pub note: String,
}

impl Run {
    /// `running` for longer than [`STALE_RUN_HOURS`] reads as `interrupted`.
    pub fn effective_status(&self, now: DateTime<Utc>) -> String {
        if self.status == "running"
            && DateTime::parse_from_rfc3339(&self.started_at)
                .map(|t| (now - t.with_timezone(&Utc)).num_hours() >= STALE_RUN_HOURS)
                .unwrap_or(false)
        {
            "interrupted".into()
        } else {
            self.status.clone()
        }
    }
}

/// Per-machine results of the recorded runs, for the readiness check.
pub fn test_results(runs: &[Run]) -> Vec<TestIn> {
    runs.iter()
        .flat_map(|r| {
            r.machines.iter().filter_map(move |m| {
                let passed = match m.outcome.as_str() {
                    "passed" => true,
                    "failed" => false,
                    _ => return None,
                };
                let at = m.finished_at.as_deref().or(r.finished_at.as_deref())?;
                Some(TestIn {
                    run: r.id.clone(),
                    machine: m.machine.clone(),
                    at: DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Utc),
                    passed,
                    measured_seconds: if passed { m.measured_rto_seconds } else { None },
                })
            })
        })
        .collect()
}

// ------------------------------------------------------------------ planning (pure)

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanLine {
    pub machine: String,
    pub backup: Option<String>,
    pub backup_at: Option<String>,
    pub node: Option<String>,
    pub copy: Option<String>,
    /// `will_test` or `refused`.
    pub verdict: &'static str,
    pub reason: String,
}

fn normalized_backend(m: &Machine) -> String {
    m.backend()
        .unwrap_or("")
        .to_ascii_lowercase()
        .replace(['-', '_'], "")
}

/// Why this machine's newest backup cannot be restore-tested as a throwaway copy.
pub fn refusal(m: &Machine, b: Option<&BackupIn>) -> Option<String> {
    let Some(b) = b else {
        return Some("No successful backup to restore".into());
    };
    if let Some(why) = crate::api::kairon_ops::backup_refusal(m) {
        return Some(why.replace(" (conflict)", ""));
    }
    if m.spec.sandbox.is_some() {
        return Some("Sandbox machines are not restored from backups".into());
    }
    if !matches!(normalized_backend(m).as_str(), "fluxvm" | "flux") {
        return Some(format!(
            "Kairon restores disk backups through FluxVM; this machine's backend is {}",
            m.backend().unwrap_or("not reported")
        ));
    }
    if !m.spec.device_claims.is_empty() {
        return Some(
            "The machine has device claims (passthrough hardware); a copy would need the same device"
                .into(),
        );
    }
    if !m.spec.disks.is_empty() {
        return Some(
            "The machine has attached data disks; a copy would share them with the live machine"
                .into(),
        );
    }
    if let Some(n) = &m.spec.network {
        if n.mode.as_deref().is_some_and(|x| x != "user") {
            return Some(format!(
                "The machine uses {} networking; a copy would join the live machine's network (only user-mode networking is isolated)",
                n.mode.as_deref().unwrap_or("")
            ));
        }
        if !n.extra_interfaces.is_empty() {
            return Some(
                "The machine has extra network interfaces; a copy would join the same networks"
                    .into(),
            );
        }
    }
    if let Some(on) = b.stored_on.as_deref().and_then(|s| s.strip_prefix("Node "))
        && Some(on) != m.node()
    {
        return Some(format!(
            "The newest backup is stored on node {on} but the machine runs on {}; a local backup restores only on its own node",
            m.node().unwrap_or("no node")
        ));
    }
    None
}

/// What a test would do to each machine of the plan, or why not. `taken` are machine names in use.
pub fn plan_lines(
    plan: &DrPlan,
    members: &[String],
    machines: &[Machine],
    backups: &[BackupIn],
    taken: &HashSet<String>,
    only: Option<&[String]>,
) -> Vec<PlanLine> {
    let mut taken = taken.clone();
    let mut n = 0u32;
    let mut lines = Vec::new();
    let mut names: Vec<&String> = members
        .iter()
        .filter(|m| only.is_none_or(|o| o.iter().any(|x| x == *m)))
        .collect();
    names.sort();
    for name in names {
        let m = machines.iter().find(|m| m.name() == name.as_str());
        let newest = backups
            .iter()
            .filter(|b| &b.machine == name && b.succeeded && b.at.is_some())
            .max_by_key(|b| b.at);
        let why = match m {
            None => Some("The machine does not exist".to_string()),
            Some(m) => refusal(m, newest),
        };
        let copy = if why.is_none() {
            loop {
                n += 1;
                let c = format!("{COPY_PREFIX}{}-{n}", plan.name);
                if !taken.contains(&c) {
                    taken.insert(c.clone());
                    break Some(c);
                }
            }
        } else {
            None
        };
        lines.push(PlanLine {
            machine: name.clone(),
            backup: newest.map(|b| b.name.clone()),
            backup_at: newest.and_then(|b| b.at).map(|t| t.to_rfc3339()),
            node: m.and_then(|m| m.node()).map(str::to_string),
            verdict: if why.is_none() { "will_test" } else { "refused" },
            reason: why.unwrap_or_else(|| {
                "Would restore the newest backup into a throwaway copy, start it, measure, then delete the copy".into()
            }),
            copy,
        });
    }
    lines
}

/// The throwaway copy: the source's spec on the same node, a new identity, nothing published.
pub fn copy_machine(src: &Machine, copy: &str, plan: &str, run: &str) -> Machine {
    let mut spec = src.spec.clone();
    spec.node_name = src.node().map(str::to_string);
    spec.power_state = Some(crate::kairon::POWER_RUNNING.to_string());
    if let Some(n) = spec.network.as_mut() {
        n.mac = None;
        n.forwards.clear();
    }
    spec.lifecycle = None;
    let mut m = Machine::new(copy, spec);
    m.metadata.namespace = Some(src.namespace().to_string());
    m.metadata.labels = Some(BTreeMap::from([
        (TEST_LABEL.to_string(), run.to_string()),
        (PLAN_LABEL.to_string(), plan.to_string()),
        (
            crate::kairon::LABEL_MANAGED_BY.to_string(),
            "veyron".to_string(),
        ),
    ]));
    m.metadata.annotations = Some(BTreeMap::from([(
        SOURCE_ANNOTATION.to_string(),
        src.name().to_string(),
    )]));
    m
}

/// A copy is ours to delete only when it carries this run's label and the name prefix.
pub fn ours(name: &str, labels: &BTreeMap<String, String>, run: &str) -> bool {
    name.starts_with(COPY_PREFIX) && labels.get(TEST_LABEL).is_some_and(|v| v == run)
}

// ------------------------------------------------------------------ the engine (cluster access)

#[derive(Debug, Clone, Default)]
pub struct MachineState {
    pub phase: String,
    pub message: String,
    pub has_ips: bool,
    pub labels: BTreeMap<String, String>,
}

#[allow(async_fn_in_trait)]
pub trait Engine {
    async fn create_copy(&self, m: &Machine) -> Result<(), String>;
    async fn machine(&self, ns: &str, name: &str) -> Result<Option<MachineState>, String>;
    async fn set_power(&self, ns: &str, name: &str, state: &str) -> Result<(), String>;
    async fn create_restore(
        &self,
        ns: &str,
        restore: &str,
        backup: &str,
        machine: &str,
    ) -> Result<(), String>;
    /// `(phase, message)` of the restore, `None` when it does not exist.
    async fn restore_state(
        &self,
        ns: &str,
        restore: &str,
    ) -> Result<Option<(String, String)>, String>;
    async fn delete_restore(&self, ns: &str, restore: &str) -> Result<(), String>;
    async fn delete_machine(&self, ns: &str, name: &str) -> Result<(), String>;
    async fn save_run(&self, run: &Run) -> Result<(), String>;
    async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String);
}

pub struct Ctx {
    pub namespace: String,
    pub plan: String,
    pub run: String,
    pub actor: String,
    pub timeout: Duration,
    pub poll: Duration,
}

/// Polls `f` until it yields a value, an error, or the timeout. `f` returns `Ok(None)` to keep going.
async fn wait_for<T, F, Fut>(
    timeout: Duration,
    poll: Duration,
    mut f: F,
) -> Result<Option<T>, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Option<T>, String>>,
{
    let start = Instant::now();
    loop {
        if let Some(v) = f().await? {
            return Ok(Some(v));
        }
        if start.elapsed() >= timeout {
            return Ok(None);
        }
        tokio::time::sleep(poll).await;
    }
}

fn secs(d: Duration) -> f64 {
    (d.as_secs_f64() * 10.0).round() / 10.0
}

/// Waits for the machine's phase to equal `want` (and, for `Running`, IPs when `ips`).
async fn wait_phase<E: Engine>(
    e: &E,
    c: &Ctx,
    name: &str,
    want: &str,
    ips: bool,
) -> Result<(), String> {
    let last = std::sync::Mutex::new(MachineState::default());
    let last_ref = &last;
    let r = wait_for(c.timeout, c.poll, || async move {
        match e.machine(&c.namespace, name).await? {
            None => Err(format!("{name} disappeared while waiting for {want}")),
            Some(s) => {
                let done = s.phase == want && (!ips || s.has_ips);
                *last_ref.lock().unwrap() = s;
                Ok(done.then_some(()))
            }
        }
    })
    .await?;
    let last = last.into_inner().unwrap();
    match r {
        Some(()) => Ok(()),
        None => Err(format!(
            "Timed out after {} s waiting for {name} to be {want}{}; last phase {}{}",
            c.timeout.as_secs(),
            if ips { " with a guest IP" } else { "" },
            if last.phase.is_empty() {
                "unknown"
            } else {
                &last.phase
            },
            if last.message.is_empty() {
                String::new()
            } else {
                format!(": {}", last.message)
            }
        )),
    }
}

/// Tests one machine end to end and always removes what it created.
pub async fn test_machine<E: Engine>(e: &E, c: &Ctx, line: &PlanLine, src: &Machine) -> MachineRun {
    let copy = line.copy.clone().unwrap_or_default();
    let backup = line.backup.clone().unwrap_or_default();
    let want_ips = !src.guest_ips().is_empty();
    let mut out = MachineRun {
        machine: line.machine.clone(),
        outcome: "running".into(),
        backup: line.backup.clone(),
        copy: Some(copy.clone()),
        ready_basis: if want_ips {
            "Machine phase Running and a guest IP reported".into()
        } else {
            "Machine phase Running (the source reports no guest IP, so none was required)".into()
        },
        cleanup: "not-needed".into(),
        ..Default::default()
    };
    let restore = format!("{copy}-restore");
    let mut created = false;
    let mut restore_made = false;

    let result: Result<(), String> = async {
        // 1. The empty copy, brought to Halted.
        let t0 = Instant::now();
        e.create_copy(&copy_machine(src, &copy, &c.plan, &c.run))
            .await
            .map_err(|x| format!("Could not create the copy {copy}: {x}"))?;
        created = true;
        wait_phase(e, c, &copy, "Running", false).await?;
        e.set_power(&c.namespace, &copy, crate::kairon::POWER_HALTED)
            .await
            .map_err(|x| format!("Could not halt the copy: {x}"))?;
        wait_phase(e, c, &copy, "Halted", false).await?;
        out.prepare_seconds = Some(secs(t0.elapsed()));

        // 2. Restore the newest backup into it.
        let t1 = Instant::now();
        e.create_restore(&c.namespace, &restore, &backup, &copy)
            .await
            .map_err(|x| format!("Could not start the restore of {backup}: {x}"))?;
        restore_made = true;
        let last = std::sync::Mutex::new((String::new(), String::new()));
        let last_ref = &last;
        let (ns, restore_ref) = (c.namespace.as_str(), restore.as_str());
        let done = wait_for(c.timeout, c.poll, || async move {
            match e.restore_state(ns, restore_ref).await? {
                None => Ok(None),
                Some((phase, msg)) => {
                    *last_ref.lock().unwrap() = (phase.clone(), msg);
                    match phase.to_ascii_lowercase().as_str() {
                        "succeeded" => Ok(Some(true)),
                        "failed" => Ok(Some(false)),
                        _ => Ok(None),
                    }
                }
            }
        })
        .await?;
        let last = last.into_inner().unwrap();
        let restore_time = t1.elapsed();
        out.restore_seconds = Some(secs(restore_time));
        match done {
            Some(true) => {}
            Some(false) => {
                return Err(format!(
                    "Kairon reported the restore of {backup} as Failed: {}",
                    last.1
                ));
            }
            None => {
                return Err(format!(
                    "Timed out after {} s waiting for the restore of {backup}; last phase {}{}",
                    c.timeout.as_secs(),
                    if last.0.is_empty() {
                        "unknown"
                    } else {
                        &last.0
                    },
                    if last.1.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", last.1)
                    }
                ));
            }
        }

        // 3. Start it and wait for ready.
        let t2 = Instant::now();
        e.set_power(&c.namespace, &copy, crate::kairon::POWER_RUNNING)
            .await
            .map_err(|x| format!("Could not start the restored copy: {x}"))?;
        wait_phase(e, c, &copy, "Running", want_ips).await?;
        let start_time = t2.elapsed();
        out.start_seconds = Some(secs(start_time));
        out.measured_rto_seconds = Some(secs(restore_time + start_time));
        Ok(())
    }
    .await;

    // Cleanup, whatever happened above.
    let mut problems: Vec<String> = Vec::new();
    if restore_made && let Err(x) = e.delete_restore(&c.namespace, &restore).await {
        problems.push(format!("restore object {restore}: {x}"));
    }
    if created {
        match e.machine(&c.namespace, &copy).await {
            Ok(Some(s)) if ours(&copy, &s.labels, &c.run) => {
                if let Err(x) = e.delete_machine(&c.namespace, &copy).await {
                    problems.push(format!("copy {copy}: {x}"));
                } else {
                    let (ns, copy_ref) = (c.namespace.as_str(), copy.as_str());
                    let gone = wait_for(CLEANUP_WAIT.min(c.timeout.max(Duration::from_secs(1))), c.poll, || async move {
                        Ok(e.machine(ns, copy_ref).await?.is_none().then_some(()))
                    })
                    .await;
                    if !matches!(gone, Ok(Some(()))) {
                        problems.push(format!("copy {copy} is still there after deleting it"));
                    }
                }
            }
            Ok(Some(_)) => problems.push(format!(
                "copy {copy} does not carry this run's label, so it was not deleted"
            )),
            Ok(None) => {}
            Err(x) => problems.push(format!("copy {copy}: {x}")),
        }
        out.cleanup = if problems.is_empty() {
            "deleted"
        } else {
            "failed"
        }
        .into();
    }
    match result {
        Ok(()) => {
            out.outcome = "passed".into();
            out.reason = format!(
                "Restored {backup} and the copy was ready in {} s",
                out.measured_rto_seconds.unwrap_or_default()
            );
        }
        Err(x) => {
            out.outcome = "failed".into();
            out.reason = x;
        }
    }
    if !problems.is_empty() {
        out.reason = format!("{} Cleanup problems: {}", out.reason, problems.join("; "));
    }
    out.finished_at = Some(Utc::now().to_rfc3339());
    out
}

/// A planned job: the line and the source machine it was planned from.
pub struct Job {
    pub line: PlanLine,
    pub source: Machine,
}

/// The run record for a plan, before anything has been done.
pub fn new_run(id: &str, plan: &str, actor: &str, lines: &[PlanLine], now: DateTime<Utc>) -> Run {
    Run {
        id: id.to_string(),
        plan: plan.to_string(),
        status: "running".into(),
        actor: actor.to_string(),
        started_at: now.to_rfc3339(),
        finished_at: None,
        machines: lines
            .iter()
            .map(|l| {
                if l.verdict == "will_test" {
                    MachineRun {
                        machine: l.machine.clone(),
                        outcome: "pending".into(),
                        backup: l.backup.clone(),
                        copy: l.copy.clone(),
                        cleanup: "not-needed".into(),
                        ..Default::default()
                    }
                } else {
                    MachineRun {
                        machine: l.machine.clone(),
                        outcome: "refused".into(),
                        reason: l.reason.clone(),
                        backup: l.backup.clone(),
                        cleanup: "not-needed".into(),
                        ..Default::default()
                    }
                }
            })
            .collect(),
        total_seconds: None,
        leftovers: vec![],
        note: MEASURED_NOTE.into(),
    }
}

/// Runs every job one after another, saving the record as it goes.
pub async fn drive<E: Engine>(e: &E, c: &Ctx, mut run: Run, jobs: Vec<Job>) -> Run {
    let t0 = Instant::now();
    e.audit(
        &c.actor,
        "dr.restore_test",
        "started",
        format!("plan {} run {} ({} machine(s))", c.plan, c.run, jobs.len()),
    )
    .await;
    for job in jobs {
        if let Some(m) = run
            .machines
            .iter_mut()
            .find(|m| m.machine == job.line.machine)
        {
            m.outcome = "running".into();
        }
        if let Err(x) = e.save_run(&run).await {
            log::warn!("dr test: could not save run {}: {x}", run.id);
        }
        let result = test_machine(e, c, &job.line, &job.source).await;
        if result.cleanup == "failed" {
            run.leftovers.extend(result.copy.clone());
        }
        if let Some(m) = run
            .machines
            .iter_mut()
            .find(|m| m.machine == job.line.machine)
        {
            *m = result;
        }
        if let Err(x) = e.save_run(&run).await {
            log::warn!("dr test: could not save run {}: {x}", run.id);
        }
    }
    run.status = "completed".into();
    run.finished_at = Some(Utc::now().to_rfc3339());
    run.total_seconds = Some(secs(t0.elapsed()));
    if let Err(x) = e.save_run(&run).await {
        log::warn!("dr test: could not save run {}: {x}", run.id);
    }
    let passed = run
        .machines
        .iter()
        .filter(|m| m.outcome == "passed")
        .count();
    let failed = run
        .machines
        .iter()
        .filter(|m| m.outcome == "failed")
        .count();
    e.audit(
        &c.actor,
        "dr.restore_test",
        if failed > 0 || !run.leftovers.is_empty() {
            "failed"
        } else {
            "completed"
        },
        format!(
            "plan {} run {}: {passed} passed, {failed} failed{}",
            c.plan,
            c.run,
            if run.leftovers.is_empty() {
                String::new()
            } else {
                format!("; copies left behind: {}", run.leftovers.join(", "))
            }
        ),
    )
    .await;
    run
}

// ------------------------------------------------------------------ cluster implementation

pub use http::{
    KubeEngine, Prepared, TestBody, check_start, check_timeout, context, delete_runs, list_runs,
    prepare, router, start,
};

mod http {
    use super::super::dr_plans::{self, DrError, cluster};
    use super::*;
    use crate::api::auth_context::AuthContext;
    use crate::api::http_server::web::SharedState;
    use crate::kairon::{MachineBackupRestore, MachineBackupRestoreSpec};
    use crate::kube::KubeClient;
    use axum::{
        Extension, Json, Router,
        extract::{Path, State},
        http::StatusCode,
        routing::get,
    };
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, DeleteParams, ListParams, ObjectMeta, Patch, PatchParams, PostParams};
    use serde_json::{Value, json};

    type Reply = (StatusCode, Json<Value>);

    pub fn router() -> Router<SharedState> {
        Router::new()
            .route("/dr/plans/:name/runs", get(runs))
            .route("/dr/plans/:name/test", axum::routing::post(test))
    }

    pub struct KubeEngine {
        pub kube: KubeClient,
        /// Veyron's own namespace: where runs are stored and audited.
        pub veyron_ns: String,
    }

    fn run_cm(plan: &str, id: &str) -> String {
        format!("veyron-drrun-{plan}-{id}")
    }

    impl Engine for KubeEngine {
        async fn create_copy(&self, m: &Machine) -> Result<(), String> {
            Api::<Machine>::namespaced(self.kube.client(), m.namespace())
                .create(&PostParams::default(), m)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }

        async fn machine(&self, ns: &str, name: &str) -> Result<Option<MachineState>, String> {
            Ok(Api::<Machine>::namespaced(self.kube.client(), ns)
                .get_opt(name)
                .await
                .map_err(|e| e.to_string())?
                .map(|m| MachineState {
                    phase: m.phase().to_string(),
                    message: m.message().unwrap_or("").to_string(),
                    has_ips: !m.guest_ips().is_empty(),
                    labels: m.metadata.labels.clone().unwrap_or_default(),
                }))
        }

        async fn set_power(&self, ns: &str, name: &str, state: &str) -> Result<(), String> {
            let patch = json!({ "spec": { "powerState": state } });
            Api::<Machine>::namespaced(self.kube.client(), ns)
                .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }

        async fn create_restore(
            &self,
            ns: &str,
            restore: &str,
            backup: &str,
            machine: &str,
        ) -> Result<(), String> {
            let mut r = MachineBackupRestore::new(
                restore,
                MachineBackupRestoreSpec {
                    backup_name: backup.to_string(),
                    machine_name: Some(machine.to_string()),
                    storage_class_name: None,
                },
            );
            r.metadata.namespace = Some(ns.to_string());
            r.metadata.labels = Some(BTreeMap::from([(
                crate::kairon::LABEL_MANAGED_BY.to_string(),
                "veyron".to_string(),
            )]));
            Api::<MachineBackupRestore>::namespaced(self.kube.client(), ns)
                .create(&PostParams::default(), &r)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }

        async fn restore_state(
            &self,
            ns: &str,
            restore: &str,
        ) -> Result<Option<(String, String)>, String> {
            Ok(
                Api::<MachineBackupRestore>::namespaced(self.kube.client(), ns)
                    .get_opt(restore)
                    .await
                    .map_err(|e| e.to_string())?
                    .map(|r| {
                        let s = r.status.as_ref();
                        (
                            s.and_then(|s| s.phase.clone()).unwrap_or_default(),
                            s.and_then(|s| s.message.clone()).unwrap_or_default(),
                        )
                    }),
            )
        }

        async fn delete_restore(&self, ns: &str, restore: &str) -> Result<(), String> {
            match Api::<MachineBackupRestore>::namespaced(self.kube.client(), ns)
                .delete(restore, &DeleteParams::default())
                .await
            {
                Ok(_) => Ok(()),
                Err(kube::Error::Api(e)) if e.code == 404 => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }

        async fn delete_machine(&self, ns: &str, name: &str) -> Result<(), String> {
            match Api::<Machine>::namespaced(self.kube.client(), ns)
                .delete(name, &DeleteParams::default())
                .await
            {
                Ok(_) => Ok(()),
                Err(kube::Error::Api(e)) if e.code == 404 => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }

        async fn save_run(&self, run: &Run) -> Result<(), String> {
            let cms: Api<ConfigMap> = Api::namespaced(self.kube.client(), &self.veyron_ns);
            let name = run_cm(&run.plan, &run.id);
            let data = BTreeMap::from([(
                "run".to_string(),
                serde_json::to_string(run).map_err(|e| e.to_string())?,
            )]);
            let cm = ConfigMap {
                metadata: ObjectMeta {
                    name: Some(name.clone()),
                    namespace: Some(self.veyron_ns.clone()),
                    labels: Some(BTreeMap::from([
                        (dr_plans::TYPE_LABEL.to_string(), RUN_TYPE_VALUE.to_string()),
                        (PLAN_LABEL.to_string(), run.plan.clone()),
                    ])),
                    ..Default::default()
                },
                data: Some(data.clone()),
                ..Default::default()
            };
            match cms.create(&PostParams::default(), &cm).await {
                Ok(_) => {
                    prune(self.kube.client(), &self.veyron_ns, &run.plan).await;
                    Ok(())
                }
                Err(kube::Error::Api(e)) if e.code == 409 => cms
                    .patch(
                        &name,
                        &PatchParams::default(),
                        &Patch::Merge(&json!({ "data": data })),
                    )
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            }
        }

        async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String) {
            crate::api::kairon_ops::audit(
                &self.kube,
                &self.veyron_ns,
                actor,
                action,
                outcome,
                detail,
            )
            .await;
        }
    }

    /// Keeps the newest [`KEEP_RUNS`] runs of a plan.
    async fn prune(client: kube::Client, ns: &str, plan: &str) {
        let Ok(mut runs) = list_runs(client.clone(), ns, plan).await else {
            return;
        };
        runs.retain(|r| r.status != "running");
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        for old in runs.iter().skip(KEEP_RUNS) {
            let _ = cms
                .delete(&run_cm(&old.plan, &old.id), &DeleteParams::default())
                .await;
        }
    }

    /// Recorded runs of a plan, newest first.
    pub async fn list_runs(client: kube::Client, ns: &str, plan: &str) -> Result<Vec<Run>, String> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        let lp = ListParams::default().labels(&format!(
            "{}={RUN_TYPE_VALUE},{PLAN_LABEL}={plan}",
            dr_plans::TYPE_LABEL
        ));
        let mut out: Vec<Run> = cms
            .list(&lp)
            .await
            .map_err(|e| e.to_string())?
            .items
            .iter()
            .filter_map(|cm| serde_json::from_str(cm.data.as_ref()?.get("run")?).ok())
            .collect();
        out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        Ok(out)
    }

    pub async fn delete_runs(client: kube::Client, ns: &str, plan: &str) {
        let cms: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
        if let Ok(runs) = list_runs(client, ns, plan).await {
            for r in runs {
                let _ = cms
                    .delete(&run_cm(&r.plan, &r.id), &DeleteParams::default())
                    .await;
            }
        }
    }

    /// What a test would do, plus what stands in the way of a real one.
    pub struct Prepared {
        pub plan: DrPlan,
        pub lines: Vec<PlanLine>,
        pub jobs: Vec<Job>,
        pub blockers: Vec<String>,
    }

    /// Reads the cluster and plans the test. `blockers` are reasons a real run must not start.
    pub async fn prepare(
        kube: &KubeClient,
        veyron_ns: &str,
        name: &str,
        only: Option<&[String]>,
    ) -> Result<Prepared, DrError> {
        let plan = dr_plans::get_plan(kube.client(), veyron_ns, name).await?;
        let machines = kube
            .list_machines_strict(&plan.namespace)
            .await
            .map_err(|e| cluster(format!("The machines could not be listed: {e}")))?;
        let (members, missing) =
            super::super::machine_groups::members(&dr_plans::as_group(&plan), &machines);
        let mut member_names: Vec<String> = members.iter().map(|m| m.name.clone()).collect();
        member_names.extend(missing);
        if let Some(only) = only {
            let unknown: Vec<&String> = only.iter().filter(|o| !member_names.contains(o)).collect();
            if !unknown.is_empty() {
                return Err(DrError::BadRequest(format!(
                    "Not in the plan: {}",
                    unknown
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        }
        let backups: Vec<BackupIn> = crate::api::kairon_ops::list_backups(kube, &plan.namespace)
            .await
            .map_err(|e| cluster(format!("The backups could not be listed: {e:#}")))?
            .iter()
            .filter_map(|v| {
                let status = v.get("status")?.as_str()?.to_ascii_lowercase();
                Some(BackupIn {
                    name: v.get("name")?.as_str()?.to_string(),
                    machine: v.get("vm_name")?.as_str()?.to_string(),
                    succeeded: matches!(
                        status.as_str(),
                        "succeeded" | "completed" | "complete" | "ready"
                    ),
                    at: v
                        .get("completed_at")
                        .or_else(|| v.get("created_at"))
                        .and_then(|t| t.as_str())
                        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                        .map(|t| t.with_timezone(&Utc)),
                    stored_on: v
                        .get("stored_on")
                        .and_then(|s| s.as_str())
                        .map(str::to_string),
                })
            })
            .collect();
        let taken: HashSet<String> = machines.iter().map(|m| m.name().to_string()).collect();
        let lines = plan_lines(&plan, &member_names, &machines, &backups, &taken, only);
        let jobs = lines
            .iter()
            .filter(|l| l.verdict == "will_test")
            .filter_map(|l| {
                machines
                    .iter()
                    .find(|m| m.name() == l.machine)
                    .map(|m| Job {
                        line: l.clone(),
                        source: m.clone(),
                    })
            })
            .collect();

        let mut blockers = Vec::new();
        let leftover: Vec<String> = machines
            .iter()
            .filter(|m| {
                m.name()
                    .starts_with(&format!("{COPY_PREFIX}{}-", plan.name))
                    && m.metadata
                        .labels
                        .as_ref()
                        .is_some_and(|l| l.contains_key(TEST_LABEL))
            })
            .map(|m| m.name().to_string())
            .collect();
        if !leftover.is_empty() {
            blockers.push(format!(
                "Test copies from an earlier run are still there: {}. Delete them (Machines page, or `veyron delete-vm`) before testing again.",
                leftover.join(", ")
            ));
        }
        let runs = list_runs(kube.client(), veyron_ns, &plan.name)
            .await
            .map_err(cluster)?;
        let now = Utc::now();
        if let Some(r) = runs.iter().find(|r| r.effective_status(now) == "running") {
            blockers.push(format!("Restore test {} is still running", r.id));
        }
        Ok(Prepared {
            plan,
            lines,
            jobs,
            blockers,
        })
    }

    /// Records a new run and returns what [`drive`] needs.
    pub fn context(p: &Prepared, actor: &str, timeout: u64) -> (Ctx, Run) {
        let now = Utc::now();
        let id = now.format("%Y%m%d%H%M%S").to_string();
        let c = Ctx {
            namespace: p.plan.namespace.clone(),
            plan: p.plan.name.clone(),
            run: id.clone(),
            actor: actor.to_string(),
            timeout: Duration::from_secs(timeout),
            poll: Duration::from_secs(2),
        };
        (c, new_run(&id, &p.plan.name, actor, &p.lines, now))
    }

    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct TestBody {
        /// Defaults to true: nothing is created unless this is sent as false.
        pub dry_run: Option<bool>,
        /// Must equal the plan name for a real run.
        pub confirm: Option<String>,
        /// Test only these machines of the plan.
        pub machines: Option<Vec<String>>,
        pub timeout_seconds: Option<u64>,
    }

    pub fn check_timeout(t: Option<u64>) -> Result<u64, DrError> {
        let t = t.unwrap_or(DEFAULT_TIMEOUT_SECONDS);
        if t == 0 || t > MAX_TIMEOUT_SECONDS {
            return Err(DrError::BadRequest(format!(
                "timeoutSeconds must be between 1 and {MAX_TIMEOUT_SECONDS}"
            )));
        }
        Ok(t)
    }

    /// Why a real run cannot start, as an error; `Ok` when it can.
    pub fn check_start(p: &Prepared, confirm: Option<&str>) -> Result<(), DrError> {
        if confirm != Some(p.plan.name.as_str()) {
            return Err(DrError::BadRequest(format!(
                "A real restore test needs \"confirm\": \"{}\" (the plan name)",
                p.plan.name
            )));
        }
        if let Some(b) = p.blockers.first() {
            return Err(DrError::Conflict(b.clone()));
        }
        if p.jobs.is_empty() {
            let why: Vec<String> = p
                .lines
                .iter()
                .map(|l| format!("{}: {}", l.machine, l.reason))
                .collect();
            return Err(DrError::Conflict(format!(
                "Nothing can be tested. {}",
                if why.is_empty() {
                    "The plan has no machines.".to_string()
                } else {
                    why.join("; ")
                }
            )));
        }
        Ok(())
    }

    /// Starts a real run: records it, then runs it in the background. Returns the new record.
    pub async fn start(
        kube: &KubeClient,
        veyron_ns: &str,
        p: Prepared,
        actor: &str,
        timeout: u64,
    ) -> Result<Run, DrError> {
        let (ctx, run) = context(&p, actor, timeout);
        let engine = KubeEngine {
            kube: kube.clone(),
            veyron_ns: veyron_ns.to_string(),
        };
        engine.save_run(&run).await.map_err(cluster)?;
        let first = run.clone();
        let jobs = p.jobs;
        tokio::spawn(async move {
            drive(&engine, &ctx, run, jobs).await;
        });
        Ok(first)
    }

    async fn context_of(state: &SharedState) -> (KubeClient, String) {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    }

    async fn runs(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (kube, ns) = context_of(&state).await;
        if let Err(e) = dr_plans::get_plan(kube.client(), &ns, &name).await {
            return e.reply();
        }
        match list_runs(kube.client(), &ns, &name).await {
            Ok(mut r) => {
                let now = Utc::now();
                for x in &mut r {
                    x.status = x.effective_status(now);
                }
                (
                    StatusCode::OK,
                    Json(json!({ "plan": name, "runs": r, "note": MEASURED_NOTE })),
                )
            }
            Err(e) => cluster(e).reply(),
        }
    }

    async fn test(
        State(state): State<SharedState>,
        Path(name): Path<String>,
        auth: Option<Extension<AuthContext>>,
        body: Option<Json<TestBody>>,
    ) -> Reply {
        let body = body.map(|b| b.0).unwrap_or_default();
        let actor = auth.map(|a| a.0.subject).unwrap_or_else(|| "api".into());
        let (kube, ns) = context_of(&state).await;
        let timeout = match check_timeout(body.timeout_seconds) {
            Ok(t) => t,
            Err(e) => return e.reply(),
        };
        let prepared = match prepare(&kube, &ns, &name, body.machines.as_deref()).await {
            Ok(p) => p,
            Err(e) => return e.reply(),
        };
        if body.dry_run.unwrap_or(true) {
            let will = prepared
                .lines
                .iter()
                .filter(|l| l.verdict == "will_test")
                .count();
            return (
                StatusCode::OK,
                Json(json!({
                    "dryRun": true,
                    "plan": name,
                    "namespace": prepared.plan.namespace,
                    "lines": prepared.lines,
                    "willTest": will,
                    "refused": prepared.lines.len() - will,
                    "blockers": prepared.blockers,
                    "timeoutSeconds": timeout,
                    "note": "Nothing was created. A real test creates a throwaway copy per machine on the same node, so it needs spare CPU and memory there, and deletes it afterwards.",
                })),
            );
        }
        if let Err(e) = check_start(&prepared, body.confirm.as_deref()) {
            return e.reply();
        }
        match start(&kube, &ns, prepared, &actor, timeout).await {
            Ok(run) => (
                StatusCode::ACCEPTED,
                Json(json!({ "dryRun": false, "run": run, "note": MEASURED_NOTE })),
            ),
            Err(e) => e.reply(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::handlers::dr_plans::{PlanInput, validate};
    use crate::kairon::{MachineSpec, MachineStatus};
    use std::sync::Mutex;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-16T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn plan() -> DrPlan {
        validate(
            &PlanInput {
                name: "web".into(),
                namespace: "prod".into(),
                names: vec!["web-1".into()],
                rpo_minutes: 60,
                rto_minutes: 30,
                ..Default::default()
            },
            now(),
        )
        .unwrap()
    }

    fn machine(name: &str, node: &str, backend: &str) -> Machine {
        let mut m = Machine::new(name, MachineSpec::default());
        m.metadata.namespace = Some("prod".into());
        m.spec.node_name = Some(node.into());
        m.status = Some(MachineStatus {
            phase: Some("Running".into()),
            node_name: Some(node.into()),
            backend: Some(backend.into()),
            guest_ip: Some("10.0.2.15".into()),
            ..Default::default()
        });
        m
    }

    fn backup(machine: &str, stored: &str) -> BackupIn {
        BackupIn {
            name: format!("{machine}-b1"),
            machine: machine.into(),
            succeeded: true,
            at: Some(now()),
            stored_on: Some(stored.into()),
        }
    }

    fn one(m: Machine, b: Vec<BackupIn>) -> PlanLine {
        plan_lines(
            &plan(),
            &[m.name().to_string()],
            &[m],
            &b,
            &HashSet::new(),
            None,
        )
        .remove(0)
    }

    #[test]
    fn a_plain_fluxvm_machine_with_a_local_backup_is_testable() {
        let l = one(
            machine("web-1", "n1", "flux-vm"),
            vec![backup("web-1", "Node n1")],
        );
        assert_eq!(l.verdict, "will_test", "{}", l.reason);
        assert_eq!(l.copy.as_deref(), Some("drtest-web-1"));
        assert_eq!(l.backup.as_deref(), Some("web-1-b1"));
    }

    #[test]
    fn refusals_say_why() {
        let b = vec![backup("web-1", "Node n1")];
        let why = |m: Machine, b: Vec<BackupIn>| one(m, b).reason;
        assert!(why(machine("web-1", "n1", "flux-vm"), vec![]).contains("No successful backup"));
        assert!(why(machine("web-1", "n1", "qemu"), b.clone()).contains("through FluxVM"));
        assert!(
            why(machine("web-1", "n2", "flux-vm"), b.clone())
                .contains("stored on node n1 but the machine runs on n2")
        );
        let mut m = machine("web-1", "n1", "flux-vm");
        m.spec.network = Some(crate::kairon::NetworkSpec {
            mode: Some("tap".into()),
            ..Default::default()
        });
        assert!(why(m, b.clone()).contains("tap networking"));
        let mut m = machine("web-1", "n1", "flux-vm");
        m.spec.disks = vec![Default::default()];
        assert!(why(m, b.clone()).contains("data disks"));
        let mut m = machine("web-1", "", "flux-vm");
        m.spec.node_name = None;
        m.status.as_mut().unwrap().node_name = None;
        assert!(why(m, b).contains("not on a node"));
        // A failed backup is not a backup.
        let mut bad = backup("web-1", "Node n1");
        bad.succeeded = false;
        assert!(why(machine("web-1", "n1", "flux-vm"), vec![bad]).contains("No successful backup"));
    }

    #[test]
    fn an_object_storage_backup_restores_on_any_node_and_names_skip_taken_ones() {
        let l = plan_lines(
            &plan(),
            &["a".into(), "b".into()],
            &[machine("a", "n1", "flux-vm"), machine("b", "n1", "flux-vm")],
            &[
                backup("a", "Object storage (backup target)"),
                backup("b", "Object storage (backup target)"),
            ],
            &HashSet::from(["drtest-web-1".to_string()]),
            None,
        );
        assert_eq!(l[0].copy.as_deref(), Some("drtest-web-2"));
        assert_eq!(l[1].copy.as_deref(), Some("drtest-web-3"));
        let only = plan_lines(
            &plan(),
            &["a".into(), "b".into()],
            &[machine("a", "n1", "flux-vm"), machine("b", "n1", "flux-vm")],
            &[backup("b", "Object storage (backup target)")],
            &HashSet::new(),
            Some(&["b".to_string()]),
        );
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].machine, "b");
    }

    #[test]
    fn the_copy_is_isolated_and_labelled() {
        let mut src = machine("web-1", "n1", "flux-vm");
        let net = src.spec.network.get_or_insert_with(Default::default);
        net.mac = Some("52:54:00:aa:bb:cc".into());
        net.forwards = vec![crate::kairon::PortForward {
            host_port: 8080,
            guest_port: 80,
            protocol: None,
        }];
        let c = copy_machine(&src, "drtest-web-1", "web", "20261216120000");
        let n = c.spec.network.as_ref().unwrap();
        assert!(n.mac.is_none() && n.forwards.is_empty());
        assert_eq!(c.spec.node_name.as_deref(), Some("n1"));
        assert_eq!(c.namespace(), "prod");
        let labels = c.metadata.labels.as_ref().unwrap();
        assert_eq!(labels[TEST_LABEL], "20261216120000");
        assert!(ours("drtest-web-1", labels, "20261216120000"));
        assert!(!ours("drtest-web-1", labels, "other-run"));
        assert!(
            !ours("web-1", labels, "20261216120000"),
            "name prefix is required"
        );
        // The source is untouched.
        assert!(src.spec.network.as_ref().unwrap().mac.is_some());
    }

    #[test]
    fn stale_running_runs_read_as_interrupted_and_results_feed_readiness() {
        let lines = vec![];
        let mut r = new_run(
            "r1",
            "web",
            "me",
            &lines,
            now() - chrono::Duration::hours(7),
        );
        assert_eq!(r.effective_status(now()), "interrupted");
        r.started_at = (now() - chrono::Duration::hours(1)).to_rfc3339();
        assert_eq!(r.effective_status(now()), "running");

        r.machines = vec![
            MachineRun {
                machine: "a".into(),
                outcome: "passed".into(),
                measured_rto_seconds: Some(42.0),
                finished_at: Some(now().to_rfc3339()),
                ..Default::default()
            },
            MachineRun {
                machine: "b".into(),
                outcome: "failed".into(),
                measured_rto_seconds: Some(9.0),
                finished_at: Some(now().to_rfc3339()),
                ..Default::default()
            },
            MachineRun {
                machine: "c".into(),
                outcome: "refused".into(),
                finished_at: Some(now().to_rfc3339()),
                ..Default::default()
            },
            MachineRun {
                machine: "d".into(),
                outcome: "pending".into(),
                ..Default::default()
            },
        ];
        let t = test_results(&[r]);
        assert_eq!(t.len(), 2, "refused and pending machines were not tested");
        assert!(t[0].passed && t[0].measured_seconds == Some(42.0));
        assert!(
            !t[1].passed && t[1].measured_seconds.is_none(),
            "a failed test has no measurement"
        );
    }

    // ---- the orchestration, against a fake cluster

    #[derive(Default)]
    struct Fake {
        /// name -> (phase queue head, labels)
        machines: Mutex<BTreeMap<String, MachineState>>,
        log: Mutex<Vec<String>>,
        restore_phase: Mutex<Option<String>>,
        never_ready: bool,
        fail_delete: bool,
        saved: Mutex<Vec<Run>>,
        audits: Mutex<Vec<String>>,
    }

    impl Engine for Fake {
        async fn create_copy(&self, m: &Machine) -> Result<(), String> {
            self.log
                .lock()
                .unwrap()
                .push(format!("create {}", m.name()));
            if self.machines.lock().unwrap().contains_key(m.name()) {
                return Err("already exists".into());
            }
            self.machines.lock().unwrap().insert(
                m.name().to_string(),
                MachineState {
                    phase: "Running".into(),
                    message: String::new(),
                    has_ips: true,
                    labels: m.metadata.labels.clone().unwrap_or_default(),
                },
            );
            Ok(())
        }
        async fn machine(&self, _: &str, name: &str) -> Result<Option<MachineState>, String> {
            Ok(self.machines.lock().unwrap().get(name).cloned())
        }
        async fn set_power(&self, _: &str, name: &str, state: &str) -> Result<(), String> {
            self.log
                .lock()
                .unwrap()
                .push(format!("power {name} {state}"));
            let mut ms = self.machines.lock().unwrap();
            let m = ms.get_mut(name).ok_or("missing")?;
            m.phase = if state == "Halted" {
                "Halted".into()
            } else if self.never_ready {
                "Pending".into()
            } else {
                "Running".into()
            };
            m.has_ips = state != "Halted";
            Ok(())
        }
        async fn create_restore(
            &self,
            _: &str,
            restore: &str,
            backup: &str,
            machine: &str,
        ) -> Result<(), String> {
            self.log
                .lock()
                .unwrap()
                .push(format!("restore {restore} {backup} -> {machine}"));
            Ok(())
        }
        async fn restore_state(
            &self,
            _: &str,
            _: &str,
        ) -> Result<Option<(String, String)>, String> {
            Ok(self.restore_phase.lock().unwrap().clone().map(|p| {
                (
                    p.clone(),
                    if p == "Failed" {
                        "disk copy failed".into()
                    } else {
                        String::new()
                    },
                )
            }))
        }
        async fn delete_restore(&self, _: &str, restore: &str) -> Result<(), String> {
            self.log
                .lock()
                .unwrap()
                .push(format!("delete-restore {restore}"));
            Ok(())
        }
        async fn delete_machine(&self, _: &str, name: &str) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("delete {name}"));
            if self.fail_delete {
                return Err("forbidden".into());
            }
            self.machines.lock().unwrap().remove(name);
            Ok(())
        }
        async fn save_run(&self, run: &Run) -> Result<(), String> {
            self.saved.lock().unwrap().push(run.clone());
            Ok(())
        }
        async fn audit(&self, _: &str, action: &str, outcome: &str, detail: String) {
            self.audits
                .lock()
                .unwrap()
                .push(format!("{action} {outcome}: {detail}"));
        }
    }

    fn ctx() -> Ctx {
        Ctx {
            namespace: "prod".into(),
            plan: "web".into(),
            run: "r1".into(),
            actor: "tester".into(),
            timeout: Duration::from_millis(200),
            poll: Duration::from_millis(1),
        }
    }

    fn job() -> Job {
        let src = machine("web-1", "n1", "flux-vm");
        Job {
            line: one(src.clone(), vec![backup("web-1", "Node n1")]),
            source: src,
        }
    }

    #[tokio::test]
    async fn a_good_test_restores_measures_and_deletes_the_copy() {
        let f = Fake {
            restore_phase: Mutex::new(Some("Succeeded".into())),
            ..Default::default()
        };
        let j = job();
        let r = test_machine(&f, &ctx(), &j.line, &j.source).await;
        assert_eq!(r.outcome, "passed", "{}", r.reason);
        assert_eq!(r.cleanup, "deleted");
        let total = r.measured_rto_seconds.unwrap();
        assert!(total >= 0.0);
        assert!(
            r.restore_seconds.is_some() && r.start_seconds.is_some() && r.prepare_seconds.is_some()
        );
        assert!(r.ready_basis.contains("guest IP reported"));
        let log = f.log.lock().unwrap().clone();
        assert_eq!(
            log,
            vec![
                "create drtest-web-1",
                "power drtest-web-1 Halted",
                "restore drtest-web-1-restore web-1-b1 -> drtest-web-1",
                "power drtest-web-1 Running",
                "delete-restore drtest-web-1-restore",
                "delete drtest-web-1",
            ]
        );
        assert!(f.machines.lock().unwrap().is_empty(), "the copy is gone");
        // The live machine's name is never the target of anything.
        assert!(
            !log.iter()
                .any(|l| l.contains(" web-1 ") || l.ends_with(" web-1"))
        );
    }

    #[tokio::test]
    async fn a_failed_restore_is_reported_and_still_cleans_up() {
        let f = Fake {
            restore_phase: Mutex::new(Some("Failed".into())),
            ..Default::default()
        };
        let j = job();
        let r = test_machine(&f, &ctx(), &j.line, &j.source).await;
        assert_eq!(r.outcome, "failed");
        assert!(r.reason.contains("disk copy failed"), "{}", r.reason);
        assert!(
            r.measured_rto_seconds.is_none(),
            "no measurement is invented for a failure"
        );
        assert_eq!(r.cleanup, "deleted");
        assert!(
            f.log
                .lock()
                .unwrap()
                .iter()
                .any(|l| l == "delete drtest-web-1")
        );
    }

    #[tokio::test]
    async fn a_restore_that_never_finishes_times_out_and_cleans_up() {
        let f = Fake::default(); // restore never reports a phase
        let j = job();
        let r = test_machine(&f, &ctx(), &j.line, &j.source).await;
        assert_eq!(r.outcome, "failed");
        assert!(
            r.reason
                .contains("Timed out after 0 s waiting for the restore"),
            "{}",
            r.reason
        );
        assert_eq!(r.cleanup, "deleted");
    }

    #[tokio::test]
    async fn a_copy_that_never_gets_ready_is_a_failure_not_a_pass() {
        let f = Fake {
            restore_phase: Mutex::new(Some("Succeeded".into())),
            never_ready: true,
            ..Default::default()
        };
        let j = job();
        let r = test_machine(&f, &ctx(), &j.line, &j.source).await;
        assert_eq!(r.outcome, "failed");
        assert!(
            r.reason
                .contains("waiting for drtest-web-1 to be Running with a guest IP"),
            "{}",
            r.reason
        );
        assert!(r.measured_rto_seconds.is_none());
    }

    #[tokio::test]
    async fn a_copy_that_cannot_be_deleted_is_reported_loudly() {
        let f = Fake {
            restore_phase: Mutex::new(Some("Succeeded".into())),
            fail_delete: true,
            ..Default::default()
        };
        let j = job();
        let r = test_machine(&f, &ctx(), &j.line, &j.source).await;
        assert_eq!(r.outcome, "passed", "the restore itself worked");
        assert_eq!(r.cleanup, "failed");
        assert!(
            r.reason
                .contains("Cleanup problems: copy drtest-web-1: forbidden"),
            "{}",
            r.reason
        );
    }

    #[tokio::test]
    async fn a_name_that_is_taken_is_never_touched() {
        let f = Fake {
            restore_phase: Mutex::new(Some("Succeeded".into())),
            ..Default::default()
        };
        let j = job();
        // Something else already uses the copy's name.
        f.create_copy(&copy_machine(
            &j.source,
            "drtest-web-1",
            "web",
            "someone-else",
        ))
        .await
        .unwrap();
        let r = test_machine(&f, &ctx(), &j.line, &j.source).await;
        assert_eq!(r.outcome, "failed");
        assert!(
            r.reason
                .contains("Could not create the copy drtest-web-1: already exists"),
            "{}",
            r.reason
        );
        assert_eq!(r.cleanup, "not-needed");
        assert!(f.machines.lock().unwrap().contains_key("drtest-web-1"));
        assert!(
            !f.log
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("delete"))
        );
    }

    #[tokio::test]
    async fn a_run_records_progress_and_audits_start_and_end() {
        let f = Fake {
            restore_phase: Mutex::new(Some("Succeeded".into())),
            ..Default::default()
        };
        let j = job();
        let lines = vec![
            j.line.clone(),
            PlanLine {
                machine: "db-1".into(),
                backup: None,
                backup_at: None,
                node: None,
                copy: None,
                verdict: "refused",
                reason: "No successful backup to restore".into(),
            },
        ];
        let run = new_run("r1", "web", "tester", &lines, now());
        assert_eq!(run.machines[0].outcome, "pending");
        assert_eq!(run.machines[1].outcome, "refused");
        let done = drive(&f, &ctx(), run, vec![j]).await;
        assert_eq!(done.status, "completed");
        assert_eq!(done.machines[0].outcome, "passed");
        assert_eq!(done.machines[1].outcome, "refused");
        assert!(done.leftovers.is_empty());
        assert!(done.total_seconds.is_some());
        let saved = f.saved.lock().unwrap();
        assert!(
            saved.iter().any(|r| r.machines[0].outcome == "running"),
            "progress was saved"
        );
        assert_eq!(saved.last().unwrap().status, "completed");
        let audits = f.audits.lock().unwrap();
        assert!(audits[0].starts_with("dr.restore_test started"));
        assert!(
            audits[1].starts_with("dr.restore_test completed"),
            "{}",
            audits[1]
        );
    }

    #[tokio::test]
    async fn leftover_copies_make_the_run_audit_as_failed() {
        let f = Fake {
            restore_phase: Mutex::new(Some("Succeeded".into())),
            fail_delete: true,
            ..Default::default()
        };
        let j = job();
        let run = new_run("r1", "web", "tester", std::slice::from_ref(&j.line), now());
        let done = drive(&f, &ctx(), run, vec![j]).await;
        assert_eq!(done.leftovers, vec!["drtest-web-1".to_string()]);
        assert!(f.audits.lock().unwrap()[1].contains("failed"));
        assert!(f.audits.lock().unwrap()[1].contains("copies left behind: drtest-web-1"));
    }
}
