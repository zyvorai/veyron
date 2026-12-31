// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Kairon implementations of the VM day-2 routes that have no KubeVirt-shaped
//! equivalent in [`crate::api::vm_backend`]: snapshots, guest access and expose.
//!
//! Snapshots come in two kinds, picked per Machine by [`crate::api::snapshot_caps`]:
//! - **disk**: a Machine with a PVC-backed volume on a cluster that can take CSI
//!   snapshots (CRDs, snapshot-controller, a capable driver and a VolumeSnapshotClass)
//!   gets a `MachineSnapshot`. Kubernetes cannot roll a bound PVC back, so restore
//!   creates new claims and a new Machine on them, leaving the original untouched.
//! - **vm-state** (checkpoint): everything else that is Running or Paused gets a FluxVM
//!   checkpoint (RAM, CPU and disk state) through the kairon-node relay, restored in
//!   place. Veyron records each one in a ConfigMap labelled
//!   `veyron.io/type=kairon-vm-checkpoint` (owned by the Machine) and, when the
//!   kairon-node relay can list tags, reads the live list from FluxVM too.
//!
//! A snapshot that cannot succeed is never created: [`SnapshotRefusal`] carries a plain
//! reason and the fix, answered as 409 (change the Machine's state) or 501 (this setup
//! cannot do it).

use crate::api::snapshot_caps::{self as caps, Mechanism};
use crate::kairon::relay::{
    CHECKPOINT_CALL_LIMIT, ExecRequest, RelayTarget, VmCheckpoint, is_internal_tag,
};
use crate::kairon::{
    LABEL_MANAGED_BY, Machine, MachineBackup, MachineBackupRestore, MachineBackupRestoreSpec,
    MachineBackupSpec, MachineSnapshot, MachineSnapshotRestore, MachineSnapshotRestoreSpec,
    MachineSnapshotSpec, POWER_PAUSED, POWER_RUNNING, POWER_STOPPED,
};
use crate::kube::KubeClient;
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use k8s_openapi::api::core::v1::ConfigMap;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::OwnerReference;
use kube::Api;
use kube::api::{DeleteParams, ListParams, Patch, PatchParams, PostParams};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Duration;

pub use caps::Refusal as SnapshotRefusal;

pub const CHECKPOINT_TYPE: &str = "kairon-vm-checkpoint";
const LABEL_TYPE: &str = "veyron.io/type";
const LABEL_VM: &str = "veyron.io/vm";
const CHECKPOINT_PREFIX: &str = "veyron-ckpt-";

pub const KIND_DISK: &str = "disk";
pub const KIND_VM_STATE: &str = "vm-state";
pub const KIND_BACKUP: &str = "backup";
const TYPE_BACKUP: &str = "Backup";
const TYPE_DISK: &str = "Disk (CSI)";
pub const TYPE_CHECKPOINT: &str = "Checkpoint (RAM+disk)";
/// A checkpoint FluxVM reports with `has_memory: false`.
pub const TYPE_CHECKPOINT_DISK_ONLY: &str = "Checkpoint (disk only)";

fn checkpoint_label(has_memory: Option<bool>) -> &'static str {
    match has_memory {
        Some(false) => TYPE_CHECKPOINT_DISK_ONLY,
        _ => TYPE_CHECKPOINT,
    }
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct SnapshotRecord {
    pub name: String,
    pub vm_name: String,
    pub namespace: String,
    pub status: String,
    pub ready: bool,
    /// Why the snapshot failed or is stuck (`status.message`), when the controller says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub age: String,
    /// `disk` (MachineSnapshot) or `vm-state` (FluxVM checkpoint).
    pub kind: &'static str,
    /// Human label of `kind`: "Disk (CSI)", "Checkpoint (RAM+disk)" or "Checkpoint (disk only)".
    #[serde(rename = "type")]
    pub type_label: &'static str,
    /// Size when the platform reports it (checkpoints, from FluxVM).
    pub size: Option<String>,
    /// RFC 3339 creation time when known.
    pub created: Option<String>,
    /// Disk snapshots only: what the MachineSnapshot status says, see [`disk_consistency`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consistency: Option<&'static str>,
    /// The stored object carries `spec.requireQuiesce`. Absent when not asked for, or when the
    /// cluster's MachineSnapshot CRD is too old to keep it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_quiesce: Option<bool>,
}

/// What a MachineSnapshot's status says about consistency: `pending`, `failed`, `quiesced`,
/// `crash-consistent` or `unconfirmed`. `recorded` is `status.consistency`; it is absent on an
/// older Kairon or CRD, and then a finished snapshot proves nothing about the freeze.
pub fn disk_consistency(
    phase: &str,
    recorded: Option<&str>,
    message: &str,
    ready: bool,
) -> &'static str {
    match (phase, recorded) {
        ("Failed", _) => "failed",
        (_, Some("quiesced")) => "quiesced",
        (_, Some("crash-consistent")) => "crash-consistent",
        _ if message.contains("crash-consistent") => "crash-consistent",
        _ if ready || phase == "Succeeded" => "unconfirmed",
        _ => "pending",
    }
}

fn age_since(ts: Option<DateTime<Utc>>) -> String {
    let Some(created) = ts else {
        return "Unknown".to_string();
    };
    let d = Utc::now().signed_duration_since(created);
    if d.num_days() > 0 {
        format!("{}d", d.num_days())
    } else if d.num_hours() > 0 {
        format!("{}h", d.num_hours())
    } else {
        format!("{}m", d.num_minutes().max(0))
    }
}

pub fn human_size(bytes: u64) -> String {
    const U: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", U[i])
}

fn snapshots(c: &KubeClient, ns: Option<&str>) -> Api<MachineSnapshot> {
    match ns {
        Some(ns) => Api::namespaced(c.client(), ns),
        None => Api::all(c.client()),
    }
}

fn configmaps(c: &KubeClient, ns: Option<&str>) -> Api<ConfigMap> {
    match ns {
        Some(ns) => Api::namespaced(c.client(), ns),
        None => Api::all(c.client()),
    }
}

pub fn disk_record(s: &MachineSnapshot) -> SnapshotRecord {
    let st = s.status.as_ref();
    let ready = st.is_some_and(|s| s.ready_to_use);
    let status = st
        .and_then(|s| s.phase.clone())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| if ready { "Ready" } else { "Pending" }.to_string());
    let reason = st
        .and_then(|s| s.message.clone())
        .filter(|m| !m.trim().is_empty() && !ready);
    let created = s.metadata.creation_timestamp.as_ref().map(|t| t.0);
    let consistency = disk_consistency(
        &status,
        st.and_then(|s| s.extra.get("consistency"))
            .and_then(|v| v.as_str()),
        st.and_then(|s| s.message.as_deref()).unwrap_or_default(),
        ready,
    );
    SnapshotRecord {
        consistency: Some(consistency),
        require_quiesce: s
            .spec
            .extra
            .get("requireQuiesce")
            .and_then(|v| v.as_bool())
            .filter(|required| *required),
        name: s.metadata.name.clone().unwrap_or_default(),
        vm_name: s.spec.machine_name.clone(),
        namespace: s.metadata.namespace.clone().unwrap_or_default(),
        status,
        ready,
        age: age_since(created),
        kind: KIND_DISK,
        type_label: TYPE_DISK,
        size: None,
        created: created.map(|t| t.to_rfc3339()),
        reason,
    }
}

/// A MachineBackup as a row of `veyron backup-list`.
pub fn backup_record(b: &MachineBackup) -> SnapshotRecord {
    let st = b.status.as_ref();
    let status = st
        .and_then(|s| s.phase.clone())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "Pending".to_string());
    let ready = matches!(status.as_str(), "Ready" | "Succeeded" | "Completed");
    let created = b.metadata.creation_timestamp.as_ref().map(|t| t.0);
    SnapshotRecord {
        name: b.metadata.name.clone().unwrap_or_default(),
        vm_name: b.spec.machine_name.clone(),
        namespace: b.metadata.namespace.clone().unwrap_or_default(),
        status,
        ready,
        reason: st
            .and_then(|s| s.message.clone())
            .filter(|m| !m.trim().is_empty() && !ready),
        age: age_since(created),
        kind: KIND_BACKUP,
        type_label: TYPE_BACKUP,
        size: st
            .and_then(|s| s.extra.get("disk")?.get("sizeBytes")?.as_u64())
            .map(|n| format!("{:.1}Gi", n as f64 / f64::from(1 << 30))),
        created: created.map(|t| t.to_rfc3339()),
        consistency: None,
        require_quiesce: None,
    }
}

fn record_created(cm: &ConfigMap) -> Option<DateTime<Utc>> {
    cm.data
        .as_ref()
        .and_then(|d| d.get("created"))
        .and_then(|c| DateTime::parse_from_rfc3339(c).ok())
        .map(|t| t.with_timezone(&Utc))
        .or_else(|| cm.metadata.creation_timestamp.as_ref().map(|t| t.0))
}

// A checkpoint record's `state` while its save or restore is not known to have finished.
const STATE_SAVING: &str = "saving";
const STATE_RESTORING: &str = "restoring";
const STATE_UNCONFIRMED: &str = "unconfirmed";
const STATE_FAILED: &str = "failed";

/// Whether a record's save or restore began recently enough that the node may still be at it.
fn in_flight_age(data: &BTreeMap<String, String>) -> bool {
    data.get("since")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|since| {
            Utc::now().signed_duration_since(since).num_seconds()
                < CHECKPOINT_CALL_LIMIT.as_secs() as i64
        })
}

/// Status, readiness and reason of a checkpoint record (pure but for the clock).
fn checkpoint_state(data: &BTreeMap<String, String>) -> (&'static str, bool, Option<String>) {
    let note = data.get("note").cloned();
    let unfinished = "Veyron stopped waiting before the node said whether this finished.";
    match data.get("state").map(String::as_str) {
        Some(STATE_SAVING) if in_flight_age(data) => (
            "Saving",
            false,
            Some("Still saving; the guest is frozen until it finishes.".into()),
        ),
        Some(STATE_SAVING | STATE_UNCONFIRMED) => (
            "Unconfirmed",
            false,
            note.or_else(|| Some(unfinished.into())),
        ),
        Some(STATE_RESTORING) if in_flight_age(data) => {
            ("Restoring", false, Some("Restore still running.".into()))
        }
        Some(STATE_RESTORING) => (
            "Ready",
            true,
            Some("The last restore was not confirmed; check the machine.".into()),
        ),
        Some(STATE_FAILED) => ("Failed", false, note),
        _ => ("Ready", true, note),
    }
}

/// True when a relay error does not show whether the node finished: it may still be working.
/// kairon-node gives up on FluxVM after five minutes while QEMU carries on saving.
pub fn outcome_unknown(err: &str) -> bool {
    [
        "deadline exceeded",
        "Client.Timeout",
        "timed out",
        "context canceled",
        "connection reset",
        "connection closed",
        "returned 408",
        "returned 504",
        "decode relay",
    ]
    .iter()
    .any(|sign| err.contains(sign))
}

/// How long an HTTP request waits for a checkpoint before answering that it is still running:
/// well inside the server's request timeout.
pub fn checkpoint_reply_window() -> Duration {
    let limit = std::env::var("VEYRON_HTTP_REQUEST_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(30);
    Duration::from_secs((limit / 2).clamp(1, 20))
}

/// Runs `work` in its own task, so a request that is cut off cannot cancel it. `None` means it
/// is still running after `reply_within`; without a limit this waits for the result.
async fn detached<T: Send + 'static>(
    work: impl Future<Output = Result<T>> + Send + 'static,
    reply_within: Option<Duration>,
) -> Result<Option<T>> {
    let task = tokio::spawn(work);
    let joined = match reply_within {
        Some(limit) => match tokio::time::timeout(limit, task).await {
            Ok(joined) => joined,
            // Dropping the handle leaves the task running.
            Err(_) => return Ok(None),
        },
        None => task.await,
    };
    joined.context("checkpoint task stopped")?.map(Some)
}

/// Sets (or with `None` clears) a checkpoint record's state and note.
async fn mark_checkpoint(
    api: &Api<ConfigMap>,
    tag: &str,
    state: Option<&str>,
    note: Option<String>,
) -> Result<ConfigMap> {
    let patch = serde_json::json!({"data": {
        "state": state,
        "note": note,
        "since": state.map(|_| Utc::now().to_rfc3339()),
    }});
    Ok(api
        .patch(
            &format!("{CHECKPOINT_PREFIX}{tag}"),
            &PatchParams::default(),
            &Patch::Merge(&patch),
        )
        .await?)
}

