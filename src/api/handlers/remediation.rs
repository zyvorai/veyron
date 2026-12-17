// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Closed-loop remediation: rules turn a standing signal (a machine's health score, its phase, an
//! active alert) into one action from a short allow-list that already exists in Veyron (restart,
//! start, the guided-repair step, the autoscaler policy, a notification). It never deletes, fences
//! or migrates.
//!
//! The engine is OFF until an Admin turns it on, and then runs in dry-run (records "would do")
//! until an Admin switches it to live. Every decision (taken, skipped and why, dry-run, proposed)
//! is a SOC audit event and a line in a bounded history ConfigMap.
//!
//! The logic here is pure: the clock is passed in and the cluster is behind [`Env`], so the tests
//! drive it with a fake cluster and a fake clock. The real [`Env`] is `remediation_kube`. Mock-only:
//! not run against a real cluster on hardware.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post, put},
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;

/// Shown in the API, the CLI, the console and the docs until this has run on hardware.
pub const MOCK_ONLY: &str =
    "Mock-only: tested against a fake cluster and a fake clock. Not verified on hardware.";
/// Machines carrying this label are never touched (also used by node fencing).
pub use super::node_fencing::PROTECTED_LABEL;
/// `veyron.io/remediation=off` on a machine excludes it too.
pub const OPT_OUT_LABEL: &str = "veyron.io/remediation";

pub const HISTORY_MAX: usize = 200;
const DONE_MAX: usize = 500;
const SKIP_REPEAT_MINUTES: i64 = 30;
/// An action counts as "in flight" this long (for the max-concurrent limit).
pub const IN_FLIGHT_SECS: i64 = 300;
pub const TYPED_CONFIRM: &str = "ENABLE REMEDIATION";

// ── Config ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tripped {
    pub at: String,
    pub reason: String,
    pub failures: u32,
}

/// The global switch and the limits. Stored in one ConfigMap.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    /// The kill switch. `false` (the default) means the engine does nothing at all.
    #[serde(default)]
    pub enabled: bool,
    /// While true, matching rules only record "would do". Defaults to true.
    #[serde(default = "yes")]
    pub dry_run: bool,
    #[serde(default = "d_global")]
    pub max_actions_per_hour: u32,
    #[serde(default = "d_machine")]
    pub max_actions_per_machine_per_hour: u32,
    #[serde(default = "d_conc")]
    pub max_concurrent: u32,
    /// Minimum seconds between two actions on the same machine.
    #[serde(default = "d_cool")]
    pub cooldown_secs: i64,
    /// Consecutive failed (or not improving) actions that trip the breaker and switch the engine off.
    #[serde(default = "d_fail")]
    pub breaker_failures: u32,
    /// How long after an action to check that the signal went away.
    #[serde(default = "d_verify")]
    pub verify_after_secs: i64,
    #[serde(default = "d_protected_ns")]
    pub protected_namespaces: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tripped: Option<Tripped>,
    #[serde(default)]
    pub updated_by: String,
    #[serde(default)]
    pub updated_at: String,
}

fn yes() -> bool {
    true
}
fn d_global() -> u32 {
    10
}
fn d_machine() -> u32 {
    2
}
fn d_conc() -> u32 {
    2
}
fn d_cool() -> i64 {
    900
}
fn d_fail() -> u32 {
    3
}
fn d_verify() -> i64 {
    600
}
fn d_protected_ns() -> Vec<String> {
    [
        "kube-system",
        "kube-public",
        "veyron-system",
        "kairon-system",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: false,
            dry_run: true,
            max_actions_per_hour: d_global(),
            max_actions_per_machine_per_hour: d_machine(),
            max_concurrent: d_conc(),
            cooldown_secs: d_cool(),
            breaker_failures: d_fail(),
            verify_after_secs: d_verify(),
            protected_namespaces: d_protected_ns(),
            tripped: None,
            updated_by: String::new(),
            updated_at: String::new(),
        }
    }
}

impl Config {
    /// `off`, `dry-run`, `live` or `tripped`.
    pub fn state(&self) -> &'static str {
        if self.tripped.is_some() && !self.enabled {
            "tripped"
        } else if !self.enabled {
            "off"
        } else if self.dry_run {
            "dry-run"
        } else {
            "live"
        }
    }
}

/// What `PUT /remediation/config` may change: the limits, not the switch.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigPatch {
    pub max_actions_per_hour: Option<u32>,
    pub max_actions_per_machine_per_hour: Option<u32>,
    pub max_concurrent: Option<u32>,
    pub cooldown_secs: Option<i64>,
    pub breaker_failures: Option<u32>,
    pub verify_after_secs: Option<i64>,
    pub protected_namespaces: Option<Vec<String>>,
}

impl ConfigPatch {
    pub fn apply(&self, c: &mut Config) -> Result<(), String> {
        let range = |name: &str, v: i64, lo: i64, hi: i64| -> Result<(), String> {
            if v < lo || v > hi {
                Err(format!("{name} must be between {lo} and {hi}"))
            } else {
                Ok(())
            }
        };
        if let Some(v) = self.max_actions_per_hour {
            range("max_actions_per_hour", v.into(), 1, 1000)?;
            c.max_actions_per_hour = v;
        }
        if let Some(v) = self.max_actions_per_machine_per_hour {
            range("max_actions_per_machine_per_hour", v.into(), 1, 100)?;
            c.max_actions_per_machine_per_hour = v;
        }
        if let Some(v) = self.max_concurrent {
            range("max_concurrent", v.into(), 1, 100)?;
            c.max_concurrent = v;
        }
        if let Some(v) = self.cooldown_secs {
            range("cooldown_secs", v, 60, 86_400)?;
            c.cooldown_secs = v;
        }
        if let Some(v) = self.breaker_failures {
            range("breaker_failures", v.into(), 1, 100)?;
            c.breaker_failures = v;
        }
        if let Some(v) = self.verify_after_secs {
            range("verify_after_secs", v, 30, 86_400)?;
            c.verify_after_secs = v;
        }
        if let Some(v) = &self.protected_namespaces {
            if v.iter().any(|n| n.trim().is_empty() || n.len() > 63) {
                return Err("protected_namespaces holds an empty or too long name".into());
            }
            c.protected_namespaces = v.clone();
        }
        Ok(())
    }
}

// ── Rules ──────────────────────────────────────────────────────────

pub const PHASES: [&str; 8] = [
    "Failed", "Error", "Unknown", "Pending", "Stopped", "Halted", "Running", "Paused",
];

