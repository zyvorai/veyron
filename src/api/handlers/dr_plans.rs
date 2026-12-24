// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Disaster recovery plans: a named set of Machines (a label selector and/or names), an RPO and an
//! RTO target, the order to bring them back in (tiers, each with a wait-for-ready and plain post-check
//! lines) and the backup source the plan relies on.
//!
//! * `GET/POST /dr/plans`, `GET/PUT/DELETE /dr/plans/:name`
//! * `GET /dr/plans/:name/readiness`: per machine, pass / fail / unknown with the reason and numbers
//! * `GET /dr/plans/:name/runbook`: the failover and failback checklists generated from the plan
//!
//! A plan is one labelled ConfigMap in Veyron's namespace; Veyron keeps no database. Restore tests and
//! their history are in [`super::dr_tests`], the readiness notifier in [`super::dr_watch`].
//!
//! Nothing is invented. A source that could not be read makes its checks `unknown`, never `pass`.
//! The only backup source is Kairon `MachineBackup` (Velero backups are not read). The schedule check
//! says a schedule covers the machine; `schedule_rpo` compares the schedule's interval with the RPO.
//! **Failover and failback are plan-only: Veyron writes the checklist, a person does every step.**

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use super::machine_groups::{self as mg, MachineGroup, Member};

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const TYPE_VALUE: &str = "dr-plan";
pub const BACKUP_SOURCE: &str = "machine-backup";
pub const DEFAULT_RESTORE_TEST_DAYS: u32 = 30;
pub const DEFAULT_TIER_TIMEOUT: u64 = 600;
pub const MAX_TIER_TIMEOUT: u64 = 7200;
const MAX_TIERS: usize = 20;
const MAX_NAMES: usize = 200;
const MAX_CHECKS: usize = 20;
const MAX_TEXT: usize = 300;
const MAX_MINUTES: u64 = 525_600;

pub const NOTICE: &str = "Veyron does not run failover or failback. This runbook is a checklist generated from the plan; a person does every step.";
pub const BASIS: &str = "Kairon MachineBackups, the backup schedules and the recorded restore tests decide the checks. Velero backups are not read. A schedule is checked for presence and health, and its interval is compared with the RPO (the time a backup run takes is not reported, so the real worst case can be longer). Restore-test results are real measurements from tests Veyron ran; nothing is estimated.";