/// Notes on the record that the node saved no memory, so the label stays right while the
/// Machine is off and the node is not asked.
async fn remember_disk_only(api: &Api<ConfigMap>, tag: &str, has_memory: Option<bool>) {
    if has_memory != Some(false) {
        return;
    }
    let patch = serde_json::json!({"data": {"hasMemory": "false"}});
    let name = format!("{CHECKPOINT_PREFIX}{tag}");
    if let Err(e) = api
        .patch(&name, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        log::warn!("checkpoint '{tag}': recording that it has no memory: {e}");
    }
}

/// FluxVM's temporary restore tags are not the user's to create or restore.
fn refuse_internal_tag(name: &str) -> Result<()> {
    if is_internal_tag(name) {
        return Err(SnapshotRefusal {
            status: 409,
            reason: format!("'{name}' is a temporary snapshot FluxVM uses during a restore."),
            fix: "Pick one of the checkpoints in the snapshot list.".into(),
        }
        .into());
    }
    Ok(())
}

/// Refuses a second save or restore while one may still be running on this Machine.
async fn refuse_if_busy(c: &KubeClient, ns: &str, vm: &str) -> Result<()> {
    let lp =
        ListParams::default().labels(&format!("{LABEL_TYPE}={CHECKPOINT_TYPE},{LABEL_VM}={vm}"));
    let busy = configmaps(c, Some(ns))
        .list(&lp)
        .await?
        .items
        .into_iter()
        .filter_map(|cm| cm.data)
        .find(|d| {
            d.get("machine").is_some_and(|m| m == vm)
                && d.get("state").is_some_and(|s| s != STATE_FAILED)
                && in_flight_age(d)
        });
    match busy {
        Some(d) => Err(SnapshotRefusal {
            status: 409,
            reason: format!(
                "Checkpoint '{}' of Machine '{vm}' is still being saved or restored.",
                d.get("tag").map(String::as_str).unwrap_or_default()
            ),
            fix: "Watch the snapshot list; do not start another.".into(),
        }
        .into()),
        None => Ok(()),
    }
}

pub fn checkpoint_record(cm: &ConfigMap) -> Option<SnapshotRecord> {
    let data = cm.data.as_ref()?;
    let tag = data.get("tag").filter(|t| !is_internal_tag(t))?;
    let created = record_created(cm);
    let (status, ready, reason) = checkpoint_state(data);
    Some(SnapshotRecord {
        consistency: None,
        require_quiesce: None,
        name: tag.clone(),
        vm_name: data.get("machine")?.clone(),
        namespace: cm.metadata.namespace.clone().unwrap_or_default(),
        status: status.to_string(),
        ready,
        age: age_since(created),
        kind: KIND_VM_STATE,
        type_label: checkpoint_label(data.get("hasMemory").and_then(|v| v.parse().ok())),
        size: None,
        created: created.map(|t| t.to_rfc3339()),
        reason,
    })
}

/// Merge FluxVM's live tag list over Veyron's records for one Machine: a tag FluxVM no
/// longer has is dropped, a tag only FluxVM has (taken outside Veyron) is added, and FluxVM's
/// size and time win when it reports them.
pub fn merge_checkpoints(
    records: Vec<SnapshotRecord>,
    live: &[VmCheckpoint],
    ns: &str,
    vm: &str,
) -> Vec<SnapshotRecord> {
    let mut out = Vec::new();
    for l in live {
        let mut rec = records
            .iter()
            .find(|r| r.name == l.tag)
            .cloned()
            .unwrap_or_else(|| SnapshotRecord {
                consistency: None,
                require_quiesce: None,
                name: l.tag.clone(),
                vm_name: vm.to_string(),
                namespace: ns.to_string(),
                status: "Ready".into(),
                ready: true,
                age: "Unknown".into(),
                kind: KIND_VM_STATE,
                type_label: TYPE_CHECKPOINT,
                size: None,
                created: None,
                reason: None,
            });
        if l.has_memory.is_some() {
            rec.type_label = checkpoint_label(l.has_memory);
        }
        // The node lists the tag, so a save Veyron could not confirm did finish.
        if matches!(rec.status.as_str(), "Unconfirmed" | "Failed") {
            (rec.status, rec.ready, rec.reason) = ("Ready".into(), true, None);
        }
        if let Some(b) = l.size_bytes.filter(|b| *b > 0) {
            rec.size = Some(human_size(b));
        }
        if let Some(t) = l
            .created_at
            .as_deref()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        {
            let t = t.with_timezone(&Utc);
            rec.created = Some(t.to_rfc3339());
            rec.age = age_since(Some(t));
        }
        out.push(rec);
    }
    // A save still running (or not confirmed) is not in the node's list yet: keep showing it.
    out.extend(
        records
            .into_iter()
            .filter(|r| r.status != "Ready" && !live.iter().any(|l| l.tag == r.name)),
    );
    out
}

/// How long one node may take to list its checkpoint tags before it is skipped.
const LIVE_LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The checkpoint tags FluxVM holds for each Running or Paused Machine. A Machine whose node
/// cannot be asked in time is left out, so its recorded checkpoints stay as they are.
/// `(namespace, name)` of every Machine in scope, or `None` when they cannot be listed.
async fn existing_machines(c: &KubeClient, ns: Option<&str>) -> Option<BTreeSet<(String, String)>> {
    let api: Api<Machine> = match ns {
        Some(ns) => Api::namespaced(c.client(), ns),
        None => Api::all(c.client()),
    };
    let list = api.list(&ListParams::default()).await.ok()?;
    Some(
        list.items
            .iter()
            .map(|m| (m.namespace().to_string(), m.name().to_string()))
            .collect(),
    )
}

/// Checkpoint records of Machines that still exist.
fn without_orphans(
    records: Vec<SnapshotRecord>,
    existing: &BTreeSet<(String, String)>,
) -> Vec<SnapshotRecord> {
    records
        .into_iter()
        .filter(|r| existing.contains(&(r.namespace.clone(), r.vm_name.clone())))
        .collect()
}

async fn live_checkpoints(
    c: &KubeClient,
    ns: Option<&str>,
    vm: Option<&str>,
) -> Vec<(Machine, Vec<VmCheckpoint>)> {
    let api: Api<Machine> = match ns {
        Some(ns) => Api::namespaced(c.client(), ns),
        None => Api::all(c.client()),
    };
    let machines = match api.list(&ListParams::default()).await {
        Ok(l) => l.items,
        Err(_) => return Vec::new(),
    };
    let mut waiting = machines
        .into_iter()
        .filter(|m| vm.is_none_or(|v| m.name() == v))
        .filter(|m| matches!(m.phase(), "Running" | "Paused"));
    let mut running = tokio::task::JoinSet::new();
    let mut out = Vec::new();
    loop {
        while running.len() < 8
            && let Some(m) = waiting.next()
        {
            let client = c.client();
            running.spawn(async move {
                let live = tokio::time::timeout(LIVE_LIST_TIMEOUT, async {
                    RelayTarget::for_machine(&client, &m)
                        .await?
                        .vm_snapshots()
                        .await
                })
                .await;
                match live {
                    Ok(Ok(tags)) => Some((m, tags)),
                    _ => None,
                }
            });
        }
        match running.join_next().await {
            Some(done) => out.extend(done.ok().flatten()),
            None => return out,
        }
    }
}

/// A checkpoint taken outside Veyron has no record here: find the one Machine holding the tag.
async fn untracked_checkpoint(
    c: &KubeClient,
    ns: &str,
    tag: &str,
) -> Result<Option<(Machine, VmCheckpoint)>> {
    let mut holders: Vec<(Machine, VmCheckpoint)> = live_checkpoints(c, Some(ns), None)
        .await
        .into_iter()
        .filter_map(|(m, tags)| Some((m, tags.into_iter().find(|t| t.tag == tag)?)))
        .collect();
    if holders.len() > 1 {
        bail!(
            "more than one Machine has a checkpoint named '{tag}'; use kaironctl for it (conflict)"
        );
    }
    Ok(holders.pop())
}

/// Snapshots in `scope_ns` (`"all"` for every namespace), optionally for one VM. The live
/// FluxVM tag lists are consulted when the kairon-node relay offers them, so checkpoints taken
/// outside Veyron are listed too.
pub async fn list_snapshots(
    c: &KubeClient,
    scope_ns: &str,
    vm: Option<&str>,
) -> Result<Vec<SnapshotRecord>> {
    let ns = (scope_ns != "all").then_some(scope_ns);
    let mut out: Vec<SnapshotRecord> = snapshots(c, ns)
        .list(&ListParams::default())
        .await
        .map(|l| l.items.iter().map(disk_record).collect())
        // Clusters without the Kairon snapshot CRD still list their checkpoints.
        .unwrap_or_default();
    let lp = ListParams::default().labels(&format!("{LABEL_TYPE}={CHECKPOINT_TYPE}"));
    let mut ckpts: Vec<SnapshotRecord> = configmaps(c, ns)
        .list(&lp)
        .await?
        .items
        .iter()
        .filter_map(checkpoint_record)
        .collect();
    // A record whose Machine is gone describes nothing a user can restore. Records written by older builds carry no
    // owner reference, so deleting the Machine did not remove them. If the Machines cannot be listed, show them all.
    if let Some(existing) = existing_machines(c, ns).await {
        ckpts = without_orphans(ckpts, &existing);
    }
    for (m, live) in live_checkpoints(c, ns, vm).await {
        let (mine, others): (Vec<_>, Vec<_>) = ckpts
            .into_iter()
            .partition(|r| r.vm_name == m.name() && r.namespace == m.namespace());
        ckpts = others;
        ckpts.extend(merge_checkpoints(mine, &live, m.namespace(), m.name()));
    }
    out.extend(ckpts);
    if let Some(vm) = vm {
        out.retain(|r| r.vm_name == vm);
    }
    Ok(out)
}

pub fn new_snapshot(m: &Machine, name: &str) -> MachineSnapshot {
    let mut s = MachineSnapshot::new(
        name,
        MachineSnapshotSpec {
            machine_name: m.name().to_string(),
            ..Default::default()
        },
    );
    s.metadata.namespace = Some(m.namespace().to_string());
    s.metadata
        .labels
        .get_or_insert_with(Default::default)
        .insert(LABEL_MANAGED_BY.to_string(), "veyron".to_string());
    s
}

pub fn checkpoint_configmap(m: &Machine, tag: &str) -> ConfigMap {
    let mut cm = ConfigMap::default();
    cm.metadata.name = Some(format!("{CHECKPOINT_PREFIX}{tag}"));
    cm.metadata.namespace = Some(m.namespace().to_string());
    cm.metadata.labels = Some(BTreeMap::from([
        (LABEL_TYPE.to_string(), CHECKPOINT_TYPE.to_string()),
        (LABEL_VM.to_string(), m.name().to_string()),
        (LABEL_MANAGED_BY.to_string(), "veyron".to_string()),
    ]));
    // Owned by the Machine so the record goes away with it.
    if let Some(uid) = m.metadata.uid.clone() {
        cm.metadata.owner_references = Some(vec![OwnerReference {
            api_version: "kairon.zyvor.dev/v1beta1".to_string(),
            kind: "Machine".to_string(),
            name: m.name().to_string(),
            uid,
            ..Default::default()
        }]);
    }
    cm.data = Some(BTreeMap::from([
        ("machine".to_string(), m.name().to_string()),
        ("tag".to_string(), tag.to_string()),
        ("created".to_string(), Utc::now().to_rfc3339()),
    ]));
    cm
}

/// Name used when the caller gives none. Checkpoint tags are at most 40 characters.
pub fn generated_name(vm: &str, mechanism: Mechanism, now: DateTime<Utc>) -> String {
    let ts = now.format("%Y%m%d-%H%M%S");
    match mechanism {
        Mechanism::Checkpoint => {
            let short: String = vm.chars().take(19).collect();
            format!("{}-ckpt-{ts}", short.trim_end_matches('-'))
        }
        _ => format!("{vm}-snap-{ts}"),
    }
}

/// Which mechanism a Machine gets right now, or why it gets none (pure).
pub fn plan_snapshot(
    cluster: &caps::ClusterFacts,
    m: &caps::MachineFacts,
) -> std::result::Result<Mechanism, SnapshotRefusal> {
    let csi = caps::csi_machine(cluster, m);
    let ckpt = caps::checkpoint_machine(m);
    match caps::choose(&csi, &ckpt) {
        Mechanism::None => Err(caps::refusal(&csi, &ckpt, m)),
        mech => Ok(mech),
    }
}