/// What starts a rule. The condition must hold for `for_minutes` without a break.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    /// The machine health score (0-100, see /machines/health) is below `score`.
    HealthBelow { score: i32, for_minutes: u32 },
    /// The machine is in one of these phases.
    PhaseIs {
        phases: Vec<String>,
        for_minutes: u32,
    },
    /// An alert with this reason is firing for the machine.
    Alert { reason: String, for_minutes: u32 },
}

impl Trigger {
    pub fn for_minutes(&self) -> u32 {
        match self {
            Trigger::HealthBelow { for_minutes, .. }
            | Trigger::PhaseIs { for_minutes, .. }
            | Trigger::Alert { for_minutes, .. } => *for_minutes,
        }
    }
    pub fn summary(&self) -> String {
        match self {
            Trigger::HealthBelow { score, for_minutes } => {
                format!("health below {score} for {for_minutes} min")
            }
            Trigger::PhaseIs {
                phases,
                for_minutes,
            } => format!("phase {} for {for_minutes} min", phases.join("/")),
            Trigger::Alert {
                reason,
                for_minutes,
            } => format!("alert {reason} for {for_minutes} min"),
        }
    }
}

/// The allow-list. There is deliberately no delete, fence or migrate: a rule naming one does not parse.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Power-cycle a machine that should be running.
    Restart,
    /// Start a machine that should be running but is stopped.
    Start,
    /// The first runnable step of the guided repair (start or restart), as /machines/health proposes it.
    Repair,
    /// Evaluate and apply an existing autoscaler policy now (it keeps its own min, max and cooldown).
    Scale { policy: String },
    /// Send a notification to the configured channels.
    Notify {
        #[serde(default)]
        message: Option<String>,
    },
}

impl Action {
    pub fn word(&self) -> &'static str {
        match self {
            Action::Restart => "restart",
            Action::Start => "start",
            Action::Repair => "repair",
            Action::Scale { .. } => "scale",
            Action::Notify { .. } => "notify",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Off until an Admin enables it.
    #[serde(default)]
    pub enabled: bool,
    pub trigger: Trigger,
    pub action: Action,
    /// Create an AI proposal for a person to approve instead of acting.
    #[serde(default)]
    pub approval_required: bool,
    /// Empty means every namespace that is not protected.
    #[serde(default)]
    pub namespaces: Vec<String>,
    #[serde(default)]
    pub cooldown_secs: Option<i64>,
    /// At most this many actions by this rule per hour (all machines). Unset: only the global limits apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_per_hour: Option<u32>,
    /// Failures in a row (action failed, or the signal stayed) after which this rule switches ITSELF off.
    /// Unset: only the engine-wide breaker applies. The engine-wide breaker still counts every failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breaker_failures: Option<u32>,
    #[serde(default)]
    pub updated_by: String,
    #[serde(default)]
    pub updated_at: String,
}

pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 40
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !n.starts_with('-')
        && !n.ends_with('-')
}

impl Rule {
    pub fn validate(&self) -> Result<(), String> {
        if !valid_name(&self.name) {
            return Err("name must be 1-40 characters: lower case letters, digits and '-'".into());
        }
        if self.description.len() > 300 {
            return Err("description is longer than 300 characters".into());
        }
        let mins = self.trigger.for_minutes();
        if !(1..=1440).contains(&mins) {
            return Err("for_minutes must be between 1 and 1440".into());
        }
        match &self.trigger {
            Trigger::HealthBelow { score, .. } if !(1..=100).contains(score) => {
                return Err("score must be between 1 and 100".into());
            }
            Trigger::PhaseIs { phases, .. } => {
                if phases.is_empty() {
                    return Err("phases is empty".into());
                }
                if let Some(p) = phases.iter().find(|p| !PHASES.contains(&p.as_str())) {
                    return Err(format!(
                        "unknown phase '{p}' (one of {})",
                        PHASES.join(", ")
                    ));
                }
            }
            Trigger::Alert { reason, .. } if reason.trim().is_empty() || reason.len() > 100 => {
                return Err("reason must be 1-100 characters".into());
            }
            _ => {}
        }
        match &self.action {
            Action::Scale { policy } if !crate::autoscaler::valid_name(policy) => {
                return Err("scale needs the name of an existing autoscaler policy".into());
            }
            Action::Notify { message: Some(m) } if m.len() > 300 => {
                return Err("message is longer than 300 characters".into());
            }
            _ => {}
        }
        if self.approval_required
            && !matches!(
                self.action,
                Action::Restart | Action::Start | Action::Repair
            )
        {
            return Err("approval_required works with restart, start and repair".into());
        }
        if let Some(c) = self.cooldown_secs
            && !(60..=86_400).contains(&c)
        {
            return Err("cooldown_secs must be between 60 and 86400".into());
        }
        if let Some(n) = self.max_per_hour
            && !(1..=100).contains(&n)
        {
            return Err("max_per_hour must be between 1 and 100".into());
        }
        if let Some(n) = self.breaker_failures
            && !(1..=100).contains(&n)
        {
            return Err("breaker_failures must be between 1 and 100".into());
        }
        if self.namespaces.len() > 50 || self.namespaces.iter().any(|n| n.trim().is_empty()) {
            return Err("namespaces holds an empty name or more than 50 entries".into());
        }
        Ok(())
    }

    fn in_scope(&self, namespace: &str) -> bool {
        self.namespaces.is_empty() || self.namespaces.iter().any(|n| n == namespace)
    }
}

// ── Signals ────────────────────────────────────────────────────────

/// What the engine knows about one machine this tick.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Signal {
    pub namespace: String,
    pub name: String,
    pub phase: String,
    /// Its power state says it should be running.
    pub wants_running: bool,
    /// The health score, 0-100.
    pub score: i32,
    /// Labelled protected, or opted out.
    pub protected: bool,
    /// Reasons of the alerts firing for it.
    pub alerts: Vec<String>,
    /// `start` or `restart`: the first runnable step of its guided repair.
    pub repair: Option<String>,
    /// The machine's labels and node: a maintenance window can be scoped to them.
    pub labels: BTreeMap<String, String>,
    pub node: Option<String>,
}

fn is_stopped_phase(p: &str) -> bool {
    matches!(p, "Stopped" | "Halted")
}

