// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Upgrade pre-check: read-only checks before upgrading k3s, Kairon or Veyron, and a go / no-go answer.
//!
//! * `GET /upgrade-check?component=k3s|kairon|veyron[&target=VERSION][&backup_max_age_hours=24]`
//!
//! Nothing is changed. Each check is `pass`, `fail` or `unknown`, with a reason and the numbers behind it. A
//! check that could not read what it needs is `unknown`, never `pass`. The verdict is `no-go` when any check
//! fails, `incomplete` when none fails but some are unknown, and `go` only when every check passed.
//!
//! The decisions are plain functions over [`Facts`], tested with fixtures. The drain-capacity check reuses the
//! failover headroom logic, which has not been run on a multi-node cluster ("Not verified on hardware").
//! Veyron cannot see the k3s datastore (etcd or SQLite) snapshots, so that check is always `unknown`.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};

use crate::api::handlers::failover_headroom::Fleet;

pub const VERIFICATION: &str = "Not verified on hardware: the checks are tested with fixtures. The drain-capacity check reuses the failover headroom logic, which has not been run on a multi-node cluster.";
pub const DEFAULT_BACKUP_HOURS: i64 = 24;

// ── Facts (what was read) ──────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct NodeFact {
    pub name: String,
    pub ready: bool,
    pub schedulable: bool,
    pub kubelet_version: String,
}

#[derive(Debug, Clone)]
pub struct RunningMachine {
    pub namespace: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct BackupFact {
    pub namespace: String,
    pub machine: String,
    pub succeeded: bool,
    pub at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct BackupFacts {
    pub running: Vec<RunningMachine>,
    pub backups: Vec<BackupFact>,
}

/// A PodDisruptionBudget or MachineDisruptionBudget.
#[derive(Debug, Clone)]
pub struct BudgetFact {
    pub namespace: String,
    pub name: String,
    pub expected: i64,
    pub allowed: i64,
}

#[derive(Debug, Clone)]
pub struct CrdFact {
    pub name: String,
    pub served: Vec<String>,
    pub stored: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MigrationFact {
    pub namespace: String,
    pub name: String,
    pub phase: String,
}

#[derive(Debug, Clone, Default)]
pub struct KaironVersions {
    pub controller: Option<String>,
    pub node: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Facts {
    pub nodes: Result<Vec<NodeFact>, String>,
    pub headroom: Result<Fleet, String>,
    pub backups: Result<BackupFacts, String>,
    pub pdbs: Result<Vec<BudgetFact>, String>,
    pub mdbs: Result<Vec<BudgetFact>, String>,
    pub crds: Result<Vec<CrdFact>, String>,
    pub migrations: Result<Vec<MigrationFact>, String>,
    pub kairon: Result<KaironVersions, String>,
    pub veyron_version: String,
}

// ── Request and outcome ────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Component {
    K3s,
    Kairon,
    Veyron,
}

impl Component {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "k3s" => Ok(Self::K3s),
            "kairon" => Ok(Self::Kairon),
            "veyron" => Ok(Self::Veyron),
            other => Err(format!(
                "component '{other}' is not one of k3s, kairon, veyron"
            )),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::K3s => "k3s",
            Self::Kairon => "kairon",
            Self::Veyron => "veyron",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub component: Component,
    pub target: Option<String>,
    pub backup_max_age_hours: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    pub status: Status,
    pub reason: String,
    pub numbers: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct Skipped {
    pub id: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub generated_at: DateTime<Utc>,
    pub component: Component,
    pub target: Option<String>,
    pub current: Value,
    pub checks: Vec<Check>,
    pub skipped: Vec<Skipped>,
    pub verdict: &'static str,
    pub summary: String,
    pub read_only: bool,
    pub verification: &'static str,
}

fn check(
    id: &'static str,
    title: &'static str,
    status: Status,
    reason: impl Into<String>,
    numbers: Value,
) -> Check {
    Check {
        id,
        title,
        status,
        reason: reason.into(),
        numbers,
    }
}

fn unknown(id: &'static str, title: &'static str, why: impl Into<String>) -> Check {
    check(id, title, Status::Unknown, why, Value::Null)
}

// ── Versions ───────────────────────────────────────────────────────

/// `(major, minor, patch)` of `v1.31.2+k3s1`, `1.4`, `0.7.0-rc.1`. Suffixes are ignored.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let t = s.trim().trim_start_matches(['v', 'V']);
    let core = t.split(['+', '-']).next()?;
    let mut it = core.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().map_or(Some(0), |m| m.parse().ok())?;
    let patch = it.next().map_or(Some(0), |m| m.parse().ok())?;
    it.next().is_none().then_some((major, minor, patch))
}

// ── Checks ─────────────────────────────────────────────────────────

fn nodes_ready(f: &Facts) -> Check {
    const ID: &str = "nodes_ready";
    const T: &str = "Node readiness";
    let nodes = match &f.nodes {
        Ok(n) => n,
        Err(e) => return unknown(ID, T, format!("the nodes could not be read: {e}")),
    };
    if nodes.is_empty() {
        return unknown(ID, T, "the cluster reports no nodes");
    }
    let not_ready: Vec<&str> = nodes
        .iter()
        .filter(|n| !n.ready)
        .map(|n| n.name.as_str())
        .collect();
    let cordoned: Vec<&str> = nodes
        .iter()
        .filter(|n| n.ready && !n.schedulable)
        .map(|n| n.name.as_str())
        .collect();
    let numbers = json!({"nodes": nodes.len(), "ready": nodes.len() - not_ready.len(), "not_ready": not_ready, "cordoned": cordoned});
    if not_ready.is_empty() {
        let extra = if cordoned.is_empty() {
            String::new()
        } else {
            format!("; {} cordoned: {}", cordoned.len(), cordoned.join(", "))
        };
        check(
            ID,
            T,
            Status::Pass,
            format!("all {} node(s) are Ready{extra}", nodes.len()),
            numbers,
        )
    } else {
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "{} of {} node(s) are not Ready: {}",
                not_ready.len(),
                nodes.len(),
                not_ready.join(", ")
            ),
            numbers,
        )
    }
}

fn skew_k3s(f: &Facts, target: Option<&str>) -> Check {
    const ID: &str = "version_skew";
    const T: &str = "Version skew";
    let nodes = match &f.nodes {
        Ok(n) => n,
        Err(e) => return unknown(ID, T, format!("the nodes could not be read: {e}")),
    };
    let mut parsed = Vec::new();
    for n in nodes {
        match parse_version(&n.kubelet_version) {
            Some(v) => parsed.push((n.name.as_str(), v)),
            None => {
                return unknown(
                    ID,
                    T,
                    format!(
                        "node {} reports a kubelet version Veyron cannot read: '{}'",
                        n.name, n.kubelet_version
                    ),
                );
            }
        }
    }
    let (Some(lo), Some(hi)) = (
        parsed.iter().map(|p| p.1).min(),
        parsed.iter().map(|p| p.1).max(),
    ) else {
        return unknown(ID, T, "no nodes to compare");
    };
    let spread = hi.1.abs_diff(lo.1);
    let mut numbers = json!({
        "lowest": format!("{}.{}.{}", lo.0, lo.1, lo.2),
        "highest": format!("{}.{}.{}", hi.0, hi.1, hi.2),
        "minor_spread": spread,
    });
    if lo.0 != hi.0 || spread > 1 {
        return check(
            ID,
            T,
            Status::Fail,
            format!(
                "the nodes run versions {} minor releases apart (v{}.{}.{} to v{}.{}.{}); bring them within one minor release before upgrading",
                spread, lo.0, lo.1, lo.2, hi.0, hi.1, hi.2
            ),
            numbers,
        );
    }
    let Some(t) = target else {
        return check(
            ID,
            T,
            Status::Pass,
            format!(
                "the nodes are within {spread} minor release(s) of each other; no target was given, so the target step was not checked"
            ),
            numbers,
        );
    };
    let Some(tv) = parse_version(t) else {
        return check(
            ID,
            T,
            Status::Fail,
            format!("the target '{t}' is not a version Veyron can read (such as v1.32.1+k3s1)"),
            numbers,
        );
    };
    numbers["target"] = json!(format!("{}.{}.{}", tv.0, tv.1, tv.2));
    if tv < lo {
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "the target v{}.{}.{} is older than the oldest node (v{}.{}.{}): a downgrade",
                tv.0, tv.1, tv.2, lo.0, lo.1, lo.2
            ),
            numbers,
        )
    } else if tv.0 != hi.0 || tv.1 > hi.1 + 1 {
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "the target skips minor releases (highest node v{}.{}.{}, target v{}.{}.{}); upgrade one minor release at a time",
                hi.0, hi.1, hi.2, tv.0, tv.1, tv.2
            ),
            numbers,
        )
    } else {
        check(
            ID,
            T,
            Status::Pass,
            format!(
                "v{}.{}.{} is at most one minor release above the highest node (v{}.{}.{})",
                tv.0, tv.1, tv.2, hi.0, hi.1, hi.2
            ),
            numbers,
        )
    }
}

