// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! VM autoscaler: policies, the decision engine and (with the `web` feature) the storage and
//! the worker.
//!
//! A policy targets a Kairon `MachineSet` (replicas move between a minimum and a maximum) or one
//! `Machine` (CPU and memory are hot-added up to bounds). Signals are the CPU and memory
//! utilisation Prometheus reports for the target's Machines (`finops::utilisation`); with no
//! source the engine says so and does nothing on signals. Schedule windows raise the floor (or
//! lower the ceiling) at set hours and need no metrics.
//!
//! This replaces the earlier unwired in-memory module, which simulated KubeVirt VMs and carried
//! made-up cost constants. Nothing here invents a number: every figure in a [`Decision`] comes
//! from the cluster or from the source named in it.
//!
//! The engine ([`decide`]) is pure so it is tested without a cluster.

use chrono::{DateTime, Datelike, NaiveTime, Timelike, Utc, Weekday};
use serde::{Deserialize, Serialize};

use crate::finops::utilisation::MachineUsage;
use crate::kairon::resize::{self as rz, ResizeMode};
use crate::kairon::{MachineResources, parse_cpu, parse_quantity_bytes};

#[cfg(feature = "web")]
pub mod store;
#[cfg(feature = "web")]
pub mod worker;

/// Samples every member needs before a scale-down is allowed.
pub const MIN_SAMPLES_FOR_DOWN: u64 = 5;
pub const MAX_REPLICAS: u32 = 200;
pub const MAX_VCPUS: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Records what it would do; changes nothing.
    #[default]
    DryRun,
    Enforce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetKind {
    MachineSet,
    Machine,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub kind: TargetKind,
    pub namespace: String,
    pub name: String,
}

/// Utilisation, in percent of what the Machine has been given, that moves the target.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Threshold {
    /// Grow when the target's utilisation is above this.
    pub up_above: f64,
    /// Shrink (MachineSet only) when every configured signal is below its value.
    pub down_below: f64,
}

/// A recurring UTC window that raises the replica floor and/or lowers the ceiling of a MachineSet.
/// `days` empty means every day. If `end` is before `start` the window runs past midnight and
/// belongs to the day it starts on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub name: String,
    #[serde(default)]
    pub days: Vec<String>,
    pub start: String,
    pub end: String,
    #[serde(default)]
    pub min_replicas: Option<u32>,
    #[serde(default)]
    pub max_replicas: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub name: String,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub paused: bool,
    pub target: Target,
    /// MachineSet bounds.
    #[serde(default)]
    pub min_replicas: Option<u32>,
    #[serde(default)]
    pub max_replicas: Option<u32>,
    /// Machine bounds (the autoscaler only grows a Machine, never past these).
    #[serde(default)]
    pub max_cpus: Option<u32>,
    #[serde(default)]
    pub max_memory: Option<String>,
    #[serde(default)]
    pub cpu: Option<Threshold>,
    #[serde(default)]
    pub memory: Option<Threshold>,
    /// Hours of Prometheus history the utilisation is averaged over.
    #[serde(default = "d_window")]
    pub window_hours: u32,
    #[serde(default = "d_cooldown")]
    pub cooldown_secs: u64,
    /// Replicas per action (MachineSet) or vCPUs per action (Machine).
    #[serde(default = "d_step")]
    pub max_step: u32,
    /// Memory added per action on a Machine.
    #[serde(default = "d_mem_step")]
    pub memory_step: String,
    #[serde(default)]
    pub schedule: Vec<Window>,
    #[serde(default)]
    pub created_at: String,
}

fn d_window() -> u32 {
    1
}
fn d_cooldown() -> u64 {
    300
}
fn d_step() -> u32 {
    1
}
fn d_mem_step() -> String {
    "1Gi".into()
}

pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 40
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !n.starts_with('-')
        && !n.ends_with('-')
}