fn fires(rule: &Rule, s: &Signal) -> bool {
    match &rule.trigger {
        Trigger::HealthBelow { score, .. } => s.score < *score,
        Trigger::PhaseIs { phases, .. } => phases.iter().any(|p| p == &s.phase),
        Trigger::Alert { reason, .. } => s.alerts.iter().any(|a| a == reason),
    }
}

/// What the action would do to this machine, or why it cannot.
fn resolve(rule: &Rule, s: &Signal) -> Result<Action, String> {
    match &rule.action {
        Action::Restart => {
            if !s.wants_running {
                Err("the machine is not meant to be running".into())
            } else if is_stopped_phase(&s.phase) {
                Err("the machine is stopped; a restart does not apply (use start)".into())
            } else {
                Ok(Action::Restart)
            }
        }
        Action::Start => {
            if !s.wants_running {
                Err("the machine is not meant to be running".into())
            } else if !is_stopped_phase(&s.phase) {
                Err(format!("the machine is {}, not stopped", s.phase))
            } else {
                Ok(Action::Start)
            }
        }
        Action::Repair => match s.repair.as_deref() {
            Some("start") => Ok(Action::Start),
            Some("restart") => Ok(Action::Restart),
            _ => Err("the guided repair has no start or restart step for this machine".into()),
        },
        other => Ok(other.clone()),
    }
}

// ── State and decisions ────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionRec {
    pub at: String,
    pub rule: String,
    pub namespace: String,
    pub name: String,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    pub rule: String,
    pub namespace: String,
    pub name: String,
    pub action: String,
    pub check_after: String,
}

/// What survives a restart of veyron-api. Only the leader writes it.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct EngineState {
    /// `rule|namespace/name` -> when the condition started to hold.
    #[serde(default)]
    pub first_seen: BTreeMap<String, String>,
    /// `rule|namespace/name` -> actions already taken in this episode.
    #[serde(default)]
    pub attempts: BTreeMap<String, u32>,
    /// Idempotency keys already handled (written before the action runs).
    #[serde(default)]
    pub done: Vec<String>,
    #[serde(default)]
    pub actions: Vec<ActionRec>,
    #[serde(default)]
    pub pending: Vec<Pending>,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default)]
    pub last_tick: Option<String>,
    /// `rule|namespace/name` -> (skip code, when it was last recorded).
    #[serde(default)]
    pub last_skip: BTreeMap<String, (String, String)>,
    /// rule -> failures in a row, for rules that set their own `breaker_failures`.
    #[serde(default)]
    pub rule_failures: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The action was started.
    Taken,
    /// It could not be started, or did not improve the signal.
    Failed,
    /// Dry-run: it would have acted.
    WouldDo,
    /// A proposal was created for a person to approve.
    Proposed,
    /// A rule matched and the engine chose not to act (see `code`).
    Skipped,
    /// The signal went away after an action.
    Verified,
    /// The engine itself changed state (breaker tripped).
    Engine,
    /// Held back by the maintenance-window policy. Not a failure; retried while the signal persists.
    Deferred,
}