fn skew_semver(current: Option<&str>, target: Option<&str>, who: &'static str) -> Check {
    const ID: &str = "version_skew";
    const T: &str = "Version skew";
    let Some(cur) = current else {
        return unknown(
            ID,
            T,
            format!("the installed {who} version could not be read"),
        );
    };
    let Some(c) = parse_version(cur) else {
        return unknown(
            ID,
            T,
            format!(
                "the installed {who} version '{cur}' is not one Veyron can read (a digest or a branch tag?)"
            ),
        );
    };
    let numbers = json!({"current": cur, "target": target});
    let Some(t) = target else {
        return check(
            ID,
            T,
            Status::Pass,
            format!(
                "{who} {cur} is installed; no target was given, so the target step was not checked"
            ),
            numbers,
        );
    };
    let Some(tv) = parse_version(t) else {
        return check(
            ID,
            T,
            Status::Fail,
            format!("the target '{t}' is not a version Veyron can read"),
            numbers,
        );
    };
    if tv < c {
        check(
            ID,
            T,
            Status::Fail,
            format!("the target {t} is older than the installed {cur}: a downgrade"),
            numbers,
        )
    } else if tv.0 != c.0 {
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "{cur} to {t} is a major version change; read the release notes and run it as a planned change"
            ),
            numbers,
        )
    } else {
        check(
            ID,
            T,
            Status::Pass,
            format!("{cur} to {t} stays within major version {}", c.0),
            numbers,
        )
    }
}

fn skew_kairon(f: &Facts, target: Option<&str>) -> Check {
    const ID: &str = "version_skew";
    const T: &str = "Version skew";
    let k = match &f.kairon {
        Ok(k) => k,
        Err(e) => {
            return unknown(
                ID,
                T,
                format!("the Kairon deployments could not be read: {e}"),
            );
        }
    };
    if let (Some(c), Some(n)) = (&k.controller, &k.node)
        && c != n
    {
        return check(
            ID,
            T,
            Status::Fail,
            format!(
                "kairon-controller runs {c} but kairon-node runs {n}; they must match before an upgrade"
            ),
            json!({"controller": c, "node": n}),
        );
    }
    skew_semver(
        k.controller.as_deref().or(k.node.as_deref()),
        target,
        "Kairon",
    )
}

