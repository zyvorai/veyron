// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Power operations on Machines, and the two that take several steps (restart, cold resize).
//!
//! Kairon has no restart verb, so a restart is: power off, wait, power on. That sequence runs in
//! a task of its own, so a request that times out or a client that disconnects cannot leave the
//! machine off. It is also written on the Machine ([`ANNOTATION`]), in the same patch that powers
//! it off:
//!
//! * the console reads it to show progress, or a failure with the machine off;
//! * any later power verb removes it, and the power-on only applies (resourceVersion checked)
//!   while it is still there, so a later Stop wins, also against another process;
//! * a `veyron-api` that restarts mid-way finds it and finishes the job
//!   ([`resume_interrupted`]). While no `veyron-api` is running the machine stays off.

use crate::api::tenant_admission::ResizeHold;
use crate::kairon::{Machine, POWER_HALTED, POWER_RUNNING, POWER_STOPPED};
use crate::kube::KubeClient;
use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use kube::api::{Api, ListParams, Patch, PatchParams};
use once_cell::sync::{Lazy, OnceCell};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{OwnedMutexGuard, oneshot, watch};
use tokio::time::Instant;

pub const ANNOTATION: &str = "veyron.zyvor.dev/power-operation";

/// How long a guest may take to power off before the operation is reported as failed.
const STOP_WAIT: Duration = Duration::from_secs(300);
/// An interrupted operation older than this is reported instead of resumed: powering a machine
/// on long after it was asked for would surprise whoever has since found it off.
const RESUME_WITHIN_SECS: i64 = 900;
const POLL: Duration = Duration::from_secs(1);
const WRITE_ATTEMPTS: u32 = 10;

/// Where operation outcomes are audited: Veyron's own namespace, set when the server starts.
static AUDIT_NAMESPACE: OnceCell<String> = OnceCell::new();

pub fn set_audit_namespace(ns: &str) {
    let _ = AUDIT_NAMESPACE.set(ns.to_string());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Restart,
    Resize,
}

