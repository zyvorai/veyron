// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Guided restore: the logic, with no cluster in it.
//!
//! A restore always creates a NEW Machine; it is never done in place over a running one. The flow is
//! preview, then start with the preview hash:
//!
//! * [`preview`] turns what the cluster looks like ([`World`]) and what was asked ([`Norm`]) into a
//!   [`Preview`]: what will be created, what already exists, blockers, warnings and a hash.
//! * [`start`] re-runs the preview on the server. Any blocker, or a hash that differs from the one the
//!   caller confirmed, is refused with the fresh preview (HTTP 409). Nothing is created then.
//! * [`advance`] moves a [`Run`] along (create, poll, finish); [`abort`] asks it to stop.
//!
//! The cluster side (Kairon objects, ConfigMap store, notifications) is behind [`Engine`] and
//! [`RunStore`]; the real ones are in `guided_restore`. Tests use fakes.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Warn when a backup or snapshot is older than this (days) unless the request says otherwise.
pub const DEFAULT_WARN_AGE_DAYS: i64 = 30;

pub const VERIFIED: &str = "mock-only";

pub const NOTE: &str = "Guided restore always creates a new Machine; it never restores over an existing one. \
Tested against a fake cluster; a real restore has not been verified on hardware yet. \
Only a snapshot of a disk or a completed backup can be restored this way; a checkpoint restores in place and is refused.";

// ------------------------------------------------------------------ request

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Source {
    /// `backup` or `snapshot`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    /// Namespace of the backup or snapshot; the server's own when omitted.
    #[serde(default)]
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Target {
    /// Name of the NEW Machine.
    #[serde(default)]
    pub name: String,
    /// Kairon restores into the namespace of the source; any other value is a blocker.
    #[serde(default)]
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Options {
    /// Power the new Machine on when the restore finishes (default: leave it off).
    #[serde(default)]
    pub start: bool,
    /// Warn when the source is older than this many days (default 30).
    #[serde(default)]
    pub warn_age_days: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RestoreRequest {
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub target: Target,
    #[serde(default)]
    pub options: Options,
    /// Only for `POST /restore/start`: the hash the preview returned.
    #[serde(default)]
    pub preview_hash: Option<String>,
}

/// A request with its defaults filled in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Norm {
    pub kind: String,
    pub source_name: String,
    pub source_ns: String,
    pub target_name: String,
    pub target_ns: String,
    pub start: bool,
    pub warn_age_days: i64,
}

pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 63
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !n.starts_with('-')
        && !n.ends_with('-')
}

pub fn normalize(req: &RestoreRequest, default_ns: &str) -> Result<Norm, RestoreError> {
    let kind = req.source.kind.trim().to_ascii_lowercase();
    if kind != "backup" && kind != "snapshot" {
        return Err(RestoreError::Invalid(
            "source.kind must be 'backup' or 'snapshot'".into(),
        ));
    }
    let source_name = req.source.name.trim().to_string();
    if source_name.is_empty() {
        return Err(RestoreError::Invalid("source.name is required".into()));
    }
    let target_name = req.target.name.trim().to_string();
    if target_name.is_empty() {
        return Err(RestoreError::Invalid(
            "target.name is required: a restore always creates a new Machine, so choose its name"
                .into(),
        ));
    }
    let pick = |v: &Option<String>, fallback: &str| {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback)
            .to_string()
    };
    let source_ns = pick(&req.source.namespace, default_ns);
    let target_ns = pick(&req.target.namespace, &source_ns);
    if source_ns == "all" || target_ns == "all" {
        return Err(RestoreError::Invalid(
            "namespace 'all' is not valid for a restore".into(),
        ));
    }
    let warn_age_days = req
        .options
        .warn_age_days
        .filter(|d| *d > 0)
        .unwrap_or(DEFAULT_WARN_AGE_DAYS);
    Ok(Norm {
        kind,
        source_name,
        source_ns,
        target_name,
        target_ns,
        start: req.options.start,
        warn_age_days,
    })
}

// ------------------------------------------------------------------ what the cluster looks like