impl Outcome {
    fn word(self) -> &'static str {
        match self {
            Outcome::Taken => "taken",
            Outcome::Failed => "failed",
            Outcome::WouldDo => "would_do",
            Outcome::Proposed => "proposed",
            Outcome::Skipped => "skipped",
            Outcome::Verified => "verified",
            Outcome::Engine => "engine",
            Outcome::Deferred => "deferred",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Decision {
    pub id: String,
    pub at: String,
    pub rule: String,
    pub namespace: String,
    pub name: String,
    pub trigger: String,
    pub action: String,
    pub outcome: Outcome,
    /// Machine-readable reason: `protected`, `cooldown`, `rate_global`, `rate_machine`,
    /// `max_concurrent`, `rate_rule`, `outside_window`, `window_unreadable`, `not_applicable`, `dry_run`, `approval`,
    /// `breaker`, `rule_breaker`, `no_improvement`, ...
    pub code: String,
    pub detail: String,
    /// `rule|namespace/name|episode start|attempt`: the same key never acts twice.
    pub key: String,
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
    /// Advisory maintenance-window warning: the action ran (or would run) outside a window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

impl Decision {
    pub fn outcome_word(&self) -> &'static str {
        self.outcome.word()
    }
}

/// Newest first, at most [`HISTORY_MAX`] entries.
pub fn merge_history(new: &[Decision], old: Vec<Decision>) -> Vec<Decision> {
    let mut all: Vec<Decision> = new.iter().rev().cloned().collect();
    all.extend(old);
    all.truncate(HISTORY_MAX);
    all
}

pub fn stamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn parse_t(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

// ── Environment ────────────────────────────────────────────────────

pub trait Env: Send + Sync {
    fn config(&self) -> impl Future<Output = Result<Config, String>> + Send;
    fn save_config(&self, c: &Config) -> impl Future<Output = Result<(), String>> + Send;
    fn rules(&self) -> impl Future<Output = Result<Vec<Rule>, String>> + Send;
    fn put_rule(&self, r: &Rule) -> impl Future<Output = Result<(), String>> + Send;
    /// `Ok(false)`: there was no such rule.
    fn delete_rule(&self, name: &str) -> impl Future<Output = Result<bool, String>> + Send;
    fn load_state(&self) -> impl Future<Output = Result<EngineState, String>> + Send;
    fn save_state(&self, s: &EngineState) -> impl Future<Output = Result<(), String>> + Send;
    /// One entry per machine. An error means nothing was looked at; the engine then does nothing.
    fn signals(&self) -> impl Future<Output = Result<Vec<Signal>, String>> + Send;
    /// Carry out an already-resolved action (never `Repair`). Returns a note.
    fn execute(
        &self,
        action: &Action,
        s: &Signal,
        rule: &Rule,
    ) -> impl Future<Output = Result<String, String>> + Send;
    /// Create an approval proposal for the action; returns its id.
    fn propose(
        &self,
        action: &Action,
        s: &Signal,
        rule: &Rule,
    ) -> impl Future<Output = Result<String, String>> + Send;
    /// The maintenance-window policy for this machine and action (`remediation.restart`, ...). `Err` only when
    /// the policy is `enforce` and the windows could not be read: the engine then defers (fails closed).
    fn window_check(
        &self,
        s: &Signal,
        action: &str,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<WindowCheck, String>> + Send;
    /// Newest first.
    fn history(&self) -> impl Future<Output = Result<Vec<Decision>, String>> + Send;
    /// Append to the bounded history ConfigMap and write one SOC audit event each.
    fn record(&self, d: &[Decision]) -> impl Future<Output = ()> + Send;
    /// A SOC audit event for a change by a person (kill switch, enable, rule or limit edit).
    fn audit(
        &self,
        actor: &str,
        action: &str,
        outcome: &str,
        detail: &str,
    ) -> impl Future<Output = ()> + Send;
}

// ── Maintenance windows ────────────────────────────────────────────

/// What the maintenance-window policy says about one action on one machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowCheck {
    /// No window covers it, a covering window is open, or there is no policy.
    Allowed,
    /// A covering window exists and none is open. `enforce` is the policy mode.
    Outside { enforce: bool, reason: String },
}

/// The same evaluation the stop/delete/migrate paths use (`maintenance_windows::evaluate`), for one signal.
pub fn check_windows(
    windows: &[super::maintenance_windows::Window],
    mode: super::maintenance_windows::Mode,
    s: &Signal,
    now: DateTime<Utc>,
) -> WindowCheck {
    use super::maintenance_windows as mw;
    if windows.is_empty() {
        return WindowCheck::Allowed;
    }
    let target = mw::Target {
        namespace: Some(s.namespace.clone()),
        labels: s.labels.clone(),
        node: s.node.clone(),
    };
    let d = mw::evaluate(windows, &target, mode, now);
    if d.allowed {
        WindowCheck::Allowed
    } else {
        WindowCheck::Outside {
            enforce: mode == mw::Mode::Enforce,
            reason: d.reason,
        }
    }
}

// ── The loop ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The real pass: records, and acts if the engine is live.
    Live,
    /// "What would it do now": changes nothing, whatever the engine state.
    Preview,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Report {
    /// `off`, `dry-run`, `live`, `tripped` or `preview`.
    pub engine: String,
    pub decisions: Vec<Decision>,
    /// Matching but not yet for long enough: `rule`, `machine`, `waiting_minutes`.
    pub waiting: Vec<Value>,
    pub rules_checked: usize,
    pub machines_checked: usize,
}

struct Ctx<'a> {
    now: DateTime<Utc>,
    cfg: &'a Config,
    live: bool,
    seq: u32,
}

impl Ctx<'_> {
    #[allow(clippy::too_many_arguments)]
    fn decision(
        &mut self,
        rule: &Rule,
        s: &Signal,
        action: &str,
        outcome: Outcome,
        code: &str,
        detail: impl Into<String>,
        key: &str,
    ) -> Decision {
        self.seq += 1;
        Decision {
            id: format!("d{}-{}", self.now.timestamp_millis(), self.seq),
            at: stamp(self.now),
            rule: rule.name.clone(),
            namespace: s.namespace.clone(),
            name: s.name.clone(),
            trigger: rule.trigger.summary(),
            action: action.to_string(),
            outcome,
            code: code.to_string(),
            detail: detail.into(),
            key: key.to_string(),
            dry_run: self.cfg.dry_run || !self.live,
            proposal_id: None,
            warning: None,
        }
    }
}

fn subject_key(rule: &str, s: &Signal) -> String {
    format!("{rule}|{}/{}", s.namespace, s.name)
}

fn within(rec: &ActionRec, now: DateTime<Utc>, secs: i64) -> bool {
    parse_t(&rec.at).is_some_and(|t| now.signed_duration_since(t) < Duration::seconds(secs))
}

/// One pass. In [`Mode::Live`] this is what the leader runs every tick.
pub async fn tick<E: Env>(env: &E, now: DateTime<Utc>, mode: Mode) -> Result<Report, String> {
    let live = mode == Mode::Live;
    let cfg = env.config().await?;
    let mut report = Report {
        engine: if live {
            cfg.state().to_string()
        } else {
            "preview".to_string()
        },
        ..Default::default()
    };
    // The kill switch: nothing is read, written or recorded while it is off.
    if live && !cfg.enabled {
        return Ok(report);
    }
    let rules: Vec<Rule> = env
        .rules()
        .await?
        .into_iter()
        .filter(|r| r.enabled || !live)
        .collect();
    let signals = env.signals().await?;
    let mut state = env.load_state().await?;
    report.rules_checked = rules.len();
    report.machines_checked = signals.len();

    let mut cx = Ctx {
        now,
        cfg: &cfg,
        live,
        seq: 0,
    };
    let mut out: Vec<Decision> = Vec::new();
    let mut cfg_now = cfg.clone();
    // Rules whose own breaker tripped during this pass: they act no more in it.
    let mut tripped_rules: HashSet<String> = HashSet::new();

    // 1. Did the earlier actions help?
    if live {
        let mut keep = Vec::new();
        for p in std::mem::take(&mut state.pending) {
            if parse_t(&p.check_after).is_some_and(|t| now < t) {
                keep.push(p);
                continue;
            }
            let rule = rules.iter().find(|r| r.name == p.rule);
            let sig = signals
                .iter()
                .find(|s| s.namespace == p.namespace && s.name == p.name);
            let (Some(rule), Some(sig)) = (rule, sig) else {
                continue; // The rule or the machine is gone: nothing to judge.
            };
            let key = format!("{}|verify", subject_key(&p.rule, sig));
            if fires(rule, sig) {
                state.consecutive_failures += 1;
                *state.rule_failures.entry(rule.name.clone()).or_insert(0) += 1;
                out.push(cx.decision(
                    rule,
                    sig,
                    &p.action,
                    Outcome::Failed,
                    "no_improvement",
                    format!(
                        "The signal ({}) is still there after the {}; this counts as a failure ({} in a row, the breaker trips at {}).",
                        rule.trigger.summary(),
                        p.action,
                        state.consecutive_failures,
                        cfg.breaker_failures
                    ),
                    &key,
                ));
            } else {
                state.consecutive_failures = 0;
                state.rule_failures.remove(&rule.name);
                out.push(cx.decision(
                    rule,
                    sig,
                    &p.action,
                    Outcome::Verified,
                    "improved",
                    format!(
                        "The signal ({}) went away after the {}.",
                        rule.trigger.summary(),
                        p.action
                    ),
                    &key,
                ));
            }
        }
        state.pending = keep;
        for rule in &rules {
            if rule_breaker_due(rule, &state) {
                trip_rule(env, rule, &mut state, now, &mut out, &mut cx).await?;
                tripped_rules.insert(rule.name.clone());
            }
        }
        if state.consecutive_failures >= cfg.breaker_failures
            && trip(
                env,
                &mut cfg_now,
                &state,
                now,
                &mut out,
                &mut cx,
                "an action did not improve the signal",
            )
            .await?
        {
            return finish(env, state, out, report, now, live).await;
        }
    }

    // 2. Rules against machines.
    let mut seen: HashSet<String> = HashSet::new();
    'rules: for rule in &rules {
        for s in &signals {
            if tripped_rules.contains(&rule.name) {
                break;
            }
            let sk = subject_key(&rule.name, s);
            if !rule.in_scope(&s.namespace) {
                continue;
            }
            if !fires(rule, s) {
                state.first_seen.remove(&sk);
                state.attempts.remove(&sk);
                state.last_skip.remove(&sk);
                continue;
            }
            seen.insert(sk.clone());
            let first = state
                .first_seen
                .entry(sk.clone())
                .or_insert_with(|| stamp(now))
                .clone();
            let first_t = parse_t(&first).unwrap_or(now);
            let held = now.signed_duration_since(first_t);
            let need = Duration::minutes(rule.trigger.for_minutes() as i64);
            if held < need {
                report.waiting.push(json!({
                    "rule": rule.name,
                    "machine": format!("{}/{}", s.namespace, s.name),
                    "waiting_minutes": (need - held).num_minutes() + 1,
                }));
                continue;
            }
            let attempt = state.attempts.get(&sk).copied().unwrap_or(0);
            let key = format!("{sk}|{first}|{attempt}");
            if state.done.contains(&key) {
                continue; // handled: a restarted API does not repeat it
            }
            let word = rule.action.word();

            // Why not?
            let skip = if s.protected || cfg.protected_namespaces.contains(&s.namespace) {
                Some((
                    "protected",
                    "The machine or its namespace is protected; the engine never touches it."
                        .to_string(),
                ))
            } else {
                None
            };
            let resolved = if skip.is_none() {
                Some(resolve(rule, s))
            } else {
                None
            };
            let skip = skip.or_else(|| match &resolved {
                Some(Err(why)) => Some(("not_applicable", why.clone())),
                _ => None,
            });
            let skip = skip.or_else(|| {
                if !live {
                    return None;
                }
                let cool = rule.cooldown_secs.unwrap_or(cfg.cooldown_secs);
                let mine: Vec<&ActionRec> = state
                    .actions
                    .iter()
                    .filter(|a| a.namespace == s.namespace && a.name == s.name)
                    .collect();
                if mine.iter().any(|a| within(a, now, cool)) {
                    return Some((
                        "cooldown",
                        format!("The machine was acted on less than {cool}s ago."),
                    ));
                }
                if let Some(limit) = rule.max_per_hour
                    && state
                        .actions
                        .iter()
                        .filter(|a| a.rule == rule.name && within(a, now, 3600))
                        .count()
                        >= limit as usize
                {
                    return Some((
                        "rate_rule",
                        format!(
                            "This rule already acted {limit} time(s) in the last hour (its max_per_hour)."
                        ),
                    ));
                }
                if mine.iter().filter(|a| within(a, now, 3600)).count()
                    >= cfg.max_actions_per_machine_per_hour as usize
                {
                    return Some((
                        "rate_machine",
                        format!(
                            "Already {} action(s) on this machine in the last hour (limit {}).",
                            cfg.max_actions_per_machine_per_hour,
                            cfg.max_actions_per_machine_per_hour
                        ),
                    ));
                }
                if state
                    .actions
                    .iter()
                    .filter(|a| within(a, now, 3600))
                    .count()
                    >= cfg.max_actions_per_hour as usize
                {
                    return Some((
                        "rate_global",
                        format!(
                            "The engine already took {} action(s) in the last hour (limit {}).",
                            cfg.max_actions_per_hour, cfg.max_actions_per_hour
                        ),
                    ));
                }
                if state
                    .actions
                    .iter()
                    .filter(|a| within(a, now, IN_FLIGHT_SECS))
                    .count()
                    >= cfg.max_concurrent as usize
                {
                    return Some((
                        "max_concurrent",
                        format!(
                            "{} action(s) are still settling (limit {}).",
                            cfg.max_concurrent, cfg.max_concurrent
                        ),
                    ));
                }
                None
            });
            if let Some((code, why)) = skip {
                let repeat = state.last_skip.get(&sk).is_some_and(|(c, at)| {
                    c == code
                        && parse_t(at).is_some_and(|t| {
                            now.signed_duration_since(t) < Duration::minutes(SKIP_REPEAT_MINUTES)
                        })
                });
                if !repeat {
                    state
                        .last_skip
                        .insert(sk.clone(), (code.to_string(), stamp(now)));
                    out.push(cx.decision(rule, s, word, Outcome::Skipped, code, why, &key));
                }
                continue;
            }
            let action = match resolved {
                Some(Ok(a)) => a,
                _ => continue,
            };
            let what = match &action {
                Action::Scale { policy } => format!("scale via autoscaler policy {policy}"),
                a => a.word().to_string(),
            };

            // Maintenance windows: the same policy the stop, delete and migrate paths consult. `notify`
            // changes nothing and an approval proposal is only a request, so neither is held back.
            let mut warning: Option<String> = None;
            if !matches!(action, Action::Notify { .. }) && !rule.approval_required {
                let verdict = env
                    .window_check(s, &format!("remediation.{}", rule.action.word()), now)
                    .await;
                let hold = match verdict {
                    Ok(WindowCheck::Allowed) => None,
                    Ok(WindowCheck::Outside {
                        enforce: false,
                        reason,
                    }) => {
                        warning = Some(format!(
                            "Outside its maintenance window (advisory; the action goes ahead). {reason}"
                        ));
                        None
                    }
                    Ok(WindowCheck::Outside {
                        enforce: true,
                        reason,
                    }) => Some((
                        "outside_window",
                        format!("deferred: outside maintenance window. {reason}"),
                    )),
                    Err(e) => Some((
                        "window_unreadable",
                        format!(
                            "deferred: outside maintenance window (the windows could not be read and the policy is enforce: {e})"
                        ),
                    )),
                };
                if let Some((code, why)) = hold {
                    // Not a failure, not counted by the breaker or the rate limits, and the key is
                    // left unused so the next pass tries again while the signal persists.
                    let repeat = state.last_skip.get(&sk).is_some_and(|(c, at)| {
                        c == code
                            && parse_t(at).is_some_and(|t| {
                                now.signed_duration_since(t)
                                    < Duration::minutes(SKIP_REPEAT_MINUTES)
                            })
                    });
                    if !repeat || !live {
                        if live {
                            state
                                .last_skip
                                .insert(sk.clone(), (code.to_string(), stamp(now)));
                        }
                        let why = if live && !cfg.dry_run {
                            why
                        } else {
                            format!("Would be {why}")
                        };
                        out.push(cx.decision(rule, s, &what, Outcome::Deferred, code, why, &key));
                    }
                    continue;
                }
            }

            if !live {
                let mut d = cx.decision(
                    rule,
                    s,
                    &what,
                    Outcome::WouldDo,
                    "preview",
                    format!(
                        "Would {what} {}/{} ({}). Nothing was changed.",
                        s.namespace,
                        s.name,
                        rule.trigger.summary()
                    ),
                    &key,
                );
                d.warning = warning;
                out.push(d);
                continue;
            }
            if cfg.dry_run {
                state.done.push(key.clone());
                let mut d = cx.decision(
                    rule,
                    s,
                    &what,
                    Outcome::WouldDo,
                    "dry_run",
                    format!(
                        "Dry run: would {what} {}/{} ({}).",
                        s.namespace,
                        s.name,
                        rule.trigger.summary()
                    ),
                    &key,
                );
                d.warning = warning;
                out.push(d);
                continue;
            }
            if rule.approval_required {
                state.done.push(key.clone());
                match env.propose(&action, s, rule).await {
                    Ok(id) => {
                        let mut d = cx.decision(
                            rule,
                            s,
                            &what,
                            Outcome::Proposed,
                            "approval",
                            format!(
                                "Proposal {id} created: a person approves it before anything runs."
                            ),
                            &key,
                        );
                        d.proposal_id = Some(id);
                        out.push(d);
                    }
                    Err(e) => out.push(cx.decision(
                        rule,
                        s,
                        &what,
                        Outcome::Failed,
                        "propose_failed",
                        format!("Could not create the proposal: {e}"),
                        &key,
                    )),
                }
                continue;
            }

            // Act. The kill switch is read again first, so flipping it stops the pass at once.
            let latest = env.config().await?;
            if !latest.enabled || latest.dry_run {
                break 'rules;
            }
            // Written BEFORE the action: a crash cannot make the same key run twice.
            state.done.push(key.clone());
            state.attempts.insert(sk.clone(), attempt + 1);
            state.actions.push(ActionRec {
                at: stamp(now),
                rule: rule.name.clone(),
                namespace: s.namespace.clone(),
                name: s.name.clone(),
                action: what.clone(),
            });
            env.save_state(&state).await?;
            match env.execute(&action, s, rule).await {
                Ok(note) => {
                    if !matches!(action, Action::Notify { .. }) {
                        state.pending.push(Pending {
                            rule: rule.name.clone(),
                            namespace: s.namespace.clone(),
                            name: s.name.clone(),
                            action: what.clone(),
                            check_after: stamp(now + Duration::seconds(cfg.verify_after_secs)),
                        });
                    }
                    let mut d = cx.decision(
                        rule,
                        s,
                        &what,
                        Outcome::Taken,
                        "acted",
                        format!("{note} ({})", rule.trigger.summary()),
                        &key,
                    );
                    d.warning = warning;
                    out.push(d);
                }
                Err(e) => {
                    state.consecutive_failures += 1;
                    *state.rule_failures.entry(rule.name.clone()).or_insert(0) += 1;
                    out.push(cx.decision(
                        rule,
                        s,
                        &what,
                        Outcome::Failed,
                        "action_failed",
                        format!("{what} {}/{} failed: {e}", s.namespace, s.name),
                        &key,
                    ));
                    if rule_breaker_due(rule, &state) {
                        trip_rule(env, rule, &mut state, now, &mut out, &mut cx).await?;
                        tripped_rules.insert(rule.name.clone());
                    }
                    if state.consecutive_failures >= cfg.breaker_failures
                        && trip(
                            env,
                            &mut cfg_now,
                            &state,
                            now,
                            &mut out,
                            &mut cx,
                            "actions kept failing",
                        )
                        .await?
                    {
                        break 'rules;
                    }
                }
            }
        }
    }
    // Conditions that no longer hold anywhere (rule or machine deleted) do not linger.
    if live {
        state.first_seen.retain(|k, _| seen.contains(k));
        state.attempts.retain(|k, _| seen.contains(k));
    }
    finish(env, state, out, report, now, live).await
}