impl Op {
    pub fn word(self) -> &'static str {
        match self {
            Op::Restart => "restart",
            Op::Resize => "resize",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Stopping,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Marker {
    id: String,
    op: Op,
    phase: Phase,
    /// The `powerState` this operation wrote to turn the machine off.
    off: String,
    since: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl Marker {
    fn age_secs(&self) -> i64 {
        DateTime::parse_from_rfc3339(&self.since)
            .map(|t| Utc::now().signed_duration_since(t).num_seconds())
            .unwrap_or(i64::MAX)
    }
}

fn marker(m: &Machine) -> Option<Marker> {
    let raw = m.metadata.annotations.as_ref()?.get(ANNOTATION)?;
    serde_json::from_str(raw).ok()
}

fn marker_patch(value: Option<&Marker>) -> Value {
    let text = value.and_then(|v| serde_json::to_string(v).ok());
    json!({ ANNOTATION: text })
}

/// A restart or cold resize as the console shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PowerOperation {
    /// `restart` or `resize`.
    pub operation: String,
    /// `stopping` (still under way) or `failed` (the machine was left off).
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The unfinished or failed operation recorded on `m`, if it still describes the machine.
pub fn view(m: &Machine) -> Option<PowerOperation> {
    let k = marker(m)?;
    // Started by some other means since: the record is stale.
    if m.power_state() != k.off {
        return None;
    }
    let (phase, reason) = match k.phase {
        Phase::Stopping if k.age_secs() <= RESUME_WITHIN_SECS => ("stopping", None),
        Phase::Stopping => ("failed", Some(interrupted(k.op))),
        Phase::Failed => ("failed", k.reason.clone()),
    };
    Some(PowerOperation {
        operation: k.op.word().to_string(),
        phase: phase.to_string(),
        reason,
    })
}

fn interrupted(op: Op) -> String {
    format!(
        "Veyron stopped before this {} finished, and did not power the machine on again.",
        op.word()
    )
}

#[derive(Clone)]
struct Job {
    id: String,
    op: Op,
    rx: watch::Receiver<Option<Result<(), String>>>,
}

impl Job {
    fn alive(&self) -> bool {
        self.rx.borrow().is_none() && self.rx.has_changed().is_ok()
    }
}

type Slot = Arc<tokio::sync::Mutex<Option<Job>>>;

static SLOTS: Lazy<std::sync::Mutex<HashMap<String, Slot>>> = Lazy::new(Default::default);

/// Every power write of one machine goes through its slot, so they cannot interleave here.
async fn lock(ns: &str, name: &str) -> OwnedMutexGuard<Option<Job>> {
    let slot = SLOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(format!("{ns}/{name}"))
        .or_default()
        .clone();
    slot.lock_owned().await
}

fn machines(c: &KubeClient, ns: &str) -> Api<Machine> {
    Api::namespaced(c.client(), ns)
}

async fn patch(c: &KubeClient, ns: &str, name: &str, body: &Value) -> kube::Result<()> {
    machines(c, ns)
        .patch(name, &PatchParams::default(), &Patch::Merge(body))
        .await
        .map(|_| ())
}

fn power_patch(state: &str) -> Value {
    json!({ "metadata": { "annotations": marker_patch(None) }, "spec": { "powerState": state } })
}

/// `Stopped` tears the FluxVM runtime down and rebuilds it from `spec` on the next
/// start, which throws away an image-booted Machine's disk. `Halted` powers the VM
/// off and keeps its disk, matching a KubeVirt stop; it needs an existing runtime.
pub fn stop_state(m: &Machine) -> &'static str {
    if m.runtime_id().is_some() {
        POWER_HALTED
    } else {
        POWER_STOPPED
    }
}

/// Writes `powerState`, taking over from any restart or resize in progress.
pub async fn set_power(c: &KubeClient, ns: &str, name: &str, state: &str) -> Result<()> {
    let _slot = lock(ns, name).await;
    patch(c, ns, name, &power_patch(state)).await?;
    Ok(())
}

/// Powers off. A restart in progress will not power the machine on again.
pub async fn stop(c: &KubeClient, ns: &str, name: &str) -> Result<()> {
    let _slot = lock(ns, name).await;
    let m = machines(c, ns).get(name).await?;
    patch(c, ns, name, &power_patch(stop_state(&m))).await?;
    Ok(())
}

/// Powers on. `Ok(false)`: a restart or resize is still powering the machine off and will start
/// it; asking Kairon to run it now would leave it halted for good.
pub async fn start(c: &KubeClient, ns: &str, name: &str) -> Result<bool> {
    let _slot = lock(ns, name).await;
    // A machine that cannot be read is still patched, which reports the real error.
    if let Ok(m) = machines(c, ns).get(name).await
        && let Some(k) = marker(&m)
        && k.phase == Phase::Stopping
        && k.age_secs() < STOP_WAIT.as_secs() as i64
        && m.power_state() == k.off
        && !m.is_stopped()
    {
        return Ok(false);
    }
    patch(c, ns, name, &power_patch(POWER_RUNNING)).await?;
    Ok(true)
}

/// What a multi-step power operation does while the machine is off.
pub enum Work {
    Restart,
    Resize {
        cpu: String,
        memory: String,
        hold: Option<Box<ResizeHold>>,
    },
}

/// A running operation. Dropping this does not stop it.
pub struct Handle {
    rx: watch::Receiver<Option<Result<(), String>>>,
    /// A restart was already under way and this request joined it.
    pub joined: bool,
}

impl Handle {
    /// The outcome, or `None` if it is still running at `deadline`.
    pub async fn wait_until(mut self, deadline: Instant) -> Option<Result<(), String>> {
        tokio::time::timeout_at(deadline, self.outcome()).await.ok()
    }

    pub async fn wait(mut self) -> Result<(), String> {
        self.outcome().await
    }

    async fn outcome(&mut self) -> Result<(), String> {
        match self.rx.wait_for(Option::is_some).await {
            Ok(v) => v.clone().unwrap_or(Ok(())),
            Err(_) => Err("the operation's task ended without a result".into()),
        }
    }
}

/// When a request must answer by, if the work is still running: inside the server's timeout.
pub fn reply_deadline() -> Instant {
    Instant::now() + crate::api::kairon_ops::checkpoint_reply_window()
}

/// Restarts, answering `Ok(false)` if that is still under way at `deadline`.
pub async fn restart_by(c: &KubeClient, ns: &str, name: &str, deadline: Instant) -> Result<bool> {
    match begin(c, ns, name, Work::Restart)
        .await?
        .wait_until(deadline)
        .await
    {
        Some(done) => done.map(|()| true).map_err(anyhow::Error::msg),
        None => Ok(false),
    }
}

static IDS: AtomicU64 = AtomicU64::new(0);

/// Powers the machine off and returns once that is accepted; the rest runs in the background.
/// A second restart joins the first; anything else in progress is a conflict.
pub async fn begin(c: &KubeClient, ns: &str, name: &str, work: Work) -> Result<Handle> {
    let (op, cpu, memory, hold) = match work {
        Work::Restart => (Op::Restart, None, None, None),
        Work::Resize { cpu, memory, hold } => (Op::Resize, Some(cpu), Some(memory), hold),
    };
    let mut slot = lock(ns, name).await;
    let m = match machines(c, ns).get(name).await {
        Ok(m) => m,
        Err(e) => {
            release(hold).await;
            return Err(e.into());
        }
    };
    if let Some(job) = slot.as_ref().filter(|j| j.alive())
        && marker(&m).is_some_and(|k| k.id == job.id && k.phase == Phase::Stopping)
    {
        let running = job.op;
        let rx = job.rx.clone();
        release(hold).await;
        if op == Op::Restart && running == Op::Restart {
            return Ok(Handle { rx, joined: true });
        }
        return Err(anyhow!(
            "a {} of '{name}' is already in progress (conflict)",
            running.word()
        ));
    }
    let k = Marker {
        id: format!(
            "{}-{}",
            Utc::now().timestamp_micros(),
            IDS.fetch_add(1, Ordering::Relaxed)
        ),
        op,
        phase: Phase::Stopping,
        off: stop_state(&m).to_string(),
        since: Utc::now().to_rfc3339(),
        cpu,
        memory,
        reason: None,
    };
    let (tx, rx) = watch::channel(None);
    *slot = Some(Job {
        id: k.id.clone(),
        op,
        rx: rx.clone(),
    });
    let (accepted_tx, accepted_rx) = oneshot::channel();
    let (c, ns, name) = (c.clone(), ns.to_string(), name.to_string());
    // The first write happens inside the task too: nothing a caller does can come between
    // powering the machine off and owning the rest of the sequence.
    tokio::spawn(async move {
        let off = json!({
            "metadata": { "annotations": marker_patch(Some(&k)) },
            "spec": { "powerState": k.off },
        });
        let first = patch(&c, &ns, &name, &off).await;
        drop(slot);
        if let Err(e) = first {
            log::error!("{} of {ns}/{name}: nothing changed: {e}", k.op.word());
            release(hold).await;
            let _ = tx.send(Some(Err(e.to_string())));
            let _ = accepted_tx.send(Err(e));
            return;
        }
        let _ = accepted_tx.send(Ok(()));
        finish(c, ns, name, k, hold, tx).await;
    });
    accepted_rx
        .await
        .map_err(|_| anyhow!("the operation's task ended before powering off"))??;
    Ok(Handle { rx, joined: false })
}

async fn release(hold: Option<Box<ResizeHold>>) {
    if let Some(hold) = hold {
        hold.release().await;
    }
}

/// How an operation ended without doing all it was asked to.
enum Stop {
    /// A later request or another actor took the machine over.
    Superseded,
    /// Someone else already powered it on.
    AlreadyOn,
    Failed(String),
}

/// Whether the machine is still as this operation left it.
fn ownership(m: &Machine, k: &Marker) -> Result<(), Stop> {
    if marker(m).is_some_and(|now| now.id == k.id) && m.power_state() == k.off {
        return Ok(());
    }
    if m.power_state() == POWER_RUNNING {
        return Err(Stop::AlreadyOn);
    }
    Err(Stop::Superseded)
}

async fn wait_off(c: &KubeClient, ns: &str, name: &str, k: &Marker) -> Result<(), Stop> {
    let deadline = Instant::now() + STOP_WAIT;
    let mut last_error;
    loop {
        tokio::time::sleep(POLL).await;
        match machines(c, ns).get(name).await {
            Ok(m) => {
                ownership(&m, k)?;
                if m.is_stopped() {
                    return Ok(());
                }
                last_error = None;
            }
            Err(kube::Error::Api(e)) if e.code == 404 => {
                return Err(Stop::Failed("the machine was deleted".into()));
            }
            // A passing API error must not strand the machine off.
            Err(e) => last_error = Some(e.to_string()),
        }
        if Instant::now() >= deadline {
            let why = last_error
                .map(|e| format!(" (last error: {e})"))
                .unwrap_or_default();
            return Err(Stop::Failed(format!(
                "the machine did not report stopped within {} seconds{why}. It was told to power \
                 off and Veyron will not power it on; start it once it is off.",
                STOP_WAIT.as_secs()
            )));
        }
    }
}

/// Applies `body` only while the machine is still this operation's.
async fn write_if_ours(
    c: &KubeClient,
    ns: &str,
    name: &str,
    k: &Marker,
    body: &Value,
) -> Result<(), Stop> {
    let mut last = String::new();
    for attempt in 0..WRITE_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(POLL).await;
        }
        let _slot = lock(ns, name).await;
        let m = match machines(c, ns).get(name).await {
            Ok(m) => m,
            Err(e) => {
                last = e.to_string();
                continue;
            }
        };
        ownership(&m, k)?;
        let mut body = body.clone();
        body["metadata"]["resourceVersion"] = json!(m.metadata.resource_version);
        match patch(c, ns, name, &body).await {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(Stop::Failed(last))
}

async fn run(c: &KubeClient, ns: &str, name: &str, k: &Marker) -> Result<(), Stop> {
    wait_off(c, ns, name, k).await?;
    let mut refused = None;
    if k.op == Op::Resize {
        let body = json!({ "metadata": {}, "spec": { "resources": {
            "cpu": k.cpu, "memory": k.memory,
        } } });
        match write_if_ours(c, ns, name, k, &body).await {
            Ok(()) => {}
            // The old size still boots, so do not leave the machine off over this.
            Err(Stop::Failed(why)) => refused = Some(why),
            Err(other) => return Err(other),
        }
    }
    let mut on = power_patch(POWER_RUNNING);
    if let Some(why) = &refused {
        // Keep the refusal on the running machine, for a caller that is no longer waiting.
        let failed = Marker {
            phase: Phase::Failed,
            off: POWER_RUNNING.to_string(),
            reason: Some(format!(
                "Not resized: {why}. The machine was started again with its old size."
            )),
            ..k.clone()
        };
        on["metadata"]["annotations"] = marker_patch(Some(&failed));
    }
    match write_if_ours(c, ns, name, k, &on).await {
        Ok(()) => {}
        Err(Stop::Failed(why)) => {
            return Err(Stop::Failed(format!(
                "powering the machine on failed: {why}"
            )));
        }
        Err(other) => return Err(other),
    }
    match refused {
        Some(why) => Err(Stop::Failed(format!(
            "not resized: {why}. The machine was started again with its old size."
        ))),
        None => Ok(()),
    }
}

/// Keeps a failure on the Machine so the console can say it is off and offer to start it.
async fn record_failure(c: &KubeClient, ns: &str, name: &str, k: &Marker, reason: &str) {
    let mut failed = k.clone();
    failed.phase = Phase::Failed;
    failed.reason = Some(reason.chars().take(500).collect());
    let body = json!({ "metadata": { "annotations": marker_patch(Some(&failed)) } });
    // Not ours any more (powered on, or taken over): there is nothing to record.
    if let Err(Stop::Failed(e)) = write_if_ours(c, ns, name, k, &body).await {
        log::error!(
            "{} of {ns}/{name}: could not record the failure: {e}",
            k.op.word()
        );
    }
}

async fn finish(
    c: KubeClient,
    ns: String,
    name: String,
    k: Marker,
    hold: Option<Box<ResizeHold>>,
    tx: watch::Sender<Option<Result<(), String>>>,
) {
    let word = k.op.word();
    let (outcome, result) = match run(&c, &ns, &name, &k).await {
        Ok(()) => ("success", Ok(())),
        Err(Stop::AlreadyOn) if k.op == Op::Restart => ("success", Ok(())),
        Err(Stop::AlreadyOn) => (
            "failure",
            Err("not resized: the machine was started before it could be".to_string()),
        ),
        Err(Stop::Superseded) => (
            "superseded",
            Err(format!(
                "{word} of '{name}' was abandoned: a later request took over the machine's \
                 power state (conflict)"
            )),
        ),
        Err(Stop::Failed(why)) => {
            record_failure(&c, &ns, &name, &k, &why).await;
            ("failure", Err(why))
        }
    };
    release(hold).await;
    report(&c, &ns, &name, word, outcome, result.as_ref().err()).await;
    let _ = tx.send(Some(result));
}

/// Logs how an operation ended and adds it to the audit log, with the reason.
pub(crate) async fn report(
    c: &KubeClient,
    ns: &str,
    name: &str,
    word: &str,
    outcome: &str,
    reason: Option<&String>,
) {
    let tail = reason.map(|r| format!(": {r}")).unwrap_or_default();
    if outcome == "failure" {
        log::error!("{word} of {ns}/{name}: {outcome}{tail}");
    } else {
        log::info!("{word} of {ns}/{name}: {outcome}{tail}");
    }
    let Some(audit_ns) = AUDIT_NAMESPACE.get() else {
        return;
    };
    let severity = if outcome == "failure" {
        "medium"
    } else {
        "low"
    };
    let mut message = format!("{word} of {ns}/{name} {outcome}{tail}");
    message = message.chars().take(600).collect();
    let mut ev = crate::soc::SecurityEvent::new("audit", severity, "veyron", message)
        .with_namespace(ns)
        .with_vm(name)
        .with_action(format!("vm.{word}"))
        .with_outcome(outcome);
    if let Some(r) = reason {
        ev = ev.label("reason", r.chars().take(300).collect::<String>());
    }
    crate::soc::store::append_events(&c.client(), audit_ns, vec![ev]).await;
}

/// Finishes the restarts and resizes that a previous process left half done. Operations younger
/// than `min_age` are left alone (some other process may be running them).
pub async fn resume_interrupted(c: &KubeClient, min_age: Duration) {
    let all: Api<Machine> = Api::all(c.client());
    let list = match all.list(&ListParams::default()).await {
        Ok(l) => l.items,
        Err(e) => {
            log::warn!("could not look for interrupted restarts: {e}");
            return;
        }
    };
    for listed in list {
        let Some(k) = marker(&listed).filter(|k| k.phase == Phase::Stopping) else {
            continue;
        };
        if k.age_secs() < min_age.as_secs() as i64 {
            continue;
        }
        let (ns, name) = (listed.namespace().to_string(), listed.name().to_string());
        let mut slot = lock(&ns, &name).await;
        if slot.as_ref().is_some_and(|j| j.alive() && j.id == k.id) {
            continue;
        }
        // Powered on or stopped by other means since: nothing left to finish.
        if listed.power_state() != k.off {
            let body = json!({ "metadata": { "annotations": marker_patch(None) } });
            if let Err(e) = patch(c, &ns, &name, &body).await {
                log::warn!("clearing a stale power operation on {ns}/{name}: {e}");
            }
            continue;
        }
        if k.age_secs() > RESUME_WITHIN_SECS {
            drop(slot);
            let why = interrupted(k.op);
            record_failure(c, &ns, &name, &k, &why).await;
            report(c, &ns, &name, k.op.word(), "failure", Some(&why)).await;
            continue;
        }
        log::warn!("resuming the interrupted {} of {ns}/{name}", k.op.word());
        let (tx, rx) = watch::channel(None);
        *slot = Some(Job {
            id: k.id.clone(),
            op: k.op,
            rx,
        });
        drop(slot);
        tokio::spawn(finish(c.clone(), ns, name, k, None, tx));
    }
}

/// [`STOP_WAIT`] plus a margin: older than this, nobody is still driving the operation.
pub const ORPHANED_AFTER: Duration = Duration::from_secs(STOP_WAIT.as_secs() + 60);
