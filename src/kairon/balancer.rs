// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! DRS-style balancer: how loaded each node is, how uneven the cluster is, and which Machine
//! moves would even it out without overloading the target. Pure logic over a snapshot; the
//! handler (`api/handlers/balancer.rs`) collects the snapshot and carries a move out through the
//! existing migration path.
//!
//! Load is measured against what a node can hold. Memory is always the sum of the Machines'
//! memory sizes against the node's allocatable memory. CPU is the sum of the Machines' vCPUs
//! against allocatable CPU, unless live utilisation is known for a Machine (Prometheus,
//! `finops::utilisation`), in which case its measured cores stand in for its vCPUs. A node's load
//! is the larger of its CPU and memory ratio, and the imbalance score is the standard deviation
//! of the loads of the nodes that may take part, in percentage points.
//!
//! The honest limits: logic is verified with fixtures, not on a multi-node cluster; the live CPU
//! figure is an average since the Machine started, so it reacts slowly.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A target keeps both ratios at or below this after receiving a Machine.
pub const OVERLOAD: f64 = 0.85;
/// A move must improve the score by at least this many percentage points.
pub const MIN_GAIN: f64 = 0.5;
/// Suggestions per report: a short chain of moves, not a full re-plan.
pub const MAX_SUGGESTIONS: usize = 10;
/// Namespaces the balancer never touches, whatever the settings say.
pub const ALWAYS_EXCLUDED_NAMESPACES: [&str; 2] = ["kube-system", "veyron-system"];
/// Shown with every report, in the API, CLI and console.
pub const VERIFICATION: &str = "Logic verified with fixtures, not on a multi-node cluster.";