fn drain_capacity(f: &Facts) -> Check {
    const ID: &str = "drain_capacity";
    const T: &str = "Capacity to drain a node";
    let h = match &f.headroom {
        Ok(h) => h,
        Err(e) => return unknown(ID, T, format!("capacity could not be worked out: {e}")),
    };
    let numbers = json!({
        "nodes": h.nodes,
        "ready_nodes": h.ready_nodes,
        "running_machines": h.running_machines,
        "free_cpu_cores": h.free_cpu_cores,
        "free_memory_gib": h.free_memory_gib,
        "at_risk_nodes": h.at_risk_nodes,
    });
    if h.running_machines == 0 {
        check(
            ID,
            T,
            Status::Pass,
            "no machine is running, so draining a node moves nothing",
            numbers,
        )
    } else if h.n_plus_1 {
        check(
            ID,
            T,
            Status::Pass,
            format!(
                "every running machine could restart elsewhere if any one node is drained ({:.1} CPU cores and {:.1} GiB free across {} node(s))",
                h.free_cpu_cores, h.free_memory_gib, h.nodes
            ),
            numbers,
        )
    } else if h.nodes <= 1 || h.ready_nodes <= 1 {
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "there is no other node: draining the only node stops its {} running machine(s); the upgrade is an outage",
                h.running_machines
            ),
            numbers,
        )
    } else {
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "draining {} would strand machines: {}",
                h.at_risk_nodes.join(", "),
                h.summary
            ),
            numbers,
        )
    }
}

fn backups_recent(f: &Facts, max_hours: i64, now: DateTime<Utc>) -> Check {
    const ID: &str = "backups_recent";
    const T: &str = "Recent backups";
    let b = match &f.backups {
        Ok(b) => b,
        Err(e) => return unknown(ID, T, format!("machines or backups could not be read: {e}")),
    };
    if b.running.is_empty() {
        return check(
            ID,
            T,
            Status::Pass,
            "no machine is running, so nothing needs a backup first",
            json!({"running": 0, "max_age_hours": max_hours}),
        );
    }
    let mut missing = Vec::new();
    let mut ok = 0usize;
    let mut oldest_hours = 0i64;
    for m in &b.running {
        let newest = b
            .backups
            .iter()
            .filter(|x| x.succeeded && x.namespace == m.namespace && x.machine == m.name)
            .filter_map(|x| x.at)
            .max();
        match newest {
            Some(at) if (now - at).num_hours() <= max_hours => {
                ok += 1;
                oldest_hours = oldest_hours.max((now - at).num_hours().max(0));
            }
            _ => missing.push(format!("{}/{}", m.namespace, m.name)),
        }
    }
    let numbers = json!({"running": b.running.len(), "backed_up_within_window": ok, "max_age_hours": max_hours, "oldest_backup_hours": oldest_hours, "without_recent_backup": missing.len()});
    if missing.is_empty() {
        check(
            ID,
            T,
            Status::Pass,
            format!(
                "all {} running machine(s) have a successful backup from the last {max_hours} h (the oldest is {oldest_hours} h old)",
                b.running.len()
            ),
            numbers,
        )
    } else {
        let shown: Vec<&str> = missing.iter().take(10).map(String::as_str).collect();
        let more = if missing.len() > 10 {
            format!(" and {} more", missing.len() - 10)
        } else {
            String::new()
        };
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "{} of {} running machine(s) have no successful backup from the last {max_hours} h: {}{more}. Only MachineBackups count, not snapshots",
                missing.len(),
                b.running.len(),
                shown.join(", ")
            ),
            numbers,
        )
    }
}

fn datastore_backup() -> Check {
    unknown(
        "datastore_backup",
        "k3s datastore backup",
        "Veyron cannot see k3s etcd or SQLite snapshots. Take one before upgrading (k3s etcd-snapshot save on an etcd cluster, or copy the SQLite file) and check it yourself",
    )
}

fn budgets(f: &Facts) -> Check {
    const ID: &str = "disruption_budgets";
    const T: &str = "Disruption budgets";
    let (pdbs, mdbs) = match (&f.pdbs, &f.mdbs) {
        (Ok(p), Ok(m)) => (p, m),
        (Err(e), _) => {
            return unknown(
                ID,
                T,
                format!("PodDisruptionBudgets could not be read: {e}"),
            );
        }
        (_, Err(e)) => {
            return unknown(
                ID,
                T,
                format!("MachineDisruptionBudgets could not be read: {e}"),
            );
        }
    };
    let blocking = |v: &[BudgetFact]| -> Vec<String> {
        v.iter()
            .filter(|b| b.expected > 0 && b.allowed == 0)
            .map(|b| format!("{}/{}", b.namespace, b.name))
            .collect()
    };
    let (bp, bm) = (blocking(pdbs), blocking(mdbs));
    let numbers = json!({"pod_budgets": pdbs.len(), "pod_budgets_blocking": bp, "machine_budgets": mdbs.len(), "machine_budgets_blocking": bm});
    if bp.is_empty() && bm.is_empty() {
        check(
            ID,
            T,
            Status::Pass,
            format!(
                "{} PodDisruptionBudget(s) and {} MachineDisruptionBudget(s); none allows zero disruptions",
                pdbs.len(),
                mdbs.len()
            ),
            numbers,
        )
    } else {
        let all: Vec<String> = bp
            .iter()
            .map(|b| format!("PDB {b}"))
            .chain(bm.iter().map(|b| format!("MDB {b}")))
            .collect();
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "{} budget(s) allow no disruption right now, so a drain would stall: {}",
                all.len(),
                all.join(", ")
            ),
            numbers,
        )
    }
}

