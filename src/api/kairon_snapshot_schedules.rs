// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Scheduled snapshots on the Kairon backend, as Kairon-native `MachineSnapshotSchedule`
//! objects. kairon-controller fires them and prunes (`keepLast`, `maxAgeSeconds`), so
//! schedules keep running while Veyron is down; Veyron only creates, edits, lists and
//! triggers them.
//!
//! Kairon schedules a fixed interval or a daily UTC time, not full cron. The Veyron API
//! still accepts `cron`, but only the shapes that map exactly (see [`cron_to_cadence`]);
//! anything else is refused with the reason rather than approximated.
//!
//! A schedule selects Machines by label. Per-VM schedules put the label
//! `veyron.io/snapshot-schedule=<schedule name>` on the one Machine.

use crate::kairon::{
    Machine, MachineSnapshot, MachineSnapshotSchedule, MachineSnapshotScheduleSpec,
};
use crate::kube::KubeClient;
use anyhow::{Result, anyhow, bail};
use kube::Api;
use kube::api::{DeleteParams, ListParams, Patch, PatchParams, PostParams};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const LABEL_SCHEDULE: &str = "veyron.io/snapshot-schedule";
const ANNOTATION_VM: &str = "veyron.io/vm";
/// Label kairon-controller stamps on every snapshot a schedule creates.
pub const KAIRON_SNAPSHOT_SCHEDULE_LABEL: &str = "kairon.zyvor.dev/snapshot-schedule";
const TRIGGER_ANNOTATION: &str = "kairon.zyvor.dev/trigger-now";
const MIN_INTERVAL: i64 = 60;

#[derive(Debug, Clone, PartialEq)]
pub enum Cadence {
    Interval(i64),
    DailyAt(String),
}

impl Cadence {
    pub fn label(&self) -> String {
        match self {
            Cadence::DailyAt(t) => format!("daily at {t} UTC"),
            Cadence::Interval(s) if s % 86400 == 0 => format!("every {}d", s / 86400),
            Cadence::Interval(s) if s % 3600 == 0 => format!("every {}h", s / 3600),
            Cadence::Interval(s) if s % 60 == 0 => format!("every {}m", s / 60),
            Cadence::Interval(s) => format!("every {s}s"),
        }
    }
}

fn valid_daily_at(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && t[..2].parse::<u32>().is_ok_and(|h| h < 24)
        && t[3..].parse::<u32>().is_ok_and(|m| m < 60)
}

/// Map a 5-field cron (or 6-field with leading `0` seconds) onto what Kairon can run.
pub fn cron_to_cadence(expr: &str) -> std::result::Result<Cadence, String> {
    let mut f: Vec<&str> = expr.split_whitespace().collect();
    if f.len() == 6 && f[0] == "0" {
        f.remove(0);
    }
    let unsupported = || {
        format!(
            "Kairon runs a schedule on a fixed interval or once a day at a time (UTC); cron '{expr}' cannot be expressed exactly. Use interval_seconds (>= 60), daily_at (HH:MM), or one of: 'M H * * *', '*/N * * * *', '0 */N * * *'"
        )
    };
    if f.len() != 5 || f[2..].iter().any(|x| *x != "*") {
        return Err(unsupported());
    }
    let (min, hour) = (f[0], f[1]);
    let num = |s: &str| s.parse::<u32>().ok();
    if min == "*" && hour == "*" {
        return Ok(Cadence::Interval(60));
    }
    if let (Some(m), Some(h)) = (num(min), num(hour))
        && m < 60
        && h < 24
    {
        return Ok(Cadence::DailyAt(format!("{h:02}:{m:02}")));
    }
    if hour == "*"
        && let Some(n) = min.strip_prefix("*/").and_then(num)
        && (1..60).contains(&n)
    {
        return Ok(Cadence::Interval(i64::from(n) * 60));
    }
    if min == "0" {
        if hour == "*" {
            return Ok(Cadence::Interval(3600));
        }
        if let Some(n) = hour.strip_prefix("*/").and_then(num)
            && (1..24).contains(&n)
        {
            return Ok(Cadence::Interval(i64::from(n) * 3600));
        }
    }
    Err(unsupported())
}

