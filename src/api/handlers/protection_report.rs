// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! VM protection report: for each machine, is it protected, at risk or unprotected, and why.
//! Read-only, built from the readers the console already uses: Kairon `MachineBackup`s, the
//! backup schedules (`MachineBackupPolicy`), disk snapshots and checkpoints, and the
//! self-healing policy.
//!
//! * `GET /reports/protection?namespace=all&max_backup_age_hours=48`
//! * `GET /reports/protection?format=csv`   the same rows as CSV
//!
//! Nothing is invented. A source that could not be read makes its field `unknown` (and the
//! rating `unknown` when nothing could be read at all); it is never counted as "none".
//! Velero backups are not read by this report.
//!
//! Rating: `protected` = a successful backup within the age limit AND an active schedule
//! with no reported problems; `unprotected` = no backup, no snapshot and no active schedule
//! (all three known); anything else is `at_risk`. Self-healing is shown and noted but does not
//! change the rating, because it restarts a machine, it does not keep a copy.

use chrono::{DateTime, Utc};
use serde::Serialize;

pub const DEFAULT_MAX_AGE_HOURS: f64 = 48.0;

// ── Inputs (None = the source could not be read) ───────────────────

#[derive(Debug, Clone, Default)]
pub struct VmIn {
    pub namespace: String,
    pub name: String,
    pub phase: String,
}

