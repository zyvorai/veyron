// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Time Machine: a cluster flight recorder.
//!
//! A leader-guarded loop records a compact picture of the fleet every
//! `VEYRON_TIMELINE_INTERVAL_SECS` (default 300, 0 disables): per machine phase, node, CPU and
//! memory, condition summary, container restarts and health score; per node Ready state and
//! machine count; plus the Kubernetes events it saw since the previous frame. Frames after the
//! first in a chunk are diffs against the previous frame, so a quiet cluster costs a few dozen
//! bytes per frame.
//!
//! Storage is a ring of ConfigMaps in the Veyron namespace (`veyron-timeline-<seq>`), the same
//! store the SOC events use. Every chunk starts with a full frame, so dropping whole chunks from
//! the old end never breaks reconstruction. Retention and size caps are in [`record::Config`].
//!
//! Honesty rules: a stretch with no frames (API pod down, recorder disabled, cluster unreadable)
//! is reported as a gap and is never filled in; numbers (CPU/memory use over time) are not
//! recorded here, that is the Prometheus source's job.

pub mod query;
pub mod record;
pub mod store;

#[cfg(feature = "web")]
pub mod collect;
#[cfg(feature = "web")]
pub mod worker;

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// One machine as recorded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MachineRec {
    pub ns: String,
    pub name: String,
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// vCPUs as applied (or requested when none are applied yet).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cpu: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mem: String,
    /// `Type=Status` for each condition, sorted and joined with commas.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub conds: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub restarts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<i32>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl MachineRec {
    pub fn key(&self) -> String {
        format!("{}/{}", self.ns, self.name)
    }
}

/// Health scores wobble (snapshot age is part of them), so a change smaller than this that stays
/// in the same grade is not worth a stored diff.
pub const HEALTH_JITTER: i32 = 10;

fn grade(score: i32) -> &'static str {
    if score >= 80 {
        "healthy"
    } else if score >= 50 {
        "degraded"
    } else {
        "unhealthy"
    }
}

/// Equal for recording purposes (health compared with [`HEALTH_JITTER`]).
pub fn same_machine(a: &MachineRec, b: &MachineRec) -> bool {
    let health = match (a.health, b.health) {
        (None, None) => true,
        (Some(x), Some(y)) => grade(x) == grade(y) && (x - y).abs() < HEALTH_JITTER,
        _ => false,
    };
    a.ns == b.ns
        && a.name == b.name
        && a.phase == b.phase
        && a.node == b.node
        && a.cpu == b.cpu
        && a.mem == b.mem
        && a.conds == b.conds
        && a.restarts == b.restarts
        && health
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeRec {
    pub name: String,
    pub ready: bool,
    #[serde(default)]
    pub machines: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub machines: BTreeMap<String, MachineRec>,
    pub nodes: BTreeMap<String, NodeRec>,
}

/// What changed since the previous frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Delta {
    /// Machines added or changed (the full new record).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ms: Vec<MachineRec>,
    /// Keys (`ns/name`) of machines that are gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub md: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ns: Vec<NodeRec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nd: Vec<String>,
}

impl Delta {
    pub fn is_empty(&self) -> bool {
        self.ms.is_empty() && self.md.is_empty() && self.ns.is_empty() && self.nd.is_empty()
    }
}

/// `cur` as a diff against `prev`.
pub fn diff_state(prev: &State, cur: &State) -> Delta {
    let mut d = Delta::default();
    for (k, m) in &cur.machines {
        match prev.machines.get(k) {
            Some(p) if same_machine(p, m) => {}
            _ => d.ms.push(m.clone()),
        }
    }
    d.md = prev
        .machines
        .keys()
        .filter(|k| !cur.machines.contains_key(*k))
        .cloned()
        .collect();
    for (k, n) in &cur.nodes {
        if prev.nodes.get(k) != Some(n) {
            d.ns.push(n.clone());
        }
    }
    d.nd = prev
        .nodes
        .keys()
        .filter(|k| !cur.nodes.contains_key(*k))
        .cloned()
        .collect();
    d
}

pub fn apply_delta(state: &mut State, d: &Delta) {
    for m in &d.ms {
        state.machines.insert(m.key(), m.clone());
    }
    for k in &d.md {
        state.machines.remove(k);
    }
    for n in &d.ns {
        state.nodes.insert(n.name.clone(), n.clone());
    }
    for k in &d.nd {
        state.nodes.remove(k);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", content = "v", rename_all = "lowercase")]
pub enum Body {
    Full(State),
    Delta(Delta),
}

/// A Kubernetes event the recorder saw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventRec {
    /// Unix seconds of the event.
    pub at: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ns: String,
    pub kind: String,
    pub name: String,
    /// `Normal` or `Warning`.
    #[serde(rename = "type")]
    pub type_: String,
    pub reason: String,
    pub message: String,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub count: i32,
}

fn one() -> i32 {
    1
}
fn is_one(n: &i32) -> bool {
    *n == 1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix seconds the frame was taken.
    pub t: i64,
    /// Recording interval in force, to tell a gap from a normal pause.
    pub iv: u32,
    pub body: Body,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<EventRec>,
    /// False when events could not be read for this frame (not the same as "no events").
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub events_ok: bool,
}

fn yes() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

/// A run of frames stored in one ConfigMap. The first entry is always a full frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    pub seq: u64,
    pub entries: Vec<Entry>,
}