/// Labels or annotations that keep a Machine where it is.
pub const PROTECT_KEYS: [&str; 2] = ["veyron.io/protected", "veyron.io/do-not-move"];
/// Labels or annotations that mark a lease (the Machine is meant to go away; do not shuffle it).
pub const LEASE_KEYS: [&str; 2] = ["veyron.io/lease", "veyron.io/expires-at"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Off,
    Suggest,
    Auto,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "off" => Some(Mode::Off),
            "suggest" => Some(Mode::Suggest),
            "auto" => Some(Mode::Auto),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    /// Imbalance score (standard deviation of node load, percentage points) at which moves are suggested.
    pub threshold: f64,
    pub cooldown_minutes: u32,
    pub max_moves_per_hour: u32,
    pub excluded_namespaces: Vec<String>,
    /// `key` or `key=value`; a Machine carrying one is never moved.
    pub excluded_labels: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::Off,
            threshold: 15.0,
            cooldown_minutes: 30,
            max_moves_per_hour: 2,
            excluded_namespaces: Vec::new(),
            excluded_labels: Vec::new(),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if !(1.0..=50.0).contains(&self.threshold) || !self.threshold.is_finite() {
            return Err("threshold must be between 1 and 50 (percentage points)".into());
        }
        if !(1..=1440).contains(&self.cooldown_minutes) {
            return Err("cooldown_minutes must be between 1 and 1440".into());
        }
        if !(1..=20).contains(&self.max_moves_per_hour) {
            return Err("max_moves_per_hour must be between 1 and 20".into());
        }
        for l in &self.excluded_labels {
            let key = l.split('=').next().unwrap_or("").trim();
            if key.is_empty() || key.len() > 253 || l.contains(char::is_whitespace) {
                return Err(format!(
                    "excluded label '{l}' must be 'key' or 'key=value' without spaces"
                ));
            }
        }
        for n in &self.excluded_namespaces {
            if n.trim().is_empty() || n.len() > 63 || n.contains(char::is_whitespace) {
                return Err(format!("excluded namespace '{n}' is not a namespace name"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct NodeIn {
    pub name: String,
    pub ready: bool,
    pub schedulable: bool,
    pub in_maintenance: bool,
    pub cpu_alloc: f64,
    pub mem_alloc_mib: u64,
}

impl NodeIn {
    pub fn eligible(&self) -> bool {
        self.ready
            && self.schedulable
            && !self.in_maintenance
            && self.cpu_alloc > 0.0
            && self.mem_alloc_mib > 0
    }
}

/// What the handler learned about one Machine, before the engine judges it.
#[derive(Debug, Clone, Default)]
pub struct MachineFacts {
    pub namespace: String,
    pub name: String,
    pub node: String,
    pub running: bool,
    /// Counts toward the node's load (running, paused or migrating).
    pub up: bool,
    pub control_lost: bool,
    pub device_claims: bool,
    pub pinned: bool,
    pub local_storage: Vec<String>,
    pub in_flight: bool,
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
    pub vcpus: f64,
    pub mem_mib: u64,
    /// Measured cores (average), when a utilisation source knows this Machine.
    pub cpu_live: Option<f64>,
}

/// Why this Machine may not be moved by the balancer. Empty means it may.
pub fn blockers(m: &MachineFacts, s: &Settings) -> Vec<String> {
    let mut b = Vec::new();
    if !m.running {
        b.push("not running".to_string());
    }
    if m.control_lost {
        b.push("its control socket is lost; only a power cycle helps".into());
    }
    if m.device_claims {
        b.push("holds passthrough devices (cannot live-migrate)".into());
    }
    if !m.local_storage.is_empty() {
        b.push(format!(
            "uses node-local storage ({})",
            m.local_storage.join(", ")
        ));
    }
    if m.pinned {
        b.push("pinned to a node".into());
    }
    if m.in_flight {
        b.push("a migration is already running".into());
    }
    let has = |keys: &[&str]| {
        keys.iter().any(|k| {
            let present = |map: &BTreeMap<String, String>| {
                map.get(*k)
                    .is_some_and(|v| !v.eq_ignore_ascii_case("false"))
            };
            present(&m.labels) || present(&m.annotations)
        })
    };
    if has(&PROTECT_KEYS) {
        b.push("protected by label".into());
    }
    if has(&LEASE_KEYS) {
        b.push("has a lease".into());
    }
    if ALWAYS_EXCLUDED_NAMESPACES.contains(&m.namespace.as_str())
        || s.excluded_namespaces.iter().any(|n| n == &m.namespace)
    {
        b.push(format!("namespace {} is excluded", m.namespace));
    }
    for l in &s.excluded_labels {
        let (k, v) = match l.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (l.trim(), None),
        };
        let hit = |map: &BTreeMap<String, String>| match (map.get(k), v) {
            (Some(_), None) => true,
            (Some(have), Some(want)) => have == want,
            _ => false,
        };
        if hit(&m.labels) || hit(&m.annotations) {
            b.push(format!("excluded by label {l}"));
        }
    }
    b
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NodeLoadRow {
    pub name: String,
    pub eligible: bool,
    pub note: Option<String>,
    pub machines: usize,
    pub cpu_alloc: f64,
    pub cpu_used: f64,
    pub cpu_ratio: f64,
    pub mem_alloc_mib: u64,
    pub mem_requested_mib: u64,
    pub mem_ratio: f64,
    /// Percent: the larger of the CPU and memory ratio.
    pub load: f64,
    /// `live` when every counted Machine had measured CPU, `mixed`, or `requested`.
    pub cpu_basis: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Safety {
    pub verdict: &'static str,
    pub checks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Suggestion {
    pub id: String,
    pub vm: String,
    pub namespace: String,
    pub name: String,
    pub from: String,
    pub to: String,
    pub reason: String,
    pub score_before: f64,
    pub score_after: f64,
    pub expected_improvement: f64,
    pub from_load_after: f64,
    pub to_load_after: f64,
    pub safety: Safety,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Skipped {
    pub vm: String,
    pub node: String,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    /// `no-nodes`, `one-node`, `balanced` or `imbalanced`.
    pub state: &'static str,
    pub message: String,
    pub score: f64,
    pub threshold: f64,
    pub nodes: Vec<NodeLoadRow>,
    pub suggestions: Vec<Suggestion>,
    /// Running Machines the balancer will not move, and why.
    pub skipped: Vec<Skipped>,
    pub verification: &'static str,
}

/// Standard deviation, in the same unit as the input (percentage points).
pub fn score(loads: &[f64]) -> f64 {
    if loads.len() < 2 {
        return 0.0;
    }
    let mean = loads.iter().sum::<f64>() / loads.len() as f64;
    let var = loads.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / loads.len() as f64;
    var.sqrt()
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Stable id for a move, so the apply route can find it again.
pub fn move_id(vm: &str, from: &str, to: &str) -> String {
    let digest = Sha256::digest(format!("{vm}|{from}|{to}").as_bytes());
    hex::encode(&digest[..6])
}

#[derive(Clone)]
struct Sim {
    cpu_alloc: f64,
    mem_alloc: f64,
    cpu: f64,
    mem: f64,
}

impl Sim {
    fn cpu_ratio(&self) -> f64 {
        self.cpu / self.cpu_alloc
    }
    fn mem_ratio(&self) -> f64 {
        self.mem / self.mem_alloc
    }
    fn load(&self) -> f64 {
        self.cpu_ratio().max(self.mem_ratio()) * 100.0
    }
}

fn cpu_of(m: &MachineFacts) -> f64 {
    m.cpu_live.unwrap_or(m.vcpus)
}

pub fn assess(nodes: &[NodeIn], machines: &[MachineFacts], s: &Settings) -> Report {
    let mut sims: BTreeMap<&str, Sim> = BTreeMap::new();
    let mut rows = Vec::new();
    for n in nodes {
        let mine: Vec<&MachineFacts> = machines
            .iter()
            .filter(|m| m.node == n.name && m.up)
            .collect();
        let cpu: f64 = mine.iter().map(|m| cpu_of(m)).sum();
        let mem: u64 = mine.iter().map(|m| m.mem_mib).sum();
        let live = mine.iter().filter(|m| m.cpu_live.is_some()).count();
        let sim = Sim {
            cpu_alloc: n.cpu_alloc.max(f64::MIN_POSITIVE),
            mem_alloc: (n.mem_alloc_mib.max(1)) as f64,
            cpu,
            mem: mem as f64,
        };
        let note = if !n.ready {
            Some("not ready".to_string())
        } else if !n.schedulable {
            Some("cordoned".to_string())
        } else if n.in_maintenance {
            Some("in maintenance".to_string())
        } else if n.cpu_alloc <= 0.0 || n.mem_alloc_mib == 0 {
            Some("allocatable CPU or memory unknown".to_string())
        } else {
            None
        };
        rows.push(NodeLoadRow {
            name: n.name.clone(),
            eligible: n.eligible(),
            note,
            machines: mine.len(),
            cpu_alloc: n.cpu_alloc,
            cpu_used: round1(cpu),
            cpu_ratio: round1(sim.cpu_ratio() * 100.0),
            mem_alloc_mib: n.mem_alloc_mib,
            mem_requested_mib: mem,
            mem_ratio: round1(sim.mem_ratio() * 100.0),
            load: round1(sim.load()),
            cpu_basis: if mine.is_empty() || live == 0 {
                "requested"
            } else if live == mine.len() {
                "live"
            } else {
                "mixed"
            },
        });
        if n.eligible() {
            sims.insert(n.name.as_str(), sim);
        }
    }

    let mut report = Report {
        state: "balanced",
        message: String::new(),
        score: 0.0,
        threshold: s.threshold,
        nodes: rows,
        suggestions: Vec::new(),
        skipped: Vec::new(),
        verification: VERIFICATION,
    };
    if nodes.is_empty() {
        report.state = "no-nodes";
        report.message = "No nodes found: nothing to balance.".into();
        return report;
    }
    if sims.len() < 2 {
        report.state = "one-node";
        report.message = if nodes.len() < 2 {
            "One node: nothing to balance.".into()
        } else {
            format!(
                "Only {} node can take part (the others are not ready, cordoned or in maintenance): nothing to balance.",
                sims.len()
            )
        };
        return report;
    }

    let loads = |sims: &BTreeMap<&str, Sim>| sims.values().map(Sim::load).collect::<Vec<_>>();
    let mut current = score(&loads(&sims));
    report.score = round1(current);

    // Judge every up Machine on a participating node once; the same list explains the skips.
    let mut movable: Vec<&MachineFacts> = Vec::new();
    for m in machines
        .iter()
        .filter(|m| m.up && sims.contains_key(m.node.as_str()))
    {
        let b = blockers(m, s);
        if b.is_empty() {
            movable.push(m);
        } else {
            report.skipped.push(Skipped {
                vm: format!("{}/{}", m.namespace, m.name),
                node: m.node.clone(),
                reasons: b,
            });
        }
    }

    if current < s.threshold {
        report.message = format!(
            "Balanced: score {:.1} is below the threshold {:.1}.",
            current, s.threshold
        );
        return report;
    }
    report.state = "imbalanced";

    let mut at: BTreeMap<String, String> = movable
        .iter()
        .map(|m| (format!("{}/{}", m.namespace, m.name), m.node.clone()))
        .collect();
    let mut done: BTreeSet<String> = BTreeSet::new();
    while report.suggestions.len() < MAX_SUGGESTIONS && current >= s.threshold {
        let mut best: Option<(f64, &MachineFacts, String, Sim, Sim)> = None;
        for m in &movable {
            let key = format!("{}/{}", m.namespace, m.name);
            if done.contains(&key) {
                continue;
            }
            let from = at[&key].clone();
            let (cpu, mem) = (cpu_of(m), m.mem_mib as f64);
            for to in sims.keys().filter(|t| **t != from) {
                let (src, dst) = (&sims[from.as_str()], &sims[*to]);
                let mut dst2 = dst.clone();
                dst2.cpu += cpu;
                dst2.mem += mem;
                // Never make the target overloaded.
                if dst2.cpu_ratio() > OVERLOAD || dst2.mem_ratio() > OVERLOAD {
                    continue;
                }
                let mut src2 = src.clone();
                src2.cpu -= cpu;
                src2.mem -= mem;
                let mut all: Vec<f64> = sims
                    .iter()
                    .filter(|(k, _)| **k != from.as_str() && **k != *to)
                    .map(|(_, v)| v.load())
                    .collect();
                all.push(src2.load());
                all.push(dst2.load());
                let gain = current - score(&all);
                if gain >= MIN_GAIN && best.as_ref().is_none_or(|b| gain > b.0) {
                    best = Some((gain, m, (*to).to_string(), src2, dst2));
                }
            }
        }
        let Some((gain, m, to, src2, dst2)) = best else {
            break;
        };
        let key = format!("{}/{}", m.namespace, m.name);
        let from = at[&key].clone();
        let (from_before, to_before) = (sims[from.as_str()].load(), sims[to.as_str()].load());
        sims.insert(sims.get_key_value(from.as_str()).unwrap().0, src2.clone());
        sims.insert(sims.get_key_value(to.as_str()).unwrap().0, dst2.clone());
        let after = current - gain;
        report.suggestions.push(Suggestion {
            id: move_id(&key, &from, &to),
            vm: key.clone(),
            namespace: m.namespace.clone(),
            name: m.name.clone(),
            from: from.clone(),
            to: to.clone(),
            reason: format!(
                "{from} is at {:.0}% load and {to} at {:.0}%; moving {} ({:.1} CPU, {} MiB) evens them to {:.0}% and {:.0}%",
                from_before,
                to_before,
                m.name,
                cpu_of(m),
                m.mem_mib,
                src2.load(),
                dst2.load()
            ),
            score_before: round1(current),
            score_after: round1(after),
            expected_improvement: round1(gain),
            from_load_after: round1(src2.load()),
            to_load_after: round1(dst2.load()),
            safety: Safety {
                verdict: "safe",
                checks: vec![
                    "running, controllable".into(),
                    "no passthrough devices".into(),
                    "no node-local storage".into(),
                    "not pinned, leased, protected or excluded".into(),
                    format!(
                        "target stays at or below {:.0}% CPU and memory",
                        OVERLOAD * 100.0
                    ),
                ],
            },
        });
        at.insert(key.clone(), to);
        done.insert(key);
        current = after;
    }
    report.message = if report.suggestions.is_empty() {
        format!(
            "Score {:.1} is at or above the threshold {:.1}, but no move improves it safely.",
            report.score, s.threshold
        )
    } else {
        format!(
            "Score {:.1} is at or above the threshold {:.1}: {} move(s) suggested, expected score {:.1}.",
            report.score,
            s.threshold,
            report.suggestions.len(),
            current
        )
    };
    report
}

// ── Rate limits for the automatic mode ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MoveRecord {
    pub at: String,
    pub vm: String,
    pub from: String,
    pub to: String,
    /// `manual` or `auto`.
    pub source: String,
    pub migration: Option<String>,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    pub namespace: String,
    pub migration: String,
    pub vm: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Halted {
    pub at: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct State {
    pub moves: Vec<MoveRecord>,
    pub pending: Option<Pending>,
    pub halted: Option<Halted>,
}

const KEEP_MOVES: usize = 50;

impl State {
    pub fn record(&mut self, m: MoveRecord) {
        self.moves.push(m);
        let extra = self.moves.len().saturating_sub(KEEP_MOVES);
        self.moves.drain(..extra);
    }

    fn times(&self) -> impl Iterator<Item = chrono::DateTime<chrono::Utc>> + '_ {
        self.moves
            .iter()
            .filter_map(|m| chrono::DateTime::parse_from_rfc3339(&m.at).ok())
            .map(|t| t.with_timezone(&chrono::Utc))
    }

    pub fn moves_last_hour(&self, now: chrono::DateTime<chrono::Utc>) -> usize {
        self.times()
            .filter(|t| now - *t < chrono::Duration::hours(1))
            .count()
    }

    /// Seconds until the cooldown ends, 0 when it has.
    pub fn cooldown_remaining(&self, s: &Settings, now: chrono::DateTime<chrono::Utc>) -> i64 {
        let Some(last) = self.times().max() else {
            return 0;
        };
        let end = last + chrono::Duration::minutes(s.cooldown_minutes as i64);
        (end - now).num_seconds().max(0)
    }
}

/// May the automatic mode start a move now? `Err` says why not.
pub fn gate(s: &Settings, st: &State, now: chrono::DateTime<chrono::Utc>) -> Result<(), String> {
    if s.mode != Mode::Auto {
        return Err("mode is not auto".into());
    }
    if let Some(h) = &st.halted {
        return Err(format!(
            "stopped after a failure ({}); resume it from settings",
            h.reason
        ));
    }
    if st.pending.is_some() {
        return Err("the previous move has not finished".into());
    }
    let wait = st.cooldown_remaining(s, now);
    if wait > 0 {
        return Err(format!("cooling down for {wait}s"));
    }
    if st.moves_last_hour(now) >= s.max_moves_per_hour as usize {
        return Err(format!(
            "already {} move(s) in the last hour (limit {})",
            st.moves_last_hour(now),
            s.max_moves_per_hour
        ));
    }
    Ok(())
}

/// Heuristic for a PVC that cannot follow a Machine to another node.
pub fn is_local_class(storage_class: Option<&str>, selected_node: bool) -> bool {
    let c = storage_class.unwrap_or("").to_ascii_lowercase();
    selected_node || c.contains("local") || c.contains("hostpath") || c.contains("host-path")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, cpu: f64, mem: u64) -> NodeIn {
        NodeIn {
            name: name.into(),
            ready: true,
            schedulable: true,
            in_maintenance: false,
            cpu_alloc: cpu,
            mem_alloc_mib: mem,
        }
    }

    fn vm(name: &str, node: &str, vcpus: f64, mem: u64) -> MachineFacts {
        MachineFacts {
            namespace: "apps".into(),
            name: name.into(),
            node: node.into(),
            running: true,
            up: true,
            vcpus,
            mem_mib: mem,
            ..Default::default()
        }
    }

    fn settings() -> Settings {
        Settings {
            mode: Mode::Suggest,
            ..Default::default()
        }
    }

    #[test]
    fn one_node_has_nothing_to_balance() {
        let r = assess(
            &[node("n1", 8.0, 16384)],
            &[vm("a", "n1", 4.0, 8192)],
            &settings(),
        );
        assert_eq!(r.state, "one-node");
        assert!(r.suggestions.is_empty());
        assert!(r.message.contains("One node: nothing to balance"));
    }

    #[test]
    fn cordoned_peer_does_not_count() {
        let mut n2 = node("n2", 8.0, 16384);
        n2.schedulable = false;
        let r = assess(&[node("n1", 8.0, 16384), n2], &[], &settings());
        assert_eq!(r.state, "one-node");
        assert_eq!(r.nodes[1].note.as_deref(), Some("cordoned"));
    }

    #[test]
    fn uneven_nodes_get_ranked_moves_that_lower_the_score() {
        let nodes = [node("n1", 16.0, 32768), node("n2", 16.0, 32768)];
        let vms = [
            vm("a", "n1", 4.0, 8192),
            vm("b", "n1", 4.0, 8192),
            vm("c", "n1", 2.0, 4096),
            vm("d", "n2", 1.0, 1024),
        ];
        let r = assess(&nodes, &vms, &settings());
        assert_eq!(r.state, "imbalanced");
        assert!(!r.suggestions.is_empty());
        let first = &r.suggestions[0];
        assert_eq!((first.from.as_str(), first.to.as_str()), ("n1", "n2"));
        assert!(first.score_after < first.score_before);
        assert!(first.expected_improvement >= MIN_GAIN);
        let mut prev = f64::MAX;
        for s in &r.suggestions {
            assert!(s.score_before <= prev + 1e-9);
            prev = s.score_after;
            assert_eq!(s.safety.verdict, "safe");
        }
        assert!(r.suggestions.last().unwrap().score_after < r.score);
    }

    #[test]
    fn balanced_cluster_gets_no_suggestions() {
        let nodes = [node("n1", 16.0, 32768), node("n2", 16.0, 32768)];
        let vms = [vm("a", "n1", 4.0, 8192), vm("b", "n2", 4.0, 8192)];
        let r = assess(&nodes, &vms, &settings());
        assert_eq!(r.state, "balanced");
        assert!(r.suggestions.is_empty());
    }

    #[test]
    fn never_overloads_the_target() {
        // n2 already holds 80% of memory; the only candidate would take it past 85%.
        let nodes = [node("n1", 16.0, 10000), node("n2", 16.0, 10000)];
        let vms = [
            vm("big", "n1", 2.0, 9000),
            vm("x", "n1", 2.0, 500),
            vm("y", "n2", 1.0, 8000),
        ];
        let mut s = settings();
        s.threshold = 1.0;
        let r = assess(&nodes, &vms, &s);
        for sug in &r.suggestions {
            assert!(sug.to_load_after <= OVERLOAD * 100.0 + 0.05, "{sug:?}");
            assert_ne!(sug.name, "big");
        }
    }

    #[test]
    fn unsafe_machines_are_skipped_with_reasons() {
        let nodes = [node("n1", 16.0, 32768), node("n2", 16.0, 32768)];
        let mut gpu = vm("gpu", "n1", 4.0, 8192);
        gpu.device_claims = true;
        let mut local = vm("local", "n1", 4.0, 8192);
        local.local_storage = vec!["data-local".into()];
        let mut pinned = vm("pinned", "n1", 4.0, 8192);
        pinned.pinned = true;
        let mut leased = vm("leased", "n1", 4.0, 8192);
        leased
            .annotations
            .insert("veyron.io/expires-at".into(), "2027-01-01T00:00:00Z".into());
        let mut prot = vm("prot", "n1", 4.0, 8192);
        prot.labels
            .insert("veyron.io/protected".into(), "true".into());
        let mut s = settings();
        s.excluded_labels = vec!["tier=db".into()];
        let mut db = vm("db", "n1", 4.0, 8192);
        db.labels.insert("tier".into(), "db".into());
        let r = assess(&nodes, &[gpu, local, pinned, leased, prot, db], &s);
        assert!(r.suggestions.is_empty());
        assert_eq!(r.skipped.len(), 6);
        let why = |n: &str| {
            r.skipped
                .iter()
                .find(|s| s.vm == format!("apps/{n}"))
                .unwrap()
                .reasons
                .join(";")
        };
        assert!(why("gpu").contains("passthrough"));
        assert!(why("local").contains("node-local"));
        assert!(why("pinned").contains("pinned"));
        assert!(why("leased").contains("lease"));
        assert!(why("prot").contains("protected"));
        assert!(why("db").contains("tier=db"));
    }

    #[test]
    fn excluded_namespaces_and_system_namespaces_are_left_alone() {
        let mut m = vm("a", "n1", 1.0, 1);
        let mut s = settings();
        s.excluded_namespaces = vec!["apps".into()];
        assert!(blockers(&m, &s)[0].contains("excluded"));
        m.namespace = "kube-system".into();
        assert!(blockers(&m, &settings())[0].contains("excluded"));
        m.namespace = "ok".into();
        assert!(blockers(&m, &settings()).is_empty());
        m.in_flight = true;
        m.running = false;
        assert_eq!(blockers(&m, &settings()).len(), 2);
    }

    #[test]
    fn live_cpu_replaces_vcpus_when_known() {
        let nodes = [node("n1", 8.0, 65536), node("n2", 8.0, 65536)];
        let mut a = vm("a", "n1", 8.0, 1024);
        a.cpu_live = Some(0.5);
        let r = assess(&nodes, &[a], &settings());
        assert_eq!(r.nodes[0].cpu_basis, "live");
        assert_eq!(r.nodes[0].cpu_used, 0.5);
        assert_eq!(r.nodes[1].cpu_basis, "requested");
        assert_eq!(r.state, "balanced");
    }

    #[test]
    fn ids_are_stable_and_distinct() {
        assert_eq!(move_id("a/b", "n1", "n2"), move_id("a/b", "n1", "n2"));
        assert_ne!(move_id("a/b", "n1", "n2"), move_id("a/b", "n2", "n1"));
    }

    #[test]
    fn settings_are_validated() {
        assert!(Settings::default().validate().is_ok());
        let bad = |s: Settings| assert!(s.validate().is_err(), "{s:?}");
        bad(Settings {
            threshold: 0.0,
            ..Default::default()
        });
        bad(Settings {
            cooldown_minutes: 0,
            ..Default::default()
        });
        bad(Settings {
            max_moves_per_hour: 99,
            ..Default::default()
        });
        bad(Settings {
            excluded_labels: vec!["a b".into()],
            ..Default::default()
        });
        assert_eq!(Mode::parse("auto"), Some(Mode::Auto));
        assert_eq!(Mode::parse("x"), None);
    }

    fn at(minutes_ago: i64, now: chrono::DateTime<chrono::Utc>) -> MoveRecord {
        MoveRecord {
            at: (now - chrono::Duration::minutes(minutes_ago)).to_rfc3339(),
            vm: "apps/a".into(),
            from: "n1".into(),
            to: "n2".into(),
            source: "auto".into(),
            migration: None,
            id: "x".into(),
        }
    }

    #[test]
    fn gate_enforces_mode_cooldown_hourly_cap_pending_and_halt() {
        let now = chrono::Utc::now();
        let mut s = Settings {
            mode: Mode::Auto,
            cooldown_minutes: 10,
            max_moves_per_hour: 2,
            ..Default::default()
        };
        let mut st = State::default();
        assert!(gate(&s, &st, now).is_ok());
        s.mode = Mode::Suggest;
        assert!(gate(&s, &st, now).is_err());
        s.mode = Mode::Auto;

        st.record(at(5, now));
        assert!(gate(&s, &st, now).unwrap_err().contains("cooling"));
        st.moves.clear();
        st.record(at(40, now));
        st.record(at(20, now));
        assert!(gate(&s, &st, now).unwrap_err().contains("last hour"));
        st.moves.clear();
        st.record(at(11, now));
        assert!(gate(&s, &st, now).is_ok());

        st.pending = Some(Pending {
            namespace: "apps".into(),
            migration: "m".into(),
            vm: "apps/a".into(),
        });
        assert!(gate(&s, &st, now).unwrap_err().contains("not finished"));
        st.pending = None;
        st.halted = Some(Halted {
            at: now.to_rfc3339(),
            reason: "boom".into(),
        });
        assert!(gate(&s, &st, now).unwrap_err().contains("boom"));
    }

    #[test]
    fn history_is_capped() {
        let now = chrono::Utc::now();
        let mut st = State::default();
        for _ in 0..80 {
            st.record(at(1, now));
        }
        assert_eq!(st.moves.len(), 50);
    }

    #[test]
    fn local_storage_heuristic() {
        assert!(is_local_class(Some("local-path"), false));
        assert!(is_local_class(Some("openebs-hostpath"), false));
        assert!(is_local_class(Some("fast"), true));
        assert!(!is_local_class(Some("ceph-rbd"), false));
        assert!(!is_local_class(None, false));
    }
}