#[derive(Debug, Clone, Default)]
pub struct SourceFacts {
    /// Phase of the backup or snapshot as Kairon reports it.
    pub status: String,
    pub ready: bool,
    pub created: Option<DateTime<Utc>>,
    /// The Machine it was taken from.
    pub machine: String,
    /// Node holding the backup copy (a FluxVM backup stays on the node that wrote it).
    pub node: Option<String>,
    /// A VM-state checkpoint: Kairon restores those over the running Machine.
    pub in_place_only: bool,
    /// Snapshots: the volumes the snapshot covers.
    pub covered_volumes: Vec<String>,
    pub crash_consistent: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct VolumeFact {
    pub name: String,
    pub storage_class: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MachineFacts {
    pub vcpus: u32,
    pub memory_mib: u64,
    pub root_disk: Option<String>,
    /// Boot volume first, then the others.
    pub volumes: Vec<VolumeFact>,
    pub data_disks: Vec<String>,
    pub network: String,
    pub image: Option<String>,
    pub port_forwards: usize,
    pub device_claims: bool,
}

#[derive(Debug, Clone, Default)]
pub struct QuotaFacts {
    pub name: String,
    pub cpu_hard_m: Option<u64>,
    pub cpu_used_m: u64,
    pub mem_hard_mib: Option<u64>,
    pub mem_used_mib: u64,
}

#[derive(Debug, Clone, Default)]
pub struct NodeFacts {
    pub name: String,
    pub ready: bool,
    pub schedulable: bool,
    pub maintenance: bool,
    pub cpu_total: u32,
    pub cpu_used: u32,
    pub mem_free_mib: u64,
}

impl NodeFacts {
    fn eligible(&self) -> bool {
        self.ready && self.schedulable && !self.maintenance
    }
}

#[derive(Debug, Clone, Default)]
pub struct World {
    pub namespace_exists: bool,
    pub source: Option<SourceFacts>,
    pub machine: Option<MachineFacts>,
    pub target_machine_exists: bool,
    pub existing_claims: Vec<String>,
    pub quotas: Vec<QuotaFacts>,
    pub nodes: Vec<NodeFacts>,
    /// `None`: the list could not be read.
    pub storage_classes: Option<Vec<String>>,
    /// Restores of the same target that are still running (ids).
    pub active_runs: Vec<String>,
}

// ------------------------------------------------------------------ preview

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Finding {
    pub code: String,
    pub message: String,
}

fn finding(code: &str, message: impl Into<String>) -> Finding {
    Finding {
        code: code.into(),
        message: message.into(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub kind: String,
    pub name: String,
    pub namespace: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlannedMachine {
    pub name: String,
    pub namespace: String,
    pub vcpus: u32,
    pub memory_mib: u64,
    pub root_disk: Option<String>,
    pub disks: Vec<String>,
    pub network: String,
    pub image: Option<String>,
    pub power_after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceView {
    pub kind: String,
    pub name: String,
    pub namespace: String,
    pub machine: Option<String>,
    pub status: Option<String>,
    pub created_at: Option<String>,
    pub age_days: Option<i64>,
    pub node: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Preview {
    pub source: SourceView,
    pub target_name: String,
    pub target_namespace: String,
    /// Always false: a restore never overwrites a Machine.
    pub in_place: bool,
    pub machine: Option<PlannedMachine>,
    pub will_create: Vec<Item>,
    pub already_exists: Vec<Item>,
    pub blockers: Vec<Finding>,
    pub warnings: Vec<Finding>,
    pub ok: bool,
    pub preview_hash: String,
    pub verified: String,
    pub note: String,
}

fn tag(f: &[Finding]) -> BTreeSet<&str> {
    f.iter().map(|x| x.code.as_str()).collect()
}

fn cpu_m(vcpus: u32) -> u64 {
    u64::from(vcpus) * 1000
}

/// Build the preview. Pure: the same world gives the same preview and hash. The hash covers what the
/// restore would do and what stops it, not figures that drift (free memory, the age in days).
pub fn preview(n: &Norm, w: &World, now: DateTime<Utc>) -> Preview {
    let mut blockers: Vec<Finding> = Vec::new();
    let mut warnings: Vec<Finding> = Vec::new();
    let mut will_create = Vec::new();
    let mut exists = Vec::new();
    let mut planned = None;
    let age_days = w
        .source
        .as_ref()
        .and_then(|s| s.created)
        .map(|c| (now - c).num_days());
    let view = SourceView {
        kind: n.kind.clone(),
        name: n.source_name.clone(),
        namespace: n.source_ns.clone(),
        machine: w.source.as_ref().map(|s| s.machine.clone()),
        status: w.source.as_ref().map(|s| s.status.clone()),
        created_at: w
            .source
            .as_ref()
            .and_then(|s| s.created)
            .map(|c| c.to_rfc3339()),
        age_days,
        node: w.source.as_ref().and_then(|s| s.node.clone()),
    };

    if !valid_name(&n.target_name) {
        blockers.push(finding(
            "INVALID_TARGET_NAME",
            "The new Machine's name must be 1-63 characters: lowercase letters, digits and dashes, not starting or ending with a dash.",
        ));
    }
    if n.target_ns != n.source_ns {
        blockers.push(finding(
            "CROSS_NAMESPACE",
            format!(
                "Kairon restores into the namespace of the {} ('{}'); '{}' is a different namespace.",
                n.kind, n.source_ns, n.target_ns
            ),
        ));
    } else if !w.namespace_exists {
        blockers.push(finding(
            "NAMESPACE_MISSING",
            format!("Namespace '{}' does not exist.", n.target_ns),
        ));
    }

    match &w.source {
        None => blockers.push(finding(
            "SOURCE_NOT_FOUND",
            format!(
                "No {} named '{}' in namespace '{}'.",
                n.kind, n.source_name, n.source_ns
            ),
        )),
        Some(s) => {
            if s.in_place_only {
                blockers.push(finding(
                    "IN_PLACE_ONLY",
                    format!(
                        "'{}' is a VM-state checkpoint. Kairon restores those over the running Machine, and a guided restore never does that. Restore a disk snapshot or a backup instead.",
                        n.source_name
                    ),
                ));
            }
            if !s.ready && !s.in_place_only {
                let what = if n.kind == "backup" {
                    "a backup must be Complete (Succeeded)"
                } else {
                    "a snapshot must be ready to use"
                };
                blockers.push(finding(
                    "SOURCE_NOT_READY",
                    format!(
                        "The {} is {}: {what} before it can be restored.{}",
                        n.kind,
                        if s.status.is_empty() {
                            "not ready"
                        } else {
                            &s.status
                        },
                        s.message
                            .as_deref()
                            .filter(|m| !m.is_empty())
                            .map(|m| format!(" Kairon says: {m}"))
                            .unwrap_or_default()
                    ),
                ));
            }
            if let Some(days) = age_days
                && days > n.warn_age_days
            {
                warnings.push(finding(
                    "SOURCE_OLD",
                    format!(
                        "This {} is {days} days old (the warning age is {} days); everything written since is lost.",
                        n.kind, n.warn_age_days
                    ),
                ));
            }
            if s.crash_consistent {
                warnings.push(finding(
                    "CRASH_CONSISTENT",
                    "The guest was not frozen when this was taken, so the disk is crash-consistent: databases may need to recover.",
                ));
            }
            if n.kind == "backup" && s.node.is_none() && s.ready {
                warnings.push(finding(
                    "BACKUP_NODE_UNKNOWN",
                    "Kairon has not said which node holds this backup; the restore must run on that node.",
                ));
            }
            if s.machine.is_empty() || w.machine.is_none() {
                blockers.push(finding(
                    "SOURCE_MACHINE_GONE",
                    format!(
                        "The Machine this was taken from ('{}') no longer exists, and the restore needs its settings (size, disks, network) to build the new one.",
                        s.machine
                    ),
                ));
            }
        }
    }

    if w.target_machine_exists {
        blockers.push(finding(
            "TARGET_EXISTS",
            format!(
                "A Machine named '{}' already exists in '{}'. A restore never overwrites a Machine: choose a new name.",
                n.target_name, n.target_ns
            ),
        ));
        exists.push(Item {
            kind: "Machine".into(),
            name: n.target_name.clone(),
            namespace: n.target_ns.clone(),
            detail: "already exists".into(),
        });
    }
    if !w.active_runs.is_empty() {
        blockers.push(finding(
            "RESTORE_ACTIVE",
            format!(
                "Another restore into '{}' is still running ({}).",
                n.target_name,
                w.active_runs.join(", ")
            ),
        ));
    }

    if let (Some(src), Some(m)) = (&w.source, &w.machine) {
        let covered: Vec<&VolumeFact> = if n.kind == "snapshot" {
            m.volumes
                .iter()
                .filter(|v| src.covered_volumes.contains(&v.name))
                .collect()
        } else {
            Vec::new()
        };
        if n.kind == "snapshot" {
            if m.volumes
                .first()
                .is_some_and(|b| !src.covered_volumes.contains(&b.name))
            {
                blockers.push(finding(
                    "BOOT_VOLUME_NOT_COVERED",
                    format!(
                        "The snapshot does not cover the boot volume '{}', so a Machine cannot boot from it.",
                        m.volumes[0].name
                    ),
                ));
            }
            for v in &covered {
                let claim = format!("{}-{}", n.target_name, v.name);
                if w.existing_claims.contains(&claim) {
                    blockers.push(finding(
                        "PVC_EXISTS",
                        format!(
                            "A volume claim named '{claim}' already exists in '{}'; the restore would collide with it. Choose another Machine name.",
                            n.target_ns
                        ),
                    ));
                    exists.push(Item {
                        kind: "PersistentVolumeClaim".into(),
                        name: claim.clone(),
                        namespace: n.target_ns.clone(),
                        detail: "already exists".into(),
                    });
                } else {
                    will_create.push(Item {
                        kind: "PersistentVolumeClaim".into(),
                        name: claim,
                        namespace: n.target_ns.clone(),
                        detail: format!("restored from volume '{}'", v.name),
                    });
                }
                if let (Some(class), Some(have)) = (&v.storage_class, &w.storage_classes)
                    && !have.contains(class)
                {
                    blockers.push(finding(
                        "STORAGE_CLASS_MISSING",
                        format!(
                            "Volume '{}' uses storage class '{class}', which does not exist in the cluster.",
                            v.name
                        ),
                    ));
                }
            }
            if w.storage_classes.is_none() && !covered.is_empty() {
                warnings.push(finding(
                    "STORAGE_CLASSES_UNKNOWN",
                    "The cluster's storage classes could not be read, so they were not checked.",
                ));
            }
            let dropped = m.volumes.len() - covered.len() + m.data_disks.len();
            if dropped > 0 {
                warnings.push(finding(
                    "DISKS_NOT_RESTORED",
                    format!(
                        "{dropped} volume(s) or data disk(s) of the source are not part of this snapshot and will not be attached to the new Machine."
                    ),
                ));
            }
        } else if !m.data_disks.is_empty() || m.volumes.len() > 1 {
            warnings.push(finding(
                "DISKS_NOT_RESTORED",
                "A backup copies the root disk only; the source's data disks and shared volumes are not attached to the new Machine.",
            ));
        }

        let disks: Vec<String> = if n.kind == "snapshot" {
            covered.iter().map(|v| v.name.clone()).collect()
        } else {
            m.root_disk.iter().cloned().collect()
        };
        will_create.insert(
            0,
            Item {
                kind: "Machine".into(),
                name: n.target_name.clone(),
                namespace: n.target_ns.clone(),
                detail: format!(
                    "{} vCPU, {} MiB, {}",
                    m.vcpus,
                    m.memory_mib,
                    if n.start {
                        "powered on"
                    } else {
                        "left powered off"
                    }
                ),
            },
        );
        planned = Some(PlannedMachine {
            name: n.target_name.clone(),
            namespace: n.target_ns.clone(),
            vcpus: m.vcpus,
            memory_mib: m.memory_mib,
            root_disk: m.root_disk.clone(),
            disks,
            network: m.network.clone(),
            image: m.image.clone(),
            power_after: if n.start {
                "Running"
            } else {
                "Halted or Stopped"
            }
            .into(),
        });

        // Quota in the target namespace.
        for q in &w.quotas {
            if let Some(hard) = q.cpu_hard_m
                && q.cpu_used_m + cpu_m(m.vcpus) > hard
            {
                blockers.push(finding(
                    "QUOTA_EXCEEDED",
                    format!(
                        "Quota '{}' in '{}' allows {hard}m CPU and {}m is used; the new Machine needs {}m.",
                        q.name,
                        n.target_ns,
                        q.cpu_used_m,
                        cpu_m(m.vcpus)
                    ),
                ));
            }
            if let Some(hard) = q.mem_hard_mib
                && q.mem_used_mib + m.memory_mib > hard
            {
                blockers.push(finding(
                    "QUOTA_EXCEEDED",
                    format!(
                        "Quota '{}' in '{}' allows {hard} MiB memory and {} MiB is used; the new Machine needs {} MiB.",
                        q.name, n.target_ns, q.mem_used_mib, m.memory_mib
                    ),
                ));
            }
        }

        // Capacity. A backup copy lives on one node, so the Machine must fit there.
        let candidates: Vec<&NodeFacts> = w
            .nodes
            .iter()
            .filter(|nd| nd.eligible())
            .filter(|nd| src.node.as_deref().is_none_or(|b| b == nd.name))
            .collect();
        if w.nodes.is_empty() {
            warnings.push(finding(
                "NODES_UNKNOWN",
                "The cluster's nodes could not be read, so capacity was not checked.",
            ));
        } else {
            let fits_mem = candidates.iter().any(|nd| nd.mem_free_mib >= m.memory_mib);
            let fits_cpu = candidates.iter().any(|nd| nd.cpu_total >= m.vcpus);
            let spare_cpu = candidates
                .iter()
                .any(|nd| nd.cpu_total.saturating_sub(nd.cpu_used) >= m.vcpus);
            let where_ = match &src.node {
                Some(b) if n.kind == "backup" => format!("node '{b}' (where the backup is)"),
                _ => "any schedulable node".to_string(),
            };
            if !fits_mem || !fits_cpu {
                let msg = format!(
                    "No capacity for {} vCPU and {} MiB on {where_}.",
                    m.vcpus, m.memory_mib
                );
                if n.start {
                    blockers.push(finding("NO_CAPACITY", msg));
                } else {
                    warnings.push(finding(
                        "NO_CAPACITY",
                        format!("{msg} It can be restored powered off, but it will not start until there is room."),
                    ));
                }
            } else if !spare_cpu && n.start {
                warnings.push(finding(
                    "CPU_OVERCOMMIT",
                    format!("All vCPUs on {where_} are already assigned; the new Machine will share them."),
                ));
            }
        }

        // Notes about what the copy is and is not.
        if let Some(img) = &m.image {
            warnings.push(finding(
                "IMAGE_NOTE",
                format!(
                    "The source boots from image '{img}'. The restored disk replaces the image's disk, so the guest is as it was when the {} was taken, not as the image is now.",
                    n.kind
                ),
            ));
        }
        if m.port_forwards > 0 {
            warnings.push(finding(
                "NETWORK_RESET",
                "The new Machine gets a new MAC address and none of the source's port forwards (they would clash with the original).",
            ));
        }
        if m.device_claims {
            warnings.push(finding(
                "DEVICE_CLAIMS",
                if n.kind == "backup" {
                    "The source uses passthrough devices (GPU or SR-IOV); they are not attached to the copy."
                } else {
                    "The source uses passthrough devices (GPU or SR-IOV); the copy refers to the same device claims and cannot start while the source holds them."
                },
            ));
        }
    }

    let ok = blockers.is_empty();
    let preview_hash = hash(
        n,
        w,
        &blockers,
        &warnings,
        planned.as_ref(),
        &will_create,
        &exists,
    );
    Preview {
        source: view,
        target_name: n.target_name.clone(),
        target_namespace: n.target_ns.clone(),
        in_place: false,
        machine: planned,
        will_create,
        already_exists: exists,
        blockers,
        warnings,
        ok,
        preview_hash,
        verified: VERIFIED.into(),
        note: NOTE.into(),
    }
}

fn hash(
    n: &Norm,
    w: &World,
    blockers: &[Finding],
    warnings: &[Finding],
    planned: Option<&PlannedMachine>,
    will_create: &[Item],
    exists: &[Item],
) -> String {
    let mut c = format!(
        "{}|{}/{}|{}/{}|start={}\n",
        n.kind, n.source_ns, n.source_name, n.target_ns, n.target_name, n.start
    );
    if let Some(s) = &w.source {
        c.push_str(&format!(
            "src {}|{}|{}|{}|{}\n",
            s.status,
            s.ready,
            s.machine,
            s.created.map(|d| d.to_rfc3339()).unwrap_or_default(),
            s.node.clone().unwrap_or_default()
        ));
    }
    if let Some(p) = planned {
        c.push_str(&format!(
            "machine {}|{}|{:?}|{:?}|{}|{:?}\n",
            p.vcpus, p.memory_mib, p.root_disk, p.disks, p.network, p.image
        ));
    }
    for i in will_create.iter().chain(exists) {
        c.push_str(&format!("item {}|{}|{}\n", i.kind, i.namespace, i.name));
    }
    for t in tag(blockers) {
        c.push_str(&format!("blocker {t}\n"));
    }
    for t in tag(warnings) {
        c.push_str(&format!("warning {t}\n"));
    }
    hex::encode(Sha256::digest(c.as_bytes()))
}

// ------------------------------------------------------------------ runs

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Succeeded,
    Failed,
    Aborted,
}

impl RunStatus {
    pub fn finished(self) -> bool {
        self != RunStatus::Running
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PhaseRec {
    pub name: String,
    /// `running`, `done`, `failed` or `aborted`.
    pub state: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub status: RunStatus,
    pub kind: String,
    pub source_name: String,
    pub source_namespace: String,
    pub target_name: String,
    pub target_namespace: String,
    pub start_machine: bool,
    pub preview_hash: String,
    pub requested_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
    pub phase: String,
    pub phases: Vec<PhaseRec>,
    /// Kairon objects this restore created, as `Kind/name`.
    pub objects: Vec<String>,
    pub message: Option<String>,
    pub begun: bool,
    pub abort_requested: bool,
    /// The completion or failure notification and audit event were sent.
    pub announced: bool,
    pub abort_note: String,
    pub verified: String,
    pub note: String,
    /// The ConfigMap's resource version; not stored.
    #[serde(skip)]
    pub version: Option<String>,
}

pub const ABORT_NOTE: &str = "Abort is best effort. It stops Veyron from going further and deletes Kairon restore requests that have not finished, \
but Kairon has no way to interrupt a disk copy already running on a node. The new Machine and any restored volumes are left in place for you to inspect or delete.";

impl Run {
    pub fn norm(&self) -> Norm {
        Norm {
            kind: self.kind.clone(),
            source_name: self.source_name.clone(),
            source_ns: self.source_namespace.clone(),
            target_name: self.target_name.clone(),
            target_ns: self.target_namespace.clone(),
            start: self.start_machine,
            warn_age_days: DEFAULT_WARN_AGE_DAYS,
        }
    }
}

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

#[derive(Debug)]
pub enum RestoreError {
    Invalid(String),
    /// The fresh preview has blockers.
    Blocked(Box<Preview>),
    /// No blockers, but the preview is not the one the caller confirmed.
    Changed(Box<Preview>),
    NotFound(String),
    Finished(String),
    Cluster(String),
    Store(StoreError),
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RestoreError::Invalid(m)
            | RestoreError::NotFound(m)
            | RestoreError::Finished(m)
            | RestoreError::Cluster(m) => f.write_str(m),
            RestoreError::Blocked(p) => write!(
                f,
                "the restore is blocked: {}",
                p.blockers
                    .iter()
                    .map(|b| b.message.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            RestoreError::Changed(_) => f.write_str(
                "the restore preview changed since you confirmed it; review the new preview and confirm its hash",
            ),
            RestoreError::Store(e) => write!(f, "{e}"),
        }
    }
}

impl From<StoreError> for RestoreError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound(m) => RestoreError::NotFound(m),
            other => RestoreError::Store(other),
        }
    }
}

/// How far a restore has got, as the engine sees it.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// Still going, in this phase.
    Phase {
        name: String,
        message: Option<String>,
    },
    Complete(Option<String>),
    Failed(String),
}

#[allow(async_fn_in_trait)]
pub trait Engine: Send + Sync {
    /// Read everything the preview needs. `active_runs` is filled in by the caller.
    async fn gather(&self, n: &Norm) -> Result<World, String>;
    /// Create the Kairon objects. Returns them as `Kind/name`.
    async fn begin(&self, run: &Run) -> Result<Vec<String>, String>;
    async fn poll(&self, run: &Run) -> Result<Progress, String>;
    /// Delete restore requests that have not finished. Returns what was done, in words.
    async fn cancel(&self, run: &Run) -> Result<String, String>;
    /// Write a SOC audit event.
    async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String);
    /// Tell the notification channels how a restore ended.
    async fn notify(&self, run: &Run);
}

#[allow(async_fn_in_trait)]
pub trait RunStore: Send + Sync {
    async fn create(&self, r: &Run) -> Result<(), StoreError>;
    async fn get(&self, id: &str) -> Result<Run, StoreError>;
    async fn list(&self) -> Result<Vec<Run>, StoreError>;
    async fn save(&self, r: &Run) -> Result<(), StoreError>;
}

fn ts(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn new_id(now: DateTime<Utc>) -> String {
    use rand::Rng;
    let tail: u32 = rand::thread_rng().gen_range(0..0xff_ffff);
    format!("rr-{}-{tail:06x}", now.format("%Y%m%d%H%M%S"))
}

async fn fresh<E: Engine, S: RunStore>(
    engine: &E,
    store: &S,
    n: &Norm,
    now: DateTime<Utc>,
) -> Result<Preview, RestoreError> {
    let mut w = engine.gather(n).await.map_err(RestoreError::Cluster)?;
    w.active_runs = store
        .list()
        .await?
        .into_iter()
        .filter(|r| {
            r.status == RunStatus::Running
                && r.target_name == n.target_name
                && r.target_namespace == n.target_ns
        })
        .map(|r| r.id)
        .collect();
    Ok(preview(n, &w, now))
}

/// `POST /restore/preview`.
pub async fn make_preview<E: Engine, S: RunStore>(
    engine: &E,
    store: &S,
    req: &RestoreRequest,
    default_ns: &str,
    now: DateTime<Utc>,
) -> Result<Preview, RestoreError> {
    let n = normalize(req, default_ns)?;
    fresh(engine, store, &n, now).await
}

/// `POST /restore/start`: re-run the preview now; refuse on any blocker or a changed hash.
pub async fn start<E: Engine, S: RunStore>(
    engine: &E,
    store: &S,
    req: &RestoreRequest,
    default_ns: &str,
    by: &str,
    now: DateTime<Utc>,
) -> Result<Run, RestoreError> {
    let n = normalize(req, default_ns)?;
    let given = req
        .preview_hash
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| {
            RestoreError::Invalid(
                "preview_hash is required: run the preview first and pass its preview_hash".into(),
            )
        })?;
    let p = fresh(engine, store, &n, now).await?;
    let detail = format!(
        "{} {}/{} into new Machine {}/{}",
        n.kind, n.source_ns, n.source_name, n.target_ns, n.target_name
    );
    if !p.ok {
        engine
            .audit(by, "restore.start", "refused: blocked", detail)
            .await;
        return Err(RestoreError::Blocked(Box::new(p)));
    }
    if p.preview_hash != given {
        engine
            .audit(by, "restore.start", "refused: preview changed", detail)
            .await;
        return Err(RestoreError::Changed(Box::new(p)));
    }
    let run = Run {
        id: new_id(now),
        status: RunStatus::Running,
        kind: n.kind.clone(),
        source_name: n.source_name.clone(),
        source_namespace: n.source_ns.clone(),
        target_name: n.target_name.clone(),
        target_namespace: n.target_ns.clone(),
        start_machine: n.start,
        preview_hash: p.preview_hash,
        requested_by: by.to_string(),
        created_at: ts(now),
        updated_at: ts(now),
        finished_at: None,
        phase: "Accepted".into(),
        phases: vec![PhaseRec {
            name: "Accepted".into(),
            state: "done".into(),
            started_at: ts(now),
            finished_at: Some(ts(now)),
            message: Some("Preview re-checked on the server: no blockers.".into()),
        }],
        objects: vec![],
        message: None,
        begun: false,
        abort_requested: false,
        announced: false,
        abort_note: ABORT_NOTE.into(),
        verified: VERIFIED.into(),
        note: NOTE.into(),
        version: None,
    };
    store.create(&run).await?;
    engine
        .audit(
            by,
            "restore.start",
            "accepted",
            format!("{detail} (run {})", run.id),
        )
        .await;
    Ok(run)
}

fn enter_phase(run: &mut Run, name: &str, message: Option<String>, now: DateTime<Utc>) {
    if run.phase == name {
        if let Some(p) = run.phases.last_mut() {
            p.message = message.or(p.message.take());
        }
        return;
    }
    close_phase(run, "done", None, now);
    run.phase = name.to_string();
    run.phases.push(PhaseRec {
        name: name.to_string(),
        state: "running".into(),
        started_at: ts(now),
        finished_at: None,
        message,
    });
}

fn close_phase(run: &mut Run, state: &str, message: Option<String>, now: DateTime<Utc>) {
    if let Some(p) = run.phases.last_mut()
        && p.state == "running"
    {
        p.state = state.to_string();
        p.finished_at = Some(ts(now));
        if message.is_some() {
            p.message = message;
        }
    }
}

fn finish(run: &mut Run, status: RunStatus, message: String, now: DateTime<Utc>) {
    let phase_state = match status {
        RunStatus::Succeeded => "done",
        RunStatus::Aborted => "aborted",
        _ => "failed",
    };
    close_phase(run, phase_state, Some(message.clone()), now);
    run.status = status;
    run.phase = match status {
        RunStatus::Succeeded => "Complete",
        RunStatus::Aborted => "Aborted",
        _ => "Failed",
    }
    .to_string();
    run.message = Some(message);
    run.finished_at = Some(ts(now));
}

/// Move one run forward: create the Kairon objects on the first call, then follow them. Safe to
/// call again and again; a stale save (another replica got there first) is dropped and retried at
/// the next tick.
pub async fn advance<E: Engine, S: RunStore>(
    engine: &E,
    store: &S,
    id: &str,
    now: DateTime<Utc>,
) -> Result<Run, RestoreError> {
    let mut run = store.get(id).await?;
    if run.status.finished() {
        if !run.announced {
            announce(engine, store, &mut run).await;
        }
        return Ok(run);
    }
    if run.abort_requested {
        let msg = match engine.cancel(&run).await {
            Ok(m) => m,
            Err(e) => format!("Could not cancel everything: {e}"),
        };
        finish(&mut run, RunStatus::Aborted, msg, now);
    } else if !run.begun {
        match engine.begin(&run).await {
            Ok(objects) => {
                run.begun = true;
                run.objects = objects;
                enter_phase(
                    &mut run,
                    "Restoring",
                    Some("Kairon restore requests created.".into()),
                    now,
                );
            }
            Err(e) => finish(&mut run, RunStatus::Failed, e, now),
        }
    } else {
        match engine.poll(&run).await {
            Ok(Progress::Phase { name, message }) => enter_phase(&mut run, &name, message, now),
            Ok(Progress::Complete(m)) => {
                let msg = m.unwrap_or_else(|| {
                    format!(
                        "Machine {}/{} restored from {} '{}'.",
                        run.target_namespace, run.target_name, run.kind, run.source_name
                    )
                });
                finish(&mut run, RunStatus::Succeeded, msg, now);
            }
            Ok(Progress::Failed(m)) => finish(&mut run, RunStatus::Failed, m, now),
            // A read that failed once is not a failed restore; try again at the next tick.
            Err(e) => {
                log::warn!("restore {}: could not read progress: {e}", run.id);
                return Ok(run);
            }
        }
    }
    run.updated_at = ts(now);
    match store.save(&run).await {
        Ok(()) => {}
        Err(StoreError::Conflict(_)) => return store.get(id).await.map_err(Into::into),
        Err(e) => return Err(e.into()),
    }
    if run.status.finished() {
        // Saved as finished first, so a crash here repeats the announcement at worst.
        announce(engine, store, &mut run).await;
    }
    Ok(run)
}

async fn announce<E: Engine, S: RunStore>(engine: &E, store: &S, run: &mut Run) {
    let (action, outcome) = match run.status {
        RunStatus::Succeeded => ("restore.complete", "success"),
        RunStatus::Aborted => ("restore.abort", "aborted"),
        _ => ("restore.failed", "failure"),
    };
    engine
        .audit(
            &run.requested_by,
            action,
            outcome,
            format!(
                "{} {}/{} into {}/{} (run {}): {}",
                run.kind,
                run.source_namespace,
                run.source_name,
                run.target_namespace,
                run.target_name,
                run.id,
                run.message.clone().unwrap_or_default()
            ),
        )
        .await;
    engine.notify(run).await;
    run.announced = true;
    if store.save(run).await.is_err() {
        // Re-read the version and try once more; if that fails the next tick announces again.
        if let Ok(cur) = store.get(&run.id).await {
            run.version = cur.version;
            let _ = store.save(run).await;
        }
    }
}

/// `POST /restore/runs/:id/abort`.
pub async fn abort<E: Engine, S: RunStore>(
    engine: &E,
    store: &S,
    id: &str,
    by: &str,
    now: DateTime<Utc>,
) -> Result<Run, RestoreError> {
    let mut run = store.get(id).await?;
    if run.status.finished() {
        return Err(RestoreError::Finished(format!(
            "restore {id} already ended ({:?})",
            run.status
        )));
    }
    run.abort_requested = true;
    run.updated_at = ts(now);
    store.save(&run).await?;
    engine
        .audit(by, "restore.abort", "requested", format!("run {id}"))
        .await;
    advance(engine, store, id, now).await
}

/// Advance every running run, and announce finished ones that were not announced.
pub async fn advance_all<E: Engine, S: RunStore>(engine: &E, store: &S, now: DateTime<Utc>) {
    let Ok(all) = store.list().await else {
        return;
    };
    for r in all.iter().filter(|r| !r.status.finished() || !r.announced) {
        if let Err(e) = advance(engine, store, &r.id, now).await {
            log::warn!("restore {}: {e}", r.id);
        }
    }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Mutex;

    pub fn now() -> DateTime<Utc> {
        "2026-12-16T12:00:00Z".parse().unwrap()
    }

    pub fn norm(kind: &str) -> Norm {
        Norm {
            kind: kind.into(),
            source_name: "b1".into(),
            source_ns: "default".into(),
            target_name: "web-copy".into(),
            target_ns: "default".into(),
            start: false,
            warn_age_days: 30,
        }
    }

    pub fn node(name: &str, mem: u64) -> NodeFacts {
        NodeFacts {
            name: name.into(),
            ready: true,
            schedulable: true,
            maintenance: false,
            cpu_total: 8,
            cpu_used: 2,
            mem_free_mib: mem,
        }
    }

    pub fn good_world(kind: &str) -> World {
        World {
            namespace_exists: true,
            source: Some(SourceFacts {
                status: if kind == "backup" {
                    "Succeeded"
                } else {
                    "Ready"
                }
                .into(),
                ready: true,
                created: Some(now() - chrono::Duration::days(2)),
                machine: "web".into(),
                node: (kind == "backup").then(|| "n1".to_string()),
                covered_volumes: vec!["root".into()],
                ..Default::default()
            }),
            machine: Some(MachineFacts {
                vcpus: 2,
                memory_mib: 4096,
                root_disk: Some("20Gi".into()),
                volumes: if kind == "snapshot" {
                    vec![VolumeFact {
                        name: "root".into(),
                        storage_class: Some("fast".into()),
                    }]
                } else {
                    vec![]
                },
                network: "user".into(),
                ..Default::default()
            }),
            nodes: vec![node("n1", 16384)],
            storage_classes: Some(vec!["fast".into()]),
            ..Default::default()
        }
    }

    fn codes(f: &[Finding]) -> Vec<&str> {
        f.iter().map(|x| x.code.as_str()).collect()
    }

    #[test]
    fn a_clean_world_has_no_blockers_and_plans_a_new_machine() {
        let p = preview(&norm("snapshot"), &good_world("snapshot"), now());
        assert!(p.ok, "{:?}", p.blockers);
        assert!(!p.in_place);
        assert_eq!(p.machine.as_ref().unwrap().name, "web-copy");
        let kinds: Vec<_> = p.will_create.iter().map(|i| i.kind.as_str()).collect();
        assert_eq!(kinds, ["Machine", "PersistentVolumeClaim"]);
        assert_eq!(p.will_create[1].name, "web-copy-root");
        assert_eq!(p.preview_hash.len(), 64);
    }

    #[test]
    fn every_blocker_is_reported() {
        let mut w = good_world("snapshot");
        w.target_machine_exists = true;
        w.existing_claims = vec!["web-copy-root".into()];
        w.storage_classes = Some(vec!["slow".into()]);
        w.quotas = vec![QuotaFacts {
            name: "q".into(),
            cpu_hard_m: Some(3000),
            cpu_used_m: 2000,
            mem_hard_mib: Some(8192),
            mem_used_mib: 6000,
        }];
        w.active_runs = vec!["rr-1".into()];
        let mut n = norm("snapshot");
        n.start = true;
        w.nodes = vec![node("n1", 1024)];
        let p = preview(&n, &w, now());
        let c = codes(&p.blockers);
        for want in [
            "TARGET_EXISTS",
            "PVC_EXISTS",
            "STORAGE_CLASS_MISSING",
            "QUOTA_EXCEEDED",
            "NO_CAPACITY",
            "RESTORE_ACTIVE",
        ] {
            assert!(c.contains(&want), "missing {want} in {c:?}");
        }
        assert!(!p.ok);
        assert_eq!(p.already_exists.len(), 2);
    }

    #[test]
    fn source_problems_block() {
        let mut w = good_world("backup");
        w.source.as_mut().unwrap().ready = false;
        w.source.as_mut().unwrap().status = "Running".into();
        let p = preview(&norm("backup"), &w, now());
        assert_eq!(codes(&p.blockers), ["SOURCE_NOT_READY"]);
        assert!(p.blockers[0].message.contains("Complete"));

        let none = World {
            namespace_exists: true,
            ..Default::default()
        };
        assert_eq!(
            codes(&preview(&norm("backup"), &none, now()).blockers),
            ["SOURCE_NOT_FOUND"]
        );

        let mut ck = good_world("snapshot");
        ck.source.as_mut().unwrap().in_place_only = true;
        assert!(codes(&preview(&norm("snapshot"), &ck, now()).blockers).contains(&"IN_PLACE_ONLY"));

        let mut gone = good_world("backup");
        gone.machine = None;
        assert!(
            codes(&preview(&norm("backup"), &gone, now()).blockers)
                .contains(&"SOURCE_MACHINE_GONE")
        );

        let mut n = norm("backup");
        n.target_ns = "other".into();
        assert!(
            codes(&preview(&n, &good_world("backup"), now()).blockers).contains(&"CROSS_NAMESPACE")
        );
        n = norm("backup");
        n.target_name = "Bad_Name".into();
        assert!(
            codes(&preview(&n, &good_world("backup"), now()).blockers)
                .contains(&"INVALID_TARGET_NAME")
        );
    }

    #[test]
    fn a_backup_must_fit_on_the_node_that_holds_it() {
        let mut w = good_world("backup");
        w.nodes = vec![node("n1", 1024), node("n2", 65536)];
        let mut n = norm("backup");
        n.start = true;
        let p = preview(&n, &w, now());
        assert!(codes(&p.blockers).contains(&"NO_CAPACITY"));
        assert!(p.blockers[0].message.contains("n1"));
        // Powered off, it can still be restored; the capacity problem is a warning.
        n.start = false;
        let p = preview(&n, &w, now());
        assert!(p.ok);
        assert!(codes(&p.warnings).contains(&"NO_CAPACITY"));
    }

    #[test]
    fn warnings_do_not_block() {
        let mut w = good_world("backup");
        w.source.as_mut().unwrap().created = Some(now() - chrono::Duration::days(45));
        w.source.as_mut().unwrap().crash_consistent = true;
        let m = w.machine.as_mut().unwrap();
        m.image = Some("ubuntu-24".into());
        m.port_forwards = 1;
        m.data_disks = vec!["data".into()];
        let p = preview(&norm("backup"), &w, now());
        assert!(p.ok);
        let c = codes(&p.warnings);
        for want in [
            "SOURCE_OLD",
            "CRASH_CONSISTENT",
            "IMAGE_NOTE",
            "NETWORK_RESET",
            "DISKS_NOT_RESTORED",
        ] {
            assert!(c.contains(&want), "missing {want} in {c:?}");
        }
    }

    #[test]
    fn the_hash_ignores_drift_and_follows_what_matters() {
        let n = norm("snapshot");
        let base = preview(&n, &good_world("snapshot"), now());
        // Free memory and the clock move; the hash does not.
        let mut w = good_world("snapshot");
        w.nodes = vec![node("n1", 9000)];
        assert_eq!(
            base.preview_hash,
            preview(&n, &w, now() + chrono::Duration::hours(3)).preview_hash
        );
        // A changed backup, a new blocker or another name do change it.
        let mut w = good_world("snapshot");
        w.source.as_mut().unwrap().status = "Failed".into();
        w.source.as_mut().unwrap().ready = false;
        assert_ne!(base.preview_hash, preview(&n, &w, now()).preview_hash);
        let mut w = good_world("snapshot");
        w.target_machine_exists = true;
        assert_ne!(base.preview_hash, preview(&n, &w, now()).preview_hash);
        let mut other = norm("snapshot");
        other.target_name = "web-copy2".into();
        assert_ne!(
            base.preview_hash,
            preview(&other, &good_world("snapshot"), now()).preview_hash
        );
    }

    // ---- start / advance / abort against fakes

    #[derive(Default)]
    pub struct FakeEngine {
        pub world: Mutex<World>,
        pub script: Mutex<Vec<Result<Progress, String>>>,
        pub begin_error: Mutex<Option<String>>,
        pub log: Mutex<Vec<String>>,
    }

    impl FakeEngine {
        pub fn with(world: World) -> Self {
            FakeEngine {
                world: Mutex::new(world),
                ..Default::default()
            }
        }
        fn note(&self, s: String) {
            self.log.lock().unwrap().push(s);
        }
    }

    impl Engine for FakeEngine {
        async fn gather(&self, _n: &Norm) -> Result<World, String> {
            Ok(self.world.lock().unwrap().clone())
        }
        async fn begin(&self, run: &Run) -> Result<Vec<String>, String> {
            self.note(format!("begin {}", run.target_name));
            match self.begin_error.lock().unwrap().take() {
                Some(e) => Err(e),
                None => Ok(vec![format!("Machine/{}", run.target_name)]),
            }
        }
        async fn poll(&self, _run: &Run) -> Result<Progress, String> {
            let mut s = self.script.lock().unwrap();
            if s.is_empty() {
                Ok(Progress::Complete(None))
            } else {
                s.remove(0)
            }
        }
        async fn cancel(&self, run: &Run) -> Result<String, String> {
            self.note(format!("cancel {}", run.id));
            Ok("Deleted 1 unfinished restore request.".into())
        }
        async fn audit(&self, actor: &str, action: &str, outcome: &str, _detail: String) {
            self.note(format!("audit {action} {outcome} by {actor}"));
        }
        async fn notify(&self, run: &Run) {
            self.note(format!("notify {:?}", run.status));
        }
    }

    #[derive(Default)]
    pub struct MemStore {
        pub runs: Mutex<Vec<Run>>,
    }

    impl RunStore for MemStore {
        async fn create(&self, r: &Run) -> Result<(), StoreError> {
            let mut v = self.runs.lock().unwrap();
            let mut r = r.clone();
            r.version = Some("1".into());
            v.push(r);
            Ok(())
        }
        async fn get(&self, id: &str) -> Result<Run, StoreError> {
            self.runs
                .lock()
                .unwrap()
                .iter()
                .find(|r| r.id == id)
                .cloned()
                .ok_or_else(|| StoreError::NotFound(format!("restore {id} not found")))
        }
        async fn list(&self) -> Result<Vec<Run>, StoreError> {
            Ok(self.runs.lock().unwrap().clone())
        }
        async fn save(&self, r: &Run) -> Result<(), StoreError> {
            let mut v = self.runs.lock().unwrap();
            let cur = v
                .iter_mut()
                .find(|x| x.id == r.id)
                .ok_or_else(|| StoreError::NotFound(r.id.clone()))?;
            if cur.version != r.version {
                return Err(StoreError::Conflict("stale".into()));
            }
            let next = cur
                .version
                .as_deref()
                .unwrap_or("0")
                .parse::<u32>()
                .unwrap_or(0)
                + 1;
            *cur = r.clone();
            cur.version = Some(next.to_string());
            Ok(())
        }
    }

    fn req(kind: &str, hash: Option<String>) -> RestoreRequest {
        RestoreRequest {
            source: Source {
                kind: kind.into(),
                name: "b1".into(),
                namespace: Some("default".into()),
            },
            target: Target {
                name: "web-copy".into(),
                namespace: None,
            },
            options: Options::default(),
            preview_hash: hash,
        }
    }

    async fn preview_hash(e: &FakeEngine, s: &MemStore, kind: &str) -> String {
        make_preview(e, s, &req(kind, None), "default", now())
            .await
            .unwrap()
            .preview_hash
    }

    #[tokio::test]
    async fn start_needs_the_preview_hash() {
        let e = FakeEngine::with(good_world("backup"));
        let s = MemStore::default();
        let err = start(&e, &s, &req("backup", None), "default", "alice", now())
            .await
            .unwrap_err();
        assert!(matches!(err, RestoreError::Invalid(m) if m.contains("preview_hash is required")));
        assert!(s.runs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn start_is_409_with_the_fresh_preview_on_a_blocker() {
        let e = FakeEngine::with(good_world("backup"));
        let s = MemStore::default();
        let h = preview_hash(&e, &s, "backup").await;
        // The target appears between the preview and the start.
        e.world.lock().unwrap().target_machine_exists = true;
        let err = start(&e, &s, &req("backup", Some(h)), "default", "alice", now())
            .await
            .unwrap_err();
        let RestoreError::Blocked(p) = err else {
            panic!("expected Blocked")
        };
        assert_eq!(codes(&p.blockers), ["TARGET_EXISTS"]);
        assert!(s.runs.lock().unwrap().is_empty(), "nothing was created");
        assert!(
            e.log
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.contains("refused: blocked"))
        );
        assert!(!e.log.lock().unwrap().iter().any(|l| l.starts_with("begin")));
    }

    #[tokio::test]
    async fn start_is_409_when_the_hash_changed_even_without_blockers() {
        let e = FakeEngine::with(good_world("backup"));
        let s = MemStore::default();
        let h = preview_hash(&e, &s, "backup").await;
        e.world.lock().unwrap().machine.as_mut().unwrap().memory_mib = 8192;
        let err = start(
            &e,
            &s,
            &req("backup", Some(h.clone())),
            "default",
            "alice",
            now(),
        )
        .await
        .unwrap_err();
        let RestoreError::Changed(p) = err else {
            panic!("expected Changed")
        };
        assert!(p.ok);
        assert_ne!(p.preview_hash, h);
        assert!(s.runs.lock().unwrap().is_empty());
        let err = start(
            &e,
            &s,
            &req("backup", Some("deadbeef".into())),
            "default",
            "alice",
            now(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, RestoreError::Changed(_)));
    }

    #[tokio::test]
    async fn a_confirmed_restore_runs_through_phases_and_notifies_once() {
        let e = FakeEngine::with(good_world("backup"));
        let s = MemStore::default();
        let h = preview_hash(&e, &s, "backup").await;
        let run = start(&e, &s, &req("backup", Some(h)), "default", "alice", now())
            .await
            .unwrap();
        assert_eq!(run.status, RunStatus::Running);
        *e.script.lock().unwrap() = vec![
            Ok(Progress::Phase {
                name: "Restoring disks".into(),
                message: None,
            }),
            Err("api hiccup".into()),
            Ok(Progress::Phase {
                name: "Starting machine".into(),
                message: Some("waiting".into()),
            }),
            Ok(Progress::Complete(None)),
        ];
        let t = |s| now() + chrono::Duration::seconds(s);
        let r = advance(&e, &s, &run.id, t(1)).await.unwrap();
        assert!(r.begun);
        assert_eq!(r.objects, ["Machine/web-copy"]);
        let r = advance(&e, &s, &run.id, t(2)).await.unwrap();
        assert_eq!(r.phase, "Restoring disks");
        // A failed read does not fail the restore.
        let r = advance(&e, &s, &run.id, t(3)).await.unwrap();
        assert_eq!(r.status, RunStatus::Running);
        let r = advance(&e, &s, &run.id, t(4)).await.unwrap();
        assert_eq!(r.phase, "Starting machine");
        let r = advance(&e, &s, &run.id, t(5)).await.unwrap();
        assert_eq!(r.status, RunStatus::Succeeded);
        assert!(r.announced);
        assert!(r.finished_at.is_some());
        let names: Vec<_> = r.phases.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Accepted",
                "Restoring",
                "Restoring disks",
                "Starting machine"
            ]
        );
        assert!(r.phases.iter().all(|p| p.finished_at.is_some()));
        // Further ticks do not announce again.
        advance_all(&e, &s, t(9)).await;
        let log = e.log.lock().unwrap().clone();
        assert_eq!(log.iter().filter(|l| l.starts_with("notify")).count(), 1);
        assert!(log.contains(&"audit restore.complete success by alice".to_string()));
    }

    #[tokio::test]
    async fn a_failure_is_recorded_and_announced() {
        let e = FakeEngine::with(good_world("backup"));
        let s = MemStore::default();
        let h = preview_hash(&e, &s, "backup").await;
        let run = start(&e, &s, &req("backup", Some(h)), "default", "alice", now())
            .await
            .unwrap();
        *e.script.lock().unwrap() = vec![Ok(Progress::Failed("disk copy failed on n1".into()))];
        advance(&e, &s, &run.id, now()).await.unwrap();
        let r = advance(&e, &s, &run.id, now()).await.unwrap();
        assert_eq!(r.status, RunStatus::Failed);
        assert_eq!(r.message.as_deref(), Some("disk copy failed on n1"));
        assert_eq!(r.phases.last().unwrap().state, "failed");
        assert!(e.log.lock().unwrap().contains(&"notify Failed".to_string()));
        assert!(
            e.log
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.contains("restore.failed failure"))
        );

        // begin() failing ends the run too.
        let e2 = FakeEngine::with(good_world("backup"));
        *e2.begin_error.lock().unwrap() = Some("create refused".into());
        let s2 = MemStore::default();
        let h = preview_hash(&e2, &s2, "backup").await;
        let run = start(&e2, &s2, &req("backup", Some(h)), "default", "bob", now())
            .await
            .unwrap();
        let r = advance(&e2, &s2, &run.id, now()).await.unwrap();
        assert_eq!(r.status, RunStatus::Failed);
        assert_eq!(r.message.as_deref(), Some("create refused"));
    }

    #[tokio::test]
    async fn abort_cancels_and_a_finished_run_cannot_be_aborted() {
        let e = FakeEngine::with(good_world("backup"));
        let s = MemStore::default();
        let h = preview_hash(&e, &s, "backup").await;
        let run = start(&e, &s, &req("backup", Some(h)), "default", "alice", now())
            .await
            .unwrap();
        advance(&e, &s, &run.id, now()).await.unwrap();
        let r = abort(&e, &s, &run.id, "carol", now()).await.unwrap();
        assert_eq!(r.status, RunStatus::Aborted);
        assert!(r.abort_requested);
        assert!(r.abort_note.contains("no way to interrupt"));
        assert!(
            e.log
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("cancel"))
        );
        assert!(matches!(
            abort(&e, &s, &run.id, "carol", now()).await.unwrap_err(),
            RestoreError::Finished(_)
        ));
        assert!(matches!(
            abort(&e, &s, "nope", "carol", now()).await.unwrap_err(),
            RestoreError::NotFound(_)
        ));
    }

