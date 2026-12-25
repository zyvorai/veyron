// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! SLA figures measured from the Time Machine recording ([`crate::timeline`]).
//!
//! Availability over 24 hours, 7 days and 30 days comes only from recorded frames: a machine is up
//! while a frame shows it `Running` with no `Ready=False` / `Available=False` condition, down while
//! a frame shows it in any other phase except `Stopped`, `Halted` or `Paused` (a planned stop is not
//! an outage; the frame cannot tell a stop someone asked for from a crash that ended in `Stopped`,
//! so it is left out of both counts and shown as excluded time).
//!
//! Honesty rules:
//! * A stretch with no frame (recorder off, API down, cluster unreadable) is **no data**. It is
//!   never counted as up or down. Every figure carries its coverage: the share of the window that
//!   frames cover.
//! * A window longer than the recording says so. Retention is `VEYRON_TIMELINE_RETENTION_HOURS`
//!   (default 7 days), so a 30-day figure is only a partial picture until retention is raised.
//! * A figure over a window that is less than half covered is `low_coverage`, never `met` or
//!   `breached`.
//! * Group membership comes from the labels machines carry now; the recording does not keep labels.

pub mod status_page;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::timeline::query::{self, RecorderInfo, rfc};
use crate::timeline::record::Config;
use crate::timeline::{Chunk, MachineRec};

/// Target used when none is configured, in percent.
pub const DEFAULT_TARGET: f64 = 99.9;
/// Below this coverage a figure is reported but never judged against the target.
pub const MIN_COVERAGE_PCT: f64 = 50.0;
/// The windows reported: name and length in seconds.
pub const WINDOWS: &[(&str, i64)] = &[("24h", 86_400), ("7d", 604_800), ("30d", 2_592_000)];

pub const TARGETS_CM: &str = "veyron-sla-targets";
pub const TARGETS_KEY: &str = "targets.json";
pub const TYPE_LABEL: &str = "veyron.io/type";
pub const TARGETS_TYPE: &str = "sla-targets";

pub const BASIS: &str = "Measured from the Time Machine recording only. A stretch with no recorded frame is no data: it is not counted as up or down. Coverage is the share of the window frames cover. Machines stopped on purpose (Stopped, Halted, Paused) are left out of both counts. Group membership uses the labels machines carry now.";

// ------------------------------------------------------------------ classification

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Up,
    Down,
    Excluded,
}

/// True when a `Type=Status` list holds a condition that says the machine is not serving.
pub fn condition_failed(conds: &str) -> bool {
    conds
        .split(',')
        .map(str::trim)
        .any(|c| c == "Ready=False" || c == "Available=False")
}

pub fn classify(m: &MachineRec) -> Class {
    match m.phase.as_str() {
        "Stopped" | "Halted" | "Paused" => Class::Excluded,
        "Running" if condition_failed(&m.conds) => Class::Down,
        "Running" => Class::Up,
        _ => Class::Down,
    }
}

// ------------------------------------------------------------------ measuring

/// Seconds a machine (or a set of machines) spent in each class inside a window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Acc {
    pub up: i64,
    pub down: i64,
    pub excluded: i64,
}

impl Acc {
    fn add(&mut self, o: &Acc) {
        self.up += o.up;
        self.down += o.down;
        self.excluded += o.excluded;
    }
}

#[derive(Debug, Clone)]
pub struct WindowRaw {
    pub name: &'static str,
    pub seconds: i64,
    pub from: i64,
    pub to: i64,
    /// Seconds of the window that frames cover.
    pub covered: i64,
    pub machines: BTreeMap<String, Acc>,
}

#[derive(Debug, Clone)]
pub struct Measured {
    pub windows: Vec<WindowRaw>,
}

fn feed(
    windows: &mut [WindowRaw],
    pt: i64,
    iv: u32,
    next: Option<i64>,
    now_t: i64,
    cls: &BTreeMap<String, Class>,
) {
    let iv = i64::from(iv.max(1));
    let limit = 2 * iv;
    // A frame speaks for the time up to the next frame when that frame came on schedule; after a
    // gap it speaks for one interval only.
    let end = match next {
        Some(nt) if nt >= pt && nt - pt <= limit => nt,
        None if now_t >= pt && now_t - pt <= limit => now_t,
        _ => pt + iv,
    };
    for w in windows.iter_mut() {
        let lo = pt.max(w.from);
        let hi = end.min(w.to);
        if hi <= lo {
            continue;
        }
        let d = hi - lo;
        w.covered += d;
        for (k, c) in cls {
            let a = w.machines.entry(k.clone()).or_default();
            match c {
                Class::Up => a.up += d,
                Class::Down => a.down += d,
                Class::Excluded => a.excluded += d,
            }
        }
    }
}