fn crd_versions(f: &Facts) -> Check {
    const ID: &str = "crd_versions";
    const T: &str = "CRD versions";
    let crds = match &f.crds {
        Ok(c) => c,
        Err(e) => {
            return unknown(
                ID,
                T,
                format!("CustomResourceDefinitions could not be read: {e}"),
            );
        }
    };
    let broken: Vec<String> = crds
        .iter()
        .filter(|c| c.stored.iter().any(|s| !c.served.contains(s)))
        .map(|c| c.name.clone())
        .collect();
    let numbers = json!({"crds_checked": crds.len(), "stored_version_not_served": broken});
    if crds.is_empty() {
        return unknown(
            ID,
            T,
            "no Kairon or Veyron CRDs were found, so there is nothing to compare",
        );
    }
    if broken.is_empty() {
        check(
            ID,
            T,
            Status::Pass,
            format!(
                "{} Kairon and Veyron CRD(s); every stored version is still served",
                crds.len()
            ),
            numbers,
        )
    } else {
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "{} CRD(s) store objects in a version that is no longer served: {}",
                broken.len(),
                broken.join(", ")
            ),
            numbers,
        )
    }
}

fn is_finished(phase: &str) -> bool {
    matches!(
        phase,
        "Succeeded" | "Completed" | "Failed" | "Cancelled" | "Canceled" | "Aborted"
    )
}

fn migrations(f: &Facts) -> Check {
    const ID: &str = "pending_migrations";
    const T: &str = "Pending migrations";
    let m = match &f.migrations {
        Ok(m) => m,
        Err(e) => return unknown(ID, T, format!("MachineMigrations could not be read: {e}")),
    };
    let active: Vec<String> = m
        .iter()
        .filter(|x| !is_finished(&x.phase))
        .map(|x| format!("{}/{} ({})", x.namespace, x.name, x.phase))
        .collect();
    let multi: Vec<String> = f
        .crds
        .as_ref()
        .map(|c| {
            c.iter()
                .filter(|c| c.stored.len() > 1)
                .map(|c| c.name.clone())
                .collect()
        })
        .unwrap_or_default();
    let numbers = json!({"machine_migrations": m.len(), "in_flight": active.len(), "crds_with_several_stored_versions": multi});
    if !active.is_empty() {
        let shown: Vec<&str> = active.iter().take(10).map(String::as_str).collect();
        check(
            ID,
            T,
            Status::Fail,
            format!(
                "{} live migration(s) are still in flight: {}; let them finish first",
                active.len(),
                shown.join(", ")
            ),
            numbers,
        )
    } else if !multi.is_empty() {
        unknown_with(
            ID,
            T,
            format!(
                "no migration is in flight, but {} CRD(s) hold more than one stored version ({}); whether the target release drops the old one cannot be told from here",
                multi.len(),
                multi.join(", ")
            ),
            numbers,
        )
    } else {
        check(
            ID,
            T,
            Status::Pass,
            format!(
                "no migration is in flight ({} finished) and every CRD has one stored version",
                m.len()
            ),
            numbers,
        )
    }
}

fn unknown_with(id: &'static str, title: &'static str, why: String, numbers: Value) -> Check {
    check(id, title, Status::Unknown, why, numbers)
}

/// Runs every check that applies to the component. Pure.
pub fn evaluate(f: &Facts, req: &Request, now: DateTime<Utc>) -> Report {
    let target = req.target.as_deref();
    let mut checks = vec![nodes_ready(f)];
    let mut skipped = Vec::new();
    let current = match req.component {
        Component::K3s => {
            checks.push(skew_k3s(f, target));
            let versions: Vec<String> = f
                .nodes
                .as_ref()
                .map(|n| n.iter().map(|x| x.kubelet_version.clone()).collect())
                .unwrap_or_default();
            json!({"node_versions": versions})
        }
        Component::Kairon => {
            checks.push(skew_kairon(f, target));
            let part = |pick: fn(&KaironVersions) -> &Option<String>| match &f.kairon {
                Ok(k) => pick(k).clone().unwrap_or_else(|| "not found".into()),
                Err(_) => "unknown".into(),
            };
            json!({"kairon_controller": part(|k| &k.controller), "kairon_node": part(|k| &k.node)})
        }
        Component::Veyron => {
            checks.push(skew_semver(Some(&f.veyron_version), target, "Veyron"));
            json!({"veyron": f.veyron_version})
        }
    };
    if req.component == Component::K3s {
        checks.push(drain_capacity(f));
        checks.push(budgets(f));
    } else {
        let why = format!("a {} upgrade does not drain nodes", req.component.label());
        skipped.push(Skipped {
            id: "drain_capacity",
            reason: why.clone(),
        });
        skipped.push(Skipped {
            id: "disruption_budgets",
            reason: why,
        });
    }
    checks.push(backups_recent(f, req.backup_max_age_hours, now));
    if req.component == Component::K3s {
        checks.push(datastore_backup());
    }
    checks.push(crd_versions(f));
    checks.push(migrations(f));

    let count = |s: Status| checks.iter().filter(|c| c.status == s).count();
    let (fail, unk, pass) = (
        count(Status::Fail),
        count(Status::Unknown),
        count(Status::Pass),
    );
    let verdict = if fail > 0 {
        "no-go"
    } else if unk > 0 {
        "incomplete"
    } else {
        "go"
    };
    let summary = match verdict {
        "no-go" => {
            let ids: Vec<&str> = checks
                .iter()
                .filter(|c| c.status == Status::Fail)
                .map(|c| c.id)
                .collect();
            format!(
                "No-go: {fail} check(s) failed ({}), {unk} unknown, {pass} passed.",
                ids.join(", ")
            )
        }
        "incomplete" => {
            let ids: Vec<&str> = checks
                .iter()
                .filter(|c| c.status == Status::Unknown)
                .map(|c| c.id)
                .collect();
            format!(
                "Not a go yet: nothing failed, but {unk} check(s) could not be answered ({}); {pass} passed. Settle the unknowns yourself.",
                ids.join(", ")
            )
        }
        _ => {
            format!("Go: all {pass} check(s) passed. These are read-only checks, not a guarantee.")
        }
    };
    Report {
        generated_at: now,
        component: req.component,
        target: req.target.clone(),
        current,
        checks,
        skipped,
        verdict,
        summary,
        read_only: true,
        verification: VERIFICATION,
    }
}