impl Chunk {
    pub fn bytes(&self) -> usize {
        serde_json::to_vec(self).map(|v| v.len()).unwrap_or(0)
    }
}

/// A time given as `now`, RFC 3339, unix seconds, or a span back from now (`90s 30m 2h 1d 1w`).
pub fn parse_time(s: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>, String> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("now") {
        return Ok(now);
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Utc));
    }
    if let Ok(n) = s.parse::<i64>() {
        return DateTime::from_timestamp(n, 0).ok_or_else(|| format!("'{s}' is not a time"));
    }
    parse_span(s).map(|d| now - d).ok_or_else(|| {
        format!("'{s}' is not a time: use now, RFC 3339, unix seconds or a span such as 2h")
    })
}

fn parse_span(s: &str) -> Option<Duration> {
    let s = s.strip_suffix(" ago").unwrap_or(s);
    let unit = s.chars().last()?;
    let n: i64 = s[..s.len() - unit.len_utf8()].parse().ok()?;
    if !(0..=100_000).contains(&n) {
        return None;
    }
    match unit {
        's' => Some(Duration::seconds(n)),
        'm' => Some(Duration::minutes(n)),
        'h' => Some(Duration::hours(n)),
        'd' => Some(Duration::days(n)),
        'w' => Some(Duration::weeks(n)),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;

    pub fn t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-20T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    pub fn m(name: &str, phase: &str, node: &str) -> MachineRec {
        MachineRec {
            ns: "prod".into(),
            name: name.into(),
            phase: phase.into(),
            node: Some(node.into()),
            cpu: "2".into(),
            mem: "4096Mi".into(),
            conds: String::new(),
            restarts: 0,
            health: Some(100),
        }
    }

    pub fn node(name: &str, ready: bool, machines: u32) -> NodeRec {
        NodeRec {
            name: name.into(),
            ready,
            machines,
        }
    }

    pub fn state(ms: Vec<MachineRec>, ns: Vec<NodeRec>) -> State {
        State {
            machines: ms.into_iter().map(|m| (m.key(), m)).collect(),
            nodes: ns.into_iter().map(|n| (n.name.clone(), n)).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    #[test]
    fn diff_then_apply_round_trips() {
        let a = state(
            vec![m("a", "Running", "n1"), m("b", "Running", "n1")],
            vec![node("n1", true, 2)],
        );
        let mut b = state(
            vec![m("a", "Stopped", "n1"), m("c", "Running", "n2")],
            vec![node("n1", true, 1), node("n2", true, 1)],
        );
        b.nodes.remove("n1");
        b.nodes.insert("n1".into(), node("n1", false, 1));
        let d = diff_state(&a, &b);
        assert_eq!(d.md, vec!["prod/b"]);
        assert_eq!(d.ms.len(), 2);
        let mut c = a.clone();
        apply_delta(&mut c, &d);
        assert_eq!(c, b);
    }

    #[test]
    fn an_unchanged_fleet_is_an_empty_delta() {
        let a = state(vec![m("a", "Running", "n1")], vec![node("n1", true, 1)]);
        assert!(diff_state(&a, &a.clone()).is_empty());
    }

    #[test]
    fn health_jitter_is_not_stored_but_a_grade_change_is() {
        let a = state(vec![m("a", "Running", "n1")], vec![]);
        let mut b = a.clone();
        b.machines.get_mut("prod/a").unwrap().health = Some(95);
        assert!(diff_state(&a, &b).is_empty());
        b.machines.get_mut("prod/a").unwrap().health = Some(75);
        assert_eq!(diff_state(&a, &b).ms.len(), 1);
    }

    #[test]
    fn times_parse_in_every_form() {
        let now = t0();
        assert_eq!(parse_time("now", now).unwrap(), now);
        assert_eq!(parse_time("2h", now).unwrap(), now - Duration::hours(2));
        assert_eq!(parse_time("1d ago", now).unwrap(), now - Duration::days(1));
        assert_eq!(
            parse_time("2026-12-20T09:00:00Z", now).unwrap(),
            now - Duration::hours(1)
        );
        assert_eq!(
            parse_time("1766224800", now).unwrap().timestamp(),
            1766224800
        );
        assert!(parse_time("yesterday", now).is_err());
        assert!(parse_time("h", now).is_err());
        assert!(parse_time("", now).is_err());
    }
}