fn yes() -> bool {
    true
}
fn default_timeout() -> u64 {
    DEFAULT_TIER_TIMEOUT
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Tier {
    pub name: String,
    /// Machines to bring back in this tier; tiers run in the order listed.
    #[serde(default)]
    pub machines: Vec<String>,
    /// The runbook says to wait for the tier's machines to be Running before the next tier.
    #[serde(default = "yes")]
    pub wait_ready: bool,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    /// Plain documented checks, shown as steps. Veyron does not run them.
    #[serde(default)]
    pub post_checks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DrPlan {
    pub name: String,
    /// The namespace the member Machines (and their backups) are in.
    pub namespace: String,
    #[serde(default)]
    pub selector: BTreeMap<String, String>,
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub description: String,
    pub rpo_minutes: u64,
    pub rto_minutes: u64,
    /// A restore test older than this many days no longer counts.
    pub restore_test_days: u32,
    /// Always `machine-backup` (Kairon MachineBackup).
    pub backup_source: String,
    /// When set, this backup schedule (MachineBackupPolicy) must cover every machine.
    #[serde(default)]
    pub backup_schedule: Option<String>,
    #[serde(default)]
    pub tiers: Vec<Tier>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanInput {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub namespace: String,
    #[serde(default)]
    pub selector: BTreeMap<String, String>,
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub rpo_minutes: u64,
    #[serde(default)]
    pub rto_minutes: u64,
    #[serde(default)]
    pub restore_test_days: Option<u32>,
    #[serde(default)]
    pub backup_source: Option<String>,
    #[serde(default)]
    pub backup_schedule: Option<String>,
    #[serde(default)]
    pub tiers: Vec<Tier>,
}

fn label_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

pub fn validate(i: &PlanInput, now: DateTime<Utc>) -> Result<DrPlan, String> {
    let name = i.name.trim().to_string();
    if !mg::is_dns_name(&name) || name.len() > 40 {
        return Err(
            "The plan name must be 1 to 40 characters: lowercase letters, digits, '-' or '.', not at the ends"
                .into(),
        );
    }
    let namespace = i.namespace.trim().to_string();
    if !mg::is_dns_name(&namespace) || namespace == "all" {
        return Err("namespace must be one namespace, such as prod".into());
    }
    for (k, v) in &i.selector {
        if !label_ok(k) || (!v.is_empty() && !label_ok(v)) {
            return Err(format!("Selector label '{k}={v}' is not a valid label"));
        }
    }
    let mut names: Vec<String> = Vec::new();
    for n in i.names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        if !mg::is_dns_name(n) {
            return Err(format!("'{n}' is not a machine name"));
        }
        if !names.iter().any(|x| x == n) {
            names.push(n.to_string());
        }
    }
    if names.len() > MAX_NAMES {
        return Err(format!("A plan names at most {MAX_NAMES} machines"));
    }
    if i.selector.is_empty() && names.is_empty() {
        return Err("Give a label selector or at least one machine name".into());
    }
    for (what, v) in [("rpoMinutes", i.rpo_minutes), ("rtoMinutes", i.rto_minutes)] {
        if v == 0 || v > MAX_MINUTES {
            return Err(format!("{what} must be between 1 and {MAX_MINUTES}"));
        }
    }
    let days = i.restore_test_days.unwrap_or(DEFAULT_RESTORE_TEST_DAYS);
    if days == 0 || days > 365 {
        return Err("restoreTestDays must be between 1 and 365".into());
    }
    let source = i
        .backup_source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(BACKUP_SOURCE);
    if source != BACKUP_SOURCE {
        return Err(format!(
            "backupSource '{source}' is not supported: only '{BACKUP_SOURCE}' (Kairon MachineBackup) is read; Velero backups are not"
        ));
    }
    let schedule = i
        .backup_schedule
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(s) = &schedule
        && !mg::is_dns_name(s)
    {
        return Err(format!("backupSchedule '{s}' is not a schedule name"));
    }
    if i.tiers.len() > MAX_TIERS {
        return Err(format!("A plan has at most {MAX_TIERS} tiers"));
    }
    let mut tiers = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (n, t) in i.tiers.iter().enumerate() {
        let tname = t.name.trim().to_string();
        if tname.is_empty() || tname.len() > 60 {
            return Err(format!("Tier {} needs a name of 1 to 60 characters", n + 1));
        }
        if t.machines.is_empty() {
            return Err(format!("Tier '{tname}' lists no machines"));
        }
        let mut ms = Vec::new();
        for m in t
            .machines
            .iter()
            .map(|m| m.trim())
            .filter(|m| !m.is_empty())
        {
            if !mg::is_dns_name(m) {
                return Err(format!("Tier '{tname}': '{m}' is not a machine name"));
            }
            if !seen.insert(m.to_string()) {
                return Err(format!(
                    "Machine '{m}' is in more than one tier; each machine starts once"
                ));
            }
            ms.push(m.to_string());
        }
        if t.timeout_seconds == 0 || t.timeout_seconds > MAX_TIER_TIMEOUT {
            return Err(format!(
                "Tier '{tname}': timeoutSeconds must be between 1 and {MAX_TIER_TIMEOUT}"
            ));
        }
        if t.post_checks.len() > MAX_CHECKS {
            return Err(format!(
                "Tier '{tname}' has more than {MAX_CHECKS} post-checks"
            ));
        }
        let checks: Vec<String> = t
            .post_checks
            .iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        if checks.iter().any(|c| c.chars().count() > MAX_TEXT) {
            return Err(format!(
                "Tier '{tname}': a post-check is limited to {MAX_TEXT} characters"
            ));
        }
        tiers.push(Tier {
            name: tname,
            machines: ms,
            wait_ready: t.wait_ready,
            timeout_seconds: t.timeout_seconds,
            post_checks: checks,
        });
    }
    if i.description.chars().count() > 500 {
        return Err("description is limited to 500 characters".into());
    }
    let stamp = now.to_rfc3339();
    Ok(DrPlan {
        name,
        namespace,
        selector: i.selector.clone(),
        names,
        description: i.description.trim().to_string(),
        rpo_minutes: i.rpo_minutes,
        rto_minutes: i.rto_minutes,
        restore_test_days: days,
        backup_source: source.to_string(),
        backup_schedule: schedule,
        tiers,
        created_at: stamp.clone(),
        updated_at: stamp,
    })
}

pub fn cm_name(plan: &str) -> String {
    format!("veyron-drplan-{plan}")
}

pub fn to_data(p: &DrPlan) -> BTreeMap<String, String> {
    BTreeMap::from([(
        "plan".to_string(),
        serde_json::to_string(p).unwrap_or_default(),
    )])
}

pub fn from_data(d: &BTreeMap<String, String>) -> Option<DrPlan> {
    serde_json::from_str(d.get("plan")?).ok()
}

/// The plan's machine set as a machine group, so the plan and a group select the same way.
pub fn as_group(p: &DrPlan) -> MachineGroup {
    MachineGroup {
        name: p.name.clone(),
        namespace: p.namespace.clone(),
        selector: p.selector.clone(),
        names: p.names.clone(),
        description: p.description.clone(),
        concurrency: 1,
        created_at: p.created_at.clone(),
    }
}

// ------------------------------------------------------------------ readiness

#[derive(Debug, Clone, Default)]
pub struct BackupIn {
    pub name: String,
    pub machine: String,
    pub succeeded: bool,
    pub at: Option<DateTime<Utc>>,
    /// Where Kairon says the copy is ("Node n1", "Object storage (backup target)", "Atlas").
    pub stored_on: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ScheduleIn {
    pub name: String,
    pub machines: Vec<String>,
    pub suspended: bool,
    pub problems: Vec<String>,
    /// How often the schedule takes an incremental backup, in seconds. `None` when it reports no
    /// interval Veyron can read.
    pub every_secs: Option<u64>,
}

/// One machine's result in a recorded restore test.
#[derive(Debug, Clone)]
pub struct TestIn {
    pub run: String,
    pub machine: String,
    pub at: DateTime<Utc>,
    pub passed: bool,
    pub measured_seconds: Option<f64>,
}

/// `None` = the source could not be read.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub backups: Option<Vec<BackupIn>>,
    pub schedules: Option<Vec<ScheduleIn>>,
    pub tests: Option<Vec<TestIn>>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Check {
    pub id: &'static str,
    /// `pass`, `fail` or `unknown`.
    pub status: &'static str,
    pub reason: String,
}

fn check(id: &'static str, status: &'static str, reason: impl Into<String>) -> Check {
    Check {
        id,
        status,
        reason: reason.into(),
    }
}

/// `fail` beats `unknown` beats `pass`.
pub fn worst<'a>(it: impl IntoIterator<Item = &'a str>) -> &'static str {
    let mut out = "pass";
    for s in it {
        match s {
            "fail" => return "fail",
            "unknown" => out = "unknown",
            _ => {}
        }
    }
    out
}

pub fn human_minutes(m: i64) -> String {
    let m = m.max(0);
    if m < 60 {
        return format!("{m} min");
    }
    if m < 2 * 1440 {
        let (h, r) = (m / 60, m % 60);
        return if r == 0 {
            format!("{h} h")
        } else {
            format!("{h} h {r} min")
        };
    }
    let (d, r) = (m / 1440, (m % 1440) / 60);
    if r == 0 {
        format!("{d} d")
    } else {
        format!("{d} d {r} h")
    }
}

pub fn human_seconds(s: f64) -> String {
    if s < 90.0 {
        format!("{s:.0} s")
    } else {
        format!("{} min {:.0} s", (s / 60.0).floor(), s % 60.0)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MachineReadiness {
    pub name: String,
    pub status: &'static str,
    pub checks: Vec<Check>,
    pub newest_backup: Option<String>,
    pub newest_backup_at: Option<String>,
    pub backup_age_minutes: Option<i64>,
    pub last_test_at: Option<String>,
    pub last_test_run: Option<String>,
    pub measured_seconds: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Counts {
    pub pass: usize,
    pub fail: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Readiness {
    pub plan: String,
    pub namespace: String,
    pub status: &'static str,
    pub rpo_minutes: u64,
    pub rto_minutes: u64,
    pub restore_test_days: u32,
    pub checked_at: String,
    pub summary: Counts,
    pub plan_checks: Vec<Check>,
    pub machines: Vec<MachineReadiness>,
    /// Sources that could not be read.
    pub unreadable: Vec<&'static str>,
    pub basis: &'static str,
}

/// The newest successful backup of `machine`.
fn newest_backup<'a>(all: &'a [BackupIn], machine: &str) -> Option<&'a BackupIn> {
    all.iter()
        .filter(|b| b.machine == machine && b.succeeded && b.at.is_some())
        .max_by_key(|b| b.at)
}

/// The newest test of `machine`, and the newest passed one.
fn tests_of<'a>(all: &'a [TestIn], machine: &str) -> (Option<&'a TestIn>, Option<&'a TestIn>) {
    let mine = || all.iter().filter(|t| t.machine == machine);
    (
        mine().max_by_key(|t| t.at),
        mine().filter(|t| t.passed).max_by_key(|t| t.at),
    )
}

/// Compares how often the covering schedule backs the machine up with the plan's RPO. A backup every
/// N minutes means up to N minutes of data can be lost, and a run takes time on top of that which
/// Kairon does not report, so the interval is a lower bound on the real worst case. With several
/// active schedules the most frequent one counts. Unknown (never a guess) when there is nothing
/// to compare: unreadable schedules, no active schedule (the `schedule` check already fails that),
/// or a schedule with no interval.
fn schedule_rpo(plan: &DrPlan, machine: &str, schedules: &Option<Vec<ScheduleIn>>) -> Check {
    const ID: &str = "schedule_rpo";
    let Some(all) = schedules else {
        return check(ID, "unknown", "Backup schedules could not be read: unknown");
    };
    let active: Vec<&ScheduleIn> = all
        .iter()
        .filter(|s| s.machines.iter().any(|x| x == machine))
        .filter(|s| plan.backup_schedule.as_ref().is_none_or(|w| &s.name == w))
        .filter(|s| !s.suspended)
        .collect();
    if active.is_empty() {
        return check(
            ID,
            "unknown",
            "No active backup schedule covers this machine, so there is no interval to compare with the RPO",
        );
    }
    let Some((sched, every)) = active
        .iter()
        .filter_map(|s| s.every_secs.map(|e| (*s, e)))
        .min_by_key(|(_, e)| *e)
    else {
        return check(
            ID,
            "unknown",
            format!(
                "Schedule '{}' does not report how often it runs, so it cannot be compared with the RPO",
                active[0].name
            ),
        );
    };
    let every_text = human_interval(every);
    let rpo_text = human_minutes(plan.rpo_minutes as i64);
    if every <= plan.rpo_minutes.saturating_mul(60) {
        check(
            ID,
            "pass",
            format!(
                "Schedule '{}' backs up every {every_text}; the RPO is {rpo_text}",
                sched.name
            ),
        )
    } else {
        check(
            ID,
            "fail",
            format!(
                "Schedule '{}' backs up every {every_text}, so up to {every_text} of data can be lost; the plan accepts {rpo_text}. Run it at least every {rpo_text}",
                sched.name
            ),
        )
    }
}

/// `90` -> "90 s", `21600` -> "6 h". Schedules are at least 5 minutes, but a CRD edited by hand might not be.
fn human_interval(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} s")
    } else {
        human_minutes((secs / 60) as i64)
    }
}