// ── Reading the cluster ────────────────────────────────────────────

use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::get,
};
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment};
use k8s_openapi::api::core::v1::Node;
use k8s_openapi::api::policy::v1::PodDisruptionBudget;
use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition;
use kube::api::{Api, ApiResource, DynamicObject, ListParams};
use kube::core::GroupVersionKind;
use serde::Deserialize;

use crate::api::handlers::failover_headroom;
use crate::api::http_server::web::SharedState;
use crate::kairon::MachineMigration;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/upgrade-check", get(handler))
        .with_state(state)
}

fn image_tag(image: &str) -> Option<String> {
    let last = image.split('@').next()?.rsplit('/').next()?;
    let (_, tag) = last.rsplit_once(':')?;
    (!tag.is_empty()).then(|| tag.to_string())
}

fn first_tag(c: Option<&Vec<k8s_openapi::api::core::v1::Container>>) -> Option<String> {
    c.and_then(|c| c.first())
        .and_then(|c| c.image.as_deref())
        .and_then(image_tag)
}

fn node_fact(n: &Node) -> NodeFact {
    let ready = n
        .status
        .as_ref()
        .and_then(|s| s.conditions.as_ref())
        .is_some_and(|c| c.iter().any(|c| c.type_ == "Ready" && c.status == "True"));
    NodeFact {
        name: n.metadata.name.clone().unwrap_or_default(),
        ready,
        schedulable: !n
            .spec
            .as_ref()
            .and_then(|s| s.unschedulable)
            .unwrap_or(false),
        kubelet_version: n
            .status
            .as_ref()
            .and_then(|s| s.node_info.as_ref())
            .map(|i| i.kubelet_version.clone())
            .unwrap_or_default(),
    }
}

fn dyn_budget(o: &DynamicObject, expected_key: &str) -> Option<BudgetFact> {
    let st = o.data.get("status")?;
    Some(BudgetFact {
        namespace: o.metadata.namespace.clone().unwrap_or_default(),
        name: o.metadata.name.clone().unwrap_or_default(),
        expected: st.get(expected_key)?.as_i64()?,
        allowed: st.get("disruptionsAllowed")?.as_i64()?,
    })
}

pub async fn gather(kube: &crate::kube::KubeClient) -> Facts {
    let client = kube.client();
    let lp = ListParams::default();
    let nodes_raw = Api::<Node>::all(client.clone())
        .list(&lp)
        .await
        .map_err(|e| e.to_string());
    let nodes = nodes_raw
        .as_ref()
        .map(|l| l.items.iter().map(node_fact).collect())
        .map_err(Clone::clone);
    let headroom = failover_headroom::build(&client, None)
        .await
        .map(|(r, _)| r.fleet)
        .map_err(|e| match e {
            failover_headroom::Error::NoSuchNode(n) => format!("node {n} not found"),
            failover_headroom::Error::Kube(m) => m,
        });
    let machines = kube
        .list_machines_strict("all")
        .await
        .map_err(|e| e.to_string());
    let backups = match (
        &machines,
        crate::api::kairon_ops::list_backups(kube, "all").await,
    ) {
        (Ok(ms), Ok(list)) => Ok(BackupFacts {
            running: ms
                .iter()
                .filter(|m| m.is_running())
                .map(|m| RunningMachine {
                    namespace: m.namespace().to_string(),
                    name: m.name().to_string(),
                })
                .collect(),
            backups: list
                .iter()
                .filter_map(|v| {
                    let status = v.get("status")?.as_str()?.to_ascii_lowercase();
                    let at = |k: &str| {
                        v.get(k)
                            .and_then(Value::as_str)
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|t| t.with_timezone(&Utc))
                    };
                    Some(BackupFact {
                        namespace: v.get("namespace")?.as_str()?.to_string(),
                        machine: v.get("vm_name")?.as_str()?.to_string(),
                        succeeded: matches!(
                            status.as_str(),
                            "succeeded" | "completed" | "complete" | "ready"
                        ),
                        at: at("completed_at").or_else(|| at("created_at")),
                    })
                })
                .collect(),
        }),
        (Err(e), _) => Err(e.clone()),
        (_, Err(e)) => Err(format!("{e:#}")),
    };
    let pdbs = Api::<PodDisruptionBudget>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .iter()
                .filter_map(|p| {
                    let st = p.status.as_ref()?;
                    Some(BudgetFact {
                        namespace: p.metadata.namespace.clone().unwrap_or_default(),
                        name: p.metadata.name.clone().unwrap_or_default(),
                        expected: st.expected_pods as i64,
                        allowed: st.disruptions_allowed as i64,
                    })
                })
                .collect()
        })
        .map_err(|e| e.to_string());
    let mdb_ar = ApiResource::from_gvk(&GroupVersionKind::gvk(
        "kairon.zyvor.dev",
        "v1beta1",
        "MachineDisruptionBudget",
    ));
    let mdbs = Api::<DynamicObject>::all_with(client.clone(), &mdb_ar)
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .iter()
                .filter_map(|o| dyn_budget(o, "expectedMachines"))
                .collect()
        })
        .map_err(|e| e.to_string());
    let crds = Api::<CustomResourceDefinition>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .iter()
                .filter(|c| c.spec.group == "kairon.zyvor.dev" || c.spec.group == "veyron.io")
                .map(|c| CrdFact {
                    name: c.metadata.name.clone().unwrap_or_default(),
                    served: c
                        .spec
                        .versions
                        .iter()
                        .filter(|v| v.served)
                        .map(|v| v.name.clone())
                        .collect(),
                    stored: c
                        .status
                        .as_ref()
                        .and_then(|s| s.stored_versions.clone())
                        .unwrap_or_default(),
                })
                .collect()
        })
        .map_err(|e| e.to_string());
    let migrations = Api::<MachineMigration>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .iter()
                .map(|m| MigrationFact {
                    namespace: m.metadata.namespace.clone().unwrap_or_default(),
                    name: m.metadata.name.clone().unwrap_or_default(),
                    phase: m
                        .status
                        .as_ref()
                        .and_then(|s| s.phase.clone())
                        .unwrap_or_else(|| "Pending".to_string()),
                })
                .collect()
        })
        .map_err(|e| e.to_string());
    let kairon = {
        let d = Api::<Deployment>::all(client.clone()).list(&lp).await;
        let ds = Api::<DaemonSet>::all(client.clone()).list(&lp).await;
        match (d, ds) {
            (Ok(d), Ok(ds)) => Ok(KaironVersions {
                controller: d
                    .items
                    .iter()
                    .find(|x| {
                        x.metadata
                            .name
                            .as_deref()
                            .is_some_and(|n| n.contains("kairon-controller"))
                    })
                    .and_then(|x| {
                        first_tag(
                            x.spec
                                .as_ref()?
                                .template
                                .spec
                                .as_ref()
                                .map(|s| &s.containers),
                        )
                    }),
                node: ds
                    .items
                    .iter()
                    .find(|x| {
                        x.metadata
                            .name
                            .as_deref()
                            .is_some_and(|n| n.contains("kairon-node"))
                    })
                    .and_then(|x| {
                        first_tag(
                            x.spec
                                .as_ref()?
                                .template
                                .spec
                                .as_ref()
                                .map(|s| &s.containers),
                        )
                    }),
            }),
            (Err(e), _) | (_, Err(e)) => Err(e.to_string()),
        }
    };
    Facts {
        nodes,
        headroom,
        backups,
        pdbs,
        mdbs,
        crds,
        migrations,
        kairon,
        veyron_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

#[derive(Debug, Deserialize)]
struct Q {
    component: Option<String>,
    target: Option<String>,
    backup_max_age_hours: Option<i64>,
}

pub fn request_from(
    component: Option<&str>,
    target: Option<&str>,
    backup_hours: Option<i64>,
) -> Result<Request, String> {
    let component = Component::parse(component.unwrap_or("k3s"))?;
    let target = target
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    if let Some(t) = &target
        && (t.len() > 64
            || !t
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c)))
    {
        return Err("target must be a short version such as v1.32.1+k3s1".to_string());
    }
    let hours = backup_hours.unwrap_or(DEFAULT_BACKUP_HOURS);
    if !(1..=8760).contains(&hours) {
        return Err("backup_max_age_hours must be between 1 and 8760".to_string());
    }
    Ok(Request {
        component,
        target,
        backup_max_age_hours: hours,
    })
}