fn rule_breaker_due(rule: &Rule, state: &EngineState) -> bool {
    rule.breaker_failures
        .is_some_and(|n| state.rule_failures.get(&rule.name).copied().unwrap_or(0) >= n)
}

/// Switch ONE rule off after its own breaker count of failures in a row. The engine keeps running.
async fn trip_rule<E: Env>(
    env: &E,
    rule: &Rule,
    state: &mut EngineState,
    now: DateTime<Utc>,
    out: &mut Vec<Decision>,
    cx: &mut Ctx<'_>,
) -> Result<(), String> {
    let failures = state.rule_failures.remove(&rule.name).unwrap_or(0);
    let mut off = rule.clone();
    off.enabled = false;
    off.updated_by = "remediation-engine".into();
    off.updated_at = stamp(now);
    env.put_rule(&off).await?;
    let mut d = cx.decision(
        rule,
        &Signal::default(),
        "rule",
        Outcome::Engine,
        "rule_breaker",
        format!(
            "Rule {} switched itself off after {failures} failure(s) in a row (its breaker_failures). The engine keeps running; an Admin enables the rule again.",
            rule.name
        ),
        &format!("{}|breaker", rule.name),
    );
    d.trigger = rule.trigger.summary();
    out.push(d);
    Ok(())
}