/// Why Kairon would not ask for a guest filesystem freeze around a snapshot of this Machine
/// (pure). It does so only for a `MachineSnapshot` of a Running Machine with the guest agent
/// enabled; a FluxVM checkpoint never does.
pub fn quiesce_refusal(mech: Mechanism, m: &Machine) -> Option<SnapshotRefusal> {
    let name = m.name();
    let (reason, fix) = if mech != Mechanism::Disk {
        (
            format!(
                "Machine '{name}' cannot get a disk snapshot here, and a checkpoint does not freeze guest filesystems."
            ),
            "Take an ordinary snapshot, or set up CSI disk snapshots for a PVC-backed Machine.",
        )
    } else if m.phase() != "Running" {
        (
            format!(
                "Machine '{name}' is {}, so no guest can be frozen.",
                m.phase()
            ),
            "Start it, or take an ordinary snapshot.",
        )
    } else if !m.spec.guest_agent.as_ref().is_some_and(|g| g.enabled) {
        (
            format!("Machine '{name}' has no guest agent (spec.guestAgent.enabled is false)."),
            "Enable it and run qemu-guest-agent in the guest, or take an ordinary snapshot.",
        )
    } else {
        return None;
    };
    Some(SnapshotRefusal {
        status: 409,
        reason,
        fix: fix.to_string(),
    })
}

/// Refuses unless Kairon will request a freeze and the guest agent answers right now.
async fn require_quiesce(c: &KubeClient, mech: Mechanism, m: &Machine) -> Result<()> {
    if let Some(refusal) = quiesce_refusal(mech, m) {
        return Err(refusal.into());
    }
    let probe = guest_status(c, m.namespace(), m.name()).await?;
    if probe["connected"].as_bool() != Some(true) {
        return Err(SnapshotRefusal {
            status: 409,
            reason: format!(
                "The guest agent of Machine '{}' is not answering: {}.",
                m.name(),
                probe["reason"].as_str().unwrap_or("no reason given")
            ),
            fix: "Fix the agent, or take an ordinary snapshot.".to_string(),
        }
        .into());
    }
    Ok(())
}

/// Takes a snapshot of `vm` with whichever mechanism works; `name` is the tag/object name
/// (generated when `None`). Never creates an object that cannot succeed.
pub async fn create_snapshot(
    c: &KubeClient,
    ns: &str,
    vm: &str,
    name: Option<&str>,
) -> Result<SnapshotRecord> {
    create_snapshot_with(c, ns, vm, name, false, None).await
}

/// [`create_snapshot`]; `quiesce` creates nothing unless a guest freeze can be requested, and
/// sets `spec.requireQuiesce` so that Kairon fails the snapshot rather than fall back. An older
/// CRD drops that field (see [`SnapshotRecord::require_quiesce`]).
///
/// A checkpoint is saved in its own task. With `reply_within` the record may come back
/// `Saving` or `Unconfirmed`; without it, anything but `Ready` is an error.
pub async fn create_snapshot_with(
    c: &KubeClient,
    ns: &str,
    vm: &str,
    name: Option<&str>,
    quiesce: bool,
    reply_within: Option<Duration>,
) -> Result<SnapshotRecord> {
    if let Some(n) = name {
        refuse_internal_tag(n)?;
    }
    let m = Api::<Machine>::namespaced(c.client(), ns).get(vm).await?;
    let cluster = crate::api::handlers::snapshot_capabilities::gather_cluster(&c.client()).await;
    let facts =
        crate::api::handlers::snapshot_capabilities::machine_facts_for(&c.client(), &m).await;
    let mech = plan_snapshot(&cluster, &facts).map_err(anyhow::Error::new)?;
    if quiesce {
        require_quiesce(c, mech, &m).await?;
    }
    let name = name
        .map(str::to_string)
        .unwrap_or_else(|| generated_name(vm, mech, Utc::now()));
    if mech == Mechanism::Disk {
        let mut wanted = new_snapshot(&m, &name);
        if quiesce {
            wanted
                .spec
                .extra
                .insert("requireQuiesce".into(), true.into());
        }
        let created = snapshots(c, Some(ns))
            .create(&PostParams::default(), &wanted)
            .await
            .with_context(|| format!("creating MachineSnapshot {ns}/{name}"))?;
        return Ok(disk_record(&created));
    }
    caps::valid_tag(&name).map_err(|e| anyhow!("{e} (invalid)"))?;
    refuse_if_busy(c, ns, vm).await?;
    let cm_name = format!("{CHECKPOINT_PREFIX}{name}");
    if configmaps(c, Some(ns)).get_opt(&cm_name).await?.is_some() {
        bail!("a checkpoint named '{name}' already exists for this namespace (conflict)");
    }
    let target = RelayTarget::for_machine(&c.client(), &m).await?;
    if let Ok(live) = target.vm_snapshots().await
        && live.iter().any(|l| l.tag == name)
    {
        bail!("Machine '{vm}' already has a checkpoint named '{name}' (conflict)");
    }
    // Recorded before saving, so the save is visible and blocks a second one while it runs.
    let mut cm = checkpoint_configmap(&m, &name);
    let data = cm.data.get_or_insert_with(Default::default);
    data.insert("state".into(), STATE_SAVING.into());
    data.insert("since".into(), Utc::now().to_rfc3339());
    let api = configmaps(c, Some(ns));
    let saving = api
        .create(&PostParams::default(), &cm)
        .await
        .context("recording the checkpoint")?;
    let record = |cm: &ConfigMap| {
        checkpoint_record(cm).ok_or_else(|| anyhow!("checkpoint record is malformed"))
    };
    let work = async move {
        let (state, note, failure) = match target.vm_snapshot(&name).await {
            Ok(()) => (None, None, None),
            Err(e) => {
                let why = format!("{e:#}");
                log::error!("checkpoint '{name}': {why}");
                if outcome_unknown(&why) {
                    (
                        Some(STATE_UNCONFIRMED),
                        Some(format!("Not confirmed yet: {why}")),
                        None,
                    )
                } else {
                    (Some(STATE_FAILED), Some(why), Some(e))
                }
            }
        };
        if state.is_none()
            && let Ok(Ok(live)) =
                tokio::time::timeout(LIVE_LIST_TIMEOUT, target.vm_snapshots()).await
        {
            let saved = live.iter().find(|l| l.tag == name);
            remember_disk_only(&api, &name, saved.and_then(|l| l.has_memory)).await;
        }
        let marked = mark_checkpoint(&api, &name, state, note).await;
        match failure {
            Some(e) => Err(e),
            None => checkpoint_record(&marked.context("recording the checkpoint's outcome")?)
                .ok_or_else(|| anyhow!("checkpoint record is malformed")),
        }
    };
    let done = detached(work, reply_within).await?;
    let rec = match done {
        Some(rec) => rec,
        None => record(&saving)?,
    };
    if reply_within.is_none() && !rec.ready {
        bail!(
            "checkpoint '{}' is not confirmed; check the snapshot list before relying on it",
            rec.name
        );
    }
    Ok(rec)
}

/// What to tell the caller who asked for a snapshot; never claims more than the record shows.
pub fn created_message(rec: &SnapshotRecord) -> String {
    let (label, name) = (rec.type_label, &rec.name);
    match rec.status.as_str() {
        "Saving" => format!(
            "{label} '{name}' is still saving; the guest is frozen until it finishes. It shows as Ready in the list when done. Do not start another."
        ),
        "Unconfirmed" => format!(
            "{label} '{name}' is not confirmed yet: the node stopped answering before it finished. Watch the list; do not start another."
        ),
        _ => format!("{label} '{name}' created"),
    }
}

/// Writes a SOC audit event for a snapshot action. `soc_ns` is Veyron's own namespace.
pub async fn audit(
    c: &KubeClient,
    soc_ns: &str,
    actor: &str,
    action: &str,
    outcome: &str,
    detail: String,
) {
    log::warn!("{action} by {actor}: {outcome} ({detail})");
    let ev = crate::soc::SecurityEvent::new(
        "audit",
        "low",
        "veyron",
        format!("{action} {outcome}: {detail}"),
    )
    .with_actor(actor.to_string())
    .with_action(action.to_string())
    .with_outcome(outcome.to_string());
    crate::soc::store::append_events(&c.client(), soc_ns, vec![ev]).await;
}

/// True when a relay error means "this kairon-node has no such route" (older build).
pub fn relay_route_missing(err: &str) -> bool {
    err.contains("404") || err.contains("405") || err.contains("501")
}

/// Returns a note for the caller when part of the snapshot outlives the delete.
pub async fn delete_snapshot(c: &KubeClient, ns: &str, name: &str) -> Result<Option<String>> {
    let cm_name = format!("{CHECKPOINT_PREFIX}{name}");
    if let Some(cm) = configmaps(c, Some(ns)).get_opt(&cm_name).await? {
        let mut note = None;
        let record = checkpoint_record(&cm);
        let status = record
            .as_ref()
            .map(|r| r.status.clone())
            .unwrap_or_default();
        if matches!(status.as_str(), "Saving" | "Restoring") {
            bail!("checkpoint '{name}' is {status}; wait for it to finish (conflict)");
        }
        // There may be no data behind a save that failed or was never confirmed.
        let maybe_empty = matches!(status.as_str(), "Failed" | "Unconfirmed");
        if let Some(rec) = record
            && let Ok(m) = Api::<Machine>::namespaced(c.client(), ns)
                .get(&rec.vm_name)
                .await
            && m.status
                .as_ref()
                .and_then(|s| s.runtime_id.as_ref())
                .is_some()
        {
            let target = RelayTarget::for_machine(&c.client(), &m).await?;
            if let Err(e) = target.vm_snapshot_delete(name).await {
                let msg = format!("{e:#}");
                if relay_route_missing(&msg) {
                    note = Some("This kairon-node cannot delete checkpoints yet (it needs the vm-snapshots relay); the record is gone but the checkpoint data stays on the node until the Machine is deleted".to_string());
                } else if maybe_empty {
                    note = Some(format!(
                        "The record is gone. The node did not delete any data: {msg}"
                    ));
                } else {
                    return Err(e.context(format!("deleting checkpoint '{name}' on the node")));
                }
            }
        }
        configmaps(c, Some(ns))
            .delete(&cm_name, &DeleteParams::default())
            .await?;
        return Ok(note);
    }
    if snapshots(c, Some(ns))
        .get_opt(name)
        .await
        .is_ok_and(|s| s.is_none())
        && let Some((m, _)) = untracked_checkpoint(c, ns, name).await?
    {
        RelayTarget::for_machine(&c.client(), &m)
            .await?
            .vm_snapshot_delete(name)
            .await
            .with_context(|| format!("deleting checkpoint '{name}' on the node"))?;
        return Ok(None);
    }
    snapshots(c, Some(ns))
        .delete(name, &DeleteParams::default())
        .await?;
    Ok(None)
}

/// New Machine booting from restored claims. `restored` maps each snapshotted
/// volume name to its new claim; volumes and data disks the snapshot does not cover
/// are dropped so the copy never shares a live PVC with the original.
pub fn restored_machine(
    src: &Machine,
    new_name: &str,
    restored: &BTreeMap<String, String>,
    start: bool,
) -> Result<Machine> {
    let boot = src
        .spec
        .volumes
        .first()
        .ok_or_else(|| anyhow!("Machine '{}' has no volumes", src.name()))?;
    if !restored.contains_key(&boot.name) {
        bail!(
            "snapshot does not cover boot volume '{}' of Machine '{}'",
            boot.name,
            src.name()
        );
    }
    let mut spec = src.spec.clone();
    spec.node_name = None;
    let power = if start { POWER_RUNNING } else { POWER_STOPPED };
    spec.power_state = Some(power.to_string());
    spec.disks.clear();
    spec.volumes.retain(|v| restored.contains_key(&v.name));
    for v in &mut spec.volumes {
        v.claim_name = restored[&v.name].clone();
        v.atlas = None;
    }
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
    Ok(m)
}

fn valid_machine_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 63
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !n.starts_with('-')
        && !n.ends_with('-')
}

/// A checkpoint restore leaves the Machine running, so `spec.powerState` must not ask for it to
/// be off: kairon-node would power the restored guest off again.
fn restore_power_refusal(m: &Machine) -> Option<SnapshotRefusal> {
    let state = m.power_state();
    (!matches!(state, POWER_RUNNING | POWER_PAUSED)).then(|| SnapshotRefusal {
        status: 409,
        reason: format!(
            "Machine '{}' is set to {state}, so Kairon would power it off again right after the restore.",
            m.name()
        ),
        fix: "Start the Machine, then restore.".into(),
    })
}