async fn handler(
    State(state): State<SharedState>,
    Query(q): Query<Q>,
) -> (StatusCode, Json<Value>) {
    let req = match request_from(
        q.component.as_deref(),
        q.target.as_deref(),
        q.backup_max_age_hours,
    ) {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))),
    };
    let kube = { state.read().await.kube_client.clone() };
    let facts = gather(&kube).await;
    (
        StatusCode::OK,
        Json(serde_json::to_value(evaluate(&facts, &req, Utc::now())).unwrap_or_default()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-17T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn node(name: &str, ready: bool, v: &str) -> NodeFact {
        NodeFact {
            name: name.into(),
            ready,
            schedulable: true,
            kubelet_version: v.into(),
        }
    }

    fn fleet(nodes: usize, running: usize, n_plus_1: bool) -> Fleet {
        Fleet {
            nodes,
            ready_nodes: nodes,
            running_machines: running,
            free_cpu_cores: 12.0,
            free_memory_gib: 56.0,
            n_plus_1,
            summary: "a would strand x".into(),
            at_risk_nodes: if n_plus_1 { vec![] } else { vec!["a".into()] },
        }
    }

    fn good() -> Facts {
        Facts {
            nodes: Ok(vec![
                node("a", true, "v1.31.2+k3s1"),
                node("b", true, "v1.31.2+k3s1"),
            ]),
            headroom: Ok(fleet(2, 2, true)),
            backups: Ok(BackupFacts {
                running: vec![RunningMachine {
                    namespace: "p".into(),
                    name: "web".into(),
                }],
                backups: vec![BackupFact {
                    namespace: "p".into(),
                    machine: "web".into(),
                    succeeded: true,
                    at: Some(now() - chrono::Duration::hours(3)),
                }],
            }),
            pdbs: Ok(vec![BudgetFact {
                namespace: "p".into(),
                name: "db".into(),
                expected: 3,
                allowed: 1,
            }]),
            mdbs: Ok(vec![]),
            crds: Ok(vec![CrdFact {
                name: "machines.kairon.zyvor.dev".into(),
                served: vec!["v1beta1".into()],
                stored: vec!["v1beta1".into()],
            }]),
            migrations: Ok(vec![MigrationFact {
                namespace: "p".into(),
                name: "m1".into(),
                phase: "Succeeded".into(),
            }]),
            kairon: Ok(KaironVersions {
                controller: Some("v0.9.1".into()),
                node: Some("v0.9.1".into()),
            }),
            veyron_version: "0.7.0".into(),
        }
    }

    fn req(c: Component, target: Option<&str>) -> Request {
        Request {
            component: c,
            target: target.map(str::to_string),
            backup_max_age_hours: 24,
        }
    }

    fn get<'a>(r: &'a Report, id: &str) -> &'a Check {
        r.checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("no check {id}"))
    }

    #[test]
    fn versions_parse_with_suffixes() {
        assert_eq!(parse_version("v1.31.2+k3s1"), Some((1, 31, 2)));
        assert_eq!(parse_version("0.7.0-rc.1"), Some((0, 7, 0)));
        assert_eq!(parse_version("1.4"), Some((1, 4, 0)));
        assert_eq!(parse_version("latest"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
    }

    #[test]
    fn k3s_with_everything_in_order_is_a_go_except_the_datastore_unknown() {
        let r = evaluate(&good(), &req(Component::K3s, Some("v1.32.1+k3s1")), now());
        assert_eq!(get(&r, "nodes_ready").status, Status::Pass);
        assert_eq!(get(&r, "version_skew").status, Status::Pass);
        assert_eq!(get(&r, "drain_capacity").status, Status::Pass);
        assert_eq!(get(&r, "disruption_budgets").status, Status::Pass);
        assert_eq!(get(&r, "backups_recent").status, Status::Pass);
        assert_eq!(get(&r, "datastore_backup").status, Status::Unknown);
        // Honest: the k3s datastore can never be confirmed from here, so k3s is never a plain "go".
        assert_eq!(r.verdict, "incomplete");
        assert!(r.summary.contains("datastore_backup"));
        assert!(r.read_only);
    }

    #[test]
    fn kairon_and_veyron_can_be_a_plain_go_and_skip_drain_checks() {
        let r = evaluate(&good(), &req(Component::Kairon, Some("v0.10.0")), now());
        assert_eq!(r.verdict, "go", "{}", r.summary);
        assert!(r.skipped.iter().any(|s| s.id == "drain_capacity"));
        assert!(
            r.checks
                .iter()
                .all(|c| c.id != "datastore_backup" && c.id != "drain_capacity")
        );
        let v = evaluate(&good(), &req(Component::Veyron, Some("0.8.0")), now());
        assert_eq!(v.verdict, "go");
    }

    #[test]
    fn a_not_ready_node_fails_with_names_and_numbers() {
        let mut f = good();
        f.nodes = Ok(vec![
            node("a", true, "v1.31.2"),
            node("b", false, "v1.31.2"),
        ]);
        let r = evaluate(&f, &req(Component::K3s, None), now());
        let c = get(&r, "nodes_ready");
        assert_eq!(c.status, Status::Fail);
        assert!(c.reason.contains("1 of 2") && c.reason.contains('b'));
        assert_eq!(c.numbers["not_ready"][0], "b");
        assert_eq!(r.verdict, "no-go");
    }

    #[test]
    fn skew_catches_spread_downgrade_and_skipped_minors() {
        let mut f = good();
        f.nodes = Ok(vec![node("a", true, "v1.29.1"), node("b", true, "v1.31.2")]);
        assert_eq!(
            get(
                &evaluate(&f, &req(Component::K3s, None), now()),
                "version_skew"
            )
            .status,
            Status::Fail
        );
        let f = good();
        let skew = |t: &str| evaluate(&f, &req(Component::K3s, Some(t)), now());
        assert!(
            get(&skew("v1.30.0"), "version_skew")
                .reason
                .contains("downgrade")
        );
        assert!(
            get(&skew("v1.33.0"), "version_skew")
                .reason
                .contains("skips")
        );
        assert_eq!(get(&skew("v1.31.9"), "version_skew").status, Status::Pass);
        assert_eq!(get(&skew("banana"), "version_skew").status, Status::Fail);
    }

    #[test]
    fn an_absent_kairon_part_is_named_not_null() {
        let mut f = good();
        f.kairon = Ok(KaironVersions {
            controller: Some("v0.11.1".into()),
            node: None,
        });
        let current = evaluate(&f, &req(Component::Kairon, None), now()).current;
        assert_eq!(current["kairon_node"], "not found");
        f.kairon = Err("forbidden".into());
        let current = evaluate(&f, &req(Component::Kairon, None), now()).current;
        assert_eq!(current["kairon_node"], "unknown");
    }

    #[test]
    fn mismatched_kairon_parts_and_unreadable_tags() {
        let mut f = good();
        f.kairon = Ok(KaironVersions {
            controller: Some("v0.9.1".into()),
            node: Some("v0.9.0".into()),
        });
        assert_eq!(
            get(
                &evaluate(&f, &req(Component::Kairon, None), now()),
                "version_skew"
            )
            .status,
            Status::Fail
        );
        f.kairon = Ok(KaironVersions {
            controller: Some("main-abc123".into()),
            node: None,
        });
        assert_eq!(
            get(
                &evaluate(&f, &req(Component::Kairon, None), now()),
                "version_skew"
            )
            .status,
            Status::Unknown
        );
        f.kairon = Ok(KaironVersions::default());
        assert_eq!(
            get(
                &evaluate(&f, &req(Component::Kairon, None), now()),
                "version_skew"
            )
            .status,
            Status::Unknown
        );
        f.kairon = Ok(KaironVersions {
            controller: Some("v0.9.1".into()),
            node: Some("v0.9.1".into()),
        });
        assert!(
            get(
                &evaluate(&f, &req(Component::Kairon, Some("v1.0.0")), now()),
                "version_skew"
            )
            .reason
            .contains("major")
        );
    }

    #[test]
    fn a_single_node_with_machines_cannot_drain() {
        let mut f = good();
        f.nodes = Ok(vec![node("a", true, "v1.31.2")]);
        f.headroom = Ok(fleet(1, 4, false));
        let c = evaluate(&f, &req(Component::K3s, None), now());
        let d = get(&c, "drain_capacity");
        assert_eq!(d.status, Status::Fail);
        assert!(d.reason.contains("no other node") && d.reason.contains("4 running"));
        assert_eq!(d.numbers["running_machines"], 4);
        f.headroom = Ok(fleet(1, 0, false));
        assert_eq!(
            get(
                &evaluate(&f, &req(Component::K3s, None), now()),
                "drain_capacity"
            )
            .status,
            Status::Pass
        );
    }

    #[test]
    fn missing_old_and_failed_backups_fail_a_running_machine() {
        let mut f = good();
        let b = f.backups.as_mut().unwrap();
        b.running.push(RunningMachine {
            namespace: "p".into(),
            name: "db".into(),
        });
        b.running.push(RunningMachine {
            namespace: "p".into(),
            name: "old".into(),
        });
        b.running.push(RunningMachine {
            namespace: "p".into(),
            name: "bad".into(),
        });
        b.backups.push(BackupFact {
            namespace: "p".into(),
            machine: "old".into(),
            succeeded: true,
            at: Some(now() - chrono::Duration::hours(50)),
        });
        b.backups.push(BackupFact {
            namespace: "p".into(),
            machine: "bad".into(),
            succeeded: false,
            at: Some(now()),
        });
        let r = evaluate(&f, &req(Component::K3s, None), now());
        let c = get(&r, "backups_recent");
        assert_eq!(c.status, Status::Fail);
        assert!(
            c.reason.contains("3 of 4")
                && c.reason.contains("p/db")
                && c.reason.contains("p/old")
                && c.reason.contains("p/bad"),
            "{}",
            c.reason
        );
        assert_eq!(c.numbers["backed_up_within_window"], 1);
    }

    #[test]
    fn unreadable_sources_are_unknown_not_pass() {
        let mut f = good();
        f.backups = Err("forbidden".into());
        f.pdbs = Err("the service account cannot list poddisruptionbudgets".into());
        f.crds = Err("forbidden".into());
        f.migrations = Err("not found".into());
        f.nodes = Err("timeout".into());
        let r = evaluate(&f, &req(Component::K3s, Some("v1.32.0")), now());
        for id in [
            "nodes_ready",
            "version_skew",
            "backups_recent",
            "disruption_budgets",
            "crd_versions",
            "pending_migrations",
        ] {
            assert_eq!(get(&r, id).status, Status::Unknown, "{id}");
        }
        assert_ne!(r.verdict, "go");
    }

    #[test]
    fn budgets_that_allow_nothing_block_a_drain() {
        let mut f = good();
        f.pdbs = Ok(vec![
            BudgetFact {
                namespace: "p".into(),
                name: "db".into(),
                expected: 3,
                allowed: 0,
            },
            BudgetFact {
                namespace: "p".into(),
                name: "empty".into(),
                expected: 0,
                allowed: 0,
            },
        ]);
        f.mdbs = Ok(vec![BudgetFact {
            namespace: "p".into(),
            name: "web".into(),
            expected: 2,
            allowed: 0,
        }]);
        let r = evaluate(&f, &req(Component::K3s, None), now());
        let c = get(&r, "disruption_budgets");
        assert_eq!(c.status, Status::Fail);
        assert!(
            c.reason.contains("PDB p/db")
                && c.reason.contains("MDB p/web")
                && !c.reason.contains("empty")
        );
    }

    #[test]
    fn crds_storing_an_unserved_version_fail_and_several_stored_versions_are_unknown() {
        let mut f = good();
        f.crds = Ok(vec![CrdFact {
            name: "machines.kairon.zyvor.dev".into(),
            served: vec!["v1beta1".into()],
            stored: vec!["v1alpha1".into(), "v1beta1".into()],
        }]);
        let r = evaluate(&f, &req(Component::Kairon, None), now());
        assert_eq!(get(&r, "crd_versions").status, Status::Fail);
        f.crds = Ok(vec![CrdFact {
            name: "machines.kairon.zyvor.dev".into(),
            served: vec!["v1alpha1".into(), "v1beta1".into()],
            stored: vec!["v1alpha1".into(), "v1beta1".into()],
        }]);
        let r = evaluate(&f, &req(Component::Kairon, None), now());
        assert_eq!(get(&r, "crd_versions").status, Status::Pass);
        let m = get(&r, "pending_migrations");
        assert_eq!(m.status, Status::Unknown);
        assert!(m.reason.contains("more than one stored version"));
        f.crds = Ok(vec![]);
        assert_eq!(
            get(
                &evaluate(&f, &req(Component::Kairon, None), now()),
                "crd_versions"
            )
            .status,
            Status::Unknown
        );
    }

    #[test]
    fn a_migration_in_flight_fails() {
        let mut f = good();
        f.migrations = Ok(vec![
            MigrationFact {
                namespace: "p".into(),
                name: "m2".into(),
                phase: "Migrating".into(),
            },
            MigrationFact {
                namespace: "p".into(),
                name: "m3".into(),
                phase: "Failed".into(),
            },
        ]);
        let r = evaluate(&f, &req(Component::Veyron, None), now());
        let c = get(&r, "pending_migrations");
        assert_eq!(c.status, Status::Fail);
        assert!(c.reason.contains("p/m2 (Migrating)") && !c.reason.contains("m3"));
        assert_eq!(c.numbers["in_flight"], 1);
    }

    #[test]
    fn requests_are_validated() {
        assert!(request_from(Some("nginx"), None, None).is_err());
        assert!(request_from(None, Some("v1; rm -rf /"), None).is_err());
        assert!(request_from(None, None, Some(0)).is_err());
        let r = request_from(Some("K3S"), Some(" v1.32.1+k3s1 "), Some(48)).unwrap();
        assert_eq!(
            (r.component, r.target.as_deref(), r.backup_max_age_hours),
            (Component::K3s, Some("v1.32.1+k3s1"), 48)
        );
        assert_eq!(request_from(None, Some(""), None).unwrap().target, None);
    }

    #[test]
    fn image_tags_are_read_and_digests_are_not_versions() {
        assert_eq!(
            image_tag("ghcr.io/zyvorai/kairon-controller:v0.9.1").as_deref(),
            Some("v0.9.1")
        );
        assert_eq!(image_tag("registry:5000/kairon@sha256:abc"), None);
        assert_eq!(image_tag("kairon"), None);
    }
}