/// Switch the engine off. Returns whether it did.
async fn trip<E: Env>(
    env: &E,
    cfg: &mut Config,
    state: &EngineState,
    now: DateTime<Utc>,
    out: &mut Vec<Decision>,
    cx: &mut Ctx<'_>,
    why: &str,
) -> Result<bool, String> {
    cfg.enabled = false;
    cfg.tripped = Some(Tripped {
        at: stamp(now),
        reason: why.to_string(),
        failures: state.consecutive_failures,
    });
    cfg.updated_by = "remediation-engine".into();
    cfg.updated_at = stamp(now);
    env.save_config(cfg).await?;
    let probe = Rule {
        name: "-".into(),
        description: String::new(),
        enabled: true,
        trigger: Trigger::HealthBelow {
            score: 1,
            for_minutes: 1,
        },
        action: Action::Restart,
        approval_required: false,
        namespaces: vec![],
        cooldown_secs: None,
        max_per_hour: None,
        breaker_failures: None,
        updated_by: String::new(),
        updated_at: String::new(),
    };
    let sig = Signal::default();
    let mut d = cx.decision(
        &probe,
        &sig,
        "engine",
        Outcome::Engine,
        "breaker",
        format!(
            "Circuit breaker tripped after {} failure(s) in a row ({why}). The engine is switched off until an Admin turns it on again.",
            state.consecutive_failures
        ),
        "engine|breaker",
    );
    d.rule = String::new();
    d.trigger = String::new();
    out.push(d);
    Ok(true)
}