    #[tokio::test]
    async fn a_second_restore_into_the_same_name_is_blocked_while_one_runs() {
        let e = FakeEngine::with(good_world("backup"));
        let s = MemStore::default();
        let h = preview_hash(&e, &s, "backup").await;
        start(
            &e,
            &s,
            &req("backup", Some(h.clone())),
            "default",
            "alice",
            now(),
        )
        .await
        .unwrap();
        let err = start(&e, &s, &req("backup", Some(h)), "default", "alice", now())
            .await
            .unwrap_err();
        let RestoreError::Blocked(p) = err else {
            panic!()
        };
        assert_eq!(codes(&p.blockers), ["RESTORE_ACTIVE"]);
    }

    #[test]
    fn requests_are_normalised() {
        let mut r = req("Backup", None);
        r.source.namespace = None;
        let n = normalize(&r, "ns1").unwrap();
        assert_eq!(
            (n.kind.as_str(), n.source_ns.as_str(), n.target_ns.as_str()),
            ("backup", "ns1", "ns1")
        );
        assert_eq!(n.warn_age_days, DEFAULT_WARN_AGE_DAYS);
        r.target.name = " ".into();
        assert!(matches!(
            normalize(&r, "ns1"),
            Err(RestoreError::Invalid(_))
        ));
        let mut r = req("velero", None);
        assert!(matches!(
            normalize(&r, "ns1"),
            Err(RestoreError::Invalid(_))
        ));
        r.source.kind = "snapshot".into();
        r.source.namespace = Some("all".into());
        assert!(matches!(
            normalize(&r, "ns1"),
            Err(RestoreError::Invalid(_))
        ));
    }
}