#[derive(Debug, Clone, Default)]
pub struct BackupIn {
    pub namespace: String,
    pub vm: String,
    pub succeeded: bool,
    pub at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct ScheduleIn {
    pub namespace: String,
    pub name: String,
    pub machines: Vec<String>,
    pub suspended: bool,
    pub last_backup: Option<DateTime<Utc>>,
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SnapIn {
    pub namespace: String,
    pub vm: String,
    pub ready: bool,
    pub created: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct Healing {
    pub enabled: bool,
    /// Comma-separated namespaces; empty or `all` is cluster-wide.
    pub namespaces: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub backups: Option<Vec<BackupIn>>,
    pub schedules: Option<Vec<ScheduleIn>>,
    pub snapshots: Option<Vec<SnapIn>>,
    pub healing: Option<Healing>,
}

// ── Output ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Row {
    pub namespace: String,
    pub name: String,
    pub phase: String,
    /// `protected`, `at_risk`, `unprotected` or `unknown`.
    pub rating: &'static str,
    pub reasons: Vec<String>,
    pub notes: Vec<String>,
    /// `ok`, `stale`, `none` or `unknown`.
    pub backup: &'static str,
    pub last_backup: Option<String>,
    pub backup_age_hours: Option<f64>,
    /// `active`, `suspended`, `none` or `unknown`.
    pub schedule: &'static str,
    pub schedule_name: Option<String>,
    /// `present`, `none` or `unknown`.
    pub snapshot: &'static str,
    pub last_snapshot: Option<String>,
    /// `covered`, `not_covered` or `unknown`.
    pub self_healing: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Summary {
    pub total: usize,
    pub protected: usize,
    pub at_risk: usize,
    pub unprotected: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub summary: Summary,
    pub max_backup_age_hours: f64,
    pub machines: Vec<Row>,
    /// Sources that could not be read, by name.
    pub unreadable: Vec<&'static str>,
    pub basis: &'static str,
}

pub const BASIS: &str = "Successful MachineBackups and the active backup schedule decide the rating; snapshots and self-healing are reported. Velero backups are not read.";

fn age_hours(t: DateTime<Utc>, now: DateTime<Utc>) -> f64 {
    ((now - t).num_seconds().max(0) as f64 / 3600.0 * 10.0).round() / 10.0
}

fn covers(h: &Healing, ns: &str) -> bool {
    let list = h.namespaces.as_deref().unwrap_or("").trim();
    h.enabled && (list.is_empty() || list == "all" || list.split(',').any(|n| n.trim() == ns))
}

pub fn assess(vms: &[VmIn], src: &Sources, max_age_hours: f64, now: DateTime<Utc>) -> Report {
    let mut rows = Vec::new();
    for vm in vms {
        let mut reasons: Vec<String> = Vec::new();
        let mut notes: Vec<String> = Vec::new();

        // Schedule.
        let sched = src.schedules.as_ref().map(|all| {
            all.iter()
                .find(|s| s.namespace == vm.namespace && s.machines.iter().any(|m| m == &vm.name))
        });
        let (schedule, schedule_name, sched_problems, sched_last) = match &sched {
            None => ("unknown", None, Vec::new(), None),
            Some(None) => ("none", None, Vec::new(), None),
            Some(Some(s)) => (
                if s.suspended { "suspended" } else { "active" },
                Some(s.name.clone()),
                s.problems.clone(),
                // A policy's last backup is only this machine's when it covers this machine alone.
                (s.machines.len() == 1).then_some(s.last_backup).flatten(),
            ),
        };

        // Backup: the newest success among MachineBackups (and a single-machine schedule).
        let latest = src.backups.as_ref().map(|all| {
            all.iter()
                .filter(|b| b.namespace == vm.namespace && b.vm == vm.name && b.succeeded)
                .filter_map(|b| b.at)
                .max()
        });
        let (backup, last) = match latest {
            None => ("unknown", sched_last),
            Some(l) => {
                let best = l.into_iter().chain(sched_last).max();
                (if best.is_some() { "ok" } else { "none" }, best)
            }
        };
        let age = last.map(|t| age_hours(t, now));
        let backup = match (backup, age) {
            ("ok", Some(a)) if a > max_age_hours => "stale",
            // Unknown listing but a schedule says it ran: that is a known success.
            ("unknown", Some(a)) => {
                if a > max_age_hours {
                    "stale"
                } else {
                    "ok"
                }
            }
            (b, _) => b,
        };

        // Snapshot.
        let snap_present = src.snapshots.as_ref().map(|all| {
            all.iter()
                .any(|s| s.namespace == vm.namespace && s.vm == vm.name && s.ready)
        });
        let snapshot = match snap_present {
            None => "unknown",
            Some(true) => "present",
            Some(false) => "none",
        };
        let last_snapshot = src.snapshots.as_ref().and_then(|all| {
            all.iter()
                .filter(|s| s.namespace == vm.namespace && s.vm == vm.name && s.ready)
                .filter_map(|s| s.created)
                .max()
        });

        // Self-healing.
        let self_healing = match &src.healing {
            None => "unknown",
            Some(h) if covers(h, &vm.namespace) => "covered",
            Some(_) => "not_covered",
        };

        // Reasons.
        match backup {
            "ok" => {}
            "stale" => reasons.push(format!(
                "Last successful backup is {} hours old (limit {}).",
                age.unwrap_or_default(),
                max_age_hours
            )),
            "none" => reasons.push("No successful backup.".into()),
            _ => reasons.push("Backups could not be read: unknown.".into()),
        }
        match schedule {
            "active" => {}
            "suspended" => reasons.push(format!(
                "Backup schedule {} is suspended.",
                schedule_name.as_deref().unwrap_or("")
            )),
            "none" => reasons.push("No backup schedule covers it.".into()),
            _ => reasons.push("Backup schedules could not be read: unknown.".into()),
        }
        for p in &sched_problems {
            reasons.push(format!("Schedule reports: {p}"));
        }
        match snapshot {
            "none" => notes.push("No snapshot or checkpoint.".into()),
            "unknown" => notes.push("Snapshots could not be read: unknown.".into()),
            _ => {}
        }
        match self_healing {
            "not_covered" => notes.push("Self-healing is off for this namespace.".into()),
            "unknown" => notes.push("Self-healing policy could not be read: unknown.".into()),
            _ => {}
        }

        let all_unknown = backup == "unknown" && schedule == "unknown" && snapshot == "unknown";
        let rating = if all_unknown {
            "unknown"
        } else if backup == "none" && snapshot == "none" && matches!(schedule, "none" | "suspended")
        {
            "unprotected"
        } else if backup == "ok" && schedule == "active" && sched_problems.is_empty() {
            "protected"
        } else {
            "at_risk"
        };

        rows.push(Row {
            namespace: vm.namespace.clone(),
            name: vm.name.clone(),
            phase: vm.phase.clone(),
            rating,
            reasons,
            notes,
            backup,
            last_backup: last.map(|t| t.to_rfc3339()),
            backup_age_hours: age,
            schedule,
            schedule_name,
            snapshot,
            last_snapshot: last_snapshot.map(|t| t.to_rfc3339()),
            self_healing,
        });
    }

    // Worst first, then by name.
    let rank = |r: &str| match r {
        "unprotected" => 0,
        "at_risk" => 1,
        "unknown" => 2,
        _ => 3,
    };
    rows.sort_by(|a, b| {
        rank(a.rating)
            .cmp(&rank(b.rating))
            .then(a.namespace.cmp(&b.namespace))
            .then(a.name.cmp(&b.name))
    });
    let count = |r: &str| rows.iter().filter(|x| x.rating == r).count();
    let summary = Summary {
        total: rows.len(),
        protected: count("protected"),
        at_risk: count("at_risk"),
        unprotected: count("unprotected"),
        unknown: count("unknown"),
    };
    let mut unreadable = Vec::new();
    if src.backups.is_none() {
        unreadable.push("backups");
    }
    if src.schedules.is_none() {
        unreadable.push("schedules");
    }
    if src.snapshots.is_none() {
        unreadable.push("snapshots");
    }
    if src.healing.is_none() {
        unreadable.push("self-healing");
    }
    Report {
        summary,
        max_backup_age_hours: max_age_hours,
        machines: rows,
        unreadable,
        basis: BASIS,
    }
}

fn cell(s: &str) -> String {
    // A leading = + - @ would run as a formula in a spreadsheet.
    let safe = if s.starts_with(['=', '+', '-', '@']) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

pub fn to_csv(report: &Report) -> String {
    let mut out = String::from(
        "namespace,machine,phase,rating,backup,last_backup,backup_age_hours,schedule,snapshot,self_healing,reasons\n",
    );
    for r in &report.machines {
        let cols = [
            r.namespace.clone(),
            r.name.clone(),
            r.phase.clone(),
            r.rating.to_string(),
            r.backup.to_string(),
            r.last_backup.clone().unwrap_or_default(),
            r.backup_age_hours
                .map(|a| a.to_string())
                .unwrap_or_default(),
            r.schedule.to_string(),
            r.snapshot.to_string(),
            r.self_healing.to_string(),
            r.reasons.join(" | "),
        ];
        out.push_str(&cols.iter().map(|c| cell(c)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    out
}

// ── Reading the cluster ────────────────────────────────────────────

fn parse_time(v: Option<&serde_json::Value>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v?.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

fn backup_in(v: &serde_json::Value) -> Option<BackupIn> {
    let status = v.get("status")?.as_str()?.to_ascii_lowercase();
    Some(BackupIn {
        namespace: v.get("namespace")?.as_str()?.to_string(),
        vm: v.get("vm_name")?.as_str()?.to_string(),
        succeeded: matches!(
            status.as_str(),
            "succeeded" | "completed" | "complete" | "ready"
        ),
        at: parse_time(v.get("completed_at")).or_else(|| parse_time(v.get("created_at"))),
    })
}

fn schedule_in(v: &serde_json::Value) -> Option<ScheduleIn> {
    let strings = |k: &str| -> Vec<String> {
        v.get(k)
            .and_then(|a| a.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(ScheduleIn {
        namespace: v.get("namespace")?.as_str()?.to_string(),
        name: v.get("name")?.as_str()?.to_string(),
        machines: strings("machines"),
        suspended: v
            .get("suspended")
            .and_then(|b| b.as_bool())
            .unwrap_or(false),
        last_backup: parse_time(v.get("last_backup")),
        problems: strings("problems"),
    })
}

/// Read everything the report needs. A failing source becomes `None` in [`Sources`].
pub async fn gather(
    kube: &crate::kube::KubeClient,
    scope: &str,
) -> Result<(Vec<VmIn>, Sources), String> {
    let machines = kube
        .list_machines_strict(scope)
        .await
        .map_err(|e| e.to_string())?;
    let vms = machines
        .iter()
        .map(|m| VmIn {
            namespace: m.namespace().to_string(),
            name: m.name().to_string(),
            phase: m.phase().to_string(),
        })
        .collect();

    let backups = crate::api::kairon_ops::list_backups(kube, scope)
        .await
        .map_err(|e| log::warn!("protection report: backups: {e:#}"))
        .ok()
        .map(|l| l.iter().filter_map(backup_in).collect());
    let schedules = crate::api::kairon_backup_schedules::list(kube, scope)
        .await
        .map_err(|e| log::warn!("protection report: schedules: {e:#}"))
        .ok()
        .map(|v| {
            v.get("schedules")
                .and_then(|s| s.as_array())
                .map(|a| a.iter().filter_map(schedule_in).collect())
                .unwrap_or_default()
        });
    let snapshots = crate::api::kairon_ops::list_snapshots(kube, scope, None)
        .await
        .map_err(|e| log::warn!("protection report: snapshots: {e:#}"))
        .ok()
        .map(|l| {
            l.iter()
                .map(|s| SnapIn {
                    namespace: s.namespace.clone(),
                    vm: s.vm_name.clone(),
                    ready: s.ready,
                    created: s
                        .created
                        .as_deref()
                        .and_then(|c| DateTime::parse_from_rfc3339(c).ok())
                        .map(|t| t.with_timezone(&Utc)),
                })
                .collect()
        });
    let policy = crate::api::handlers::self_healing::read_policy(&kube.client()).await;
    let healing = Some(Healing {
        enabled: policy.enabled,
        namespaces: policy.namespaces,
    });
    Ok((
        vms,
        Sources {
            backups,
            schedules,
            snapshots,
            healing,
        },
    ))
}

// ── HTTP ───────────────────────────────────────────────────────────

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;

use crate::api::http_server::web::SharedState;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/reports/protection", get(protection))
        .with_state(state)
}

#[derive(Debug, Deserialize)]
struct ProtectionQuery {
    namespace: Option<String>,
    max_backup_age_hours: Option<f64>,
    format: Option<String>,
}

async fn protection(
    State(state): State<SharedState>,
    Query(q): Query<ProtectionQuery>,
) -> Response {
    let kube = { state.read().await.kube_client.clone() };
    let scope = q
        .namespace
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "all".into());
    let max_age = q
        .max_backup_age_hours
        .filter(|h| h.is_finite() && *h > 0.0)
        .unwrap_or(DEFAULT_MAX_AGE_HOURS);
    let (vms, src) = match gather(&kube, &scope).await {
        Ok(v) => v,
        Err(e) => {
            log::error!("protection report: {e}");
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": "The machines could not be listed; see the Veyron server log." })),
            )
                .into_response();
        }
    };
    let report = assess(&vms, &src, max_age, Utc::now());
    match q.format.as_deref() {
        Some("csv") => (
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"protection-report.csv\"",
                ),
            ],
            to_csv(&report),
        )
            .into_response(),
        None | Some("json") | Some("") => Json(report).into_response(),
        Some(other) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "error": format!("Unknown format '{other}'; use json or csv.") })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-16T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn vm(name: &str) -> VmIn {
        VmIn {
            namespace: "default".into(),
            name: name.into(),
            phase: "Running".into(),
        }
    }

    fn backup(vm: &str, ok: bool, hours_ago: i64) -> BackupIn {
        BackupIn {
            namespace: "default".into(),
            vm: vm.into(),
            succeeded: ok,
            at: Some(now() - Duration::hours(hours_ago)),
        }
    }

    fn schedule(vm: &str) -> ScheduleIn {
        ScheduleIn {
            namespace: "default".into(),
            name: format!("{vm}-sched"),
            machines: vec![vm.into()],
            ..Default::default()
        }
    }

    fn known() -> Sources {
        Sources {
            backups: Some(vec![]),
            schedules: Some(vec![]),
            snapshots: Some(vec![]),
            healing: Some(Healing::default()),
        }
    }

    fn one(src: &Sources) -> Row {
        assess(&[vm("a")], src, 48.0, now()).machines.remove(0)
    }

    #[test]
    fn fresh_backup_and_active_schedule_is_protected() {
        let mut s = known();
        s.backups = Some(vec![backup("a", true, 5)]);
        s.schedules = Some(vec![schedule("a")]);
        let r = one(&s);
        assert_eq!(r.rating, "protected");
        assert_eq!(r.backup, "ok");
        assert_eq!(r.backup_age_hours, Some(5.0));
        assert!(r.reasons.is_empty());
    }

    #[test]
    fn nothing_known_to_exist_is_unprotected() {
        let r = one(&known());
        assert_eq!(r.rating, "unprotected");
        assert!(r.reasons.iter().any(|x| x.contains("No successful backup")));
        assert!(r.notes.iter().any(|x| x.contains("Self-healing is off")));
    }

    #[test]
    fn stale_backup_is_at_risk_and_says_how_old() {
        let mut s = known();
        s.backups = Some(vec![backup("a", true, 100)]);
        s.schedules = Some(vec![schedule("a")]);
        let r = one(&s);
        assert_eq!(r.rating, "at_risk");
        assert_eq!(r.backup, "stale");
        assert!(r.reasons[0].contains("100"));
    }

    #[test]
    fn failed_backups_do_not_count() {
        let mut s = known();
        s.backups = Some(vec![backup("a", false, 1)]);
        assert_eq!(one(&s).backup, "none");
    }

    #[test]
    fn backup_without_schedule_or_with_suspended_schedule_is_at_risk() {
        let mut s = known();
        s.backups = Some(vec![backup("a", true, 1)]);
        assert_eq!(one(&s).rating, "at_risk");
        let mut sus = schedule("a");
        sus.suspended = true;
        s.schedules = Some(vec![sus]);
        let r = one(&s);
        assert_eq!(r.rating, "at_risk");
        assert_eq!(r.schedule, "suspended");
    }

    #[test]
    fn snapshot_only_is_at_risk_not_unprotected() {
        let mut s = known();
        s.snapshots = Some(vec![SnapIn {
            namespace: "default".into(),
            vm: "a".into(),
            ready: true,
            created: Some(now() - Duration::hours(2)),
        }]);
        let r = one(&s);
        assert_eq!(r.rating, "at_risk");
        assert_eq!(r.snapshot, "present");
    }

    #[test]
    fn schedule_problems_downgrade() {
        let mut s = known();
        s.backups = Some(vec![backup("a", true, 1)]);
        let mut sc = schedule("a");
        sc.problems = vec!["a: no credentials".into()];
        s.schedules = Some(vec![sc]);
        assert_eq!(one(&s).rating, "at_risk");
    }

    #[test]
    fn unreadable_sources_stay_unknown() {
        let r = one(&Sources::default());
        assert_eq!(r.rating, "unknown");
        assert_eq!(r.backup, "unknown");
        assert_eq!(r.self_healing, "unknown");
        let rep = assess(&[vm("a")], &Sources::default(), 48.0, now());
        assert_eq!(rep.unreadable.len(), 4);
        // One unreadable source is never read as "none": no unprotected claim.
        let mut s = known();
        s.backups = None;
        assert_eq!(one(&s).rating, "at_risk");
    }

    #[test]
    fn single_machine_schedule_last_backup_counts_but_shared_one_does_not() {
        let mut s = known();
        let mut sc = schedule("a");
        sc.last_backup = Some(now() - Duration::hours(3));
        s.schedules = Some(vec![sc.clone()]);
        assert_eq!(one(&s).rating, "protected");
        sc.machines.push("b".into());
        s.schedules = Some(vec![sc]);
        assert_eq!(one(&s).backup, "none");
    }

    #[test]
    fn self_healing_namespace_list() {
        let h = Healing {
            enabled: true,
            namespaces: Some("x, default".into()),
        };
        assert!(covers(&h, "default"));
        assert!(!covers(&h, "other"));
        assert!(covers(
            &Healing {
                enabled: true,
                namespaces: None
            },
            "any"
        ));
        assert!(!covers(&Healing::default(), "any"));
    }

    #[test]
    fn summary_counts_and_worst_first() {
        let mut s = known();
        s.backups = Some(vec![backup("good", true, 1)]);
        s.schedules = Some(vec![schedule("good")]);
        let rep = assess(&[vm("good"), vm("bad")], &s, 48.0, now());
        assert_eq!(rep.machines[0].name, "bad");
        assert_eq!(rep.summary.protected, 1);
        assert_eq!(rep.summary.unprotected, 1);
        assert_eq!(rep.summary.total, 2);
    }

    #[test]
    fn csv_escapes_and_neutralises_formulas() {
        let mut r = one(&known());
        r.name = "=cmd".into();
        r.reasons = vec!["a, \"b\"".into()];
        let rep = Report {
            summary: Summary::default(),
            max_backup_age_hours: 48.0,
            machines: vec![r],
            unreadable: vec![],
            basis: BASIS,
        };
        let csv = to_csv(&rep);
        assert!(csv.lines().next().unwrap().starts_with("namespace,machine"));
        assert!(csv.contains("'=cmd"));
        assert!(csv.contains("\"a, \"\"b\"\"\""));
    }

    #[test]
    fn backup_json_is_read_like_the_backups_api() {
        let v = serde_json::json!({"namespace":"d","vm_name":"a","status":"Succeeded",
            "created_at":"2026-12-16T10:00:00Z","completed_at":"2026-12-16T10:05:00Z"});
        let b = backup_in(&v).unwrap();
        assert!(b.succeeded);
        assert_eq!(b.at.unwrap().to_rfc3339(), "2026-12-16T10:05:00+00:00");
        let pending = serde_json::json!({"namespace":"d","vm_name":"a","status":"Pending"});
        assert!(!backup_in(&pending).unwrap().succeeded);
    }

    #[test]
    fn route_needs_only_a_read_role() {
        use crate::api::auth_context::min_role_for_route;
        use crate::api::http_server::web::ApiRole;
        assert_eq!(
            min_role_for_route(&axum::http::Method::GET, "/api/v1/reports/protection"),
            ApiRole::ReadOnly
        );
    }
}