pub fn assess(
    plan: &DrPlan,
    members: &[Member],
    missing: &[String],
    src: &Sources,
    now: DateTime<Utc>,
) -> Readiness {
    let mut rows: Vec<MachineReadiness> = Vec::new();
    for m in members {
        let name = m.name.as_str();
        let mut checks = vec![check(
            "exists",
            "pass",
            format!("Machine exists ({})", m.status),
        )];

        // Backup age against the RPO.
        let newest = src.backups.as_ref().map(|b| newest_backup(b, name));
        let (age, newest_name, newest_at, stored_on) = match newest {
            Some(Some(b)) => {
                let at = b.at.unwrap_or(now);
                (
                    Some((now - at).num_minutes().max(0)),
                    Some(b.name.clone()),
                    Some(at),
                    b.stored_on.clone(),
                )
            }
            _ => (None, None, None, None),
        };
        match (&src.backups, age) {
            (None, _) => checks.push(check(
                "backup",
                "unknown",
                "Backups could not be read: unknown",
            )),
            (Some(_), None) => checks.push(check("backup", "fail", "No successful backup")),
            (Some(_), Some(a)) if a > plan.rpo_minutes as i64 => checks.push(check(
                "backup",
                "fail",
                format!(
                    "Newest successful backup is {} old; the RPO is {}",
                    human_minutes(a),
                    human_minutes(plan.rpo_minutes as i64)
                ),
            )),
            (Some(_), Some(a)) => checks.push(check(
                "backup",
                "pass",
                format!(
                    "Newest successful backup {} is {} old (RPO {})",
                    newest_name.clone().unwrap_or_default(),
                    human_minutes(a),
                    human_minutes(plan.rpo_minutes as i64)
                ),
            )),
        }

        // Where the newest copy lives.
        checks.push(match (&newest_name, stored_on.as_deref()) {
            (None, _) => check(
                "offnode",
                "unknown",
                "No backup to check where it is stored",
            ),
            (Some(_), None) => check(
                "offnode",
                "unknown",
                "Kairon has not reported where the copy is stored",
            ),
            (Some(_), Some(s)) if s.starts_with("Node ") => check(
                "offnode",
                "fail",
                format!(
                    "The newest backup is stored on one node only ({s}); losing that node loses it"
                ),
            ),
            (Some(_), Some(s)) => check("offnode", "pass", format!("Stored off the node: {s}")),
        });

        // A schedule keeps backups coming.
        checks.push(match &src.schedules {
            None => check(
                "schedule",
                "unknown",
                "Backup schedules could not be read: unknown",
            ),
            Some(all) => {
                let covering: Vec<&ScheduleIn> = all
                    .iter()
                    .filter(|s| s.machines.iter().any(|x| x == name))
                    .filter(|s| plan.backup_schedule.as_ref().is_none_or(|w| &s.name == w))
                    .collect();
                if covering.is_empty() {
                    match &plan.backup_schedule {
                        Some(w) => check(
                            "schedule",
                            "fail",
                            format!("Schedule '{w}' does not cover this machine"),
                        ),
                        None => check("schedule", "fail", "No backup schedule covers this machine"),
                    }
                } else if let Some(s) = covering.iter().find(|s| !s.suspended) {
                    if s.problems.is_empty() {
                        check(
                            "schedule",
                            "pass",
                            format!("Schedule '{}' is active", s.name),
                        )
                    } else {
                        check(
                            "schedule",
                            "fail",
                            format!("Schedule '{}' reports: {}", s.name, s.problems.join("; ")),
                        )
                    }
                } else {
                    check(
                        "schedule",
                        "fail",
                        format!("Schedule '{}' is suspended", covering[0].name),
                    )
                }
            }
        });

        // A schedule that runs less often than the RPO allows cannot meet it, however healthy it is.
        checks.push(schedule_rpo(plan, name, &src.schedules));

        // A restore that was actually tried.
        let (last, last_ok) = match &src.tests {
            Some(t) => tests_of(t, name),
            None => (None, None),
        };
        checks.push(match (&src.tests, last, last_ok) {
            (None, _, _) => check("restore_test", "unknown", "Restore test history could not be read: unknown"),
            (Some(_), None, _) => check("restore_test", "fail", "No restore test has been run for this machine"),
            (Some(_), Some(l), None) => check(
                "restore_test",
                "fail",
                format!(
                    "The last restore test ({}, {}) failed",
                    l.run,
                    human_minutes((now - l.at).num_minutes()) + " ago"
                ),
            ),
            (Some(_), Some(_), Some(ok)) => {
                let days = (now - ok.at).num_days();
                if days > plan.restore_test_days as i64 {
                    check(
                        "restore_test",
                        "fail",
                        format!(
                            "The last passed restore test ({}) is {days} days old; the limit is {} days",
                            ok.run, plan.restore_test_days
                        ),
                    )
                } else {
                    check(
                        "restore_test",
                        "pass",
                        format!(
                            "Restore tested {} ago (run {})",
                            human_minutes((now - ok.at).num_minutes()),
                            ok.run
                        ),
                    )
                }
            }
        });

        // The measured time against the RTO.
        let measured = last_ok.and_then(|t| t.measured_seconds);
        checks.push(match measured {
            None => check(
                "rto",
                "unknown",
                "No measured recovery time yet (run a restore test)",
            ),
            Some(s) if s > plan.rto_minutes as f64 * 60.0 => check(
                "rto",
                "fail",
                format!(
                    "Measured time to ready was {}; the RTO is {}",
                    human_seconds(s),
                    human_minutes(plan.rto_minutes as i64)
                ),
            ),
            Some(s) => check(
                "rto",
                "pass",
                format!(
                    "Measured time to ready was {} (RTO {})",
                    human_seconds(s),
                    human_minutes(plan.rto_minutes as i64)
                ),
            ),
        });

        rows.push(MachineReadiness {
            name: name.to_string(),
            status: worst(checks.iter().map(|c| c.status)),
            checks,
            newest_backup: newest_name,
            newest_backup_at: newest_at.map(|t| t.to_rfc3339()),
            backup_age_minutes: age,
            last_test_at: last.map(|t| t.at.to_rfc3339()),
            last_test_run: last.map(|t| t.run.clone()),
            measured_seconds: measured,
        });
    }
    for n in missing {
        rows.push(MachineReadiness {
            name: n.clone(),
            status: "fail",
            checks: vec![check(
                "exists",
                "fail",
                "The plan names this machine but it does not exist",
            )],
            newest_backup: None,
            newest_backup_at: None,
            backup_age_minutes: None,
            last_test_at: None,
            last_test_run: None,
            measured_seconds: None,
        });
    }
    // Worst first, then by name.
    let rank = |s: &str| match s {
        "fail" => 0,
        "unknown" => 1,
        _ => 2,
    };
    rows.sort_by(|a, b| {
        rank(a.status)
            .cmp(&rank(b.status))
            .then(a.name.cmp(&b.name))
    });

    // Checks about the plan itself.
    let mut plan_checks = Vec::new();
    if rows.is_empty() {
        plan_checks.push(check(
            "members",
            "fail",
            "No machine matches the plan's selector or names",
        ));
    } else {
        plan_checks.push(check(
            "members",
            "pass",
            format!("{} machine(s) in the plan", rows.len()),
        ));
    }
    let member_names: BTreeSet<&str> = members.iter().map(|m| m.name.as_str()).collect();
    let stray: Vec<String> = plan
        .tiers
        .iter()
        .flat_map(|t| {
            t.machines
                .iter()
                .filter(|m| !member_names.contains(m.as_str()) && !missing.contains(m))
                .map(move |m| format!("{m} (tier '{}')", t.name))
        })
        .collect();
    if stray.is_empty() {
        let tiered: BTreeSet<&str> = plan
            .tiers
            .iter()
            .flat_map(|t| t.machines.iter().map(String::as_str))
            .collect();
        let loose = member_names.iter().filter(|m| !tiered.contains(*m)).count();
        plan_checks.push(check(
            "tiers",
            "pass",
            if plan.tiers.is_empty() {
                "No start order is defined: the runbook lists every machine in one last step"
                    .to_string()
            } else if loose > 0 {
                format!("{loose} machine(s) are in no tier and come last in the runbook")
            } else {
                "Every machine is in a tier".to_string()
            },
        ));
    } else {
        plan_checks.push(check(
            "tiers",
            "fail",
            format!(
                "Tiers name machines that are not in the plan: {}",
                stray.join(", ")
            ),
        ));
    }

    let mut counts = Counts::default();
    for r in &rows {
        match r.status {
            "pass" => counts.pass += 1,
            "fail" => counts.fail += 1,
            _ => counts.unknown += 1,
        }
    }
    let status = worst(
        rows.iter()
            .map(|r| r.status)
            .chain(plan_checks.iter().map(|c| c.status)),
    );
    let mut unreadable = Vec::new();
    if src.backups.is_none() {
        unreadable.push("backups");
    }
    if src.schedules.is_none() {
        unreadable.push("schedules");
    }
    if src.tests.is_none() {
        unreadable.push("restore-tests");
    }
    Readiness {
        plan: plan.name.clone(),
        namespace: plan.namespace.clone(),
        status,
        rpo_minutes: plan.rpo_minutes,
        rto_minutes: plan.rto_minutes,
        restore_test_days: plan.restore_test_days,
        checked_at: now.to_rfc3339(),
        summary: counts,
        plan_checks,
        machines: rows,
        unreadable,
        basis: BASIS,
    }
}