/// A checkpoint holds its Machine's memory, so it can only go back over that Machine. A caller that named another
/// one expects a copy; restoring anyway would throw away the original's current state.
fn checkpoint_target_refusal(
    snapshot: &str,
    vm: &str,
    new_name: Option<&str>,
) -> Option<SnapshotRefusal> {
    let other = new_name.filter(|n| *n != vm)?;
    Some(SnapshotRefusal {
        status: 409,
        reason: format!(
            "'{snapshot}' holds the running state of Machine '{vm}', so it cannot be restored as '{other}'; nothing was changed (conflict)."
        ),
        fix: format!(
            "To replace the current state of '{vm}', run: veyron snapshot-restore {snapshot} --in-place"
        ),
    })
}

/// Restores a checkpoint in place (the Machine stops and starts from it) or a disk snapshot
/// into new claims and a new Machine named `new_name` (default `<vm>-restored-<stamp>`).
/// `start: false` creates that new Machine stopped; a checkpoint restore ignores it.
pub async fn restore_snapshot(
    c: &KubeClient,
    ns: &str,
    name: &str,
    new_name: Option<&str>,
    start: bool,
) -> Result<serde_json::Value> {
    restore_snapshot_with(c, ns, name, new_name, start, None).await
}

/// [`restore_snapshot`]; with `reply_within` a checkpoint restore may answer `status`
/// `Restoring` or `Unconfirmed` while the node is still working.
pub async fn restore_snapshot_with(
    c: &KubeClient,
    ns: &str,
    name: &str,
    new_name: Option<&str>,
    start: bool,
    reply_within: Option<Duration>,
) -> Result<serde_json::Value> {
    refuse_internal_tag(name)?;
    let machines = Api::<Machine>::namespaced(c.client(), ns);
    let recorded = configmaps(c, Some(ns))
        .get_opt(&format!("{CHECKPOINT_PREFIX}{name}"))
        .await?;
    let mut untracked_memory = None;
    let checkpoint_of = match &recorded {
        Some(cm) => {
            let rec =
                checkpoint_record(cm).ok_or_else(|| anyhow!("checkpoint record is malformed"))?;
            Some(machines.get(&rec.vm_name).await?)
        }
        None if snapshots(c, Some(ns))
            .get_opt(name)
            .await
            .is_ok_and(|s| s.is_none()) =>
        {
            untracked_checkpoint(c, ns, name).await?.map(|(m, found)| {
                untracked_memory = found.has_memory;
                m
            })
        }
        None => None,
    };
    if let Some(m) = checkpoint_of {
        if let Some(refusal) = checkpoint_target_refusal(name, m.name(), new_name) {
            return Err(refusal.into());
        }
        let facts =
            crate::api::handlers::snapshot_capabilities::machine_facts_for(&c.client(), &m).await;
        if facts.backend.contains("firecracker") {
            return Err(anyhow::Error::new(SnapshotRefusal {
                status: 501,
                reason: caps::checkpoint_machine(&facts).reason,
                fix: "Use a QEMU or Cloud Hypervisor Machine.".into(),
            }));
        }
        if let Some(rec) = recorded.as_ref().and_then(checkpoint_record)
            && !rec.ready
        {
            bail!(
                "checkpoint '{name}' is {}; only a Ready one can be restored (conflict)",
                rec.status
            );
        }
        if let Some(refusal) = restore_power_refusal(&m) {
            return Err(refusal.into());
        }
        refuse_if_busy(c, ns, m.name()).await?;
        let target = RelayTarget::for_machine(&c.client(), &m).await?;
        let api = configmaps(c, Some(ns));
        if recorded.is_none() {
            // Taken outside Veyron: record it so the restore can be followed.
            api.create(&PostParams::default(), &checkpoint_configmap(&m, name))
                .await?;
            remember_disk_only(&api, name, untracked_memory).await;
        }
        mark_checkpoint(&api, name, Some(STATE_RESTORING), None).await?;
        let (vm, tag) = (m.name().to_string(), name.to_string());
        let answer = move |status: &str, message: String| {
            serde_json::to_value(crate::api::contract_types::RestoreResult {
                name: tag.clone(),
                vm_name: vm.clone(),
                kind: KIND_VM_STATE.to_string(),
                in_place: true,
                status: Some(status.to_string()),
                message,
                restored_vm: None,
                claims: None,
            })
            .unwrap_or_default()
        };
        let still = answer(
            "Restoring",
            format!(
                "Restore of '{}' from checkpoint '{name}' is still running. Follow it in the snapshot list.",
                m.name()
            ),
        );
        let (vm, tag) = (m.name().to_string(), name.to_string());
        let work = async move {
            let (note, outcome) = match target.vm_restore_snapshot(&tag).await {
                Ok(()) => (
                    None,
                    Ok(answer(
                        "Ready",
                        format!("VM '{vm}' restarted from checkpoint '{tag}'"),
                    )),
                ),
                Err(e) => {
                    let why = format!("{e:#}");
                    log::error!("restore of checkpoint '{tag}': {why}");
                    if outcome_unknown(&why) {
                        let text = format!(
                            "Restore of '{vm}' is not confirmed. Check the machine before restoring again."
                        );
                        (Some(text.clone()), Ok(answer("Unconfirmed", text)))
                    } else {
                        (Some(format!("Last restore failed: {why}")), Err(e))
                    }
                }
            };
            if let Err(e) = mark_checkpoint(&api, &tag, None, note).await {
                log::error!("restore of checkpoint '{tag}': recording the outcome: {e:#}");
            }
            outcome
        };
        let out = detached(work, reply_within).await?.unwrap_or(still);
        if reply_within.is_none() && out["status"] != "Ready" {
            bail!(
                "{}",
                out["message"].as_str().unwrap_or("restore not confirmed")
            );
        }
        return Ok(out);
    }

    let snap = snapshots(c, Some(ns)).get(name).await?;
    let status = snap.status.clone().unwrap_or_default();
    if !status.ready_to_use {
        bail!("snapshot '{name}' is not ready to use yet (conflict)");
    }
    let src = machines
        .get(&snap.spec.machine_name)
        .await
        .with_context(|| {
            format!(
                "Machine '{}' is gone; restore its claims with a MachineSnapshotRestore",
                snap.spec.machine_name
            )
        })?;
    let stamp = Utc::now().format("%m%d%H%M%S");
    let new_name = match new_name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => {
            if !valid_machine_name(n) {
                bail!(
                    "the new Machine name must be 1-63 characters: lowercase letters, digits and dashes (invalid)"
                );
            }
            n.to_string()
        }
        None => format!("{}-restored-{stamp}", src.name()),
    };
    if machines.get_opt(&new_name).await?.is_some() {
        bail!("a Machine named '{new_name}' already exists; choose another name (conflict)");
    }
    let restores = Api::<MachineSnapshotRestore>::namespaced(c.client(), ns);
    let mut claims = BTreeMap::new();
    for vs in &status.volume_snapshots {
        let claim = format!("{new_name}-{}", vs.volume_name);
        let mut r = MachineSnapshotRestore::new(
            &format!("{name}-{}-{stamp}", vs.volume_name),
            MachineSnapshotRestoreSpec {
                snapshot_name: name.to_string(),
                volume_name: Some(vs.volume_name.clone()),
                target_claim_name: claim.clone(),
                storage_class_name: None,
                storage_size: None,
            },
        );
        r.metadata.namespace = Some(ns.to_string());
        restores
            .create(&PostParams::default(), &r)
            .await
            .with_context(|| format!("restoring volume {}", vs.volume_name))?;
        claims.insert(vs.volume_name.clone(), claim);
    }
    let m = restored_machine(&src, &new_name, &claims, start)?;
    machines
        .create(&PostParams::default(), &m)
        .await
        .with_context(|| format!("creating Machine {ns}/{new_name}"))?;
    Ok(
        serde_json::to_value(crate::api::contract_types::RestoreResult {
            name: name.to_string(),
            vm_name: src.name().to_string(),
            kind: KIND_DISK.to_string(),
            in_place: false,
            status: None,
            message: format!(
                "Snapshot '{name}' restored into new VM '{new_name}'; '{}' is unchanged",
                src.name()
            ),
            restored_vm: Some(new_name),
            claims: Some(claims),
        })
        .unwrap_or_default(),
    )
}

// ---------------------------------------------------------------------------
// Guest access (kairon-node relay → QEMU guest agent)
// ---------------------------------------------------------------------------

async fn relay_for(c: &KubeClient, ns: &str, name: &str) -> Result<(Machine, RelayTarget)> {
    let m = Api::<Machine>::namespaced(c.client(), ns).get(name).await?;
    let target = RelayTarget::for_machine(&c.client(), &m).await?;
    Ok((m, target))
}

/// Longest guest command the API will wait for. The relay adds a margin to this for its own HTTP
/// timeout, so an unbounded caller value must not reach that addition.
const MAX_EXEC_TIMEOUT_SECS: u64 = 3600;

/// Accepts the GuestKit/QGA body (`path` + `arg`), `args`, a `command` string run
/// through `/bin/sh -c`, or `powershell` for Windows guests.
pub fn exec_request(params: &serde_json::Value) -> Result<ExecRequest> {
    let timeout = params
        .get("timeout_seconds")
        .or_else(|| params.get("timeoutSeconds"))
        .and_then(|v| v.as_u64())
        .unwrap_or(60)
        .min(MAX_EXEC_TIMEOUT_SECS);
    if let Some(ps) = params.get("powershell").and_then(|v| v.as_str()) {
        return Ok(ExecRequest::powershell(ps, timeout));
    }
    if let Some(cmd) = params.get("command").and_then(|v| v.as_str()) {
        return Ok(ExecRequest::shell(cmd, timeout));
    }
    let path = params
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("guest exec needs `path`, `command` or `powershell`"))?;
    let args = params
        .get("arg")
        .or_else(|| params.get("args"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(ExecRequest {
        path: Some(path.to_string()),
        args,
        powershell: None,
        timeout_seconds: Some(timeout),
    })
}

pub async fn guest_exec(
    c: &KubeClient,
    ns: &str,
    name: &str,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let req = exec_request(params)?;
    let (_, relay) = relay_for(c, ns, name).await?;
    let r = relay.exec(&req).await?;
    Ok(serde_json::json!({
        "exit_code": r.exit_code,
        "exitcode": r.exit_code,
        "stdout": r.stdout,
        "stderr": r.stderr,
    }))
}

/// Largest file moved through `put_file`/`get_file` (it travels base64 inside JSON).
pub const GUEST_FILE_MAX_BYTES: usize = 16 << 20;

pub async fn put_file(
    c: &KubeClient,
    ns: &str,
    name: &str,
    path: &str,
    data: &[u8],
    mode: Option<u32>,
) -> Result<()> {
    if data.len() > GUEST_FILE_MAX_BYTES {
        bail!("file is larger than {} MiB", GUEST_FILE_MAX_BYTES >> 20);
    }
    let (_, relay) = relay_for(c, ns, name).await?;
    relay.put_file(path, data, mode).await
}

pub async fn get_file(c: &KubeClient, ns: &str, name: &str, path: &str) -> Result<(Vec<u8>, u32)> {
    let (_, relay) = relay_for(c, ns, name).await?;
    let (data, mode) = relay.get_file(path, GUEST_FILE_MAX_BYTES).await?;
    if data.len() > GUEST_FILE_MAX_BYTES {
        bail!("file is larger than {} MiB", GUEST_FILE_MAX_BYTES >> 20);
    }
    Ok((data, mode))
}

/// Turns Windows Remote Desktop on or off inside a running guest through the relay.
pub async fn set_windows_rdp(
    c: &KubeClient,
    ns: &str,
    name: &str,
    enable: bool,
) -> Result<crate::kube::windows_rdp::RdpGuestAgentResponse> {
    use crate::kube::windows_rdp::{WINDOWS_DISABLE_RDP_PS1_INLINE, WINDOWS_ENABLE_RDP_PS1_INLINE};
    let script = if enable {
        WINDOWS_ENABLE_RDP_PS1_INLINE
    } else {
        WINDOWS_DISABLE_RDP_PS1_INLINE
    };
    let out = guest_exec(c, ns, name, &serde_json::json!({ "powershell": script })).await?;
    let exit_code = out.get("exit_code").and_then(|v| v.as_i64());
    let success = exit_code == Some(0);
    let verb = if enable { "enabled" } else { "disabled" };
    Ok(crate::kube::windows_rdp::RdpGuestAgentResponse {
        success,
        guest_agent_connected: true,
        is_windows_vm: true,
        message: if success {
            format!("Remote Desktop {verb} in the guest")
        } else {
            format!("PowerShell exited with {exit_code:?}; Remote Desktop may not be {verb}")
        },
        exit_code,
        stdout: out
            .get("stdout")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        stderr: out
            .get("stderr")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        guest_exec: out,
    })
}

/// What to run to ask a guest OS to reboot itself. The command is fixed (no caller input) and is
/// backgrounded after a second so the exec can answer before the guest agent goes down with it.
pub fn soft_reboot_exec_body(guest_os: Option<&str>) -> serde_json::Value {
    let windows = guest_os.is_some_and(|o| o.to_ascii_lowercase().contains("windows"));
    if windows {
        serde_json::json!({"powershell": "Restart-Computer -Force", "timeout_seconds": 15})
    } else {
        serde_json::json!({
            "command": "(sleep 1; systemctl reboot || reboot) >/dev/null 2>&1 &",
            "timeout_seconds": 15,
        })
    }
}

/// Real (non-pseudo) filesystems inside a guest, read through the guest agent with a fixed,
/// read-only `df -P` (PowerShell `Get-PSDrive` for Windows). Empty when the guest cannot be read.
/// Kairon has no KubeVirt VMI to ask, so this is the only way to read the guest's disks.
pub async fn guest_filesystem_rows(c: &KubeClient, ns: &str, name: &str) -> Vec<serde_json::Value> {
    use crate::kube::guest_filesystem as gfs;
    let ran_ok = |r: &serde_json::Value| r["exit_code"].as_i64().unwrap_or(-1) == 0;
    let linux = serde_json::json!({"command": gfs::LINUX_DF_CMD, "timeout_seconds": 10});
    let mut mounts = Vec::new();
    let mut reached_guest = false;
    if let Ok(r) = guest_exec(c, ns, name, &linux).await {
        reached_guest = true;
        if ran_ok(&r) {
            mounts = gfs::parse_linux_df_output(r["stdout"].as_str().unwrap_or(""));
        }
    }
    // `sh` or `df` missing on a reachable guest usually means Windows.
    if mounts.is_empty() && reached_guest {
        let win = serde_json::json!({"powershell": gfs::WINDOWS_FS_PS1, "timeout_seconds": 10});
        if let Ok(r) = guest_exec(c, ns, name, &win).await {
            if ran_ok(&r) {
                mounts = gfs::parse_windows_psdrive_output(r["stdout"].as_str().unwrap_or(""));
            }
        }
    }
    gfs::console_filesystems(&mounts)
}

/// Longest the guest probe may take before the tab reports "not reachable" instead of
/// waiting on the node relay (whose own timeout is 30s).
const GUEST_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);