fn parse_hhmm(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

fn parse_day(s: &str) -> Option<Weekday> {
    match s.trim().to_ascii_lowercase().as_str() {
        "mon" => Some(Weekday::Mon),
        "tue" => Some(Weekday::Tue),
        "wed" => Some(Weekday::Wed),
        "thu" => Some(Weekday::Thu),
        "fri" => Some(Weekday::Fri),
        "sat" => Some(Weekday::Sat),
        "sun" => Some(Weekday::Sun),
        _ => None,
    }
}

impl Window {
    fn valid(&self) -> Result<(), String> {
        if !valid_name(&self.name) {
            return Err(format!(
                "schedule window name '{}' must be lowercase letters, digits and '-'",
                self.name
            ));
        }
        let (Some(s), Some(e)) = (parse_hhmm(&self.start), parse_hhmm(&self.end)) else {
            return Err(format!(
                "window '{}': start and end must be HH:MM (UTC)",
                self.name
            ));
        };
        if s == e {
            return Err(format!(
                "window '{}': start and end are the same",
                self.name
            ));
        }
        if let Some(d) = self.days.iter().find(|d| parse_day(d).is_none()) {
            return Err(format!(
                "window '{}': unknown day '{d}' (mon, tue, wed, thu, fri, sat, sun)",
                self.name
            ));
        }
        if self.min_replicas.is_none() && self.max_replicas.is_none() {
            return Err(format!(
                "window '{}' needs min_replicas (a floor) and/or max_replicas (a ceiling)",
                self.name
            ));
        }
        if let (Some(a), Some(b)) = (self.min_replicas, self.max_replicas)
            && a > b
        {
            return Err(format!(
                "window '{}': min_replicas {a} is above max_replicas {b}",
                self.name
            ));
        }
        Ok(())
    }

    pub fn active_at(&self, now: DateTime<Utc>) -> bool {
        let (Some(s), Some(e)) = (parse_hhmm(&self.start), parse_hhmm(&self.end)) else {
            return false;
        };
        let t = now.time().with_nanosecond(0).unwrap_or(now.time());
        let on = |day: Weekday| {
            self.days.is_empty() || self.days.iter().any(|d| parse_day(d) == Some(day))
        };
        if s < e {
            on(now.weekday()) && t >= s && t < e
        } else {
            // Past midnight: the evening part belongs to today, the morning part to yesterday.
            (on(now.weekday()) && t >= s) || (on(now.weekday().pred()) && t < e)
        }
    }
}

impl Policy {
    /// Everything that needs no cluster. The API also checks the target exists.
    pub fn validate(&self) -> Result<(), String> {
        if !valid_name(&self.name) {
            return Err(format!(
                "invalid policy name '{}': use 1-40 lowercase letters, digits and '-' (not at the ends)",
                self.name
            ));
        }
        if !rz::valid_dns_label(&self.target.namespace) || !rz::valid_dns_label(&self.target.name) {
            return Err("target namespace and name must be DNS labels".into());
        }
        if self.window_hours == 0 || self.window_hours > 168 {
            return Err("window_hours must be between 1 and 168".into());
        }
        if self.max_step == 0 || self.max_step > 50 {
            return Err("max_step must be between 1 and 50".into());
        }
        if self.cooldown_secs > 86_400 {
            return Err("cooldown_secs must be at most 86400".into());
        }
        for (what, t) in [("cpu", &self.cpu), ("memory", &self.memory)] {
            if let Some(t) = t {
                let ok = |v: f64| v.is_finite() && (0.0..=100.0).contains(&v);
                if !ok(t.up_above) || !ok(t.down_below) {
                    return Err(format!("{what}: thresholds are percentages from 0 to 100"));
                }
                if t.down_below >= t.up_above {
                    return Err(format!(
                        "{what}: down_below ({}) must be lower than up_above ({})",
                        t.down_below, t.up_above
                    ));
                }
            }
        }
        match self.target.kind {
            TargetKind::MachineSet => {
                if self.max_cpus.is_some() || self.max_memory.is_some() {
                    return Err("max_cpus and max_memory are for a Machine target".into());
                }
                let (Some(min), Some(max)) = (self.min_replicas, self.max_replicas) else {
                    return Err("a MachineSet policy needs min_replicas and max_replicas".into());
                };
                if min > max || max > MAX_REPLICAS {
                    return Err(format!(
                        "replicas must satisfy min <= max <= {MAX_REPLICAS} (got {min}..{max})"
                    ));
                }
                if self.cpu.is_none() && self.memory.is_none() && self.schedule.is_empty() {
                    return Err(
                        "give at least one signal (cpu, memory) or a schedule window".into(),
                    );
                }
                for w in &self.schedule {
                    w.valid()?;
                    if w.min_replicas.is_some_and(|v| v > max) {
                        return Err(format!(
                            "window '{}': floor is above the policy maximum {max}",
                            w.name
                        ));
                    }
                }
            }
            TargetKind::Machine => {
                if self.min_replicas.is_some() || self.max_replicas.is_some() {
                    return Err("min_replicas and max_replicas are for a MachineSet target".into());
                }
                if !self.schedule.is_empty() {
                    return Err(
                        "schedule windows are for a MachineSet target: a Machine is only ever grown, \
                         never shrunk, so a window has nothing to switch off"
                            .into(),
                    );
                }
                if self.cpu.is_none() && self.memory.is_none() {
                    return Err("a Machine policy needs a cpu and/or memory signal".into());
                }
                if self.max_cpus.is_none() && self.max_memory.is_none() {
                    return Err("a Machine policy needs max_cpus and/or max_memory".into());
                }
                if self.max_cpus.is_some_and(|c| !(1..=MAX_VCPUS).contains(&c)) {
                    return Err(format!("max_cpus must be between 1 and {MAX_VCPUS}"));
                }
                for (what, v) in [
                    ("max_memory", self.max_memory.as_deref()),
                    ("memory_step", Some(self.memory_step.as_str())),
                ] {
                    if let Some(v) = v
                        && parse_quantity_bytes(v).is_none_or(|b| b < 128 << 20)
                    {
                        return Err(format!(
                            "{what} must be a quantity of at least 128Mi, e.g. 8Gi"
                        ));
                    }
                }
                if self.cpu.is_some() && self.max_cpus.is_none() {
                    return Err("a cpu signal needs max_cpus".into());
                }
                if self.memory.is_some() && self.max_memory.is_none() {
                    return Err("a memory signal needs max_memory".into());
                }
            }
        }
        Ok(())
    }
}

impl Policy {
    /// What the target must be like for this policy to work, refused at create time rather than
    /// at the first spike. `observed` comes from the cluster.
    pub fn check_target(&self, observed: &Observed) -> Result<(), String> {
        let Observed::Machine { resources, .. } = observed else {
            return Ok(());
        };
        let no_room = |what: &str| {
            format!(
                "this Machine was created without {what}, so Kairon cannot hot-add it; recreate \
                 it with a hot-add ceiling (maxCpu / maxMemory) or resize it by hand"
            )
        };
        if self.cpu.is_some() {
            let Some(max) = resources.max_cpu.as_deref().map(parse_cpu) else {
                return Err(no_room("maxCpu"));
            };
            if let Some(c) = self.max_cpus.filter(|c| *c > max) {
                return Err(format!("max_cpus {c} is above the Machine's maxCpu {max}"));
            }
        }
        if self.memory.is_some() {
            let Some(max) = resources
                .max_memory
                .as_deref()
                .and_then(parse_quantity_bytes)
            else {
                return Err(no_room("maxMemory"));
            };
            if let Some(m) = self
                .max_memory
                .as_deref()
                .filter(|m| parse_quantity_bytes(m).is_some_and(|b| b > max))
            {
                return Err(format!(
                    "max_memory {m} is above the Machine's maxMemory {}",
                    resources.max_memory.as_deref().unwrap_or("")
                ));
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ inputs to a decision

/// One Machine of the target, as the cluster has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub name: String,
    pub cpus: u32,
    pub memory_bytes: u64,
}

/// What the cluster says about the target right now.
#[derive(Debug, Clone, PartialEq)]
pub enum Observed {
    Set {
        replicas: u32,
        members: Vec<Member>,
    },
    Machine {
        resources: MachineResources,
        running: bool,
        member: Member,
    },
}

/// Measured utilisation of the target, with how much data stands behind it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Utilisation {
    /// Percent of the vCPUs the Machines were given, averaged over Machines and the window.
    pub cpu_percent: Option<f64>,
    pub memory_percent: Option<f64>,
    pub machines: usize,
    pub machines_with_cpu: usize,
    pub machines_with_memory: usize,
    /// The fewest samples any Machine with data had in the window.
    pub min_samples: u64,
    pub source: String,
    pub window_hours: u32,
}

pub enum Metrics {
    Unavailable(String),
    Available(Utilisation),
}

/// Join Prometheus rows to the target's Machines. CPU is percent of one core, so it is divided
/// by the vCPUs the Machine has; memory is the host memory held for the Machine over what it was
/// given (which over-states need: see `finops::utilisation`).
pub fn utilisation(
    namespace: &str,
    members: &[Member],
    usage: &[MachineUsage],
    source: &str,
    window_hours: u32,
) -> Utilisation {
    let (mut cpu, mut mem) = (Vec::new(), Vec::new());
    let mut min_samples = u64::MAX;
    for m in members {
        let Some(u) = usage
            .iter()
            .find(|u| u.namespace == namespace && u.machine == m.name)
        else {
            continue;
        };
        let mut had = false;
        if let (Some(c), true) = (u.cpu_avg_percent, m.cpus > 0) {
            cpu.push(c / f64::from(m.cpus));
            had = true;
        }
        if let (Some(b), true) = (u.memory_avg_bytes, m.memory_bytes > 0) {
            mem.push(b / m.memory_bytes as f64 * 100.0);
            had = true;
        }
        if had {
            min_samples = min_samples.min(u.samples);
        }
    }
    let avg = |v: &[f64]| (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
    Utilisation {
        cpu_percent: avg(&cpu),
        memory_percent: avg(&mem),
        machines: members.len(),
        machines_with_cpu: cpu.len(),
        machines_with_memory: mem.len(),
        min_samples: if min_samples == u64::MAX {
            0
        } else {
            min_samples
        },
        source: source.to_string(),
        window_hours,
    }
}

// ------------------------------------------------------------------ the decision

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    None,
    Scale {
        from: u32,
        to: u32,
    },
    Resize {
        from_cpus: u32,
        to_cpus: u32,
        from_memory: String,
        to_memory: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    NoMetrics,
    InsufficientData,
    Cooldown,
    Unsupported,
    InvalidBounds,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub kind: BlockKind,
    pub message: String,
}

/// The numbers a decision was made from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inputs {
    pub current_replicas: Option<u32>,
    pub current_cpus: Option<u32>,
    pub current_memory: Option<String>,
    pub utilisation: Option<Utilisation>,
    pub cpu_thresholds: Option<Threshold>,
    pub memory_thresholds: Option<Threshold>,
    pub effective_min: Option<u32>,
    pub effective_max: Option<u32>,
    pub active_windows: Vec<String>,
    pub last_action_at: Option<String>,
    pub cooldown_remaining_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub policy: String,
    pub mode: Mode,
    pub at: String,
    pub action: Action,
    pub reason: String,
    pub blocked: Option<Block>,
    pub inputs: Inputs,
}

fn mi(bytes: u64) -> String {
    format!("{}Mi", bytes.div_ceil(1 << 20))
}

fn pct(v: Option<f64>) -> String {
    v.map_or("no data".into(), |v| format!("{v:.1}%"))
}

/// What to do now. `last_applied` is when the autoscaler last changed this target (cooldown).
pub fn decide(
    policy: &Policy,
    observed: &Observed,
    metrics: &Metrics,
    now: DateTime<Utc>,
    last_applied: Option<DateTime<Utc>>,
) -> Decision {
    let cooldown_left = last_applied
        .map(|t| (policy.cooldown_secs as i64 - (now - t).num_seconds()).max(0) as u64)
        .unwrap_or(0);
    let util = match metrics {
        Metrics::Available(u) => Some(u.clone()),
        Metrics::Unavailable(_) => None,
    };
    let mut inputs = Inputs {
        current_replicas: None,
        current_cpus: None,
        current_memory: None,
        utilisation: util,
        cpu_thresholds: policy.cpu,
        memory_thresholds: policy.memory,
        effective_min: None,
        effective_max: None,
        active_windows: vec![],
        last_action_at: last_applied.map(|t| t.to_rfc3339()),
        cooldown_remaining_secs: cooldown_left,
    };
    let mk = |inputs: Inputs, action: Action, reason: String, blocked: Option<Block>| Decision {
        policy: policy.name.clone(),
        mode: policy.mode,
        at: now.to_rfc3339(),
        action,
        reason,
        blocked,
        inputs,
    };
    match observed {
        Observed::Set { replicas, .. } => decide_set(
            policy,
            *replicas,
            metrics,
            now,
            cooldown_left,
            &mut inputs,
            mk,
        ),
        Observed::Machine {
            resources, running, ..
        } => decide_machine(
            policy,
            resources,
            *running,
            metrics,
            cooldown_left,
            &mut inputs,
            mk,
        ),
    }
}

type Mk<'a> = dyn Fn(Inputs, Action, String, Option<Block>) -> Decision + 'a;

fn blocked(kind: BlockKind, message: impl Into<String>) -> Option<Block> {
    Some(Block {
        kind,
        message: message.into(),
    })
}

fn decide_set(
    p: &Policy,
    current: u32,
    metrics: &Metrics,
    now: DateTime<Utc>,
    cooldown_left: u64,
    inputs: &mut Inputs,
    mk: impl Fn(Inputs, Action, String, Option<Block>) -> Decision,
) -> Decision {
    let mk: &Mk = &mk;
    inputs.current_replicas = Some(current);
    let (pmin, pmax) = (p.min_replicas.unwrap_or(0), p.max_replicas.unwrap_or(0));
    let (mut lo, mut hi) = (pmin, pmax);
    for w in p.schedule.iter().filter(|w| w.active_at(now)) {
        inputs.active_windows.push(w.name.clone());
        if let Some(v) = w.min_replicas {
            lo = lo.max(v);
        }
        if let Some(v) = w.max_replicas {
            hi = hi.min(v);
        }
    }
    inputs.effective_min = Some(lo);
    inputs.effective_max = Some(hi);
    if lo > hi {
        return mk(
            inputs.clone(),
            Action::None,
            format!(
                "the active schedule windows ({}) give a floor of {lo} above a ceiling of {hi}",
                inputs.active_windows.join(", ")
            ),
            blocked(BlockKind::InvalidBounds, "schedule windows conflict"),
        );
    }
    // The schedule and the policy bounds hold regardless of signals and cooldown.
    if current < lo || current > hi {
        let to = current.clamp(lo, hi);
        let why = if inputs.active_windows.is_empty() {
            format!("{current} replicas is outside the policy bounds {pmin}..{pmax}")
        } else {
            format!(
                "schedule window {} sets the allowed range to {lo}..{hi}",
                inputs.active_windows.join(", ")
            )
        };
        return mk(
            inputs.clone(),
            Action::Scale { from: current, to },
            why,
            None,
        );
    }
    if p.cpu.is_none() && p.memory.is_none() {
        return mk(
            inputs.clone(),
            Action::None,
            format!("schedule-only policy; {current} replicas is inside {lo}..{hi}"),
            None,
        );
    }
    let u = match metrics {
        Metrics::Unavailable(why) => {
            return mk(
                inputs.clone(),
                Action::None,
                format!("no utilisation: {why}"),
                blocked(BlockKind::NoMetrics, why.clone()),
            );
        }
        Metrics::Available(u) => u,
    };
    if u.machines == 0 {
        return mk(
            inputs.clone(),
            Action::None,
            "the MachineSet has no Machines to measure".into(),
            blocked(BlockKind::InsufficientData, "no member Machines"),
        );
    }
    let cpu = p.cpu.map(|_| u.cpu_percent);
    let mem = p.memory.map(|_| u.memory_percent);
    let signals = format!(
        "cpu {} memory {} over {}h from {}",
        pct(u.cpu_percent),
        pct(u.memory_percent),
        u.window_hours,
        u.source
    );
    let over = |v: Option<Option<f64>>, t: Option<Threshold>| matches!((v, t), (Some(Some(v)), Some(t)) if v > t.up_above);
    let under = |v: Option<Option<f64>>, t: Option<Threshold>| match (v, t) {
        (Some(Some(v)), Some(t)) => v < t.down_below,
        (None, None) => true,
        _ => false,
    };
    let up = over(cpu, p.cpu) || over(mem, p.memory);
    let down = !up && under(cpu, p.cpu) && under(mem, p.memory);
    if !up && !down {
        let missing = [("cpu", cpu, p.cpu), ("memory", mem, p.memory)]
            .iter()
            .any(|(_, v, t)| t.is_some() && matches!(v, Some(None)));
        return mk(
            inputs.clone(),
            Action::None,
            if missing {
                format!("a configured signal has no data, so no scale-down ({signals})")
            } else {
                format!("utilisation is between the thresholds ({signals})")
            },
            None,
        );
    }
    if down
        && (u.machines_with_cpu < u.machines && p.cpu.is_some()
            || u.machines_with_memory < u.machines && p.memory.is_some()
            || u.min_samples < MIN_SAMPLES_FOR_DOWN)
    {
        return mk(
            inputs.clone(),
            Action::None,
            format!(
                "not enough data to scale down: {}/{} Machines have data, fewest samples {} (need {MIN_SAMPLES_FOR_DOWN}) ({signals})",
                u.machines_with_cpu.max(u.machines_with_memory),
                u.machines,
                u.min_samples
            ),
            blocked(
                BlockKind::InsufficientData,
                "too few samples to shrink safely",
            ),
        );
    }
    let to = if up {
        current.saturating_add(p.max_step).min(hi)
    } else {
        current.saturating_sub(p.max_step).max(lo)
    };
    if to == current {
        return mk(
            inputs.clone(),
            Action::None,
            format!(
                "wants to scale {} but {current} replicas is already at the {} of {lo}..{hi} ({signals})",
                if up { "up" } else { "down" },
                if up { "maximum" } else { "minimum" }
            ),
            None,
        );
    }
    if cooldown_left > 0 {
        return mk(
            inputs.clone(),
            Action::None,
            format!(
                "would scale {current} to {to} ({signals}) but the cooldown has {cooldown_left}s left"
            ),
            blocked(
                BlockKind::Cooldown,
                format!("{cooldown_left}s of cooldown left"),
            ),
        );
    }
    mk(
        inputs.clone(),
        Action::Scale { from: current, to },
        format!(
            "{} ({signals})",
            if up {
                "utilisation above the up threshold"
            } else {
                "utilisation below the down threshold"
            }
        ),
        None,
    )
}

fn decide_machine(
    p: &Policy,
    res: &MachineResources,
    running: bool,
    metrics: &Metrics,
    cooldown_left: u64,
    inputs: &mut Inputs,
    mk: impl Fn(Inputs, Action, String, Option<Block>) -> Decision,
) -> Decision {
    let cur_cpu = parse_cpu(&res.cpu).max(1);
    let cur_mem = parse_quantity_bytes(&res.memory).unwrap_or(0);
    inputs.current_cpus = Some(cur_cpu);
    inputs.current_memory = Some(res.memory.clone());
    let u = match metrics {
        Metrics::Unavailable(why) => {
            return mk(
                inputs.clone(),
                Action::None,
                format!("no utilisation: {why}"),
                blocked(BlockKind::NoMetrics, why.clone()),
            );
        }
        Metrics::Available(u) => u,
    };
    let signals = format!(
        "cpu {} memory {} over {}h from {}",
        pct(u.cpu_percent),
        pct(u.memory_percent),
        u.window_hours,
        u.source
    );
    let hot = |v: Option<f64>, t: Option<Threshold>| matches!((v, t), (Some(v), Some(t)) if v > t.up_above);
    let cold = |v: Option<f64>, t: Option<Threshold>| matches!((v, t), (Some(v), Some(t)) if v < t.down_below);
    let grow_cpu = hot(u.cpu_percent, p.cpu);
    let grow_mem = hot(u.memory_percent, p.memory);
    if !grow_cpu && !grow_mem {
        let shrink = cold(u.cpu_percent, p.cpu) || cold(u.memory_percent, p.memory);
        return mk(
            inputs.clone(),
            Action::None,
            if shrink {
                format!(
                    "utilisation is low ({signals}); the autoscaler never shrinks a Machine: \
                     that needs a restart (resize with mode cold if you want it)"
                )
            } else {
                format!("utilisation is within the thresholds ({signals})")
            },
            None,
        );
    }
    let new_cpu = if grow_cpu {
        let cap = p.max_cpus.unwrap_or(cur_cpu);
        Some((cur_cpu + p.max_step).min(cap)).filter(|c| *c > cur_cpu)
    } else {
        None
    };
    let new_mem = if grow_mem {
        let step = parse_quantity_bytes(&p.memory_step).unwrap_or(0);
        let cap = p
            .max_memory
            .as_deref()
            .and_then(parse_quantity_bytes)
            .unwrap_or(cur_mem);
        Some((cur_mem + step).min(cap)).filter(|m| *m > cur_mem)
    } else {
        None
    };
    if new_cpu.is_none() && new_mem.is_none() {
        return mk(
            inputs.clone(),
            Action::None,
            format!("wants to grow but the Machine is already at the policy maximum ({signals})"),
            None,
        );
    }
    let mem_str = new_mem.map(mi);
    // Ask the same planner the resize API uses; it knows what Kairon can hot-add.
    let plan = match rz::plan_resize(res, running, new_cpu, mem_str.as_deref(), Some("hot")) {
        Ok(plan) if plan.mode == ResizeMode::Hot => plan,
        Ok(_) => {
            return mk(
                inputs.clone(),
                Action::None,
                "this resize cannot be done live".into(),
                blocked(BlockKind::Unsupported, "not a live resize"),
            );
        }
        Err(e) => {
            return mk(
                inputs.clone(),
                Action::None,
                format!("cannot hot-resize this Machine: {}", e.message()),
                blocked(BlockKind::Unsupported, e.message().to_string()),
            );
        }
    };
    if !running {
        return mk(
            inputs.clone(),
            Action::None,
            "the Machine is not running; live resize needs a running Machine".into(),
            blocked(BlockKind::Unsupported, "Machine not running"),
        );
    }
    let action = Action::Resize {
        from_cpus: cur_cpu,
        to_cpus: plan.cpus,
        from_memory: res.memory.clone(),
        to_memory: plan.memory.clone(),
    };
    if cooldown_left > 0 {
        return mk(
            inputs.clone(),
            Action::None,
            format!(
                "would grow the Machine ({signals}) but the cooldown has {cooldown_left}s left"
            ),
            blocked(
                BlockKind::Cooldown,
                format!("{cooldown_left}s of cooldown left"),
            ),
        );
    }
    mk(
        inputs.clone(),
        action,
        format!("utilisation above the up threshold ({signals})"),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(day: u32, h: u32, m: u32) -> DateTime<Utc> {
        // 2026-12-14 is a Monday.
        Utc.with_ymd_and_hms(2026, 12, day, h, m, 0).unwrap()
    }

    fn set_policy() -> Policy {
        Policy {
            name: "web".into(),
            mode: Mode::Enforce,
            paused: false,
            target: Target {
                kind: TargetKind::MachineSet,
                namespace: "default".into(),
                name: "web".into(),
            },
            min_replicas: Some(2),
            max_replicas: Some(6),
            max_cpus: None,
            max_memory: None,
            cpu: Some(Threshold {
                up_above: 70.0,
                down_below: 20.0,
            }),
            memory: None,
            window_hours: 1,
            cooldown_secs: 300,
            max_step: 2,
            memory_step: "1Gi".into(),
            schedule: vec![],
            created_at: String::new(),
        }
    }

    fn machine_policy() -> Policy {
        Policy {
            target: Target {
                kind: TargetKind::Machine,
                namespace: "default".into(),
                name: "db".into(),
            },
            min_replicas: None,
            max_replicas: None,
            max_cpus: Some(8),
            max_memory: Some("16Gi".into()),
            memory: Some(Threshold {
                up_above: 85.0,
                down_below: 20.0,
            }),
            ..set_policy()
        }
    }

    fn members(n: usize) -> Vec<Member> {
        (0..n)
            .map(|i| Member {
                name: format!("web-{i}"),
                cpus: 2,
                memory_bytes: 4 << 30,
            })
            .collect()
    }

    fn util(cpu: Option<f64>, mem: Option<f64>, machines: usize, samples: u64) -> Metrics {
        Metrics::Available(Utilisation {
            cpu_percent: cpu,
            memory_percent: mem,
            machines,
            machines_with_cpu: if cpu.is_some() { machines } else { 0 },
            machines_with_memory: if mem.is_some() { machines } else { 0 },
            min_samples: samples,
            source: "fake".into(),
            window_hours: 1,
        })
    }

    fn set_obs(n: u32) -> Observed {
        Observed::Set {
            replicas: n,
            members: members(n as usize),
        }
    }

    #[test]
    fn scales_up_by_the_step_and_stops_at_the_maximum() {
        let p = set_policy();
        let d = decide(
            &p,
            &set_obs(3),
            &util(Some(90.0), None, 3, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::Scale { from: 3, to: 5 });
        let d = decide(
            &p,
            &set_obs(5),
            &util(Some(90.0), None, 5, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::Scale { from: 5, to: 6 });
        let d = decide(
            &p,
            &set_obs(6),
            &util(Some(90.0), None, 6, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::None);
        assert!(d.reason.contains("maximum"), "{}", d.reason);
    }

    #[test]
    fn scales_down_only_with_enough_data_and_never_below_the_minimum() {
        let p = set_policy();
        let d = decide(
            &p,
            &set_obs(5),
            &util(Some(5.0), None, 5, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::Scale { from: 5, to: 3 });
        let d = decide(
            &p,
            &set_obs(3),
            &util(Some(5.0), None, 3, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::Scale { from: 3, to: 2 });
        let d = decide(
            &p,
            &set_obs(5),
            &util(Some(5.0), None, 5, 2),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::None);
        assert_eq!(d.blocked.unwrap().kind, BlockKind::InsufficientData);
        // One of three Machines has no sample: a scale-down is refused, a scale-up is not.
        let mut partial = util(Some(5.0), None, 3, 50);
        if let Metrics::Available(u) = &mut partial {
            u.machines_with_cpu = 2;
        }
        let d = decide(&p, &set_obs(3), &partial, at(14, 10, 0), None);
        assert_eq!(d.blocked.unwrap().kind, BlockKind::InsufficientData);
    }

    #[test]
    fn cooldown_holds_signal_changes_with_the_time_left() {
        let p = set_policy();
        let last = at(14, 9, 58);
        let d = decide(
            &p,
            &set_obs(3),
            &util(Some(90.0), None, 3, 50),
            at(14, 10, 0),
            Some(last),
        );
        assert_eq!(d.action, Action::None);
        assert_eq!(d.blocked.as_ref().unwrap().kind, BlockKind::Cooldown);
        assert_eq!(d.inputs.cooldown_remaining_secs, 180);
        let d = decide(
            &p,
            &set_obs(3),
            &util(Some(90.0), None, 3, 50),
            at(14, 10, 5),
            Some(last),
        );
        assert!(matches!(d.action, Action::Scale { .. }));
    }

    #[test]
    fn no_source_is_stated_and_changes_nothing() {
        let p = set_policy();
        let m = Metrics::Unavailable(
            "No utilisation source is configured. Set VEYRON_PROMETHEUS_URL".into(),
        );
        let d = decide(&p, &set_obs(3), &m, at(14, 10, 0), None);
        assert_eq!(d.action, Action::None);
        assert_eq!(d.blocked.as_ref().unwrap().kind, BlockKind::NoMetrics);
        assert!(d.reason.contains("VEYRON_PROMETHEUS_URL"));
    }

    #[test]
    fn schedule_floor_acts_without_metrics_and_ignores_cooldown() {
        let mut p = set_policy();
        p.schedule = vec![Window {
            name: "business".into(),
            days: vec![
                "mon".into(),
                "tue".into(),
                "wed".into(),
                "thu".into(),
                "fri".into(),
            ],
            start: "08:00".into(),
            end: "18:00".into(),
            min_replicas: Some(4),
            max_replicas: None,
        }];
        p.validate().unwrap();
        let m = Metrics::Unavailable("none".into());
        let d = decide(&p, &set_obs(2), &m, at(14, 9, 0), Some(at(14, 8, 59)));
        assert_eq!(d.action, Action::Scale { from: 2, to: 4 });
        assert_eq!(d.inputs.active_windows, vec!["business"]);
        // Saturday 09:00 is outside the window: back to the policy minimum, 2 is fine.
        let d = decide(
            &p,
            &set_obs(2),
            &util(Some(40.0), None, 2, 50),
            at(19, 9, 0),
            None,
        );
        assert_eq!(d.action, Action::None);
    }

    #[test]
    fn schedule_ceiling_switches_off_and_windows_wrap_midnight() {
        let mut p = set_policy();
        p.min_replicas = Some(0);
        p.schedule = vec![Window {
            name: "night".into(),
            days: vec![],
            start: "22:00".into(),
            end: "06:00".into(),
            min_replicas: None,
            max_replicas: Some(0),
        }];
        p.validate().unwrap();
        let m = Metrics::Unavailable("none".into());
        assert_eq!(
            decide(&p, &set_obs(3), &m, at(14, 23, 0), None).action,
            Action::Scale { from: 3, to: 0 }
        );
        assert_eq!(
            decide(&p, &set_obs(3), &m, at(15, 5, 59), None).action,
            Action::Scale { from: 3, to: 0 }
        );
        assert_eq!(
            decide(
                &p,
                &set_obs(3),
                &util(Some(40.0), None, 3, 50),
                at(15, 6, 0),
                None
            )
            .action,
            Action::None
        );
    }

    #[test]
    fn day_filter_on_a_wrapping_window_uses_the_start_day() {
        let w = Window {
            name: "fri-night".into(),
            days: vec!["fri".into()],
            start: "22:00".into(),
            end: "06:00".into(),
            min_replicas: Some(1),
            max_replicas: None,
        };
        // 2026-12-18 is a Friday.
        assert!(w.active_at(at(18, 23, 0)));
        assert!(
            w.active_at(at(19, 5, 0)),
            "Saturday morning belongs to Friday's window"
        );
        assert!(
            !w.active_at(at(18, 5, 0)),
            "Friday morning belongs to Thursday's"
        );
        assert!(!w.active_at(at(19, 23, 0)));
    }

    #[test]
    fn conflicting_windows_are_blocked_not_guessed() {
        let mut p = set_policy();
        p.schedule = vec![
            Window {
                name: "a".into(),
                days: vec![],
                start: "00:00".into(),
                end: "12:00".into(),
                min_replicas: Some(5),
                max_replicas: None,
            },
            Window {
                name: "b".into(),
                days: vec![],
                start: "00:00".into(),
                end: "12:00".into(),
                min_replicas: None,
                max_replicas: Some(3),
            },
        ];
        p.validate().unwrap();
        let d = decide(&p, &set_obs(4), &util(None, None, 4, 0), at(14, 1, 0), None);
        assert_eq!(d.blocked.unwrap().kind, BlockKind::InvalidBounds);
    }

    fn machine_obs(running: bool, max_cpu: Option<&str>, max_mem: Option<&str>) -> Observed {
        Observed::Machine {
            resources: MachineResources {
                cpu: "2".into(),
                memory: "4Gi".into(),
                max_cpu: max_cpu.map(Into::into),
                max_memory: max_mem.map(Into::into),
                ..Default::default()
            },
            running,
            member: Member {
                name: "db".into(),
                cpus: 2,
                memory_bytes: 4 << 30,
            },
        }
    }

    #[test]
    fn machine_grows_live_inside_both_bounds() {
        let p = machine_policy();
        let d = decide(
            &p,
            &machine_obs(true, Some("8"), Some("16Gi")),
            &util(Some(90.0), Some(90.0), 1, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(
            d.action,
            Action::Resize {
                from_cpus: 2,
                to_cpus: 4,
                from_memory: "4Gi".into(),
                to_memory: "5120Mi".into()
            }
        );
        // The policy maximum is lower than what the Machine allows: it stops there.
        let mut low = machine_policy();
        low.max_cpus = Some(2);
        low.max_memory = Some("4Gi".into());
        let d = decide(
            &low,
            &machine_obs(true, Some("8"), Some("16Gi")),
            &util(Some(90.0), Some(90.0), 1, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::None);
        assert!(d.reason.contains("policy maximum"));
    }

    #[test]
    fn machine_without_hot_add_headroom_is_refused_with_the_reason() {
        let p = machine_policy();
        let d = decide(
            &p,
            &machine_obs(true, None, None),
            &util(Some(90.0), Some(90.0), 1, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::None);
        let b = d.blocked.unwrap();
        assert_eq!(b.kind, BlockKind::Unsupported);
        assert!(
            b.message.contains("maxCpu") || b.message.contains("maxMemory"),
            "{}",
            b.message
        );
        let d = decide(
            &p,
            &machine_obs(false, Some("8"), Some("16Gi")),
            &util(Some(90.0), Some(90.0), 1, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.blocked.unwrap().kind, BlockKind::Unsupported);
    }

    #[test]
    fn machine_is_never_shrunk() {
        let p = machine_policy();
        let d = decide(
            &p,
            &machine_obs(true, Some("8"), Some("16Gi")),
            &util(Some(1.0), Some(1.0), 1, 50),
            at(14, 10, 0),
            None,
        );
        assert_eq!(d.action, Action::None);
        assert!(d.reason.contains("never shrinks"));
    }

    #[test]
    fn validation_refuses_what_cannot_work() {
        let mut p = set_policy();
        p.validate().unwrap();
        p.min_replicas = Some(9);
        assert!(p.validate().unwrap_err().contains("min <= max"));
        let mut p = set_policy();
        p.cpu = Some(Threshold {
            up_above: 30.0,
            down_below: 40.0,
        });
        assert!(p.validate().unwrap_err().contains("lower than"));
        let mut p = set_policy();
        p.cpu = None;
        assert!(p.validate().unwrap_err().contains("signal"));
        let mut m = machine_policy();
        m.validate().unwrap();
        m.schedule = vec![Window {
            name: "x".into(),
            days: vec![],
            start: "01:00".into(),
            end: "02:00".into(),
            min_replicas: Some(1),
            max_replicas: None,
        }];
        assert!(m.validate().unwrap_err().contains("MachineSet"));
        let mut m = machine_policy();
        m.max_memory = None;
        assert!(m.validate().unwrap_err().contains("max_memory"));
        let mut p = set_policy();
        p.name = "Bad Name".into();
        assert!(p.validate().is_err());
        let mut p = set_policy();
        p.schedule = vec![Window {
            name: "w".into(),
            days: vec!["funday".into()],
            start: "01:00".into(),
            end: "02:00".into(),
            min_replicas: Some(1),
            max_replicas: None,
        }];
        assert!(p.validate().unwrap_err().contains("funday"));
    }

    struct Fake(Vec<MachineUsage>);
    impl crate::finops::utilisation::UtilisationSource for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        async fn usage(
            &self,
            _h: u32,
        ) -> Result<Vec<MachineUsage>, crate::finops::utilisation::Unavailable> {
            Ok(self.0.clone())
        }
    }

    fn row(m: &str, cpu: f64, mem: f64, samples: u64) -> MachineUsage {
        MachineUsage {
            namespace: "default".into(),
            machine: m.into(),
            cpu_avg_percent: Some(cpu),
            cpu_peak_percent: None,
            memory_avg_bytes: Some(mem),
            memory_peak_bytes: None,
            samples,
        }
    }

    #[tokio::test]
    async fn utilisation_is_per_allocated_vcpu_and_joined_by_machine() {
        use crate::finops::utilisation::UtilisationSource;
        let src = Fake(vec![
            row("web-0", 100.0, (2u64 << 30) as f64, 40),
            row("web-1", 60.0, (1u64 << 30) as f64, 30),
            row("other", 999.0, 1.0, 1),
        ]);
        let usage = src.usage(1).await.unwrap();
        let u = utilisation("default", &members(2), &usage, src.name(), 1);
        // 100% of one core on 2 vCPUs is 50%; 60% is 30%.
        assert_eq!(u.cpu_percent, Some(40.0));
        // 2Gi and 1Gi held of 4Gi each.
        assert_eq!(u.memory_percent, Some(37.5));
        assert_eq!((u.machines, u.machines_with_cpu, u.min_samples), (2, 2, 30));
        // A Machine in another namespace with the same name does not count.
        let u = utilisation("elsewhere", &members(2), &usage, "fake", 1);
        assert_eq!((u.cpu_percent, u.min_samples), (None, 0));
    }
}
