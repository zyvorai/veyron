// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Machine health score: 0 to 100 per Machine, from what the cluster actually reports, with the reasons
//! for every point lost and repair suggestions.
//!
//! Signals: the phase against what was asked for (`powerState`), conditions, FluxVM control, a failed
//! restart or resize, the guest agent, container restarts, how long ago the machine was last snapshotted,
//! and Warning events about it in the last hour. A signal that could not be read (the snapshot list, say)
//! costs nothing and is listed under `notes`, so a missing reading never looks like a good or bad one.
//!
//! Repairs are only suggestions. Each names an action that already exists (restart, start, the events list,
//! `guest-status`, a snapshot) with its CLI command and API call. Nothing here runs anything.

use crate::kairon::Machine;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

pub const HEALTHY_AT: i32 = 80;
pub const DEGRADED_AT: i32 = 50;
const PENDING_GRACE_MINUTES: i64 = 10;
const EVENT_WINDOW_MINUTES: i64 = 60;
const SNAPSHOT_STALE_DAYS: i64 = 7;
const SNAPSHOT_OLD_DAYS: i64 = 30;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Reason {
    /// `phase`, `control`, `power-operation`, `condition`, `guest-agent`, `restarts`, `snapshot` or `events`.
    pub signal: String,
    /// Points taken off (a positive number).
    pub points: i32,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Repair {
    /// `restart`, `start`, `events`, `guest-status` or `snapshot`.
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub cli: String,
    pub api: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub namespace: String,
    pub name: String,
    pub score: i32,
    /// `healthy`, `degraded` or `unhealthy`.
    pub grade: String,
    pub phase: String,
    pub reasons: Vec<Reason>,
    /// Signals that could not be read, so they did not count.
    pub notes: Vec<String>,
    pub repairs: Vec<Repair>,
    /// Always false: a repair is a suggestion for a person to run.
    pub automatic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInfo {
    pub warning: bool,
    pub reason: String,
    pub message: String,
    pub at: DateTime<Utc>,
    pub count: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotInfo {
    /// The list could not be read.
    Unknown,
    None,
    Latest(DateTime<Utc>),
}

pub fn grade(score: i32) -> &'static str {
    if score >= HEALTHY_AT {
        "healthy"
    } else if score >= DEGRADED_AT {
        "degraded"
    } else {
        "unhealthy"
    }
}

fn reason(signal: &str, points: i32, detail: impl Into<String>) -> Reason {
    Reason {
        signal: signal.into(),
        points,
        detail: detail.into(),
    }
}

fn ago(d: Duration) -> String {
    if d.num_days() >= 1 {
        format!("{} days", d.num_days())
    } else if d.num_hours() >= 1 {
        format!("{} hours", d.num_hours())
    } else {
        format!("{} minutes", d.num_minutes().max(0))
    }
}

/// Scores one machine.
pub fn assess(
    m: &Machine,
    events: &[EventInfo],
    snapshot: &SnapshotInfo,
    now: DateTime<Utc>,
) -> Health {
    let (ns, name) = (m.namespace(), m.name());
    let phase = m.printable_status();
    let wants_running = m.power_state() == crate::kairon::POWER_RUNNING;
    let mut reasons: Vec<Reason> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    // Phase against intent.
    match m.phase() {
        "Failed" | "Error" => {
            reasons.push(reason("phase", 50, "The machine is in the Failed phase"))
        }
        "Stopped" | "Halted" if wants_running => reasons.push(reason(
            "phase",
            40,
            "It should be running but it is stopped",
        )),
        "Unknown" | "Pending" if wants_running => {
            let age = m
                .metadata
                .creation_timestamp
                .as_ref()
                .map(|t| now - t.0)
                .unwrap_or_else(Duration::zero);
            if age > Duration::minutes(PENDING_GRACE_MINUTES) {
                reasons.push(reason(
                    "phase",
                    20,
                    format!("Still {} after {}", m.phase().to_lowercase(), ago(age)),
                ));
            }
        }
        "Paused" => reasons.push(reason("phase", 5, "The machine is paused")),
        _ => {}
    }
    let running = m.is_running();

    if m.control_lost() {
        reasons.push(reason(
            "control",
            30,
            "FluxVM still runs the guest but cannot control it; only a power cycle helps",
        ));
    }
    if let Some(op) = crate::api::power::view(m)
        && op.phase == "failed"
    {
        reasons.push(reason(
            "power-operation",
            25,
            format!(
                "A {} failed and left the machine off{}",
                op.operation,
                op.reason.map(|r| format!(": {r}")).unwrap_or_default()
            ),
        ));
    }

    // Conditions only mean something on a machine that is supposed to be up.
    if wants_running {
        let bad: Vec<String> = m
            .status
            .iter()
            .flat_map(|s| s.conditions.iter())
            .filter(|c| c.status == "False" && c.type_ != "RuntimeControllable")
            .map(|c| match c.reason.as_deref() {
                Some(r) if !r.is_empty() => format!("{} ({r})", c.type_),
                _ => c.type_.clone(),
            })
            .collect();
        if !bad.is_empty() {
            reasons.push(reason(
                "condition",
                (10 * bad.len() as i32).min(25),
                format!("Not true: {}", bad.join(", ")),
            ));
        }
    }

    // The guest agent: a condition about it if Kairon reports one, else whether the guest has an address.
    let agent_on = m.spec.guest_agent.as_ref().is_some_and(|g| g.enabled);
    if agent_on && running {
        let cond = m
            .status
            .iter()
            .flat_map(|s| s.conditions.iter())
            .find(|c| c.type_.to_ascii_lowercase().contains("agent"));
        match cond {
            Some(c) if c.status == "False" => reasons.push(reason(
                "guest-agent",
                15,
                format!("The guest agent is not connected ({})", c.type_),
            )),
            Some(_) => {}
            None if m.guest_ips().is_empty() => reasons.push(reason(
                "guest-agent",
                10,
                "The guest agent is enabled but the machine reports no address, so the agent may not be up",
            )),
            None => {}
        }
    }

    // OCI sandbox workloads report restarts and health.
    if let Some(c) = m.status.as_ref().and_then(|s| s.container.as_ref()) {
        let restarts = c.restarts.unwrap_or(0) as i32;
        if restarts > 0 {
            reasons.push(reason(
                "restarts",
                (5 * restarts).min(20),
                format!("The workload restarted {restarts} time(s)"),
            ));
        }
        if let Some(e) = c.init_error.as_deref().filter(|e| !e.is_empty()) {
            reasons.push(reason(
                "restarts",
                20,
                format!("The workload could not start: {e}"),
            ));
        } else if c.health.as_deref() == Some("unhealthy") {
            reasons.push(reason(
                "restarts",
                20,
                "The workload's health check is failing",
            ));
        }
    }

    // Snapshots. A disposable sandbox has none by design.
    if m.spec.sandbox.is_none() {
        match snapshot {
            SnapshotInfo::Unknown => notes.push("Snapshot age could not be read".into()),
            SnapshotInfo::None => {
                reasons.push(reason("snapshot", 10, "No snapshot of this machine"))
            }
            SnapshotInfo::Latest(t) => {
                let age = now - *t;
                if age > Duration::days(SNAPSHOT_OLD_DAYS) {
                    reasons.push(reason(
                        "snapshot",
                        15,
                        format!("The last snapshot is {} old", ago(age)),
                    ));
                } else if age > Duration::days(SNAPSHOT_STALE_DAYS) {
                    reasons.push(reason(
                        "snapshot",
                        10,
                        format!("The last snapshot is {} old", ago(age)),
                    ));
                }
            }
        }
    }

    // Warning events in the last hour.
    let recent: Vec<&EventInfo> = events
        .iter()
        .filter(|e| e.warning && now - e.at <= Duration::minutes(EVENT_WINDOW_MINUTES))
        .collect();
    if !recent.is_empty() {
        let total: i32 = recent.iter().map(|e| e.count.max(1)).sum();
        let newest = recent.iter().max_by_key(|e| e.at).expect("not empty");
        reasons.push(reason(
            "events",
            (5 * total).min(20),
            format!(
                "{total} warning event(s) in the last hour, latest {}: {}",
                newest.reason, newest.message
            ),
        ));
    }

    let lost: i32 = reasons.iter().map(|r| r.points).sum();
    let score = (100 - lost).clamp(0, 100);
    let repairs = repairs_for(
        ns,
        name,
        &reasons,
        wants_running && matches!(m.phase(), "Stopped" | "Halted"),
    );
    Health {
        namespace: ns.into(),
        name: name.into(),
        score,
        grade: grade(score).into(),
        phase,
        reasons,
        notes,
        repairs,
        automatic: false,
    }
}

fn repair(kind: &str, title: &str, detail: &str, cli: String, api: String) -> Repair {
    Repair {
        kind: kind.into(),
        title: title.into(),
        detail: detail.into(),
        cli,
        api,
    }
}

/// Suggestions that point at actions that already exist. Never more than one of each kind.
pub fn repairs_for(
    ns: &str,
    name: &str,
    reasons: &[Reason],
    should_be_started: bool,
) -> Vec<Repair> {
    let has = |s: &str| reasons.iter().any(|r| r.signal == s);
    let mut out = Vec::new();
    if should_be_started {
        out.push(repair(
            "start",
            "Start the machine",
            "It is stopped but meant to run. Read the events first if it stopped by itself.",
            format!("veyron start {name} --namespace {ns}"),
            format!("POST /api/v1/vms/{ns}/{name}/start"),
        ));
    } else if has("control") || has("power-operation") || has("phase") {
        out.push(repair(
            "restart",
            "Restart the machine",
            "A power cycle clears a lost control socket or a stuck phase. Anything held in memory is lost.",
            format!("veyron restart {name} --namespace {ns}"),
            format!("POST /api/v1/vms/{ns}/{name}/restart"),
        ));
    }
    if has("condition") || has("events") || has("phase") || has("restarts") {
        out.push(repair(
            "events",
            "Read the events",
            "They usually say why before you change anything.",
            format!("veyron events --namespace {ns}"),
            format!("GET /api/v1/events?namespace={ns}"),
        ));
    }
    if has("guest-agent") {
        out.push(repair(
            "guest-status",
            "Check the guest agent",
            "Shows whether the agent answers. If not, restart the machine or start the agent inside the guest.",
            format!("veyron guest-status {name} --namespace {ns}"),
            format!("GET /api/v1/vms/{ns}/{name}"),
        ));
    }
    if has("snapshot") {
        out.push(repair(
            "snapshot",
            "Take a snapshot",
            "Gives you a point to go back to. A schedule keeps it fresh.",
            format!("veyron snapshot-create {name} --namespace {ns}"),
            format!("POST /api/v1/snapshots/{ns}/{name}/create"),
        ));
    }
    out
}

/// The newest ready snapshot time per `(namespace, machine)`.
pub fn latest_snapshots(
    records: &[crate::api::kairon_ops::SnapshotRecord],
) -> std::collections::BTreeMap<(String, String), DateTime<Utc>> {
    let mut out: std::collections::BTreeMap<(String, String), DateTime<Utc>> = Default::default();
    for r in records.iter().filter(|r| r.ready) {
        let Some(t) = r
            .created
            .as_deref()
            .and_then(|c| DateTime::parse_from_rfc3339(c).ok())
            .map(|t| t.with_timezone(&Utc))
        else {
            continue;
        };
        let e = out
            .entry((r.namespace.clone(), r.vm_name.clone()))
            .or_insert(t);
        if t > *e {
            *e = t;
        }
    }
    out
}

/// Summary over a set of machines.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub total: usize,
    pub healthy: usize,
    pub degraded: usize,
    pub unhealthy: usize,
    pub average_score: i32,
}

pub fn summarize(rows: &[Health]) -> Summary {
    let count = |g: &str| rows.iter().filter(|h| h.grade == g).count();
    Summary {
        total: rows.len(),
        healthy: count("healthy"),
        degraded: count("degraded"),
        unhealthy: count("unhealthy"),
        average_score: if rows.is_empty() {
            100
        } else {
            rows.iter().map(|h| h.score).sum::<i32>() / rows.len() as i32
        },
    }
}

#[cfg(feature = "web")]
pub use http::{gather, router};

#[cfg(feature = "web")]
mod http {
    use super::*;
    use crate::api::http_server::web::SharedState;
    use crate::kube::KubeClient;
    use axum::{
        Json, Router,
        extract::{Query, State},
        http::StatusCode,
        routing::get,
    };
    use serde::Deserialize;
    use serde_json::{Value, json};

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/machines/health", get(health))
            .with_state(state)
    }

    fn event_info(e: &k8s_openapi::api::core::v1::Event) -> Option<EventInfo> {
        let at = e
            .last_timestamp
            .as_ref()
            .map(|t| t.0)
            .or_else(|| e.event_time.as_ref().map(|t| t.0))
            .or_else(|| e.metadata.creation_timestamp.as_ref().map(|t| t.0))?;
        Some(EventInfo {
            warning: e.type_.as_deref() == Some("Warning"),
            reason: e.reason.clone().unwrap_or_default(),
            message: e
                .message
                .clone()
                .unwrap_or_default()
                .chars()
                .take(160)
                .collect(),
            at,
            count: e.count.unwrap_or(1),
        })
    }

    /// Reads machines, events and snapshots in `scope` and scores every machine (or just `only`).
    pub async fn gather(
        kube: &KubeClient,
        scope: &str,
        only: Option<&str>,
    ) -> anyhow::Result<Vec<Health>> {
        let now = Utc::now();
        let machines = crate::api::vm_backend::list_machines(kube, scope).await?;
        let events = kube.try_list_events_for_scope(scope).await.ok();
        let snaps = crate::api::kairon_ops::list_snapshots(kube, scope, None)
            .await
            .ok()
            .map(|r| latest_snapshots(&r));
        let mut out: Vec<Health> = machines
            .iter()
            .filter(|m| only.is_none_or(|n| m.name() == n))
            .map(|m| {
                let mine: Vec<EventInfo> = events
                    .iter()
                    .flatten()
                    .filter(|e| {
                        e.involved_object.kind.as_deref() == Some("Machine")
                            && e.involved_object.name.as_deref() == Some(m.name())
                            && e.involved_object
                                .namespace
                                .as_deref()
                                .unwrap_or(m.namespace())
                                == m.namespace()
                    })
                    .filter_map(event_info)
                    .collect();
                let snapshot = match &snaps {
                    None => SnapshotInfo::Unknown,
                    Some(s) => s
                        .get(&(m.namespace().to_string(), m.name().to_string()))
                        .map_or(SnapshotInfo::None, |t| SnapshotInfo::Latest(*t)),
                };
                let mut h = assess(m, &mine, &snapshot, now);
                if events.is_none() {
                    h.notes.push("Events could not be read".into());
                }
                h
            })
            .collect();
        out.sort_by(|a, b| (a.score, &a.namespace, &a.name).cmp(&(b.score, &b.namespace, &b.name)));
        Ok(out)
    }

    #[derive(Deserialize)]
    struct Q {
        namespace: Option<String>,
        name: Option<String>,
    }

    async fn health(
        State(state): State<SharedState>,
        Query(q): Query<Q>,
    ) -> (StatusCode, Json<Value>) {
        let kube = state.read().await.kube_client.clone();
        let scope = crate::api::handlers::namespace_scope::resolve_opt(q.namespace, "all");
        match gather(&kube, &scope, q.name.as_deref()).await {
            Ok(rows) => {
                let summary = summarize(&rows);
                (
                    StatusCode::OK,
                    Json(json!({ "machines": rows, "summary": summary })),
                )
            }
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("{e:#}") })),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{GuestAgentSpec, MachineCondition, MachineSpec, MachineStatus};
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap()
    }

    fn machine(phase: &str, power: &str) -> Machine {
        let spec = MachineSpec {
            power_state: Some(power.into()),
            ..Default::default()
        };
        let mut m = Machine::new("web", spec);
        m.metadata.namespace = Some("prod".into());
        m.metadata.creation_timestamp = Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(
            now() - Duration::days(3),
        ));
        m.status = Some(MachineStatus {
            phase: Some(phase.into()),
            guest_ip: Some("10.0.0.5".into()),
            ..Default::default()
        });
        m
    }

    fn fresh() -> SnapshotInfo {
        SnapshotInfo::Latest(now() - Duration::hours(3))
    }

    fn warn(minutes_ago: i64, count: i32) -> EventInfo {
        EventInfo {
            warning: true,
            reason: "BackOff".into(),
            message: "restarting".into(),
            at: now() - Duration::minutes(minutes_ago),
            count,
        }
    }

    fn signals(h: &Health) -> Vec<&str> {
        h.reasons.iter().map(|r| r.signal.as_str()).collect()
    }

    #[test]
    fn a_running_machine_with_a_fresh_snapshot_scores_100() {
        let h = assess(&machine("Running", "Running"), &[], &fresh(), now());
        assert_eq!((h.score, h.grade.as_str()), (100, "healthy"));
        assert!(h.reasons.is_empty() && h.repairs.is_empty() && !h.automatic);
    }

    #[test]
    fn a_machine_stopped_on_purpose_is_not_penalised_for_it() {
        let h = assess(&machine("Stopped", "Stopped"), &[], &fresh(), now());
        assert_eq!(h.score, 100);
        let mut m = machine("Stopped", "Stopped");
        m.status
            .as_mut()
            .unwrap()
            .conditions
            .push(MachineCondition {
                type_: "Ready".into(),
                status: "False".into(),
                ..Default::default()
            });
        assert_eq!(
            assess(&m, &[], &fresh(), now()).score,
            100,
            "Ready=False is normal when off"
        );
    }

    #[test]
    fn stopped_when_it_should_run_and_failed_phases_cost_a_lot_and_suggest_the_right_repair() {
        let h = assess(&machine("Stopped", "Running"), &[], &fresh(), now());
        assert_eq!(h.score, 60);
        assert_eq!(h.repairs[0].kind, "start");
        assert_eq!(h.repairs[0].cli, "veyron start web --namespace prod");
        let f = assess(&machine("Failed", "Running"), &[], &fresh(), now());
        assert_eq!((f.score, f.grade.as_str()), (50, "degraded"));
        assert_eq!(
            f.repairs
                .iter()
                .map(|r| r.kind.as_str())
                .collect::<Vec<_>>(),
            ["restart", "events"]
        );
        assert_eq!(f.repairs[0].api, "POST /api/v1/vms/prod/web/restart");
    }

    #[test]
    fn pending_only_counts_after_a_grace_period() {
        let mut m = machine("Unknown", "Running");
        m.metadata.creation_timestamp = Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(
            now() - Duration::minutes(3),
        ));
        assert_eq!(assess(&m, &[], &fresh(), now()).score, 100);
        m.metadata.creation_timestamp = Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(
            now() - Duration::hours(2),
        ));
        let h = assess(&m, &[], &fresh(), now());
        assert_eq!(h.score, 80);
        assert!(h.reasons[0].detail.contains("2 hours"));
    }

    #[test]
    fn lost_control_conditions_and_the_guest_agent_are_separate_signals() {
        let mut m = machine("Running", "Running");
        m.spec.guest_agent = Some(GuestAgentSpec {
            enabled: true,
            console: false,
        });
        m.status.as_mut().unwrap().conditions = vec![
            MachineCondition {
                type_: "RuntimeControllable".into(),
                status: "False".into(),
                reason: Some("ControlSocketMissing".into()),
                ..Default::default()
            },
            MachineCondition {
                type_: "GuestAgentConnected".into(),
                status: "False".into(),
                ..Default::default()
            },
            MachineCondition {
                type_: "Ready".into(),
                status: "False".into(),
                reason: Some("Probe".into()),
                ..Default::default()
            },
        ];
        let h = assess(&m, &[], &fresh(), now());
        assert_eq!(signals(&h), ["control", "condition", "guest-agent"]);
        // control 30 + conditions (GuestAgentConnected, Ready) 20 + agent 15
        assert_eq!(h.score, 35);
        assert_eq!(h.grade, "unhealthy");
        let kinds: Vec<_> = h.repairs.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, ["restart", "events", "guest-status"]);
    }

    #[test]
    fn an_enabled_agent_with_no_address_is_a_weak_signal() {
        let mut m = machine("Running", "Running");
        m.spec.guest_agent = Some(GuestAgentSpec {
            enabled: true,
            console: false,
        });
        m.status.as_mut().unwrap().guest_ip = None;
        let h = assess(&m, &[], &fresh(), now());
        assert_eq!(h.score, 90);
        m.spec.guest_agent = None;
        assert_eq!(assess(&m, &[], &fresh(), now()).score, 100);
    }

    #[test]
    fn snapshot_age_has_two_steps_and_unknown_costs_nothing() {
        let m = machine("Running", "Running");
        let at = |d| SnapshotInfo::Latest(now() - Duration::days(d));
        assert_eq!(assess(&m, &[], &at(6), now()).score, 100);
        assert_eq!(assess(&m, &[], &at(8), now()).score, 90);
        assert_eq!(assess(&m, &[], &at(40), now()).score, 85);
        assert_eq!(assess(&m, &[], &SnapshotInfo::None, now()).score, 90);
        let u = assess(&m, &[], &SnapshotInfo::Unknown, now());
        assert_eq!(u.score, 100);
        assert_eq!(u.notes, ["Snapshot age could not be read"]);
        assert_eq!(
            assess(&m, &[], &SnapshotInfo::None, now()).repairs[0].kind,
            "snapshot"
        );
        // A sandbox is disposable.
        let mut s = m.clone();
        s.spec.sandbox = Some(Default::default());
        assert_eq!(assess(&s, &[], &SnapshotInfo::None, now()).score, 100);
    }

    #[test]
    fn only_recent_warnings_count_and_are_capped() {
        let m = machine("Running", "Running");
        let events = vec![warn(10, 1), warn(20, 2), warn(200, 5)];
        let h = assess(&m, &events, &fresh(), now());
        assert_eq!(h.score, 85, "three recent warnings, the old one ignored");
        assert!(h.reasons[0].detail.contains("BackOff"));
        let many = vec![warn(1, 50)];
        assert_eq!(assess(&m, &many, &fresh(), now()).score, 80, "capped at 20");
        let normal = EventInfo {
            warning: false,
            ..warn(1, 1)
        };
        assert_eq!(assess(&m, &[normal], &fresh(), now()).score, 100);
    }

    #[test]
    fn the_score_never_goes_below_zero() {
        let mut m = machine("Failed", "Running");
        m.status
            .as_mut()
            .unwrap()
            .conditions
            .push(MachineCondition {
                type_: "Ready".into(),
                status: "False".into(),
                ..Default::default()
            });
        m.status.as_mut().unwrap().container = Some(crate::kairon::ContainerStatus {
            restarts: Some(9),
            init_error: Some("exec format error".into()),
            ..Default::default()
        });
        let h = assess(&m, &[warn(1, 9)], &SnapshotInfo::None, now());
        assert_eq!(h.score, 0);
        assert_eq!(h.grade, "unhealthy");
    }

    #[test]
    fn grades_and_summaries() {
        assert_eq!(
            (grade(80), grade(79), grade(50), grade(49)),
            ("healthy", "degraded", "degraded", "unhealthy")
        );
        let rows: Vec<Health> = [100, 70, 20]
            .iter()
            .map(|s| Health {
                namespace: "p".into(),
                name: "a".into(),
                score: *s,
                grade: grade(*s).into(),
                phase: "Running".into(),
                reasons: vec![],
                notes: vec![],
                repairs: vec![],
                automatic: false,
            })
            .collect();
        let s = summarize(&rows);
        assert_eq!(
            (s.total, s.healthy, s.degraded, s.unhealthy, s.average_score),
            (3, 1, 1, 1, 63)
        );
        assert_eq!(summarize(&[]).average_score, 100);
    }

    #[test]
    fn the_newest_ready_snapshot_per_machine_is_used() {
        let rec = |vm: &str, created: &str, ready: bool| crate::api::kairon_ops::SnapshotRecord {
            name: "s".into(),
            vm_name: vm.into(),
            namespace: "prod".into(),
            status: "Ready".into(),
            ready,
            reason: None,
            age: String::new(),
            kind: "disk",
            type_label: "Disk (CSI)",
            size: None,
            created: Some(created.into()),
            consistency: None,
            require_quiesce: None,
        };
        let latest = latest_snapshots(&[
            rec("web", "2026-12-01T00:00:00Z", true),
            rec("web", "2026-12-10T00:00:00Z", true),
            rec("web", "2026-12-19T00:00:00Z", false),
        ]);
        assert_eq!(
            latest[&("prod".to_string(), "web".to_string())],
            Utc.with_ymd_and_hms(2026, 12, 10, 0, 0, 0).unwrap()
        );
    }
}