/// DNS-1123 schedule name for a VM: `veyron-snap-<vm>`, shortened with a hash when long.
pub fn schedule_name_for(vm: &str) -> String {
    let full = format!("veyron-snap-{vm}");
    if full.len() <= 63 {
        return full;
    }
    let h = vm.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    let keep: String = full.chars().take(63 - 9).collect();
    format!("{}-{:08x}", keep.trim_end_matches('-'), h as u32)
}

#[derive(Debug, Default, Deserialize)]
pub struct ScheduleRequest {
    pub namespace: Option<String>,
    /// One VM. Mutually exclusive with `selector`.
    #[serde(default)]
    pub vm_name: Option<String>,
    /// Label selector over Machines in the namespace, for a group schedule.
    #[serde(default)]
    pub selector: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub cron: Option<String>,
    #[serde(default)]
    pub interval_seconds: Option<i64>,
    #[serde(default)]
    pub daily_at: Option<String>,
    /// Snapshots to keep per VM (0 or absent: not limited by count).
    #[serde(default)]
    pub max_snapshots: u32,
    /// Also drop snapshots older than this many days (the newest is always kept).
    #[serde(default)]
    pub retention_days: Option<u32>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub volume_snapshot_class: Option<String>,
}

pub fn cadence_of(req: &ScheduleRequest) -> std::result::Result<Cadence, String> {
    let given = [
        req.cron.is_some(),
        req.interval_seconds.is_some(),
        req.daily_at.is_some(),
    ]
    .iter()
    .filter(|b| **b)
    .count();
    if given != 1 {
        return Err("set exactly one of cron, interval_seconds or daily_at".into());
    }
    if let Some(c) = &req.cron {
        return cron_to_cadence(c);
    }
    if let Some(s) = req.interval_seconds {
        if s < MIN_INTERVAL {
            return Err(format!("interval_seconds must be at least {MIN_INTERVAL}"));
        }
        return Ok(Cadence::Interval(s));
    }
    let t = req.daily_at.clone().unwrap_or_default();
    if !valid_daily_at(&t) {
        return Err("daily_at must be HH:MM (24h, UTC)".into());
    }
    Ok(Cadence::DailyAt(t))
}

/// Retention fields for the spec: `(keepLast, maxAgeSeconds)`.
pub fn retention_of(
    req: &ScheduleRequest,
) -> std::result::Result<(Option<i64>, Option<i64>), String> {
    if req.retention_days == Some(0) {
        return Err("retention_days must be at least 1".into());
    }
    Ok((
        (req.max_snapshots > 0).then_some(i64::from(req.max_snapshots)),
        req.retention_days.map(|d| i64::from(d) * 86400),
    ))
}

pub fn apply_cadence(spec: &mut MachineSnapshotScheduleSpec, c: &Cadence) {
    match c {
        Cadence::Interval(s) => {
            spec.interval_seconds = Some(*s);
            spec.daily_at = None;
        }
        Cadence::DailyAt(t) => {
            spec.daily_at = Some(t.clone());
            spec.interval_seconds = None;
        }
    }
}

pub fn cadence_of_spec(spec: &MachineSnapshotScheduleSpec) -> Option<Cadence> {
    match (&spec.daily_at, spec.interval_seconds) {
        (Some(t), _) => Some(Cadence::DailyAt(t.clone())),
        (None, Some(s)) => Some(Cadence::Interval(s)),
        _ => None,
    }
}

pub fn selector_matches(
    selector: &BTreeMap<String, String>,
    labels: &BTreeMap<String, String>,
) -> bool {
    !selector.is_empty() && selector.iter().all(|(k, v)| labels.get(k) == Some(v))
}

fn status_value(s: &MachineSnapshotSchedule, key: &str) -> Option<Value> {
    s.status.as_ref().and_then(|st| st.extra.get(key).cloned())
}