// ------------------------------------------------------------------ runbook

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Step {
    pub n: usize,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Runbook {
    pub plan: String,
    pub namespace: String,
    /// Always `plan-only`.
    pub mode: &'static str,
    pub notice: &'static str,
    pub rpo_minutes: u64,
    pub rto_minutes: u64,
    pub failover: Vec<Step>,
    pub failback: Vec<Step>,
}

fn steps(items: Vec<(String, String)>) -> Vec<Step> {
    items
        .into_iter()
        .enumerate()
        .map(|(i, (title, detail))| Step {
            n: i + 1,
            title,
            detail,
        })
        .collect()
}

/// The ordered groups the runbook walks: the plan's tiers, then every other member last.
type Group = (String, Vec<String>, bool, u64, Vec<String>);

fn ordered(plan: &DrPlan, members: &[Member]) -> Vec<Group> {
    let mut out: Vec<_> = plan
        .tiers
        .iter()
        .map(|t| {
            (
                t.name.clone(),
                t.machines.clone(),
                t.wait_ready,
                t.timeout_seconds,
                t.post_checks.clone(),
            )
        })
        .collect();
    let tiered: BTreeSet<&str> = plan
        .tiers
        .iter()
        .flat_map(|t| t.machines.iter().map(String::as_str))
        .collect();
    let rest: Vec<String> = members
        .iter()
        .map(|m| m.name.clone())
        .filter(|n| !tiered.contains(n.as_str()))
        .collect();
    if !rest.is_empty() {
        out.push((
            if plan.tiers.is_empty() {
                "All machines".to_string()
            } else {
                "Remaining machines".to_string()
            },
            rest,
            true,
            DEFAULT_TIER_TIMEOUT,
            vec![],
        ));
    }
    out
}

pub fn runbook(plan: &DrPlan, members: &[Member], missing: &[String]) -> Runbook {
    let groups = ordered(plan, members);
    let all: Vec<String> = members
        .iter()
        .map(|m| m.name.clone())
        .chain(missing.iter().cloned())
        .collect();
    let ns = &plan.namespace;
    let mut f: Vec<(String, String)> = vec![
        (
            "Declare the incident and note the time".into(),
            format!(
                "Write down when the failure started. The plan accepts losing up to {} of data (RPO) and aims to be back within {} (RTO).",
                human_minutes(plan.rpo_minutes as i64),
                human_minutes(plan.rto_minutes as i64)
            ),
        ),
        (
            "Make sure the original machines cannot run twice".into(),
            format!(
                "If any of {} is still running anywhere, stop it first, so two copies never write at once.",
                all.join(", ")
            ),
        ),
        (
            "Check the newest backup of every machine".into(),
            format!(
                "Open Storage and network > Backups, or run `veyron --namespace {ns} backup-list`, and note the newest successful backup of each machine. `veyron dr-readiness {}` shows each one's age against the RPO.",
                plan.name
            ),
        ),
    ];
    for (i, (name, machines, wait, timeout, checks)) in groups.iter().enumerate() {
        f.push((
            format!("Tier {}: {} - restore and start", i + 1, name),
            format!(
                "For each of {}: stop the machine if it is up (a restore needs it Halted), restore its newest backup into it (Backups page, or `veyron backup-restore <backup>`; the console and CLI show what it will do before it does it), then power it on.",
                machines.join(", ")
            ),
        ));
        if *wait {
            f.push((
                format!("Tier {}: wait until ready", i + 1),
                format!(
                    "Wait for {} to be Running (up to {} s). If one does not come up, stop here and fix it before the next tier.",
                    machines.join(", "),
                    timeout
                ),
            ));
        }
        for c in checks {
            f.push((format!("Tier {}: check", i + 1), c.clone()));
        }
    }
    f.push((
        "Confirm the service and record the time".into(),
        format!(
            "Compare the elapsed time with the {} RTO. If you ran a restore test (`veyron dr-test {}`), its measured times show what to expect.",
            human_minutes(plan.rto_minutes as i64),
            plan.name
        ),
    ));

    let mut b: Vec<(String, String)> = vec![
        (
            "Confirm the original site or node is healthy again".into(),
            "Do not fail back until the cause is fixed and the node is Ready and has room for the machines.".into(),
        ),
        (
            "Take a fresh backup of each recovered machine".into(),
            format!(
                "Data written since the failover exists only on the recovered copies. Back up {} now and wait for each to succeed.",
                all.join(", ")
            ),
        ),
        (
            "Agree a quiet moment".into(),
            "Failing back stops the recovered machines briefly. Tell the users.".into(),
        ),
    ];
    for (name, machines, _, _, _) in groups.iter().rev() {
        stop_step(&mut b, name, machines);
    }
    b.push((
        "Restore the fresh backups on the original side".into(),
        "Restore each fresh backup into the original (Halted) machine, in tier order below.".into(),
    ));
    for (i, (name, machines, wait, timeout, checks)) in groups.iter().enumerate() {
        b.push((
            format!("Tier {}: {} - start", i + 1, name),
            format!("Power on {}.", machines.join(", ")),
        ));
        if *wait {
            b.push((
                format!("Tier {}: wait until ready", i + 1),
                format!(
                    "Wait for {} to be Running (up to {} s).",
                    machines.join(", "),
                    timeout
                ),
            ));
        }
        for c in checks {
            b.push((format!("Tier {}: check", i + 1), c.clone()));
        }
    }
    b.push((
        "Retire the failover copies".into(),
        "Only after the checks pass: delete the recovered copies or keep them halted, and re-enable the backup schedule on the original machines.".into(),
    ));

    Runbook {
        plan: plan.name.clone(),
        namespace: plan.namespace.clone(),
        mode: "plan-only",
        notice: NOTICE,
        rpo_minutes: plan.rpo_minutes,
        rto_minutes: plan.rto_minutes,
        failover: steps(f),
        failback: steps(b),
    }
}

fn stop_step(b: &mut Vec<(String, String)>, tier: &str, machines: &[String]) {
    b.push((
        format!("Stop the recovered machines of '{tier}'"),
        format!(
            "Stop {} (last tier first), once its users are told.",
            machines.join(", ")
        ),
    ));
}

// ------------------------------------------------------------------ cluster access

pub use http::{
    DrError, cluster, delete_plan, gather, get_plan, list_plans, plan_readiness, router, save_plan,
};

mod http {
    use super::*;
    use crate::api::http_server::web::SharedState;
    use crate::kube::KubeClient;
    use axum::{
        Json, Router,
        extract::{Path, State},
        http::StatusCode,
        routing::get,
    };
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, ListParams, ObjectMeta, PostParams};
    use serde_json::{Value, json};

    type Reply = (StatusCode, Json<Value>);

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/dr/plans", get(list).post(create))
            .route("/dr/plans/:name", get(show).put(update).delete(remove))
            .route("/dr/plans/:name/readiness", get(readiness))
            .route("/dr/plans/:name/runbook", get(runbook_route))
            .merge(super::super::dr_tests::router())
            .with_state(state)
    }

    #[derive(Debug)]
    pub enum DrError {
        BadRequest(String),
        NotFound(String),
        Conflict(String),
        Cluster(String),
    }

    impl std::fmt::Display for DrError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                DrError::BadRequest(m)
                | DrError::NotFound(m)
                | DrError::Conflict(m)
                | DrError::Cluster(m) => f.write_str(m),
            }
        }
    }

    impl std::error::Error for DrError {}

    impl DrError {
        pub fn reply(&self) -> Reply {
            let code = match self {
                DrError::BadRequest(_) => StatusCode::BAD_REQUEST,
                DrError::NotFound(_) => StatusCode::NOT_FOUND,
                DrError::Conflict(_) => StatusCode::CONFLICT,
                DrError::Cluster(_) => StatusCode::BAD_GATEWAY,
            };
            (code, Json(json!({ "error": self.to_string() })))
        }
    }

    pub fn cluster(e: impl std::fmt::Display) -> DrError {
        DrError::Cluster(e.to_string())
    }

    pub async fn list_plans(client: kube::Client, ns: &str) -> Result<Vec<DrPlan>, DrError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        let lp = ListParams::default().labels(&format!("{TYPE_LABEL}={TYPE_VALUE}"));
        let mut out: Vec<DrPlan> = cms
            .list(&lp)
            .await
            .map_err(cluster)?
            .items
            .iter()
            .filter_map(|cm| from_data(cm.data.as_ref()?))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub async fn get_plan(client: kube::Client, ns: &str, name: &str) -> Result<DrPlan, DrError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        match cms.get_opt(&cm_name(name)).await {
            Ok(Some(cm)) => cm
                .data
                .as_ref()
                .and_then(from_data)
                .ok_or_else(|| cluster(format!("DR plan '{name}' is unreadable"))),
            Ok(None) => Err(DrError::NotFound(format!("No DR plan named '{name}'"))),
            Err(e) => Err(cluster(e)),
        }
    }

    /// Creates the plan, or with `replace` rewrites an existing one (keeping when it was made).
    pub async fn save_plan(
        client: kube::Client,
        ns: &str,
        input: &PlanInput,
        replace: bool,
    ) -> Result<DrPlan, DrError> {
        let mut p = validate(input, Utc::now()).map_err(DrError::BadRequest)?;
        let cms: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
        if replace {
            let old = get_plan(client, ns, &p.name).await?;
            p.created_at = old.created_at;
            let patch = json!({ "data": to_data(&p) });
            cms.patch(
                &cm_name(&p.name),
                &kube::api::PatchParams::default(),
                &kube::api::Patch::Merge(&patch),
            )
            .await
            .map_err(cluster)?;
            return Ok(p);
        }
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(cm_name(&p.name)),
                namespace: Some(ns.to_string()),
                labels: Some(BTreeMap::from([(
                    TYPE_LABEL.to_string(),
                    TYPE_VALUE.to_string(),
                )])),
                ..Default::default()
            },
            data: Some(to_data(&p)),
            ..Default::default()
        };
        match cms.create(&PostParams::default(), &cm).await {
            Ok(_) => Ok(p),
            Err(kube::Error::Api(e)) if e.code == 409 => Err(DrError::Conflict(format!(
                "A DR plan named '{}' already exists",
                p.name
            ))),
            Err(e) => Err(cluster(e)),
        }
    }

    /// Deletes the plan and its recorded runs. Machines and backups are never touched.
    pub async fn delete_plan(client: kube::Client, ns: &str, name: &str) -> Result<(), DrError> {
        let cms: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
        match cms.delete(&cm_name(name), &Default::default()).await {
            Ok(_) => {}
            Err(kube::Error::Api(e)) if e.code == 404 => {
                return Err(DrError::NotFound(format!("No DR plan named '{name}'")));
            }
            Err(e) => return Err(cluster(e)),
        }
        super::super::dr_tests::delete_runs(client, ns, name).await;
        Ok(())
    }

    fn parse_time(v: Option<&Value>) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(v?.as_str()?)
            .ok()
            .map(|t| t.with_timezone(&Utc))
    }

    /// Everything readiness needs. A source that fails becomes `None`.
    pub async fn gather(
        kube: &KubeClient,
        ns: &str,
        plan: &DrPlan,
    ) -> Result<(Vec<Member>, Vec<String>, Sources), DrError> {
        let machines = kube
            .list_machines_strict(&plan.namespace)
            .await
            .map_err(|e| cluster(format!("The machines could not be listed: {e}")))?;
        let (members, missing) = mg::members(&as_group(plan), &machines);
        let backups = crate::api::kairon_ops::list_backups(kube, &plan.namespace)
            .await
            .map_err(|e| log::warn!("dr readiness: backups: {e:#}"))
            .ok()
            .map(|l| {
                l.iter()
                    .filter_map(|v| {
                        let status = v.get("status")?.as_str()?.to_ascii_lowercase();
                        Some(BackupIn {
                            name: v.get("name")?.as_str()?.to_string(),
                            machine: v.get("vm_name")?.as_str()?.to_string(),
                            succeeded: matches!(
                                status.as_str(),
                                "succeeded" | "completed" | "complete" | "ready"
                            ),
                            at: parse_time(v.get("completed_at"))
                                .or_else(|| parse_time(v.get("created_at"))),
                            stored_on: v
                                .get("stored_on")
                                .and_then(|s| s.as_str())
                                .map(str::to_string),
                        })
                    })
                    .collect()
            });
        let schedules = crate::api::kairon_backup_schedules::list(kube, &plan.namespace)
            .await
            .map_err(|e| log::warn!("dr readiness: schedules: {e:#}"))
            .ok()
            .map(|v| {
                v.get("schedules")
                    .and_then(|s| s.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| {
                                let strings = |k: &str| -> Vec<String> {
                                    s.get(k)
                                        .and_then(|a| a.as_array())
                                        .map(|a| {
                                            a.iter()
                                                .filter_map(|x| x.as_str().map(str::to_string))
                                                .collect()
                                        })
                                        .unwrap_or_default()
                                };
                                Some(ScheduleIn {
                                    name: s.get("name")?.as_str()?.to_string(),
                                    machines: strings("machines"),
                                    suspended: s
                                        .get("suspended")
                                        .and_then(|b| b.as_bool())
                                        .unwrap_or(false),
                                    problems: strings("problems"),
                                    every_secs: s.get("every").and_then(|e| e.as_str()).and_then(
                                        crate::api::kairon_backup_schedules::duration_secs,
                                    ),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            });
        let tests = super::super::dr_tests::list_runs(kube.client(), ns, &plan.name)
            .await
            .map_err(|e| log::warn!("dr readiness: runs: {e}"))
            .ok()
            .map(|runs| super::super::dr_tests::test_results(&runs));
        Ok((
            members,
            missing,
            Sources {
                backups,
                schedules,
                tests,
            },
        ))
    }

    pub async fn plan_readiness(
        kube: &KubeClient,
        ns: &str,
        name: &str,
    ) -> Result<(DrPlan, Readiness), DrError> {
        let plan = get_plan(kube.client(), ns, name).await?;
        let (members, missing, src) = gather(kube, ns, &plan).await?;
        let r = assess(&plan, &members, &missing, &src, Utc::now());
        Ok((plan, r))
    }

    async fn context(state: &SharedState) -> (KubeClient, String) {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    }

    async fn list(State(state): State<SharedState>) -> Reply {
        let (kube, ns) = context(&state).await;
        match list_plans(kube.client(), &ns).await {
            Ok(p) => (StatusCode::OK, Json(json!({ "plans": p }))),
            Err(e) => e.reply(),
        }
    }

    async fn create(State(state): State<SharedState>, Json(input): Json<PlanInput>) -> Reply {
        let (kube, ns) = context(&state).await;
        match save_plan(kube.client(), &ns, &input, false).await {
            Ok(p) => (StatusCode::CREATED, Json(json!({ "plan": p }))),
            Err(e) => e.reply(),
        }
    }

    async fn show(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (kube, ns) = context(&state).await;
        match get_plan(kube.client(), &ns, &name).await {
            Ok(p) => (StatusCode::OK, Json(json!({ "plan": p }))),
            Err(e) => e.reply(),
        }
    }

    async fn update(
        State(state): State<SharedState>,
        Path(name): Path<String>,
        Json(mut input): Json<PlanInput>,
    ) -> Reply {
        input.name = name;
        let (kube, ns) = context(&state).await;
        match save_plan(kube.client(), &ns, &input, true).await {
            Ok(p) => (StatusCode::OK, Json(json!({ "plan": p }))),
            Err(e) => e.reply(),
        }
    }

    async fn remove(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (kube, ns) = context(&state).await;
        match delete_plan(kube.client(), &ns, &name).await {
            Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
            Err(e) => e.reply(),
        }
    }

    async fn readiness(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (kube, ns) = context(&state).await;
        match plan_readiness(&kube, &ns, &name).await {
            Ok((_, r)) => (StatusCode::OK, Json(json!(r))),
            Err(e) => e.reply(),
        }
    }

    async fn runbook_route(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (kube, ns) = context(&state).await;
        let plan = match get_plan(kube.client(), &ns, &name).await {
            Ok(p) => p,
            Err(e) => return e.reply(),
        };
        let machines = match kube.list_machines_strict(&plan.namespace).await {
            Ok(m) => m,
            Err(e) => return cluster(format!("The machines could not be listed: {e}")).reply(),
        };
        let (members, missing) = mg::members(&as_group(&plan), &machines);
        (
            StatusCode::OK,
            Json(json!(super::runbook(&plan, &members, &missing))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-16T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn input() -> PlanInput {
        PlanInput {
            name: "web".into(),
            namespace: "prod".into(),
            names: vec!["web-1".into(), "db-1".into()],
            rpo_minutes: 60,
            rto_minutes: 30,
            ..Default::default()
        }
    }

    fn plan() -> DrPlan {
        validate(&input(), now()).unwrap()
    }

    fn member(n: &str) -> Member {
        Member {
            name: n.into(),
            namespace: "prod".into(),
            status: "Running".into(),
            running: true,
            stopped: false,
            protected: false,
        }
    }

    fn backup(machine: &str, mins_ago: i64, stored: Option<&str>) -> BackupIn {
        BackupIn {
            name: format!("{machine}-b"),
            machine: machine.into(),
            succeeded: true,
            at: Some(now() - chrono::Duration::minutes(mins_ago)),
            stored_on: stored.map(str::to_string),
        }
    }

    fn sched(machines: &[&str], suspended: bool) -> ScheduleIn {
        ScheduleIn {
            name: "nightly".into(),
            machines: machines.iter().map(|s| s.to_string()).collect(),
            suspended,
            problems: vec![],
            every_secs: Some(3600),
        }
    }

    fn test_ok(machine: &str, days_ago: i64, secs: f64) -> TestIn {
        TestIn {
            run: "r1".into(),
            machine: machine.into(),
            at: now() - chrono::Duration::days(days_ago),
            passed: true,
            measured_seconds: Some(secs),
        }
    }

    fn check_of<'a>(m: &'a MachineReadiness, id: &str) -> &'a Check {
        m.checks.iter().find(|c| c.id == id).unwrap()
    }

    #[test]
    fn validation_refuses_what_it_cannot_honour() {
        let ok = |f: &dyn Fn(&mut PlanInput)| {
            let mut i = input();
            f(&mut i);
            validate(&i, now())
        };
        assert!(ok(&|_| {}).is_ok());
        assert!(ok(&|i| i.name = "Web".into()).is_err());
        assert!(ok(&|i| i.name = "a".repeat(41)).is_err());
        assert!(ok(&|i| i.namespace = "all".into()).is_err());
        assert!(ok(&|i| i.names.clear()).is_err(), "no members");
        assert!(ok(&|i| i.rpo_minutes = 0).is_err());
        assert!(ok(&|i| i.rto_minutes = MAX_MINUTES + 1).is_err());
        assert!(ok(&|i| i.restore_test_days = Some(0)).is_err());
        let e = ok(&|i| i.backup_source = Some("velero".into())).unwrap_err();
        assert!(e.contains("Velero"), "{e}");
        let tier = |m: &[&str]| Tier {
            name: "db".into(),
            machines: m.iter().map(|s| s.to_string()).collect(),
            wait_ready: true,
            timeout_seconds: 60,
            post_checks: vec![],
        };
        assert!(ok(&|i| i.tiers = vec![tier(&["db-1"])]).is_ok());
        assert!(ok(&|i| i.tiers = vec![tier(&[])]).is_err());
        assert!(
            ok(&|i| i.tiers = vec![tier(&["db-1"]), tier(&["db-1"])]).is_err(),
            "a machine starts once"
        );
        let mut slow = tier(&["db-1"]);
        slow.timeout_seconds = MAX_TIER_TIMEOUT + 1;
        assert!(ok(&|i| i.tiers = vec![slow.clone()]).is_err());
    }

    #[test]
    fn unknown_input_fields_are_rejected() {
        assert!(
            serde_json::from_value::<PlanInput>(serde_json::json!({"name":"a","bogus":1})).is_err()
        );
    }

    #[test]
    fn data_round_trips_and_defaults_apply() {
        let p = plan();
        assert_eq!(p.restore_test_days, DEFAULT_RESTORE_TEST_DAYS);
        assert_eq!(p.backup_source, BACKUP_SOURCE);
        assert_eq!(from_data(&to_data(&p)).unwrap(), p);
        assert!(from_data(&BTreeMap::new()).is_none());
    }

    #[test]
    fn a_fully_covered_machine_passes_with_numbers_in_the_reasons() {
        let p = plan();
        let src = Sources {
            backups: Some(vec![backup(
                "web-1",
                30,
                Some("Object storage (backup target)"),
            )]),
            schedules: Some(vec![sched(&["web-1"], false)]),
            tests: Some(vec![test_ok("web-1", 2, 95.0)]),
        };
        let r = assess(&p, &[member("web-1")], &[], &src, now());
        let m = &r.machines[0];
        assert_eq!(m.status, "pass", "{:?}", m.checks);
        assert!(check_of(m, "backup").reason.contains("30 min old"));
        assert!(check_of(m, "rto").reason.contains("1 min 35 s"));
        assert_eq!(m.backup_age_minutes, Some(30));
        assert_eq!(r.status, "pass");
    }

    #[test]
    fn stale_none_and_unreadable_backups_are_told_apart() {
        let p = plan();
        let stale = Sources {
            backups: Some(vec![backup("web-1", 61, None)]),
            ..Default::default()
        };
        let r = assess(&p, &[member("web-1")], &[], &stale, now());
        let c = check_of(&r.machines[0], "backup");
        assert_eq!(c.status, "fail");
        assert!(
            c.reason.contains("1 h 1 min") && c.reason.contains("RPO is 1 h"),
            "{}",
            c.reason
        );

        let none = Sources {
            backups: Some(vec![]),
            ..Default::default()
        };
        let r = assess(&p, &[member("web-1")], &[], &none, now());
        assert_eq!(
            check_of(&r.machines[0], "backup").reason,
            "No successful backup"
        );

        let r = assess(&p, &[member("web-1")], &[], &Sources::default(), now());
        let m = &r.machines[0];
        assert_eq!(check_of(m, "backup").status, "unknown");
        assert_eq!(check_of(m, "schedule").status, "unknown");
        assert_eq!(check_of(m, "restore_test").status, "unknown");
        assert_eq!(r.unreadable, vec!["backups", "schedules", "restore-tests"]);
        // Unknown is never promoted to pass.
        assert_ne!(r.status, "pass");
    }

    #[test]
    fn a_failed_backup_does_not_count() {
        let p = plan();
        let mut b = backup("web-1", 5, None);
        b.succeeded = false;
        let src = Sources {
            backups: Some(vec![b]),
            ..Default::default()
        };
        let r = assess(&p, &[member("web-1")], &[], &src, now());
        assert_eq!(check_of(&r.machines[0], "backup").status, "fail");
    }

    #[test]
    fn node_local_backups_fail_the_off_node_check() {
        let p = plan();
        let src = Sources {
            backups: Some(vec![backup("web-1", 5, Some("Node mini"))]),
            ..Default::default()
        };
        let r = assess(&p, &[member("web-1")], &[], &src, now());
        let c = check_of(&r.machines[0], "offnode");
        assert_eq!(c.status, "fail");
        assert!(c.reason.contains("Node mini"));
        let src = Sources {
            backups: Some(vec![backup("web-1", 5, None)]),
            ..Default::default()
        };
        let r = assess(&p, &[member("web-1")], &[], &src, now());
        assert_eq!(check_of(&r.machines[0], "offnode").status, "unknown");
    }

    #[test]
    fn schedules_must_cover_be_active_and_match_the_named_one() {
        let mut p = plan();
        let run = |p: &DrPlan, s: Vec<ScheduleIn>| {
            let src = Sources {
                schedules: Some(s),
                ..Default::default()
            };
            let r = assess(p, &[member("web-1")], &[], &src, now());
            check_of(&r.machines[0], "schedule").clone()
        };
        assert_eq!(run(&p, vec![]).status, "fail");
        assert_eq!(run(&p, vec![sched(&["other"], false)]).status, "fail");
        let c = run(&p, vec![sched(&["web-1"], true)]);
        assert_eq!(
            (c.status, c.reason.as_str()),
            ("fail", "Schedule 'nightly' is suspended")
        );
        assert_eq!(run(&p, vec![sched(&["web-1"], false)]).status, "pass");
        let mut sick = sched(&["web-1"], false);
        sick.problems = vec!["web-1: skipped".into()];
        assert_eq!(run(&p, vec![sick]).status, "fail");
        p.backup_schedule = Some("weekly".into());
        let c = run(&p, vec![sched(&["web-1"], false)]);
        assert_eq!(c.status, "fail");
        assert!(c.reason.contains("'weekly'"));
    }

    #[test]
    fn a_schedule_must_run_at_least_as_often_as_the_rpo_allows() {
        let p = plan(); // RPO is read from plan()
        let rpo = p.rpo_minutes * 60;
        let run = |s: Vec<ScheduleIn>| {
            let src = Sources {
                schedules: Some(s),
                ..Default::default()
            };
            let r = assess(&p, &[member("web-1")], &[], &src, now());
            check_of(&r.machines[0], "schedule_rpo").clone()
        };
        let every = |secs: u64| {
            let mut s = sched(&["web-1"], false);
            s.every_secs = Some(secs);
            s
        };
        // Exactly at the RPO passes; one second over fails, and the reason has both numbers.
        assert_eq!(run(vec![every(rpo)]).status, "pass");
        let c = run(vec![every(rpo + 1)]);
        assert_eq!(c.status, "fail");
        assert!(
            c.reason.contains("nightly") && c.reason.contains("can be lost"),
            "{}",
            c.reason
        );
        // Far more often is fine.
        assert_eq!(run(vec![every(300)]).status, "pass");
        // The most frequent active schedule counts.
        assert_eq!(run(vec![every(rpo * 4), every(rpo)]).status, "pass");
        // A suspended schedule does not count, even if it is the frequent one.
        let mut quick = every(300);
        quick.suspended = true;
        assert_eq!(run(vec![quick, every(rpo * 4)]).status, "fail");
    }

    #[test]
    fn the_interval_check_says_unknown_rather_than_guess() {
        let p = plan();
        let run = |schedules: Option<Vec<ScheduleIn>>| {
            let src = Sources {
                schedules,
                ..Default::default()
            };
            let r = assess(&p, &[member("web-1")], &[], &src, now());
            check_of(&r.machines[0], "schedule_rpo").clone()
        };
        assert_eq!(run(None).status, "unknown");
        assert_eq!(run(Some(vec![])).status, "unknown");
        assert_eq!(run(Some(vec![sched(&["other"], false)])).status, "unknown");
        assert_eq!(run(Some(vec![sched(&["web-1"], true)])).status, "unknown");
        let mut no_interval = sched(&["web-1"], false);
        no_interval.every_secs = None;
        let c = run(Some(vec![no_interval]));
        assert_eq!(c.status, "unknown");
        assert!(c.reason.contains("does not report"));
    }

    #[test]
    fn a_named_schedule_is_the_one_compared() {
        let mut p = plan();
        p.backup_schedule = Some("nightly".into());
        let mut weekly = sched(&["web-1"], false);
        weekly.name = "weekly".into();
        weekly.every_secs = Some(7 * 86_400);
        let src = Sources {
            schedules: Some(vec![weekly, sched(&["web-1"], false)]),
            ..Default::default()
        };
        let r = assess(&p, &[member("web-1")], &[], &src, now());
        let c = check_of(&r.machines[0], "schedule_rpo");
        assert!(c.reason.contains("'nightly'"), "{}", c.reason);
    }

    #[test]
    fn intervals_read_plainly() {
        assert_eq!(human_interval(45), "45 s");
        assert_eq!(human_interval(300), "5 min");
        assert_eq!(human_interval(21_600), "6 h");
        assert_eq!(human_interval(86_400), "24 h");
        assert_eq!(human_interval(3 * 86_400), "3 d");
    }

    #[test]
    fn restore_tests_expire_and_the_measured_time_is_held_to_the_rto() {
        let p = plan(); // RTO 30 min, tests count for 30 days
        let run = |tests: Vec<TestIn>| {
            let src = Sources {
                tests: Some(tests),
                ..Default::default()
            };
            assess(&p, &[member("web-1")], &[], &src, now())
                .machines
                .remove(0)
        };
        let m = run(vec![]);
        assert_eq!(check_of(&m, "restore_test").status, "fail");
        assert_eq!(check_of(&m, "rto").status, "unknown");
        let m = run(vec![test_ok("web-1", 31, 10.0)]);
        assert_eq!(check_of(&m, "restore_test").status, "fail");
        assert!(check_of(&m, "restore_test").reason.contains("31 days old"));
        let m = run(vec![test_ok("web-1", 3, 1801.0)]);
        assert_eq!(check_of(&m, "restore_test").status, "pass");
        assert_eq!(check_of(&m, "rto").status, "fail");
        // A newer failure outranks an older pass.
        let mut bad = test_ok("web-1", 1, 0.0);
        bad.passed = false;
        bad.measured_seconds = None;
        let m = run(vec![test_ok("web-1", 3, 20.0), bad]);
        assert_eq!(check_of(&m, "restore_test").status, "pass");
        assert!(m.last_test_at.is_some());
    }

    #[test]
    fn a_named_machine_that_does_not_exist_fails_and_sorts_first() {
        let p = plan();
        let r = assess(
            &p,
            &[member("web-1")],
            &["db-1".into()],
            &Sources::default(),
            now(),
        );
        assert_eq!(r.machines[0].name, "db-1");
        assert_eq!(r.machines[0].status, "fail");
        assert_eq!(r.summary.fail, 1);
        assert_eq!(r.status, "fail");
    }

    #[test]
    fn an_empty_plan_and_stray_tier_machines_fail_the_plan_checks() {
        let p = plan();
        let r = assess(&p, &[], &[], &Sources::default(), now());
        assert_eq!(r.plan_checks[0].status, "fail");
        assert_eq!(r.status, "fail");
        let mut i = input();
        i.tiers = vec![Tier {
            name: "db".into(),
            machines: vec!["ghost".into()],
            wait_ready: true,
            timeout_seconds: 60,
            post_checks: vec![],
        }];
        let p = validate(&i, now()).unwrap();
        let r = assess(&p, &[member("web-1")], &[], &Sources::default(), now());
        let c = r.plan_checks.iter().find(|c| c.id == "tiers").unwrap();
        assert_eq!(c.status, "fail");
        assert!(c.reason.contains("ghost (tier 'db')"));
    }

    #[test]
    fn worst_status_orders_fail_over_unknown_over_pass() {
        assert_eq!(worst(["pass", "pass"]), "pass");
        assert_eq!(worst(["pass", "unknown"]), "unknown");
        assert_eq!(worst(["unknown", "fail", "pass"]), "fail");
        assert_eq!(worst([]), "pass");
    }

    #[test]
    fn durations_read_plainly() {
        assert_eq!(human_minutes(5), "5 min");
        assert_eq!(human_minutes(60), "1 h");
        assert_eq!(human_minutes(125), "2 h 5 min");
        assert_eq!(human_minutes(3 * 1440 + 120), "3 d 2 h");
        assert_eq!(human_seconds(12.0), "12 s");
        assert_eq!(human_seconds(125.0), "2 min 5 s");
    }

    #[test]
    fn the_runbook_follows_tier_order_and_says_it_is_plan_only() {
        let mut i = input();
        i.names = vec!["web-1".into(), "db-1".into(), "cache-1".into()];
        i.tiers = vec![
            Tier {
                name: "Databases".into(),
                machines: vec!["db-1".into()],
                wait_ready: true,
                timeout_seconds: 300,
                post_checks: vec!["Run the smoke query".into()],
            },
            Tier {
                name: "Web".into(),
                machines: vec!["web-1".into()],
                wait_ready: false,
                timeout_seconds: 60,
                post_checks: vec![],
            },
        ];
        let p = validate(&i, now()).unwrap();
        let ms = [member("cache-1"), member("db-1"), member("web-1")];
        let rb = runbook(&p, &ms, &[]);
        assert_eq!(rb.mode, "plan-only");
        assert!(rb.notice.contains("does not run failover"));
        let titles: Vec<&str> = rb.failover.iter().map(|s| s.title.as_str()).collect();
        let at = |t: &str| titles.iter().position(|x| x.contains(t)).unwrap();
        assert!(at("Tier 1: Databases") < at("Tier 2: Web"));
        assert!(at("Tier 2: Web") < at("Tier 3: Remaining machines"));
        assert!(
            rb.failover
                .iter()
                .any(|s| s.detail == "Run the smoke query")
        );
        // Tier 1 waits (300 s), tier 2 does not.
        assert!(titles.contains(&"Tier 1: wait until ready"));
        assert!(!titles.contains(&"Tier 2: wait until ready"));
        assert!(rb.failover.iter().any(|s| s.detail.contains("up to 300 s")));
        // Numbered from 1 without gaps.
        for (k, s) in rb
            .failover
            .iter()
            .chain(rb.failback.iter())
            .enumerate()
            .take(1)
        {
            assert_eq!((k + 1, s.n), (1, 1));
        }
        assert!(rb.failover.iter().enumerate().all(|(k, s)| s.n == k + 1));
        assert!(rb.failback.iter().enumerate().all(|(k, s)| s.n == k + 1));
        // Failback stops the last tier first, then starts in tier order.
        let b: Vec<&str> = rb.failback.iter().map(|s| s.title.as_str()).collect();
        let bat = |t: &str| b.iter().position(|x| x.contains(t)).unwrap();
        assert!(
            bat("Stop the recovered machines of 'Remaining machines'")
                < bat("Stop the recovered machines of 'Databases'")
        );
        assert!(
            bat("Stop the recovered machines of 'Databases'") < bat("Tier 1: Databases - start")
        );
        assert!(bat("Tier 1: Databases - start") < bat("Tier 2: Web - start"));
    }

    #[test]
    fn a_plan_without_tiers_gets_one_step_for_every_machine() {
        let p = plan();
        let rb = runbook(&p, &[member("db-1"), member("web-1")], &[]);
        assert!(rb.failover.iter().any(|s| s.title.contains("All machines")));
    }
}