/// Probes the QEMU guest agent with a harmless `guest-fsfreeze-status`. Always answers
/// within `GUEST_PROBE_TIMEOUT`; never errors on an unreachable agent.
pub async fn guest_status(c: &KubeClient, ns: &str, name: &str) -> Result<serde_json::Value> {
    let m = Api::<Machine>::namespaced(c.client(), ns).get(name).await?;
    let enabled = m.spec.guest_agent.as_ref().is_some_and(|g| g.enabled);
    let (connected, reason) = if !m.is_running() {
        (false, Some(format!("Machine is {}", m.phase())))
    } else if !enabled {
        (false, Some("spec.guestAgent.enabled is false".to_string()))
    } else {
        let probe = async {
            let relay = RelayTarget::for_machine(&c.client(), &m).await?;
            relay.fsfreeze_status().await
        };
        match tokio::time::timeout(GUEST_PROBE_TIMEOUT, probe).await {
            Ok(Ok(_)) => (true, None),
            Ok(Err(e)) => (false, Some(format!("{e:#}"))),
            Err(_) => (
                false,
                Some(format!(
                    "the guest agent did not answer within {}s",
                    GUEST_PROBE_TIMEOUT.as_secs()
                )),
            ),
        }
    };
    Ok(guest_status_json(&m, connected, reason))
}

/// Guest status body: the probe result plus what the Machine object itself knows.
pub fn guest_status_json(
    m: &Machine,
    connected: bool,
    reason: Option<String>,
) -> serde_json::Value {
    let image = &m.spec.image;
    let os = image
        .catalog_name
        .as_deref()
        .or(image.image_ref.as_deref())
        .or(image.path.as_deref())
        .filter(|s| !s.is_empty());
    serde_json::json!({
        "connected": connected,
        "runtime_kind": "qga",
        "guest_agent_connected": connected,
        "agent_enabled": m.spec.guest_agent.as_ref().is_some_and(|g| g.enabled),
        "version": serde_json::Value::Null,
        "capabilities": serde_json::Value::Null,
        "reason": reason,
        "phase": m.phase(),
        "guest_os": os,
        "guest_ip": m.guest_ip(),
        "node": m.node(),
    })
}