/// One schedule as the API reports it (also what the console table shows).
pub fn row(s: &MachineSnapshotSchedule) -> Value {
    let name = s.metadata.name.clone().unwrap_or_default();
    let cadence = cadence_of_spec(&s.spec);
    let last_error = status_value(s, "lastRunError").and_then(|v| v.as_str().map(String::from));
    let last_run = status_value(s, "lastRunTime");
    let vm = s
        .metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(ANNOTATION_VM).cloned());
    json!({
        "name": name,
        "namespace": s.metadata.namespace,
        "kind": "MachineSnapshotSchedule",
        "vm_name": vm,
        "selector": s.spec.selector,
        "cron": cadence.as_ref().map(Cadence::label),
        "cadence": cadence.map(|c| match c {
            Cadence::Interval(sec) => json!({ "interval_seconds": sec }),
            Cadence::DailyAt(t) => json!({ "daily_at": t }),
        }),
        "enabled": !s.spec.suspend,
        "snapshot_prefix": name,
        "max_snapshots": s.spec.keep_last.unwrap_or(0),
        "retention_days": s.spec.max_age_seconds.map(|a| (a + 86399) / 86400),
        "last_run": last_run,
        "last_status": match (&last_error, status_value(s, "lastRunTime")) {
            (Some(_), _) => "error",
            (None, Some(_)) => "ok",
            _ => "never run",
        },
        "last_error": last_error,
        "last_snapshot_count": status_value(s, "lastRunSnapshotCount"),
        "next_run": status_value(s, "nextRunTime"),
    })
}

fn schedules(c: &KubeClient, ns: Option<&str>) -> Api<MachineSnapshotSchedule> {
    match ns {
        Some(ns) => Api::namespaced(c.client(), ns),
        None => Api::all(c.client()),
    }
}

pub async fn list(c: &KubeClient, ns: Option<&str>) -> Result<Vec<Value>> {
    Ok(schedules(c, ns)
        .list(&ListParams::default())
        .await?
        .items
        .iter()
        .map(row)
        .collect())
}

pub struct Created {
    pub name: String,
    pub warnings: Vec<String>,
}

/// Plain reason a Kairon-native schedule cannot be created, or `Ok` when it can run.
pub fn schedule_refusal(
    cluster: &crate::api::snapshot_caps::ClusterFacts,
    m: &crate::api::snapshot_caps::MachineFacts,
) -> std::result::Result<(), String> {
    let csi = crate::api::snapshot_caps::csi_machine(cluster, m);
    if csi.available {
        Ok(())
    } else {
        Err(schedule_unavailable(&csi.reason))
    }
}

fn schedule_unavailable(reason: &str) -> String {
    format!(
        "Scheduled snapshots are Kairon-native disk (CSI) snapshots and cannot take VM checkpoints, so no schedule was created. {reason} Take checkpoints by hand from the Snapshot button, or set up disk snapshots first (see Snapshots in the console)."
    )
}