/// Walks every frame once and fills all windows ending at `now_t`.
pub fn measure(chunks: &[Chunk], now_t: i64) -> Measured {
    let mut windows: Vec<WindowRaw> = WINDOWS
        .iter()
        .map(|(name, seconds)| WindowRaw {
            name,
            seconds: *seconds,
            from: now_t - seconds,
            to: now_t,
            covered: 0,
            machines: BTreeMap::new(),
        })
        .collect();
    let mut prev: Option<(i64, u32, BTreeMap<String, Class>)> = None;
    query::replay(chunks, |e, st| {
        if let Some((pt, iv, cls)) = prev.take() {
            feed(&mut windows, pt, iv, Some(e.t), now_t, &cls);
        }
        let cls = st
            .machines
            .iter()
            .map(|(k, m)| (k.clone(), classify(m)))
            .collect();
        prev = Some((e.t, e.iv, cls));
    });
    if let Some((pt, iv, cls)) = prev.take() {
        feed(&mut windows, pt, iv, None, now_t, &cls);
    }
    Measured { windows }
}

// ------------------------------------------------------------------ scoring

fn round(x: f64, places: i32) -> f64 {
    let p = 10f64.powi(places);
    (x * p).round() / p
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Score {
    /// Percent of measured time the machines were up; `null` when nothing was measured.
    pub availability_pct: Option<f64>,
    /// Percent of the window that recorded frames cover.
    pub coverage_pct: f64,
    pub up_seconds: i64,
    pub down_seconds: i64,
    pub excluded_seconds: i64,
    pub target_pct: f64,
    /// Downtime the target allows over the measured time.
    pub allowed_down_seconds: Option<i64>,
    /// Percent of the error budget used (over 100 means overspent).
    pub error_budget_used_pct: Option<f64>,
    /// `unavailability / (1 - target)`: 1.0 is exactly what the target allows.
    pub burn_rate: Option<f64>,
    /// `met`, `at_risk` (below target, at least 99%), `breached`, `low_coverage` or `no_data`.
    pub status: &'static str,
}

pub fn score(acc: &Acc, covered: i64, window: i64, target: f64) -> Score {
    let measured = acc.up + acc.down;
    let coverage = if window > 0 {
        (covered as f64 / window as f64 * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    let availability = (measured > 0).then_some(acc.up as f64 / measured as f64 * 100.0);
    let budget = 100.0 - target;
    let burn = availability.map(|a| (100.0 - a) / budget);
    let status = match (availability, burn) {
        (None, _) | (_, None) => "no_data",
        _ if coverage < MIN_COVERAGE_PCT => "low_coverage",
        (Some(_), Some(b)) if b <= 1.0 + 1e-9 => "met",
        (Some(a), _) if a >= 99.0 => "at_risk",
        _ => "breached",
    };
    Score {
        availability_pct: availability.map(|a| round(a, 4)),
        coverage_pct: round(coverage, 1),
        up_seconds: acc.up,
        down_seconds: acc.down,
        excluded_seconds: acc.excluded,
        target_pct: target,
        allowed_down_seconds: (measured > 0).then_some((measured as f64 * budget / 100.0) as i64),
        error_budget_used_pct: burn.map(|b| round(b * 100.0, 1)),
        burn_rate: burn.map(|b| round(b, 3)),
        status,
    }
}

// ------------------------------------------------------------------ targets

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Targets {
    #[serde(default = "default_target")]
    pub default: f64,
    #[serde(default)]
    pub groups: BTreeMap<String, f64>,
    #[serde(default)]
    pub tenants: BTreeMap<String, f64>,
}

fn default_target() -> f64 {
    DEFAULT_TARGET
}

impl Default for Targets {
    fn default() -> Self {
        Targets {
            default: DEFAULT_TARGET,
            groups: BTreeMap::new(),
            tenants: BTreeMap::new(),
        }
    }
}

fn dns_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
}

fn target_ok(t: f64) -> bool {
    t.is_finite() && t > 50.0 && t < 100.0
}

impl Targets {
    pub fn validate(&self) -> Result<(), String> {
        if !target_ok(self.default) {
            return Err("The default target is a percentage above 50 and below 100".into());
        }
        for (kind, map) in [("group", &self.groups), ("tenant", &self.tenants)] {
            if map.len() > 200 {
                return Err(format!("At most 200 {kind} targets"));
            }
            for (name, t) in map {
                if !dns_ok(name) {
                    return Err(format!("'{name}' is not a valid {kind} name"));
                }
                if !target_ok(*t) {
                    return Err(format!(
                        "The target for {kind} '{name}' is a percentage above 50 and below 100"
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn for_group(&self, g: &str) -> f64 {
        self.groups.get(g).copied().unwrap_or(self.default)
    }
    pub fn for_tenant(&self, t: &str) -> f64 {
        self.tenants.get(t).copied().unwrap_or(self.default)
    }
}

pub fn targets_to_data(t: &Targets) -> BTreeMap<String, String> {
    BTreeMap::from([(
        TARGETS_KEY.to_string(),
        serde_json::to_string(t).unwrap_or_default(),
    )])
}

pub fn targets_from_data(d: &BTreeMap<String, String>) -> Option<Targets> {
    serde_json::from_str(d.get(TARGETS_KEY)?).ok()
}

// ------------------------------------------------------------------ report

#[derive(Debug, Clone)]
pub struct GroupDef {
    pub name: String,
    /// `ns/name` of the machines in the group now.
    pub members: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub struct TenantDef {
    pub id: String,
    pub namespaces: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// `machine`, `group` or `tenant`.
    pub scope: &'static str,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub target_pct: f64,
    /// Machines in the set that appear in the recording.
    pub machines: usize,
    pub windows: BTreeMap<String, Score>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Breach {
    pub scope: &'static str,
    pub name: String,
    pub window: String,
    pub availability_pct: Option<f64>,
    pub target_pct: f64,
    pub coverage_pct: f64,
    pub burn_rate: Option<f64>,
    pub error_budget_used_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub name: String,
    pub seconds: i64,
    pub from: String,
    pub to: String,
    pub coverage_pct: f64,
    /// The recording starts after the window does.
    pub history_limited: bool,
    pub gap_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub generated_at: String,
    pub basis: &'static str,
    pub recorder: RecorderInfo,
    pub windows: Vec<WindowInfo>,
    pub targets: Targets,
    pub tenants: Vec<Row>,
    pub groups: Vec<Row>,
    pub machines: Vec<Row>,
    pub machines_total: usize,
    pub machines_truncated: bool,
    pub breaches: Vec<Breach>,
    /// Sentences about what the figures can and cannot say.
    pub notes: Vec<String>,
}

fn span_text(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 3600 {
        format!("{} minutes", secs / 60)
    } else if secs < 2 * 86_400 {
        format!("{} hours", secs / 3600)
    } else {
        format!("{} days", secs / 86_400)
    }
}

fn row(
    scope: &'static str,
    name: &str,
    namespace: Option<String>,
    target: f64,
    raw: &Measured,
    keys: &mut dyn Iterator<Item = String>,
) -> Row {
    let keys: Vec<String> = keys.collect();
    let mut windows = BTreeMap::new();
    let mut present: BTreeSet<&String> = BTreeSet::new();
    for w in &raw.windows {
        let mut acc = Acc::default();
        for k in &keys {
            if let Some(a) = w.machines.get(k) {
                acc.add(a);
                present.insert(k);
            }
        }
        windows.insert(
            w.name.to_string(),
            score(&acc, w.covered, w.seconds, target),
        );
    }
    Row {
        scope,
        name: name.to_string(),
        namespace,
        target_pct: target,
        machines: present.len(),
        windows,
    }
}

/// Builds the whole report from the recording. Pure: tests pass explicit chunks and a clock.
pub fn build_report(
    chunks: &[Chunk],
    cfg: &Config,
    now_t: i64,
    groups: &[GroupDef],
    tenants: &[TenantDef],
    targets: &Targets,
    machine_limit: usize,
) -> Report {
    let raw = measure(chunks, now_t);
    let recorder = query::recorder_info(chunks, cfg, now_t);
    let first = chunks
        .iter()
        .flat_map(|c| c.entries.iter())
        .map(|e| e.t)
        .next();
    let gaps = query::gaps(chunks, now_t);

    let mut windows = Vec::new();
    let mut notes = Vec::new();
    for w in &raw.windows {
        let coverage = round(
            (w.covered as f64 / w.seconds as f64 * 100.0).clamp(0.0, 100.0),
            1,
        );
        let history_limited = first.is_none_or(|f| f > w.from);
        let gap_count = gaps
            .iter()
            .filter(|g| g.to_unix.is_none_or(|e| e >= w.from) && g.from_unix <= w.to)
            .count();
        let note = if first.is_none() {
            Some("Nothing has been recorded, so there is no data for this window.".to_string())
        } else if history_limited {
            let have = now_t - first.unwrap_or(now_t);
            Some(format!(
                "The recording reaches back {} but this window is {}: the earlier part is no data (coverage {coverage}%). Raise VEYRON_TIMELINE_RETENTION_HOURS to keep more.",
                span_text(have),
                span_text(w.seconds),
            ))
        } else if coverage < MIN_COVERAGE_PCT {
            Some(format!(
                "Frames cover only {coverage}% of this window, so no machine is judged against its target."
            ))
        } else {
            None
        };
        if let Some(n) = &note {
            notes.push(format!("{}: {n}", w.name));
        }
        windows.push(WindowInfo {
            name: w.name.to_string(),
            seconds: w.seconds,
            from: rfc(w.from),
            to: rfc(w.to),
            coverage_pct: coverage,
            history_limited,
            gap_count,
            note,
        });
    }

    let all_keys: BTreeSet<String> = raw
        .windows
        .iter()
        .flat_map(|w| w.machines.keys().cloned())
        .collect();

    let mut machine_rows: Vec<Row> = all_keys
        .iter()
        .map(|k| {
            let (ns, name) = k.split_once('/').unwrap_or(("", k.as_str()));
            row(
                "machine",
                name,
                Some(ns.to_string()),
                targets.default,
                &raw,
                &mut std::iter::once(k.clone()),
            )
        })
        .collect();
    // Worst first (lowest availability over 7d, then 24h); machines with no figure last.
    let sort_key = |r: &Row| {
        r.windows
            .get("7d")
            .and_then(|s| s.availability_pct)
            .or_else(|| r.windows.get("24h").and_then(|s| s.availability_pct))
            .unwrap_or(f64::MAX)
    };
    machine_rows.sort_by(|a, b| {
        sort_key(a)
            .partial_cmp(&sort_key(b))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.namespace.cmp(&b.namespace))
            .then_with(|| a.name.cmp(&b.name))
    });

    let group_rows: Vec<Row> = groups
        .iter()
        .map(|g| {
            row(
                "group",
                &g.name,
                None,
                targets.for_group(&g.name),
                &raw,
                &mut g.members.iter().cloned(),
            )
        })
        .collect();
    let tenant_rows: Vec<Row> = tenants
        .iter()
        .map(|t| {
            row(
                "tenant",
                &t.id,
                None,
                targets.for_tenant(&t.id),
                &raw,
                &mut all_keys
                    .iter()
                    .filter(|k| {
                        k.split_once('/')
                            .is_some_and(|(ns, _)| t.namespaces.iter().any(|n| n == ns))
                    })
                    .cloned(),
            )
        })
        .collect();

    let mut breaches = Vec::new();
    for r in tenant_rows.iter().chain(&group_rows).chain(&machine_rows) {
        for (win, s) in &r.windows {
            if s.status == "breached" {
                breaches.push(Breach {
                    scope: r.scope,
                    name: match &r.namespace {
                        Some(ns) => format!("{ns}/{}", r.name),
                        None => r.name.clone(),
                    },
                    window: win.clone(),
                    availability_pct: s.availability_pct,
                    target_pct: s.target_pct,
                    coverage_pct: s.coverage_pct,
                    burn_rate: s.burn_rate,
                    error_budget_used_pct: s.error_budget_used_pct,
                });
            }
        }
    }
    breaches.sort_by(|a, b| {
        b.burn_rate
            .partial_cmp(&a.burn_rate)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    breaches.truncate(500);

    if !groups.is_empty() {
        notes.push("Group membership is the machines carrying the group's labels now; a machine that was in the group earlier and no longer is, or the reverse, is counted by today's membership.".into());
    }
    let machines_total = machine_rows.len();
    let machines_truncated = machines_total > machine_limit;
    machine_rows.truncate(machine_limit);

    Report {
        generated_at: rfc(now_t),
        basis: BASIS,
        recorder,
        windows,
        targets: targets.clone(),
        tenants: tenant_rows,
        groups: group_rows,
        machines: machine_rows,
        machines_total,
        machines_truncated,
        breaches,
        notes,
    }
}

#[cfg(test)]
mod tests;