/// `GET /vms/:ns/:name/network` body for a Machine: everything its spec says about
/// networking, in one place for the Inspector.
pub fn network_summary(m: &Machine) -> serde_json::Value {
    let net = m.spec.network.as_ref();
    let mode = net.and_then(|n| n.mode.as_deref()).unwrap_or("user");
    let node = m.node();
    let forwards: Vec<_> = net
        .map(|n| {
            n.forwards
                .iter()
                .map(|f| {
                    serde_json::json!({
                        "host_port": f.host_port,
                        "guest_port": f.guest_port,
                        "protocol": f.protocol.as_deref().unwrap_or("tcp"),
                        "node": node,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let egress = net.and_then(|n| n.egress.as_ref()).map(|e| {
        serde_json::json!({
            "mode": serde_json::to_value(e.mode).unwrap_or(serde_json::Value::Null),
            "rule_count": e.rules.len(),
        })
    });
    serde_json::json!({
        "namespace": m.metadata.namespace,
        "name": m.name(),
        "running": m.is_running(),
        "mode": mode,
        "nat": mode == "user",
        "bridge": net.and_then(|n| n.bridge.clone()),
        "mac": net.and_then(|n| n.mac.clone()),
        "guest_ip": m.guest_ip(),
        "guest_ips": m.guest_ips(),
        "node": node,
        "forwards": forwards,
        "extra_interfaces": net.map(|n| n.extra_interfaces.len()).unwrap_or(0),
        "egress": egress,
        "anti_spoof": net.is_some_and(|n| n.anti_spoof),
        "cilium_attach": net.is_some_and(|n| n.cilium_attach),
    })
}

pub async fn machine_network(c: &KubeClient, ns: &str, name: &str) -> Result<serde_json::Value> {
    let m = Api::<Machine>::namespaced(c.client(), ns).get(name).await?;
    Ok(network_summary(&m))
}

/// FluxVM/QEMU runtime logs for the Machine.
pub async fn runtime_logs(c: &KubeClient, ns: &str, name: &str, tail: u32) -> Result<String> {
    let (_, relay) = relay_for(c, ns, name).await?;
    relay.logs(&format!("tail={tail}")).await
}

// ---------------------------------------------------------------------------
// Expose (SSH / RDP)
// ---------------------------------------------------------------------------

/// How a Machine's guest port is reachable from outside.
#[derive(Debug, Clone, PartialEq)]
pub enum ExposeTarget {
    /// A creation-time `spec.network.forwards` entry: `<node IP>:<host_port>`.
    Forward { node: String, host_port: u16 },
    /// A routable guest address a selector-less Service can point at.
    GuestIp(String),
}

/// `user`-mode guests sit behind FluxVM's NAT on a link-local address nothing else
/// can reach, so only a creation-time forward exposes them.
/// Whether a Service endpoint on the guest IP can reach the VM: only bridged (tap/macvtap)
/// guests with a non-link-local address. User-mode networking (the default) hands out
/// QEMU's private `10.0.2.0/24`, which exists only behind FluxVM's NAT.
fn routable_guest_ip(m: &Machine, ip: &str) -> bool {
    let bridged = m
        .spec
        .network
        .as_ref()
        .and_then(|n| n.mode.as_deref())
        .is_some_and(|mode| matches!(mode, "tap" | "macvtap"));
    let parsed = ip.parse::<std::net::IpAddr>();
    let usable = match parsed {
        Ok(std::net::IpAddr::V4(v4)) => {
            !v4.is_link_local() && !v4.is_loopback() && !v4.is_unspecified()
        }
        Ok(std::net::IpAddr::V6(v6)) => !v6.is_loopback() && (v6.segments()[0] & 0xffc0) != 0xfe80,
        Err(_) => false,
    };
    bridged && usable
}

/// A Machine on QEMU user-mode (SLIRP/NAT) networking, the default when no mode is set.
pub fn is_nat_machine(m: &Machine) -> bool {
    m.spec
        .network
        .as_ref()
        .and_then(|n| n.mode.as_deref())
        .is_none_or(|mode| mode == "user")
}

/// First SSH host port tried for NAT machines.
pub const SSH_FORWARD_BASE_PORT: u16 = 2222;

/// Host ports already claimed by any Machine's `spec.network.forwards`. The create request does
/// not know the node yet, so every Machine counts: a port free cluster-wide is free on the node.
pub fn used_host_ports(machines: &[Machine]) -> std::collections::BTreeSet<u16> {
    machines
        .iter()
        .filter_map(|m| m.spec.network.as_ref())
        .flat_map(|n| n.forwards.iter().map(|f| f.host_port))
        .collect()
}

/// Lowest port from 2222 upward that is not in `used`.
pub fn pick_ssh_host_port(used: &std::collections::BTreeSet<u16>) -> Option<u16> {
    (SSH_FORWARD_BASE_PORT..=u16::MAX).find(|p| !used.contains(p))
}

/// Login user a cloud-config names (`user:` or the first `users:` entry), if any.
pub fn cloud_init_user(user_data: &str) -> Option<String> {
    crate::templates::cloud_init_login_user(user_data)
}

pub fn expose_target(m: &Machine, guest_port: u16) -> Result<ExposeTarget> {
    if let Some(f) = m
        .spec
        .network
        .as_ref()
        .and_then(|n| n.forwards.iter().find(|f| f.guest_port == guest_port))
    {
        return Ok(ExposeTarget::Forward {
            node: m.node().unwrap_or_default().to_string(),
            host_port: f.host_port,
        });
    }
    if is_nat_machine(m) {
        bail!(
            "Machine '{}' uses user-mode (NAT) networking: SSH/RDP is reachable only through a port forward set at creation, and this machine has none for port {guest_port}. Recreate it with an SSH key (the console adds a forward) or use tap/macvtap networking (conflict)",
            m.name()
        );
    }
    match m.guest_ip() {
        Some(ip) if routable_guest_ip(m, &ip) => Ok(ExposeTarget::GuestIp(ip)),
        Some(ip) => bail!(
            "Machine '{}' uses user-mode networking (guest {ip} is only reachable through FluxVM's NAT) and has no forward for port {guest_port}; Kairon applies port forwards only at creation, so recreate it with the forward or use tap/macvtap networking (conflict)",
            m.name()
        ),
        None => bail!(
            "Machine '{}' has no guest IP yet (phase {}) (conflict)",
            m.name(),
            m.phase()
        ),
    }
}

pub async fn machine_expose_target(
    c: &KubeClient,
    ns: &str,
    name: &str,
    guest_port: u16,
) -> Result<ExposeTarget> {
    let m = Api::<Machine>::namespaced(c.client(), ns).get(name).await?;
    expose_target(&m, guest_port)
}

/// Drop the Service's pod selector and back it with an EndpointSlice on the guest IP.
/// The slice is owned by the Service, so deleting the Service removes it.
pub async fn bind_service_to_guest(
    c: &KubeClient,
    ns: &str,
    service: &str,
    guest_ip: &str,
) -> Result<()> {
    use k8s_openapi::api::core::v1::Service;
    use k8s_openapi::api::discovery::v1::{Endpoint, EndpointPort, EndpointSlice};
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::OwnerReference;
    use kube::api::{Patch, PatchParams};

    let services = Api::<Service>::namespaced(c.client(), ns);
    let svc = services
        .patch(
            service,
            &PatchParams::default(),
            &Patch::Merge(serde_json::json!({ "spec": { "selector": null } })),
        )
        .await
        .with_context(|| format!("clearing selector on Service {ns}/{service}"))?;
    let ports = svc
        .spec
        .as_ref()
        .and_then(|s| s.ports.clone())
        .unwrap_or_default()
        .into_iter()
        .map(|p| EndpointPort {
            name: p.name,
            port: match p.target_port {
                Some(k8s_openapi::apimachinery::pkg::util::intstr::IntOrString::Int(n)) => Some(n),
                _ => Some(p.port),
            },
            protocol: p.protocol,
            app_protocol: None,
        })
        .collect();
    let slice = EndpointSlice {
        metadata: kube::api::ObjectMeta {
            name: Some(format!("{service}-guest")),
            namespace: Some(ns.to_string()),
            labels: Some(BTreeMap::from([
                (
                    "kubernetes.io/service-name".to_string(),
                    service.to_string(),
                ),
                (
                    "endpointslice.kubernetes.io/managed-by".to_string(),
                    "veyron.io".to_string(),
                ),
            ])),
            owner_references: Some(vec![OwnerReference {
                api_version: "v1".to_string(),
                kind: "Service".to_string(),
                name: service.to_string(),
                uid: svc.metadata.uid.clone().unwrap_or_default(),
                ..Default::default()
            }]),
            ..Default::default()
        },
        address_type: if guest_ip.contains(':') {
            "IPv6"
        } else {
            "IPv4"
        }
        .to_string(),
        endpoints: vec![Endpoint {
            addresses: vec![guest_ip.to_string()],
            ..Default::default()
        }],
        ports: Some(ports),
    };
    let slices = Api::<EndpointSlice>::namespaced(c.client(), ns);
    let pp = PatchParams::apply("veyron").force();
    slices
        .patch(&format!("{service}-guest"), &pp, &Patch::Apply(&slice))
        .await
        .with_context(|| format!("writing EndpointSlice for Service {ns}/{service}"))?;
    Ok(())
}

pub fn forward_json(vm: &str, guest_port: u16, node: &str, host_port: u16) -> serde_json::Value {
    serde_json::json!({
        "enabled": true,
        "service_name": serde_json::Value::Null,
        "service_type": "HostPort",
        "node": node,
        "ports": [{
            "name": if guest_port == 3389 { "rdp" } else { "ssh" },
            "port": host_port,
            "target_port": guest_port,
            "node_port": host_port,
            "protocol": "TCP",
        }],
        "note": format!("'{vm}' forwards node port {host_port} to guest port {guest_port} (set when the Machine was created)"),
    })
}

/// The login user a Machine was created with (`spec.cloudInit.user`), when known.
pub fn machine_ssh_user(m: &Machine) -> Option<String> {
    m.spec
        .cloud_init
        .as_ref()
        .and_then(|c| c.user.as_deref())
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_string)
}

/// `forward_json` for the Machine's forward to `guest_port`, or `None` when it has none.
pub fn forward_expose_json(m: &Machine, guest_port: u16) -> Option<serde_json::Value> {
    match expose_target(m, guest_port) {
        Ok(ExposeTarget::Forward { node, host_port }) => {
            let mut v = forward_json(m.name(), guest_port, &node, host_port);
            if guest_port == 22 {
                if let Some(user) = machine_ssh_user(m) {
                    v["ssh_user"] = serde_json::Value::String(user);
                }
            }
            Some(v)
        }
        _ => None,
    }
}

/// Forward-backed expose for a live Machine; `None` on no forward or lookup failure.
pub async fn machine_forward_json(
    c: &KubeClient,
    ns: &str,
    name: &str,
    guest_port: u16,
) -> Option<serde_json::Value> {
    let m = Api::<Machine>::namespaced(c.client(), ns)
        .get(name)
        .await
        .ok()?;
    forward_expose_json(&m, guest_port)
}

/// Message for refusing to disable a forward-backed expose.
pub const FORWARD_DISABLE_MSG: &str = "This access is a port forward set when the machine was created; it can be changed by recreating the machine.";

// ---------------------------------------------------------------------------
// Backups (MachineBackup / MachineBackupRestore)
// ---------------------------------------------------------------------------

fn backups(c: &KubeClient, ns: Option<&str>) -> Api<MachineBackup> {
    match ns {
        Some(ns) => Api::namespaced(c.client(), ns),
        None => Api::all(c.client()),
    }
}

/// Same shape as `handlers::backups::BackupResponse`.
pub fn backup_json(b: &MachineBackup) -> serde_json::Value {
    let st = b.status.as_ref();
    let phase = st
        .and_then(|s| s.phase.clone())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "Pending".to_string());
    let extra = |path: &str| {
        let mut keys = path.split('.');
        let first = st.and_then(|s| s.extra.get(keys.next()?))?;
        keys.try_fold(first, |v, k| v.get(k))
    };
    // A copy sent to a backup target has a manifest there; otherwise it stays on the node.
    let stored_on = if extra("manifestKey").or(extra("disk.manifestKey")).is_some() {
        Some("Object storage (backup target)".to_string())
    } else if b.spec.atlas.is_some() {
        Some("Atlas".to_string())
    } else {
        extra("nodeName")
            .and_then(|v| v.as_str())
            .filter(|n| !n.is_empty())
            .map(|n| format!("Node {n}"))
    };
    let consistency = extra("disk.quiesced").and_then(|v| v.as_bool()).map(|q| {
        if q {
            "Filesystem-consistent (the guest was frozen)"
        } else {
            "Crash-consistent (the guest was not frozen)"
        }
    });
    let completed = st
        .and_then(|s| s.extra.get("completionTime"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    serde_json::json!({
        "id": b.metadata.name,
        "name": b.metadata.name,
        "vm_name": b.spec.machine_name,
        "namespace": b.metadata.namespace,
        "backup_type": if b.spec.atlas.is_some() {
            "atlas"
        } else {
            b.spec.mode.as_deref().unwrap_or("full")
        },
        "status": phase,
        "size_bytes": extra("disk.sizeBytes").and_then(|v| v.as_u64()),
        "stored_on": stored_on,
        "consistency": consistency,
        "compressed": false,
        "encrypted": false,
        "created_at": b.metadata.creation_timestamp.as_ref().map(|t| t.0.to_rfc3339()).unwrap_or_default(),
        "completed_at": completed,
        "message": st.and_then(|s| s.message.clone()),
    })
}

/// The namespace's MachineBackups as `backup-list` rows, for `vm` only when given. A cluster
/// without the CRD has none; any other failure to list is an error.
pub async fn list_backup_records(
    c: &KubeClient,
    scope_ns: &str,
    vm: Option<&str>,
) -> Result<Vec<SnapshotRecord>> {
    let ns = (scope_ns != "all").then_some(scope_ns);
    let items = match backups(c, ns).list(&ListParams::default()).await {
        Ok(l) => l.items,
        Err(kube::Error::Api(e)) if e.code == 404 => Vec::new(),
        Err(e) => return Err(e).context("listing MachineBackups"),
    };
    Ok(items
        .iter()
        .filter(|b| vm.is_none_or(|v| b.spec.machine_name == v))
        .map(backup_record)
        .collect())
}

pub async fn list_backups(c: &KubeClient, scope_ns: &str) -> Result<Vec<serde_json::Value>> {
    let ns = (scope_ns != "all").then_some(scope_ns);
    Ok(backups(c, ns)
        .list(&ListParams::default())
        .await?
        .items
        .iter()
        .map(backup_json)
        .collect())
}

/// Why Kairon could not back this Machine up with a plain `MachineBackup`. Its controller copies the disks of an
/// image-booted, scheduled Machine; anything else would leave a backup object that never progresses.
pub fn backup_refusal(m: &Machine) -> Option<String> {
    if !m.spec.volumes.is_empty() {
        return Some(format!(
            "Machine '{}' boots from volumes, which a backup does not copy; take a snapshot instead (conflict)",
            m.name()
        ));
    }
    if m.spec.node_name.as_deref().is_none_or(str::is_empty) {
        return Some(format!(
            "Machine '{}' is not on a node yet, so there are no disks to back up (conflict)",
            m.name()
        ));
    }
    None
}

pub async fn create_backup(
    c: &KubeClient,
    ns: &str,
    vm: &str,
    name: &str,
) -> Result<serde_json::Value> {
    let machine = Api::<Machine>::namespaced(c.client(), ns).get(vm).await?;
    if let Some(why) = backup_refusal(&machine) {
        bail!(why);
    }
    let mut b = MachineBackup::new(
        name,
        MachineBackupSpec {
            mode: None,
            machine_name: vm.to_string(),
            quiesce: None,
            atlas: None,
        },
    );
    b.metadata.namespace = Some(ns.to_string());
    b.metadata
        .labels
        .get_or_insert_with(Default::default)
        .insert(LABEL_MANAGED_BY.to_string(), "veyron".to_string());
    let created = backups(c, Some(ns))
        .create(&PostParams::default(), &b)
        .await
        .with_context(|| format!("creating MachineBackup {ns}/{name}"))?;
    Ok(backup_json(&created))
}

/// Kairon restores a backup in place and needs the Machine `Halted` first; a
/// `Stopped` Machine has no runtime left to restore into.
pub async fn restore_backup(c: &KubeClient, ns: &str, name: &str) -> Result<String> {
    let b = backups(c, Some(ns)).get(name).await?;
    let machine = Api::<Machine>::namespaced(c.client(), ns)
        .get(&b.spec.machine_name)
        .await?;
    if machine.phase() != "Halted" {
        bail!(
            "Machine '{}' must be stopped before restoring a backup into it (phase {}) (conflict)",
            machine.name(),
            machine.phase()
        );
    }
    let stamp = Utc::now().format("%m%d%H%M%S");
    let mut r = MachineBackupRestore::new(
        &format!("{name}-restore-{stamp}"),
        MachineBackupRestoreSpec {
            backup_name: name.to_string(),
            machine_name: None,
            storage_class_name: None,
        },
    );
    r.metadata.namespace = Some(ns.to_string());
    let created = Api::<MachineBackupRestore>::namespaced(c.client(), ns)
        .create(&PostParams::default(), &r)
        .await
        .with_context(|| format!("restoring backup {ns}/{name}"))?;
    Ok(created.metadata.name.unwrap_or_default())
}

pub async fn delete_backup(c: &KubeClient, ns: &str, name: &str) -> Result<()> {
    backups(c, Some(ns))
        .delete(name, &DeleteParams::default())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkpoint_is_never_restored_over_a_machine_the_caller_did_not_name() {
        assert!(checkpoint_target_refusal("s1", "web", None).is_none());
        assert!(checkpoint_target_refusal("s1", "web", Some("web")).is_none());
        let r = checkpoint_target_refusal("s1", "web", Some("s1-restored")).unwrap();
        assert_eq!(r.status, 409);
        assert!(r.reason.contains("nothing was changed"));
        assert!(r.fix.contains("--in-place"));
    }

    #[test]
    fn a_machine_backup_is_a_backup_list_row() {
        let b: MachineBackup = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "MachineBackup",
            "metadata": {"name": "nightly-1", "namespace": "prod"},
            "spec": {"machineName": "web"},
            "status": {"phase": "Succeeded", "disk": {"sizeBytes": 1610612736u64}}
        }))
        .unwrap();
        let r = backup_record(&b);
        assert_eq!((r.name.as_str(), r.vm_name.as_str()), ("nightly-1", "web"));
        assert_eq!((r.kind, r.ready), ("backup", true));
        assert_eq!(r.size.as_deref(), Some("1.5Gi"));
    }
    use crate::kairon::{MachineDisk, MachineSpec, MachineVolume, NetworkSpec, PortForward};

    #[test]
    fn network_summary_maps_spec_and_status() {
        let mut m = pvc_machine();
        m.status = Some(crate::kairon::MachineStatus {
            phase: Some("Running".into()),
            node_name: Some("n1".into()),
            guest_ip: Some("10.0.2.15".into()),
            ..Default::default()
        });
        let n = m.spec.network.as_mut().unwrap();
        n.mac = Some("52:54:00:aa:bb:cc".into());
        n.anti_spoof = true;
        n.egress = Some(crate::kairon::egress::EgressPolicy {
            mode: crate::kairon::egress::EgressMode::Allowlist,
            rules: vec![],
        });
        let v = network_summary(&m);
        assert_eq!(v["mode"], "user");
        assert_eq!(v["nat"], true);
        assert_eq!(v["mac"], "52:54:00:aa:bb:cc");
        assert_eq!(v["guest_ip"], "10.0.2.15");
        assert_eq!(v["forwards"][0]["host_port"], 2222);
        assert_eq!(v["forwards"][0]["protocol"], "tcp");
        assert_eq!(v["forwards"][0]["node"], "n1");
        assert_eq!(v["egress"]["mode"], "allowlist");
        assert_eq!(v["egress"]["rule_count"], 0);
        assert_eq!(v["anti_spoof"], true);
        assert_eq!(v["cilium_attach"], false);
    }

    #[test]
    fn network_summary_defaults_for_bare_machine() {
        let m = Machine::new("a", MachineSpec::default());
        let v = network_summary(&m);
        assert_eq!(v["mode"], "user");
        assert!(v["egress"].is_null());
        assert_eq!(v["forwards"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn guest_status_json_reports_spec_facts_when_agent_is_down() {
        let m = Machine::new("a", MachineSpec::default());
        let v = guest_status_json(&m, false, Some("x".into()));
        assert_eq!(v["connected"], false);
        assert_eq!(v["phase"], "Unknown");
        assert_eq!(v["reason"], "x");
    }

    #[test]
    fn forward_expose_json_reports_host_port_only_when_forwarded() {
        let mut m = pvc_machine();
        m.status = Some(crate::kairon::MachineStatus {
            node_name: Some("n1".into()),
            ..Default::default()
        });
        let v = forward_expose_json(&m, 22).expect("forward for 22");
        assert_eq!(v["enabled"], true);
        assert_eq!(v["service_type"], "HostPort");
        assert_eq!(v["node"], "n1");
        assert_eq!(v["ports"][0]["node_port"], 2222);
        assert!(forward_expose_json(&m, 3389).is_none());
        assert!(v.get("ssh_user").is_none(), "unknown user is omitted");
    }

    #[test]
    fn forward_expose_json_carries_the_cloud_init_user() {
        let mut m = pvc_machine();
        m.status = Some(crate::kairon::MachineStatus {
            node_name: Some("n1".into()),
            ..Default::default()
        });
        m.spec.cloud_init = Some(crate::kairon::CloudInitSpec {
            user: Some("ubuntu".into()),
            ..Default::default()
        });
        let v = forward_expose_json(&m, 22).expect("forward for 22");
        assert_eq!(v["ssh_user"], "ubuntu");
        m.spec.cloud_init.as_mut().unwrap().user = Some("  ".into());
        assert!(
            forward_expose_json(&m, 22)
                .unwrap()
                .get("ssh_user")
                .is_none(),
            "blank user is unknown"
        );
    }

    #[test]
    fn expose_prefers_forwards_and_refuses_nat_only_guests() {
        let mut m = pvc_machine();
        m.status = Some(crate::kairon::MachineStatus {
            node_name: Some("n1".into()),
            guest_ip: Some("169.254.0.3".into()),
            ..Default::default()
        });
        assert_eq!(
            expose_target(&m, 22).unwrap(),
            ExposeTarget::Forward {
                node: "n1".into(),
                host_port: 2222
            }
        );
        let err = expose_target(&m, 3389).unwrap_err().to_string();
        assert!(err.contains("user-mode") && err.ends_with("(conflict)"));
        m.status.as_mut().unwrap().guest_ip = Some("10.0.2.15".into());
        assert!(
            expose_target(&m, 3389).is_err(),
            "user-mode QEMU NAT address"
        );
        m.spec.network.as_mut().unwrap().mode = Some("tap".into());
        m.status.as_mut().unwrap().guest_ip = Some("169.254.0.3".into());
        assert!(expose_target(&m, 3389).is_err(), "bridged but link-local");
        m.status.as_mut().unwrap().guest_ip = Some("10.10.0.7".into());
        assert_eq!(
            expose_target(&m, 3389).unwrap(),
            ExposeTarget::GuestIp("10.10.0.7".into())
        );
    }

    #[test]
    fn ssh_forward_port_is_deterministic_and_skips_used() {
        use std::collections::BTreeSet;
        assert_eq!(pick_ssh_host_port(&BTreeSet::new()), Some(2222));
        let used: BTreeSet<u16> = [2222, 2223, 2225].into();
        assert_eq!(pick_ssh_host_port(&used), Some(2224));
        let mut m = pvc_machine();
        m.spec.network = Some(NetworkSpec {
            forwards: vec![PortForward {
                host_port: 2222,
                guest_port: 22,
                protocol: None,
            }],
            ..Default::default()
        });
        assert_eq!(used_host_ports(&[m]), [2222].into());
        assert_eq!(
            cloud_init_user("#cloud-config\nusers:\n  - default\n  - name: ops\n"),
            Some("ops".into())
        );
        assert_eq!(
            cloud_init_user("#cloud-config\nssh_authorized_keys: [a]\n"),
            None
        );
    }

    #[test]
    fn nat_machine_without_forward_explains_nat_even_without_guest_ip() {
        let mut m = pvc_machine();
        m.spec.network = None;
        assert!(is_nat_machine(&m));
        let err = expose_target(&m, 22).unwrap_err().to_string();
        assert!(err.contains("NAT") && err.ends_with("(conflict)"), "{err}");
    }

    #[test]
    fn exec_request_accepts_guestkit_and_shell_bodies() {
        let r = exec_request(&serde_json::json!({"path": "/bin/sh", "arg": ["-c", "id"]})).unwrap();
        assert_eq!(r.path.as_deref(), Some("/bin/sh"));
        assert_eq!(r.args, vec!["-c", "id"]);
        let r =
            exec_request(&serde_json::json!({"command": "uptime", "timeout_seconds": 5})).unwrap();
        assert_eq!(r.args, vec!["-c", "uptime"]);
        assert_eq!(r.timeout_seconds, Some(5));
        let r = exec_request(&serde_json::json!({"powershell": "Get-Date"})).unwrap();
        assert_eq!(r.powershell.as_deref(), Some("Get-Date"));
        assert!(exec_request(&serde_json::json!({})).is_err());
    }

    #[test]
    fn exec_timeout_is_bounded_so_the_relay_margin_cannot_overflow() {
        for t in [u64::MAX, u64::MAX - 14, 1 << 40] {
            let r =
                exec_request(&serde_json::json!({"command": "id", "timeout_seconds": t})).unwrap();
            assert_eq!(r.timeout_seconds, Some(MAX_EXEC_TIMEOUT_SECS));
            // what RelayTarget::exec does with it
            assert!(r.timeout_seconds.unwrap().checked_add(15).is_some());
        }
        let r =
            exec_request(&serde_json::json!({"path": "/bin/true", "timeoutSeconds": 30})).unwrap();
        assert_eq!(r.timeout_seconds, Some(30));
    }

    #[test]
    fn backup_is_refused_when_kairon_could_not_copy_anything() {
        let mut m = Machine::new("web", MachineSpec::default());
        assert!(backup_refusal(&m).unwrap().contains("not on a node"));
        m.spec.node_name = Some("node-1".into());
        assert!(backup_refusal(&m).is_none());
        m.spec.volumes = vec![MachineVolume::default()];
        assert!(backup_refusal(&m).unwrap().contains("boots from volumes"));
    }

    #[test]
    fn backup_maps_to_backup_response_shape() {
        let mut b = MachineBackup::new(
            "nightly",
            MachineBackupSpec {
                mode: None,
                machine_name: "web".into(),
                quiesce: None,
                atlas: None,
            },
        );
        b.metadata.namespace = Some("prod".into());
        let v = backup_json(&b);
        assert_eq!(v["id"], "nightly");
        assert_eq!(v["vm_name"], "web");
        assert_eq!(v["status"], "Pending");
        assert_eq!(v["backup_type"], "full");
    }

    fn pvc_machine() -> Machine {
        let mut m = Machine::new(
            "db",
            MachineSpec {
                node_name: Some("n1".into()),
                volumes: vec![
                    MachineVolume {
                        name: "root".into(),
                        claim_name: "db-root".into(),
                        ..Default::default()
                    },
                    MachineVolume {
                        name: "share".into(),
                        claim_name: "db-share".into(),
                        ..Default::default()
                    },
                ],
                disks: vec![MachineDisk {
                    name: "data".into(),
                    claim_name: "db-data".into(),
                    ..Default::default()
                }],
                network: Some(NetworkSpec {
                    mac: Some("52:54:00:00:00:01".into()),
                    forwards: vec![PortForward {
                        host_port: 2222,
                        guest_port: 22,
                        protocol: None,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        m.metadata.namespace = Some("prod".into());
        m
    }

    #[test]
    fn restored_machine_never_shares_source_claims() {
        let claims = BTreeMap::from([("root".to_string(), "db-restored-root".to_string())]);
        let stopped = restored_machine(&pvc_machine(), "db-restored", &claims, false).unwrap();
        assert_eq!(stopped.spec.power_state.as_deref(), Some(POWER_STOPPED));
        let m = restored_machine(&pvc_machine(), "db-restored", &claims, true).unwrap();
        assert_eq!(m.spec.power_state.as_deref(), Some(POWER_RUNNING));
        assert_eq!(m.spec.volumes.len(), 1);
        assert_eq!(m.spec.volumes[0].claim_name, "db-restored-root");
        assert!(m.spec.disks.is_empty());
        assert!(m.spec.node_name.is_none());
        let net = m.spec.network.as_ref().unwrap();
        assert!(net.mac.is_none() && net.forwards.is_empty());
        assert_eq!(m.namespace(), "prod");
    }

    #[test]
    fn restore_requires_boot_volume() {
        let claims = BTreeMap::from([("share".to_string(), "x".to_string())]);
        assert!(restored_machine(&pvc_machine(), "db-restored", &claims, true).is_err());
    }

    #[test]
    fn records_of_deleted_machines_are_not_listed() {
        let mut kept = checkpoint_record(&checkpoint_configmap(&pvc_machine(), "keep")).unwrap();
        let mut gone = kept.clone();
        kept.namespace = "default".into();
        kept.vm_name = "db".into();
        gone.namespace = "default".into();
        gone.vm_name = "deleted-vm".into();
        let mut other_ns = kept.clone();
        other_ns.namespace = "team-b".into();
        let existing: BTreeSet<(String, String)> =
            [("default".to_string(), "db".to_string())].into();
        let out = without_orphans(vec![kept.clone(), gone, other_ns], &existing);
        assert_eq!(out.len(), 1);
        assert_eq!(
            (out[0].namespace.as_str(), out[0].vm_name.as_str()),
            ("default", "db")
        );
    }

    #[test]
    fn checkpoint_record_round_trips() {
        let cm = checkpoint_configmap(&pvc_machine(), "before-upgrade");
        assert_eq!(
            cm.metadata.name.as_deref(),
            Some("veyron-ckpt-before-upgrade")
        );
        let rec = checkpoint_record(&cm).unwrap();
        assert_eq!(rec.vm_name, "db");
        assert_eq!(rec.name, "before-upgrade");
        assert_eq!(rec.kind, "vm-state");
        let snap = new_snapshot(&pvc_machine(), "s1");
        assert_eq!(disk_record(&snap).vm_name, "db");
    }

    fn k3s_cluster() -> caps::ClusterFacts {
        caps::ClusterFacts {
            crds_present: Some(false),
            controller_present: Some(false),
            storage_classes: vec![caps::StorageClassFact {
                name: "local-path".into(),
                provisioner: "rancher.io/local-path".into(),
                default: true,
            }],
            snapshot_classes: vec![],
        }
    }

    fn longhorn_cluster() -> caps::ClusterFacts {
        caps::ClusterFacts {
            crds_present: Some(true),
            controller_present: Some(true),
            storage_classes: vec![caps::StorageClassFact {
                name: "longhorn".into(),
                provisioner: "driver.longhorn.io".into(),
                default: false,
            }],
            snapshot_classes: vec![caps::SnapshotClassFact {
                name: "ls".into(),
                driver: "driver.longhorn.io".into(),
            }],
        }
    }

    fn running(mut m: Machine) -> Machine {
        m.status = Some(crate::kairon::MachineStatus {
            phase: Some("Running".into()),
            backend: Some("qemu".into()),
            ..Default::default()
        });
        m
    }

    fn image_machine() -> Machine {
        let mut m = Machine::new("demo", MachineSpec::default());
        m.metadata.namespace = Some("default".into());
        running(m)
    }

    fn facts(m: &Machine, class: Option<&str>) -> caps::MachineFacts {
        caps::machine_facts(m, &|_| class.map(str::to_string))
    }

    #[test]
    fn image_booted_machine_gets_a_checkpoint_on_k3s_never_a_doomed_snapshot() {
        let m = image_machine();
        assert_eq!(
            plan_snapshot(&k3s_cluster(), &facts(&m, None)).unwrap(),
            Mechanism::Checkpoint
        );
    }

    #[test]
    fn pvc_machine_on_k3s_local_path_also_gets_a_checkpoint() {
        let m = running(pvc_machine());
        assert_eq!(
            plan_snapshot(&k3s_cluster(), &facts(&m, Some("local-path"))).unwrap(),
            Mechanism::Checkpoint
        );
    }

    #[test]
    fn pvc_machine_with_csi_gets_a_disk_snapshot() {
        let m = running(pvc_machine());
        assert_eq!(
            plan_snapshot(&longhorn_cluster(), &facts(&m, Some("longhorn"))).unwrap(),
            Mechanism::Disk
        );
    }

    #[test]
    fn stopped_machine_without_csi_is_refused_with_409_and_the_fix() {
        let mut m = image_machine();
        m.status.as_mut().unwrap().phase = Some("Stopped".into());
        let r = plan_snapshot(&k3s_cluster(), &facts(&m, None)).unwrap_err();
        assert_eq!(r.status, 409);
        assert!(r.message().contains("Start Machine 'demo'"));
        assert!(r.message().contains("Running or Paused"));
        let e = anyhow::Error::new(r);
        assert!(e.downcast_ref::<SnapshotRefusal>().is_some());
    }

    #[test]
    fn firecracker_machine_without_csi_is_refused_with_501() {
        let mut m = image_machine();
        m.status.as_mut().unwrap().backend = Some("firecracker".into());
        let r = plan_snapshot(&k3s_cluster(), &facts(&m, None)).unwrap_err();
        assert_eq!(r.status, 501);
        assert!(r.message().contains("Firecracker"));
    }

    #[test]
    fn generated_names_fit_checkpoint_tags() {
        let now = DateTime::parse_from_rfc3339("2026-12-07T10:15:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let long = "a-very-long-machine-name-that-keeps-going-and-going";
        let tag = generated_name(long, Mechanism::Checkpoint, now);
        assert!(caps::valid_tag(&tag).is_ok(), "{tag}");
        assert_eq!(tag, "a-very-long-machine-ckpt-20261207-101500");
        assert_eq!(
            generated_name("db", Mechanism::Disk, now),
            "db-snap-20261207-101500"
        );
    }

    #[test]
    fn checkpoint_record_is_owned_by_its_machine_and_labelled_for_the_ui() {
        let mut m = image_machine();
        m.metadata.uid = Some("uid-1".into());
        let cm = checkpoint_configmap(&m, "t1");
        let owner = &cm.metadata.owner_references.as_ref().unwrap()[0];
        assert_eq!(
            (owner.kind.as_str(), owner.uid.as_str()),
            ("Machine", "uid-1")
        );
        let rec = checkpoint_record(&cm).unwrap();
        assert_eq!(rec.type_label, "Checkpoint (RAM+disk)");
        assert!(rec.created.is_some() && rec.reason.is_none());
    }

    #[test]
    fn failed_disk_snapshot_carries_kairons_reason() {
        let mut s = new_snapshot(&pvc_machine(), "s1");
        s.status = Some(crate::kairon::MachineSnapshotStatus {
            phase: Some("Failed".into()),
            message: Some("machine has no PVC-backed spec.volumes to snapshot".into()),
            ..Default::default()
        });
        let r = disk_record(&s);
        assert_eq!(r.status, "Failed");
        assert_eq!(r.type_label, "Disk (CSI)");
        assert_eq!(
            r.reason.as_deref(),
            Some("machine has no PVC-backed spec.volumes to snapshot")
        );
        s.status = Some(crate::kairon::MachineSnapshotStatus {
            phase: Some("Ready".into()),
            ready_to_use: true,
            message: Some("ok".into()),
            ..Default::default()
        });
        assert!(disk_record(&s).reason.is_none());
    }

    #[test]
    fn consistency_is_only_what_the_status_says() {
        let of = |phase, message, ready| disk_consistency(phase, None, message, ready);
        assert_eq!(of("Pending", "", false), "pending");
        assert_eq!(of("Freezing", "requested a freeze", false), "pending");
        assert_eq!(of("Thawing", "waiting for the thaw", false), "pending");
        assert_eq!(of("Failed", "crash-consistent", false), "failed");
        let fell_back = "guest quiesce freeze did not confirm within 30s; proceeding with a crash-consistent snapshot";
        assert_eq!(of("Freezing", fell_back, false), "crash-consistent");
        // Without status.consistency (older Kairon) success proves nothing about the freeze.
        let done = "all volume snapshots are ready to use";
        assert_eq!(of("Succeeded", done, true), "unconfirmed");
        for recorded in ["quiesced", "crash-consistent"] {
            assert_eq!(
                disk_consistency("Succeeded", Some(recorded), done, true),
                recorded
            );
        }
        assert_eq!(
            disk_consistency("Failed", Some("quiesced"), "", false),
            "failed"
        );

        let mut s = new_snapshot(&pvc_machine(), "s1");
        assert_eq!(disk_record(&s).consistency, Some("pending"));
        s.status = serde_json::from_value(serde_json::json!({
            "phase": "Succeeded", "readyToUse": true, "consistency": "quiesced"
        }))
        .unwrap();
        assert_eq!(disk_record(&s).consistency, Some("quiesced"));
        assert_eq!(disk_record(&s).require_quiesce, None);
    }

    #[test]
    fn quiesce_is_refused_when_kairon_would_not_freeze() {
        let mut m = pvc_machine();
        m.status.get_or_insert_with(Default::default).phase = Some("Running".into());
        m.spec.guest_agent = None;
        let why = |mech, m: &Machine| quiesce_refusal(mech, m).map(|r| (r.status, r.reason));
        let (status, reason) = why(Mechanism::Disk, &m).unwrap();
        assert!(
            status == 409 && reason.contains("no guest agent"),
            "{reason}"
        );
        m.spec.guest_agent = serde_json::from_value(serde_json::json!({"enabled": true})).unwrap();
        assert!(why(Mechanism::Disk, &m).is_none());
        let (_, reason) = why(Mechanism::Checkpoint, &m).unwrap();
        assert!(reason.contains("checkpoint does not freeze"), "{reason}");
        m.status.as_mut().unwrap().phase = Some("Paused".into());
        assert!(why(Mechanism::Disk, &m).unwrap().1.contains("Paused"));
    }

    #[test]
    fn a_checkpoint_is_not_ready_until_something_says_so() {
        let m = image_machine();
        let mut cm = checkpoint_configmap(&m, "t1");
        let set = |cm: &mut ConfigMap, state: &str, since: DateTime<Utc>| {
            let d = cm.data.as_mut().unwrap();
            d.insert("state".into(), state.into());
            d.insert("since".into(), since.to_rfc3339());
        };
        set(&mut cm, STATE_SAVING, Utc::now());
        let saving = checkpoint_record(&cm).unwrap();
        assert!(saving.status == "Saving" && !saving.ready);
        assert!(created_message(&saving).contains("still saving"));
        // Kept while the node does not list it yet.
        let kept = merge_checkpoints(vec![saving], &[], "default", "web");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].status, "Saving");
        set(
            &mut cm,
            STATE_SAVING,
            Utc::now() - chrono::Duration::hours(2),
        );
        let stale = checkpoint_record(&cm).unwrap();
        assert_eq!(stale.status, "Unconfirmed");
        // The node listing the tag is the evidence that confirms it.
        let live: VmCheckpoint = serde_json::from_value(serde_json::json!({"tag": "t1"})).unwrap();
        let done = merge_checkpoints(vec![stale], &[live], "default", "web");
        assert!(done.len() == 1 && done[0].ready && done[0].status == "Ready");
        assert!(outcome_unknown(
            "returned 502: context deadline exceeded (Client.Timeout exceeded)"
        ));
        assert!(!outcome_unknown("returned 502: no space left on device"));
    }

    #[test]
    fn live_tags_win_over_records_and_drop_stale_ones() {
        let m = image_machine();
        let recs = vec![
            checkpoint_record(&checkpoint_configmap(&m, "kept")).unwrap(),
            checkpoint_record(&checkpoint_configmap(&m, "gone")).unwrap(),
        ];
        let live = vec![
            VmCheckpoint {
                tag: "kept".into(),
                created_at: Some("2026-12-07T10:00:00Z".into()),
                size_bytes: Some(3 * 1024 * 1024),
                has_memory: Some(true),
            },
            VmCheckpoint {
                tag: "outside".into(),
                created_at: None,
                size_bytes: Some(0),
                has_memory: None,
            },
        ];
        let out = merge_checkpoints(recs, &live, "default", "demo");
        let names: Vec<&str> = out.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["kept", "outside"]);
        assert_eq!(out[0].size.as_deref(), Some("3.0 MiB"));
        assert_eq!(out[1].size, None);
        assert_eq!(out[1].vm_name, "demo");
    }

    #[test]
    fn a_checkpoint_without_memory_is_never_labelled_ram_and_disk() {
        let m = image_machine();
        let live: VmCheckpoint =
            serde_json::from_value(serde_json::json!({"tag": "t1", "has_memory": false})).unwrap();
        let mut cm = checkpoint_configmap(&m, "t1");
        let rec = checkpoint_record(&cm).unwrap();
        for records in [vec![rec], vec![]] {
            let out = merge_checkpoints(records, std::slice::from_ref(&live), "default", "demo");
            assert_eq!(out[0].type_label, TYPE_CHECKPOINT_DISK_ONLY);
        }
        // Remembered on the record for when the node is not asked.
        cm.data
            .as_mut()
            .unwrap()
            .insert("hasMemory".into(), "false".into());
        assert_eq!(
            checkpoint_record(&cm).unwrap().type_label,
            TYPE_CHECKPOINT_DISK_ONLY
        );
    }

    #[test]
    fn fluxvm_temporary_restore_tags_are_hidden_and_refused() {
        let tag = "fluxvm-before-restore-1e4942d1";
        assert!(checkpoint_record(&checkpoint_configmap(&image_machine(), tag)).is_none());
        let err = refuse_internal_tag(tag).unwrap_err();
        assert_eq!(err.downcast_ref::<SnapshotRefusal>().unwrap().status, 409);
        assert!(refuse_internal_tag("before-restore").is_ok());
    }

    #[test]
    fn a_restore_is_refused_while_the_machine_is_meant_to_be_off() {
        let mut m = image_machine();
        for state in [None, Some("Running"), Some("Paused")] {
            m.spec.power_state = state.map(str::to_string);
            assert!(restore_power_refusal(&m).is_none(), "{state:?}");
        }
        for state in ["Halted", "Stopped", "Hibernated"] {
            m.spec.power_state = Some(state.into());
            assert_eq!(restore_power_refusal(&m).unwrap().status, 409, "{state}");
        }
    }

    #[test]
    fn sizes_and_relay_route_detection() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert!(relay_route_missing(
            "relay /vm-snapshots returned 404 Not Found"
        ));
        assert!(!relay_route_missing("relay returned 502 Bad Gateway"));
    }

    #[test]
    fn new_machine_names_are_dns_labels() {
        assert!(valid_machine_name("db-restored"));
        for bad in ["", "Db", "-a", "a-", "a_b", &"a".repeat(64)] {
            assert!(!valid_machine_name(bad), "{bad}");
        }
    }
}

#[cfg(test)]
mod backup_json_tests {
    use super::*;

    fn backup(status: serde_json::Value) -> MachineBackup {
        serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1",
            "kind": "MachineBackup",
            "metadata": {"name": "b", "namespace": "default"},
            "spec": {"machineName": "web"},
            "status": status
        }))
        .unwrap()
    }

    #[test]
    fn says_where_the_copy_is_only_when_kairon_says() {
        let on_node = backup_json(&backup(serde_json::json!({
            "phase": "Succeeded", "nodeName": "n1", "disk": {"sizeBytes": 2048, "quiesced": false}
        })));
        assert_eq!(on_node["stored_on"], "Node n1");
        assert_eq!(on_node["size_bytes"], 2048);
        assert!(
            on_node["consistency"]
                .as_str()
                .unwrap()
                .starts_with("Crash")
        );
        let remote = backup_json(&backup(
            serde_json::json!({"nodeName": "n1", "manifestKey": "k"}),
        ));
        assert!(
            remote["stored_on"]
                .as_str()
                .unwrap()
                .starts_with("Object storage")
        );
        let unknown = backup_json(&backup(serde_json::json!({"phase": "Pending"})));
        assert!(unknown["stored_on"].is_null() && unknown["size_bytes"].is_null());
        // The list handler reads rows through BackupResponse: nothing may be dropped there.
        let row: crate::api::handlers::backups::BackupResponse =
            serde_json::from_value(on_node).unwrap();
        assert_eq!(row.stored_on.as_deref(), Some("Node n1"));
    }
}