pub async fn create(c: &KubeClient, ns: &str, req: &ScheduleRequest) -> Result<Created> {
    let cadence = cadence_of(req).map_err(|e| anyhow!("{e} (invalid)"))?;
    let (keep_last, max_age) = retention_of(req).map_err(|e| anyhow!("{e} (invalid)"))?;
    let (name, selector, vm) = match (&req.vm_name, &req.selector) {
        (Some(_), Some(_)) | (None, None) => {
            bail!("set exactly one of vm_name or selector (invalid)")
        }
        (Some(vm), None) => {
            let m = Api::<Machine>::namespaced(c.client(), ns).get(vm).await?;
            // Kairon runs schedules itself and only ever creates disk (CSI) snapshots, so a
            // schedule is refused up front when it could never succeed.
            let cluster =
                crate::api::handlers::snapshot_capabilities::gather_cluster(&c.client()).await;
            let facts =
                crate::api::handlers::snapshot_capabilities::machine_facts_for(&c.client(), &m)
                    .await;
            schedule_refusal(&cluster, &facts).map_err(|e| anyhow!("{e} (conflict)"))?;
            let name = schedule_name_for(vm);
            (
                name.clone(),
                BTreeMap::from([(LABEL_SCHEDULE.to_string(), name)]),
                Some(vm.clone()),
            )
        }
        (None, Some(sel)) => {
            if sel.is_empty() {
                bail!("selector must not be empty (invalid)");
            }
            let machines = Api::<Machine>::namespaced(c.client(), ns)
                .list(&ListParams::default())
                .await?
                .items;
            if !machines.iter().any(|m| {
                selector_matches(sel, m.metadata.labels.as_ref().unwrap_or(&BTreeMap::new()))
            }) {
                bail!("selector matches no Machine in {ns} (invalid)");
            }
            let cluster =
                crate::api::handlers::snapshot_capabilities::gather_cluster(&c.client()).await;
            let csi = crate::api::snapshot_caps::csi_cluster(&cluster);
            if !csi.available {
                bail!("{} (conflict)", schedule_unavailable(&csi.reason));
            }
            let key = sel
                .iter()
                .map(|(k, v)| format!("{k}{v}"))
                .collect::<String>();
            let id = schedule_name_for(&key);
            (
                format!("veyron-snapgrp-{}", &id[id.len().saturating_sub(8)..]),
                sel.clone(),
                None,
            )
        }
    };
    let mut spec = MachineSnapshotScheduleSpec {
        selector,
        volume_snapshot_class_name: req.volume_snapshot_class.clone(),
        suspend: req.enabled == Some(false),
        keep_last,
        max_age_seconds: max_age,
        ..Default::default()
    };
    apply_cadence(&mut spec, &cadence);
    let mut sched = MachineSnapshotSchedule::new(&name, spec);
    sched.metadata.namespace = Some(ns.to_string());
    sched.metadata.labels = Some(BTreeMap::from([(
        crate::kairon::LABEL_MANAGED_BY.to_string(),
        "veyron".to_string(),
    )]));
    if let Some(vm) = &vm {
        sched.metadata.annotations =
            Some(BTreeMap::from([(ANNOTATION_VM.to_string(), vm.clone())]));
    }
    schedules(c, Some(ns))
        .create(&PostParams::default(), &sched)
        .await
        .map_err(|e| match e {
            kube::Error::Api(ae) if ae.code == 409 => {
                anyhow!("a schedule named {name} already exists; edit it instead (conflict)")
            }
            e => e.into(),
        })?;
    // Label last: a failed create leaves nothing behind, and a failed label is retried by re-creating.
    if let Some(vm) = &vm {
        let patch = json!({ "metadata": { "labels": { LABEL_SCHEDULE: name } } });
        Api::<Machine>::namespaced(c.client(), ns)
            .patch(vm, &PatchParams::default(), &Patch::Merge(&patch))
            .await?;
    }
    let mut warnings = Vec::new();
    if keep_last.is_none() && max_age.is_none() {
        warnings.push(
            "no retention set: snapshots accumulate until deleted; set max_snapshots or retention_days".into(),
        );
    }
    if matches!(cadence, Cadence::Interval(_)) {
        warnings.push(
            "interval schedules start counting at creation and fire once immediately; use daily_at for a fixed time of day".into(),
        );
    }
    Ok(Created { name, warnings })
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateRequest {
    #[serde(default)]
    pub cron: Option<String>,
    #[serde(default)]
    pub interval_seconds: Option<i64>,
    #[serde(default)]
    pub daily_at: Option<String>,
    #[serde(default)]
    pub max_snapshots: Option<u32>,
    #[serde(default)]
    pub retention_days: Option<u32>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// JSON merge patch for an update; `Err` for invalid input. Pure so it can be tested.
pub fn update_patch(req: &UpdateRequest) -> std::result::Result<Value, String> {
    let mut spec = serde_json::Map::new();
    let cadence_req = ScheduleRequest {
        cron: req.cron.clone(),
        interval_seconds: req.interval_seconds,
        daily_at: req.daily_at.clone(),
        ..Default::default()
    };
    if req.cron.is_some() || req.interval_seconds.is_some() || req.daily_at.is_some() {
        match cadence_of(&cadence_req)? {
            // null removes the other field so the CRD's exactly-one rule holds.
            Cadence::Interval(s) => {
                spec.insert("intervalSeconds".into(), json!(s));
                spec.insert("dailyAt".into(), Value::Null);
            }
            Cadence::DailyAt(t) => {
                spec.insert("dailyAt".into(), json!(t));
                spec.insert("intervalSeconds".into(), Value::Null);
            }
        }
    }
    if let Some(n) = req.max_snapshots {
        spec.insert(
            "keepLast".into(),
            if n == 0 { Value::Null } else { json!(n) },
        );
    }
    if let Some(d) = req.retention_days {
        spec.insert(
            "maxAgeSeconds".into(),
            if d == 0 {
                Value::Null
            } else {
                json!(i64::from(d) * 86400)
            },
        );
    }
    if let Some(e) = req.enabled {
        spec.insert("suspend".into(), json!(!e));
    }
    if spec.is_empty() {
        return Err("nothing to change".into());
    }
    Ok(json!({ "spec": spec }))
}

pub async fn update(c: &KubeClient, ns: &str, name: &str, req: &UpdateRequest) -> Result<Value> {
    let patch = update_patch(req).map_err(|e| anyhow!("{e} (invalid)"))?;
    let s = schedules(c, Some(ns))
        .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
        .await?;
    Ok(row(&s))
}

/// Ask kairon-controller to snapshot every matching Machine on its next tick.
pub async fn run_now(c: &KubeClient, ns: &str, name: &str) -> Result<()> {
    let stamp = chrono::Utc::now().to_rfc3339();
    let patch = json!({ "metadata": { "annotations": { TRIGGER_ANNOTATION: stamp } } });
    schedules(c, Some(ns))
        .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
        .await?;
    Ok(())
}

/// Delete the schedule and drop its label from the Machine it selected. Snapshots it made are kept.
/// Returns false when no such native schedule exists (the caller may try a legacy one).
pub async fn delete(c: &KubeClient, ns: &str, name: &str) -> Result<bool> {
    let api = schedules(c, Some(ns));
    let Some(s) = api.get_opt(name).await? else {
        return Ok(false);
    };
    api.delete(name, &DeleteParams::default()).await?;
    if let Some(vm) = s
        .metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(ANNOTATION_VM))
    {
        let patch = json!({ "metadata": { "labels": { LABEL_SCHEDULE: Value::Null } } });
        // The Machine may be gone already; that is fine.
        let _ = Api::<Machine>::namespaced(c.client(), ns)
            .patch(vm, &PatchParams::default(), &Patch::Merge(&patch))
            .await;
    }
    Ok(true)
}

/// Schedules that cover a Machine plus its recent scheduled snapshots, for the VM panel.
pub async fn policy_for(c: &KubeClient, ns: &str, vm: &str) -> Result<Value> {
    let m = Api::<Machine>::namespaced(c.client(), ns).get(vm).await?;
    let labels = m.metadata.labels.clone().unwrap_or_default();
    let covering: Vec<MachineSnapshotSchedule> = schedules(c, Some(ns))
        .list(&ListParams::default())
        .await?
        .items
        .into_iter()
        .filter(|s| selector_matches(&s.spec.selector, &labels))
        .collect();
    let names: Vec<String> = covering
        .iter()
        .filter_map(|s| s.metadata.name.clone())
        .collect();
    let mut snaps: Vec<MachineSnapshot> = Api::<MachineSnapshot>::namespaced(c.client(), ns)
        .list(&ListParams::default())
        .await?
        .items
        .into_iter()
        .filter(|s| s.spec.machine_name == vm)
        .collect();
    snaps.sort_by(|a, b| {
        b.metadata
            .creation_timestamp
            .cmp(&a.metadata.creation_timestamp)
    });
    let recent: Vec<Value> = snaps
        .iter()
        .take(10)
        .map(|s| {
            let sched = s
                .metadata
                .labels
                .as_ref()
                .and_then(|l| l.get(KAIRON_SNAPSHOT_SCHEDULE_LABEL))
                .cloned();
            json!({
                "name": s.metadata.name,
                "created": s.metadata.creation_timestamp.as_ref().map(|t| t.0.to_rfc3339()),
                "ready": s.status.as_ref().is_some_and(|st| st.ready_to_use),
                "phase": s.status.as_ref().and_then(|st| st.phase.clone()),
                "reason": s.status.as_ref().and_then(|st| st.message.clone()).filter(|m| !m.trim().is_empty()),
                "schedule": sched,
            })
        })
        .collect();
    let latest_ready = snaps
        .iter()
        .find(|s| s.status.as_ref().is_some_and(|st| st.ready_to_use))
        .and_then(|s| s.metadata.name.clone());
    Ok(json!({
        "vm": vm,
        "namespace": ns,
        "protected": !covering.is_empty(),
        "schedules": covering.iter().map(row).collect::<Vec<_>>(),
        "schedule_names": names,
        "recent_snapshots": recent,
        "latest_ready_snapshot": latest_ready,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_maps_only_what_kairon_can_run() {
        assert_eq!(
            cron_to_cadence("0 2 * * *"),
            Ok(Cadence::DailyAt("02:00".into()))
        );
        assert_eq!(
            cron_to_cadence("30 14 * * *"),
            Ok(Cadence::DailyAt("14:30".into()))
        );
        assert_eq!(
            cron_to_cadence("0 0 2 * * *"),
            Ok(Cadence::DailyAt("02:00".into()))
        );
        assert_eq!(cron_to_cadence("*/15 * * * *"), Ok(Cadence::Interval(900)));
        assert_eq!(
            cron_to_cadence("0 */6 * * *"),
            Ok(Cadence::Interval(21_600))
        );
        assert_eq!(cron_to_cadence("0 * * * *"), Ok(Cadence::Interval(3600)));
        assert_eq!(cron_to_cadence("* * * * *"), Ok(Cadence::Interval(60)));
        for bad in [
            "0 2 * * 1",
            "0 2 1 * *",
            "5 4,16 * * *",
            "0 2 * *",
            "61 2 * * *",
            "0 25 * * *",
            "*/0 * * * *",
        ] {
            assert!(cron_to_cadence(bad).is_err(), "{bad} must be refused");
        }
        assert!(
            cron_to_cadence("0 2 * * 1")
                .unwrap_err()
                .contains("cannot be expressed exactly")
        );
    }

    #[test]
    fn exactly_one_cadence_and_validation() {
        let mut r = ScheduleRequest::default();
        assert!(cadence_of(&r).is_err());
        r.cron = Some("0 2 * * *".into());
        r.interval_seconds = Some(3600);
        assert!(cadence_of(&r).unwrap_err().contains("exactly one"));
        r.cron = None;
        assert_eq!(cadence_of(&r), Ok(Cadence::Interval(3600)));
        r.interval_seconds = Some(30);
        assert!(cadence_of(&r).is_err());
        r.interval_seconds = None;
        r.daily_at = Some("24:00".into());
        assert!(cadence_of(&r).is_err());
        r.daily_at = Some("03:15".into());
        assert_eq!(cadence_of(&r), Ok(Cadence::DailyAt("03:15".into())));
    }

    #[test]
    fn retention_maps_to_keep_last_and_max_age() {
        let mut r = ScheduleRequest::default();
        assert_eq!(retention_of(&r), Ok((None, None)));
        r.max_snapshots = 7;
        r.retention_days = Some(14);
        assert_eq!(retention_of(&r), Ok((Some(7), Some(14 * 86400))));
        r.retention_days = Some(0);
        assert!(retention_of(&r).is_err());
    }

    #[test]
    fn schedule_names_are_dns_safe_and_stable() {
        assert_eq!(schedule_name_for("web-1"), "veyron-snap-web-1");
        let long = "a".repeat(80);
        let n = schedule_name_for(&long);
        assert!(n.len() <= 63 && !n.ends_with('-'));
        assert_eq!(n, schedule_name_for(&long));
        assert_ne!(n, schedule_name_for(&format!("{long}b")));
    }

    #[test]
    fn update_patch_keeps_exactly_one_cadence_field() {
        let p = update_patch(&UpdateRequest {
            daily_at: Some("04:00".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(p["spec"]["dailyAt"], "04:00");
        assert!(p["spec"]["intervalSeconds"].is_null());
        let p = update_patch(&UpdateRequest {
            interval_seconds: Some(7200),
            enabled: Some(false),
            max_snapshots: Some(0),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(p["spec"]["intervalSeconds"], 7200);
        assert_eq!(p["spec"]["suspend"], true);
        assert!(p["spec"]["keepLast"].is_null(), "0 clears the count limit");
        assert!(update_patch(&UpdateRequest::default()).is_err());
        assert!(
            update_patch(&UpdateRequest {
                interval_seconds: Some(5),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn selector_matching_and_row_shape() {
        let sel = BTreeMap::from([("a".to_string(), "1".to_string())]);
        let labels = BTreeMap::from([
            ("a".to_string(), "1".to_string()),
            ("b".to_string(), "2".to_string()),
        ]);
        assert!(selector_matches(&sel, &labels));
        assert!(
            !selector_matches(&BTreeMap::new(), &labels),
            "empty selector covers nothing"
        );
        assert!(!selector_matches(
            &BTreeMap::from([("a".to_string(), "2".to_string())]),
            &labels
        ));

        let mut spec = MachineSnapshotScheduleSpec {
            selector: sel,
            keep_last: Some(7),
            max_age_seconds: Some(86400 * 3),
            ..Default::default()
        };
        apply_cadence(&mut spec, &Cadence::DailyAt("02:00".into()));
        let mut s = MachineSnapshotSchedule::new("veyron-snap-web", spec);
        s.metadata.namespace = Some("prod".into());
        let r = row(&s);
        assert_eq!(r["cron"], "daily at 02:00 UTC");
        assert_eq!(r["max_snapshots"], 7);
        assert_eq!(r["retention_days"], 3);
        assert_eq!(r["enabled"], true);
        assert_eq!(r["last_status"], "never run");
        let v = serde_json::to_value(&s.spec).unwrap();
        assert_eq!(v["dailyAt"], "02:00");
        assert!(v.get("intervalSeconds").is_none());
    }

    #[test]
    fn schedules_are_refused_when_they_could_only_ever_fail() {
        use crate::api::snapshot_caps::*;
        let k3s = ClusterFacts {
            crds_present: Some(false),
            controller_present: Some(false),
            storage_classes: vec![StorageClassFact {
                name: "local-path".into(),
                provisioner: "rancher.io/local-path".into(),
                default: true,
            }],
            snapshot_classes: vec![],
        };
        let m = MachineFacts {
            namespace: "default".into(),
            name: "demo".into(),
            phase: "Running".into(),
            backend: "qemu".into(),
            claims: vec![],
            control_lost: false,
            guest_agent: false,
        };
        let err = schedule_refusal(&k3s, &m).unwrap_err();
        assert!(err.contains("cannot take VM checkpoints"));
        assert!(err.contains("no PVC-backed volume"));
        let ok = ClusterFacts {
            crds_present: Some(true),
            controller_present: Some(true),
            storage_classes: vec![StorageClassFact {
                name: "lh".into(),
                provisioner: "driver.longhorn.io".into(),
                default: false,
            }],
            snapshot_classes: vec![SnapshotClassFact {
                name: "c".into(),
                driver: "driver.longhorn.io".into(),
            }],
        };
        let mut pvc = m.clone();
        pvc.claims = vec![("demo-root".into(), Some("lh".into()))];
        assert!(schedule_refusal(&ok, &pvc).is_ok());
    }
}