async fn finish<E: Env>(
    env: &E,
    mut state: EngineState,
    out: Vec<Decision>,
    mut report: Report,
    now: DateTime<Utc>,
    live: bool,
) -> Result<Report, String> {
    if live {
        let extra = state.done.len().saturating_sub(DONE_MAX);
        state.done.drain(..extra);
        state.actions.retain(|a| within(a, now, 86_400));
        state.last_skip.retain(|_, (_, at)| {
            parse_t(at).is_some_and(|t| now.signed_duration_since(t) < Duration::hours(2))
        });
        state.last_tick = Some(stamp(now));
        env.save_state(&state).await?;
        if !out.is_empty() {
            env.record(&out).await;
        }
    }
    report.decisions = out;
    Ok(report)
}

// ── Changes by a person ────────────────────────────────────────────

#[derive(Debug, PartialEq)]
pub enum ControlError {
    Invalid(String),
    NotFound(String),
    Cluster(String),
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ControlError::Invalid(m) | ControlError::NotFound(m) | ControlError::Cluster(m) => {
                f.write_str(m)
            }
        }
    }
}

impl From<String> for ControlError {
    fn from(m: String) -> Self {
        ControlError::Cluster(m)
    }
}

/// The kill switch: switches the engine off at once. Safe, so it needs no confirmation.
pub async fn kill<E: Env>(
    env: &E,
    by: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<Config, ControlError> {
    let mut c = env.config().await?;
    c.enabled = false;
    c.updated_by = by.to_string();
    c.updated_at = stamp(now);
    env.save_config(&c).await?;
    env.audit(
        by,
        "remediation-kill",
        "success",
        &format!("Remediation engine switched off. {reason}"),
    )
    .await;
    Ok(c)
}

/// Turn the engine on in `dry-run` (records only) or `live`. Live needs the typed confirmation.
pub async fn enable<E: Env>(
    env: &E,
    by: &str,
    mode: &str,
    confirm: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Config, ControlError> {
    let dry = match mode {
        "dry-run" => true,
        "live" => {
            if confirm != Some(TYPED_CONFIRM) {
                return Err(ControlError::Invalid(format!(
                    "Going live lets the engine restart and start machines. Send confirm: '{TYPED_CONFIRM}'."
                )));
            }
            false
        }
        _ => return Err(ControlError::Invalid("mode is 'dry-run' or 'live'".into())),
    };
    let mut c = env.config().await?;
    c.enabled = true;
    c.dry_run = dry;
    c.tripped = None;
    c.updated_by = by.to_string();
    c.updated_at = stamp(now);
    env.save_config(&c).await?;
    env.audit(
        by,
        "remediation-enable",
        "success",
        &format!("Remediation engine enabled in {mode} mode."),
    )
    .await;
    Ok(c)
}

pub async fn set_limits<E: Env>(
    env: &E,
    by: &str,
    patch: &ConfigPatch,
    now: DateTime<Utc>,
) -> Result<Config, ControlError> {
    let mut c = env.config().await?;
    patch.apply(&mut c).map_err(ControlError::Invalid)?;
    c.updated_by = by.to_string();
    c.updated_at = stamp(now);
    env.save_config(&c).await?;
    env.audit(
        by,
        "remediation-limits",
        "success",
        "Remediation limits changed.",
    )
    .await;
    Ok(c)
}

pub async fn put_rule<E: Env>(
    env: &E,
    by: &str,
    mut rule: Rule,
    now: DateTime<Utc>,
) -> Result<Rule, ControlError> {
    rule.validate().map_err(ControlError::Invalid)?;
    rule.updated_by = by.to_string();
    rule.updated_at = stamp(now);
    env.put_rule(&rule).await?;
    env.audit(
        by,
        "remediation-rule-put",
        "success",
        &format!(
            "Rule {} saved: {} -> {} ({}).",
            rule.name,
            rule.trigger.summary(),
            rule.action.word(),
            if rule.enabled { "enabled" } else { "disabled" }
        ),
    )
    .await;
    Ok(rule)
}

pub async fn delete_rule<E: Env>(env: &E, by: &str, name: &str) -> Result<(), ControlError> {
    if !env.delete_rule(name).await? {
        return Err(ControlError::NotFound(format!("no rule named {name}")));
    }
    env.audit(
        by,
        "remediation-rule-delete",
        "success",
        &format!("Rule {name} deleted."),
    )
    .await;
    Ok(())
}

// ── Status ─────────────────────────────────────────────────────────

pub async fn status<E: Env>(env: &E, now: DateTime<Utc>) -> Result<Value, String> {
    let cfg = env.config().await?;
    let rules = env.rules().await?;
    let state = env.load_state().await?;
    let history = env.history().await?;
    let hour = state
        .actions
        .iter()
        .filter(|a| within(a, now, 3600))
        .count();
    let summaries: Vec<Value> = rules
        .iter()
        .map(|r| {
            json!({
                "name": r.name, "description": r.description, "enabled": r.enabled,
                "trigger": r.trigger.summary(), "action": r.action.word(),
                "approval_required": r.approval_required, "namespaces": r.namespaces,
                "cooldown_secs": r.cooldown_secs, "max_per_hour": r.max_per_hour,
                "breaker_failures": r.breaker_failures,
                "failures_in_a_row": state.rule_failures.get(&r.name).copied().unwrap_or(0),
                "rule": r,
            })
        })
        .collect();
    Ok(json!({
        "mock_only": true,
        "label": MOCK_ONLY,
        "engine": {
            "state": cfg.state(),
            "enabled": cfg.enabled,
            "dry_run": cfg.dry_run,
            "tripped": cfg.tripped,
            "updated_by": cfg.updated_by,
            "updated_at": cfg.updated_at,
            "last_tick": state.last_tick,
            "consecutive_failures": state.consecutive_failures,
            "actions_last_hour": hour,
            "awaiting_verification": state.pending.len(),
        },
        "limits": {
            "max_actions_per_hour": cfg.max_actions_per_hour,
            "max_actions_per_machine_per_hour": cfg.max_actions_per_machine_per_hour,
            "max_concurrent": cfg.max_concurrent,
            "cooldown_secs": cfg.cooldown_secs,
            "breaker_failures": cfg.breaker_failures,
            "verify_after_secs": cfg.verify_after_secs,
            "protected_namespaces": cfg.protected_namespaces,
        },
        "allowed_actions": ["restart", "start", "repair", "scale", "notify"],
        "never": ["delete", "fence", "migrate"],
        "maintenance_windows": "Before a restart, start, repair or scale the engine consults the maintenance-window policy. Advisory (the default): it acts and the decision carries a warning. Enforce: outside an open window the action is deferred (not a failure, not counted by the breaker) and retried while the signal persists. notify and approval proposals are not held back.",
        "rules": summaries,
        "decisions": history.into_iter().take(50).collect::<Vec<_>>(),
    }))
}

// ── HTTP ───────────────────────────────────────────────────────────

type Failure = (StatusCode, Json<Value>);

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/remediation/status", get(status_route))
        .route("/remediation/decisions", get(decisions_route))
        .route("/remediation/rules", get(rules_route))
        .route(
            "/remediation/rules/:name",
            get(rule_route)
                .put(put_rule_route)
                .delete(delete_rule_route),
        )
        .route("/remediation/dryrun", post(dryrun_route))
        .route("/remediation/kill", post(kill_route))
        .route("/remediation/enable", post(enable_route))
        .route("/remediation/config", put(config_route))
        .with_state(state)
}

fn failure(e: ControlError) -> Failure {
    let (code, tag) = match &e {
        ControlError::Invalid(_) => (StatusCode::BAD_REQUEST, "INVALID"),
        ControlError::NotFound(_) => (StatusCode::NOT_FOUND, "NOT_FOUND"),
        ControlError::Cluster(_) => (StatusCode::BAD_GATEWAY, "CLUSTER_UNAVAILABLE"),
    };
    (
        code,
        Json(json!({ "error": tag, "message": e.to_string() })),
    )
}

fn bad_gateway(m: String) -> Failure {
    failure(ControlError::Cluster(m))
}

async fn env_of(state: &SharedState) -> super::remediation_kube::KubeEnv {
    let s = state.read().await;
    super::remediation_kube::KubeEnv::new(s.kube_client.clone(), s.namespace.clone())
}

fn who(auth: Option<Extension<AuthContext>>) -> String {
    auth.map(|a| a.0.subject).unwrap_or_default()
}

async fn status_route(State(state): State<SharedState>) -> Result<Json<Value>, Failure> {
    let env = env_of(&state).await;
    status(&env, Utc::now())
        .await
        .map(Json)
        .map_err(bad_gateway)
}

async fn decisions_route(State(state): State<SharedState>) -> Result<Json<Value>, Failure> {
    let env = env_of(&state).await;
    let h = env.history().await.map_err(bad_gateway)?;
    Ok(Json(
        json!({ "mock_only": true, "label": MOCK_ONLY, "decisions": h }),
    ))
}

async fn rules_route(State(state): State<SharedState>) -> Result<Json<Value>, Failure> {
    let env = env_of(&state).await;
    let r = env.rules().await.map_err(bad_gateway)?;
    Ok(Json(
        json!({ "mock_only": true, "label": MOCK_ONLY, "rules": r }),
    ))
}

async fn rule_route(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Rule>, Failure> {
    let env = env_of(&state).await;
    let r = env.rules().await.map_err(bad_gateway)?;
    r.into_iter()
        .find(|r| r.name == name)
        .map(Json)
        .ok_or_else(|| failure(ControlError::NotFound(format!("no rule named {name}"))))
}

async fn put_rule_route(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
    body: Result<Json<Rule>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Rule>, Failure> {
    let Json(mut rule) = body.map_err(|e| failure(ControlError::Invalid(e.body_text())))?;
    if rule.name != name {
        return Err(failure(ControlError::Invalid(
            "the name in the body differs from the one in the path".into(),
        )));
    }
    rule.name = name;
    let env = env_of(&state).await;
    put_rule(&env, &who(auth), rule, Utc::now())
        .await
        .map(Json)
        .map_err(failure)
}

async fn delete_rule_route(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Failure> {
    let env = env_of(&state).await;
    delete_rule(&env, &who(auth), &name)
        .await
        .map_err(failure)?;
    Ok(Json(json!({ "deleted": name })))
}

async fn dryrun_route(State(state): State<SharedState>) -> Result<Json<Value>, Failure> {
    let env = env_of(&state).await;
    let r = tick(&env, Utc::now(), Mode::Preview)
        .await
        .map_err(bad_gateway)?;
    Ok(Json(json!({
        "mock_only": true, "label": MOCK_ONLY,
        "note": "Nothing was changed. This is what the enabled and disabled rules would do right now, if the engine were live and the conditions had held long enough.",
        "report": r,
    })))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct KillBody {
    #[serde(default)]
    reason: String,
}

async fn kill_route(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    body: Option<Json<KillBody>>,
) -> Result<Json<Value>, Failure> {
    let env = env_of(&state).await;
    let reason = body.map(|b| b.0.reason).unwrap_or_default();
    let c = kill(&env, &who(auth), &reason, Utc::now())
        .await
        .map_err(failure)?;
    Ok(Json(json!({ "engine": c.state(), "config": c })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnableBody {
    mode: String,
    #[serde(default)]
    confirm: Option<String>,
}

async fn enable_route(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(b): Json<EnableBody>,
) -> Result<Json<Value>, Failure> {
    let env = env_of(&state).await;
    let c = enable(&env, &who(auth), &b.mode, b.confirm.as_deref(), Utc::now())
        .await
        .map_err(failure)?;
    Ok(Json(json!({ "engine": c.state(), "config": c })))
}

async fn config_route(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(p): Json<ConfigPatch>,
) -> Result<Json<Value>, Failure> {
    let env = env_of(&state).await;
    let c = set_limits(&env, &who(auth), &p, Utc::now())
        .await
        .map_err(failure)?;
    Ok(Json(json!({ "engine": c.state(), "config": c })))
}

#[cfg(test)]
mod tests;
