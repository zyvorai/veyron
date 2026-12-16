// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Change approvals: a disruptive request is filed as a change request, a **different** Admin approves or
//! rejects it, and an execute step re-checks everything before it runs.
//!
//! * `GET  /change-requests[?status=]`, `GET /change-requests/:id`, `GET /change-requests/actions`
//! * `POST /change-requests`: file one (Write): action, target, reason, optional planned window and expiry
//! * `POST /change-requests/:id/approve|reject` (Admin, never the requester), `.../cancel` (requester or Admin)
//! * `POST /change-requests/:id/execute` (Admin): a dry run unless `dry_run:false` and `confirm:"EXECUTE <id>"`
//!
//! State is one labelled ConfigMap per request in Veyron's namespace, updated with the ConfigMap's
//! resourceVersion, so two callers cannot both approve, or both execute, the same request. Every step is an
//! audit event and goes to the notification channels. A request that is not decided or not executed by
//! its expiry becomes `expired` and can no longer run.
//!
//! Supported actions are those with an executor in Veyron: `vm.stop`, `vm.delete`, `vm.migrate`. Others
//! are listed by `/change-requests/actions` as not implemented and are refused with 501.
//!
//! The execute step re-reads the machine and compares a preview hash made when the request was filed
//! (uid, phase, power state, node, protected label, parameters); it refuses when the machine changed. It
//! also checks the planned window and, with the window policy on `enforce`, the maintenance windows.
//! "Different Admin" compares the caller identity (API key name, user name, token subject, `cli:<user>`):
//! two people sharing one key look like one caller. Not verified on hardware.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::future::Future;

use super::maintenance_windows::{Decision, Target};
use super::window_guard::MachineFacts;
use crate::notifications::channels::Event;

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const TYPE_VALUE: &str = "change-request";
pub const DEFAULT_EXPIRY_HOURS: u32 = 72;
pub const MAX_EXPIRY_HOURS: u32 = 720;
const MAX_REASON: usize = 500;
const MAX_HISTORY: usize = 30;

pub const NOTICE: &str = "Not verified on hardware: tested against a fake cluster. Approval separates who asks from who allows; two people sharing one API key look like one caller.";

/// Actions with an executor in Veyron, and what each does.
pub const SUPPORTED: &[(&str, &str)] = &[
    ("vm.stop", "Power off a machine (its disk is kept)."),
    (
        "vm.delete",
        "Delete a machine. Refused for a machine labelled veyron.io/protected.",
    ),
    (
        "vm.migrate",
        "Start a live or cold migration of a machine, optionally to a named node.",
    ),
];

/// Actions that can be named but are not wired to approvals yet.
pub const NOT_IMPLEMENTED: &[(&str, &str)] = &[
    (
        "restore.start",
        "Guided restore has its own preview-hash flow (POST /restore/start); approving it is not built.",
    ),
    (
        "node.fence",
        "Fencing has its own plan-hash and attestation flow; approving it is not built.",
    ),
    (
        "migration.batch",
        "Batch migration has its own plan-hash flow; approving it is not built.",
    ),
    (
        "vm.batch",
        "Bulk machine actions are not built into approvals; file one request per machine.",
    ),
    (
        "node.drain",
        "Node maintenance (drain) is not built into approvals.",
    ),
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Approved,
    Rejected,
    Cancelled,
    Expired,
    Executing,
    Executed,
    Failed,
}

impl Status {
    pub fn word(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Approved => "approved",
            Status::Rejected => "rejected",
            Status::Cancelled => "cancelled",
            Status::Expired => "expired",
            Status::Executing => "executing",
            Status::Executed => "executed",
            Status::Failed => "failed",
        }
    }
    /// Can still be decided or run.
    pub fn open(self) -> bool {
        matches!(self, Status::Pending | Status::Approved)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub at: String,
    pub by: String,
    pub step: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequest {
    pub id: String,
    pub action: String,
    pub namespace: String,
    pub name: String,
    #[serde(default)]
    pub target_node: Option<String>,
    #[serde(default)]
    pub strategy: Option<String>,
    pub reason: String,
    pub requested_by: String,
    pub requested_at: String,
    pub expires_at: String,
    #[serde(default)]
    pub planned_start: Option<String>,
    #[serde(default)]
    pub planned_end: Option<String>,
    pub status: Status,
    pub preview: Preview,
    pub preview_hash: String,
    #[serde(default)]
    pub decided_by: Option<String>,
    #[serde(default)]
    pub decided_at: Option<String>,
    #[serde(default)]
    pub decision_comment: String,
    #[serde(default)]
    pub executed_by: Option<String>,
    #[serde(default)]
    pub executed_at: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub history: Vec<Step>,
}

/// What the request was made against. Its hash is checked again at execute time.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub action: String,
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub phase: String,
    pub power_state: String,
    pub node: String,
    pub protected: bool,
    pub target_node: String,
    pub strategy: String,
}

pub fn preview_of(
    action: &str,
    ns: &str,
    name: &str,
    f: &MachineFacts,
    target_node: Option<&str>,
    strategy: Option<&str>,
) -> Preview {
    Preview {
        action: action.into(),
        namespace: ns.into(),
        name: name.into(),
        uid: f.uid.clone(),
        phase: f.phase.clone(),
        power_state: f.power_state.clone(),
        node: f.node.clone().unwrap_or_default(),
        protected: super::machine_groups::is_protected(Some(&f.labels)),
        target_node: target_node.unwrap_or_default().into(),
        strategy: strategy.unwrap_or_default().into(),
    }
}

pub fn preview_hash(p: &Preview) -> String {
    // A struct serialises its fields in declaration order, so the text is stable.
    let text = serde_json::to_string(p).unwrap_or_default();
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeInput {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub namespace: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub target_node: Option<String>,
    #[serde(default)]
    pub strategy: Option<String>,
    /// RFC 3339.
    #[serde(default)]
    pub planned_start: Option<String>,
    #[serde(default)]
    pub planned_end: Option<String>,
    #[serde(default)]
    pub expiry_hours: Option<u32>,
}

#[derive(Debug)]
pub enum ChError {
    BadRequest(String),
    NotFound(String),
    Conflict(String),
    Forbidden(String),
    NotImplemented(String),
    /// 409 with a structured body (a window refusal, a failed re-check).
    Refused(serde_json::Value),
    Cluster(String),
}

impl std::fmt::Display for ChError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChError::BadRequest(m)
            | ChError::NotFound(m)
            | ChError::Conflict(m)
            | ChError::Forbidden(m)
            | ChError::NotImplemented(m)
            | ChError::Cluster(m) => f.write_str(m),
            ChError::Refused(v) => f.write_str(v["message"].as_str().unwrap_or("refused")),
        }
    }
}

impl std::error::Error for ChError {}

pub fn cm_name(id: &str) -> String {
    format!("veyron-change-{id}")
}

pub fn confirm_text(id: &str) -> String {
    format!("EXECUTE {id}")
}

fn parse_time(s: &str, what: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(s.trim())
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| format!("{what} must be an RFC 3339 time, such as 2026-02-01T22:00:00+05:30"))
}

fn new_id(now: DateTime<Utc>, actor: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let seed = format!(
        "{}-{}-{n}-{}",
        now.timestamp_nanos_opt().unwrap_or(0),
        actor,
        std::process::id()
    );
    let h = format!("{:x}", Sha256::digest(seed.as_bytes()));
    format!("cr-{}", &h[..8])
}

/// The request as filed, without the preview (the caller reads the machine).
pub fn validate(
    i: &ChangeInput,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<ChangeRequest, ChError> {
    use super::machine_groups::is_dns_name;
    let action = i.action.trim().to_string();
    if let Some((_, why)) = NOT_IMPLEMENTED.iter().find(|(a, _)| *a == action) {
        return Err(ChError::NotImplemented(format!(
            "'{action}' is not implemented for change approvals: {why}"
        )));
    }
    if !SUPPORTED.iter().any(|(a, _)| *a == action) {
        let known: Vec<&str> = SUPPORTED.iter().map(|(a, _)| *a).collect();
        return Err(ChError::BadRequest(format!(
            "Unknown action '{action}'; supported: {}",
            known.join(", ")
        )));
    }
    let bad = |m: &str| Err(ChError::BadRequest(m.to_string()));
    if !is_dns_name(i.namespace.trim()) || !is_dns_name(i.name.trim()) {
        return bad("namespace and name must be the machine's Kubernetes names");
    }
    let reason = i.reason.trim().to_string();
    if reason.chars().count() < 3 {
        return bad("Say why (reason), so the approver can judge it");
    }
    if reason.chars().count() > MAX_REASON {
        return Err(ChError::BadRequest(format!(
            "The reason is longer than {MAX_REASON} characters"
        )));
    }
    let target_node = i
        .target_node
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let strategy = i
        .strategy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if action != "vm.migrate" && (target_node.is_some() || strategy.is_some()) {
        return bad("targetNode and strategy only apply to vm.migrate");
    }
    if target_node.is_some_and(|n| !is_dns_name(n)) {
        return bad("targetNode is not a node name");
    }
    if strategy.is_some_and(|s| !["auto", "live", "cold"].contains(&s)) {
        return bad("strategy must be auto, live or cold");
    }
    let hours = i.expiry_hours.unwrap_or(DEFAULT_EXPIRY_HOURS);
    if hours == 0 || hours > MAX_EXPIRY_HOURS {
        return Err(ChError::BadRequest(format!(
            "expiryHours must be 1 to {MAX_EXPIRY_HOURS}"
        )));
    }
    let expires = now + Duration::hours(hours as i64);
    let (ps, pe) = match (i.planned_start.as_deref(), i.planned_end.as_deref()) {
        (None, None) => (None, None),
        (Some(a), Some(b)) => {
            let a = parse_time(a, "plannedStart").map_err(ChError::BadRequest)?;
            let b = parse_time(b, "plannedEnd").map_err(ChError::BadRequest)?;
            if b <= a {
                return bad("plannedEnd must be after plannedStart");
            }
            if b <= now {
                return bad("The planned window is already over");
            }
            if b > expires {
                return bad("The planned window ends after the request expires; raise expiryHours");
            }
            (Some(a.to_rfc3339()), Some(b.to_rfc3339()))
        }
        _ => return bad("Give both plannedStart and plannedEnd, or neither"),
    };
    Ok(ChangeRequest {
        id: new_id(now, actor),
        action,
        namespace: i.namespace.trim().to_string(),
        name: i.name.trim().to_string(),
        target_node: target_node.map(str::to_string),
        strategy: strategy.map(str::to_string),
        reason,
        requested_by: actor.to_string(),
        requested_at: now.to_rfc3339(),
        expires_at: expires.to_rfc3339(),
        planned_start: ps,
        planned_end: pe,
        status: Status::Pending,
        preview: Preview {
            action: String::new(),
            namespace: String::new(),
            name: String::new(),
            uid: String::new(),
            phase: String::new(),
            power_state: String::new(),
            node: String::new(),
            protected: false,
            target_node: String::new(),
            strategy: String::new(),
        },
        preview_hash: String::new(),
        decided_by: None,
        decided_at: None,
        decision_comment: String::new(),
        executed_by: None,
        executed_at: None,
        result: None,
        history: Vec::new(),
    })
}

pub fn expires(r: &ChangeRequest) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&r.expires_at)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// The status as of `now`: an open request past its expiry is expired, whatever is stored.
pub fn effective_status(r: &ChangeRequest, now: DateTime<Utc>) -> Status {
    if r.status.open() && expires(r).is_none_or(|e| now >= e) {
        Status::Expired
    } else {
        r.status
    }
}

fn push(r: &mut ChangeRequest, now: DateTime<Utc>, by: &str, step: &str, note: &str) {
    r.history.push(Step {
        at: now.to_rfc3339(),
        by: by.into(),
        step: step.into(),
        note: note.chars().take(MAX_REASON).collect(),
    });
    if r.history.len() > MAX_HISTORY {
        let extra = r.history.len() - MAX_HISTORY;
        r.history.drain(..extra);
    }
}

/// Approve or reject. Only a pending, unexpired request; never by the person who filed it.
pub fn decide(
    r: &mut ChangeRequest,
    actor: &str,
    approve: bool,
    comment: &str,
    now: DateTime<Utc>,
) -> Result<(), ChError> {
    let st = effective_status(r, now);
    if st != Status::Pending {
        return Err(ChError::Conflict(format!(
            "Change request {} is {}, not pending",
            r.id,
            st.word()
        )));
    }
    if r.requested_by == actor {
        return Err(ChError::Forbidden(
            "You filed this change request; a different Admin must approve or reject it".into(),
        ));
    }
    let comment = comment.trim();
    if !approve && comment.chars().count() < 3 {
        return Err(ChError::BadRequest(
            "Say why you reject it (comment)".into(),
        ));
    }
    r.status = if approve {
        Status::Approved
    } else {
        Status::Rejected
    };
    r.decided_by = Some(actor.to_string());
    r.decided_at = Some(now.to_rfc3339());
    r.decision_comment = comment.chars().take(MAX_REASON).collect();
    push(
        r,
        now,
        actor,
        if approve { "approved" } else { "rejected" },
        comment,
    );
    Ok(())
}

pub fn cancel(
    r: &mut ChangeRequest,
    actor: &str,
    admin: bool,
    now: DateTime<Utc>,
) -> Result<(), ChError> {
    let st = effective_status(r, now);
    if !st.open() {
        return Err(ChError::Conflict(format!(
            "Change request {} is {}",
            r.id,
            st.word()
        )));
    }
    if r.requested_by != actor && !admin {
        return Err(ChError::Forbidden(
            "Only the requester or an Admin can cancel a change request".into(),
        ));
    }
    r.status = Status::Cancelled;
    push(r, now, actor, "cancelled", "");
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub id: String,
    pub dry_run: bool,
    pub would_run: bool,
    pub checks: Vec<Check>,
    pub filed_preview_hash: String,
    pub current_preview_hash: Option<String>,
    pub window: Option<Decision>,
    pub confirm: String,
    pub notice: &'static str,
}

fn check(name: &'static str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        ok,
        detail: detail.into(),
    }
}

/// Everything the execute step re-validates, from what it just read. Pure.
pub fn recheck(
    r: &ChangeRequest,
    facts: Option<&MachineFacts>,
    window: Option<&Decision>,
    now: DateTime<Utc>,
) -> Report {
    let mut checks = Vec::new();
    let st = effective_status(r, now);
    checks.push(check(
        "approved",
        st == Status::Approved,
        match st {
            Status::Approved => format!("Approved by {}.", r.decided_by.as_deref().unwrap_or("?")),
            Status::Pending => "Not approved yet.".to_string(),
            other => format!("The request is {}.", other.word()),
        },
    ));
    if let (Some(a), Some(b)) = (r.planned_start.as_deref(), r.planned_end.as_deref()) {
        let inside = match (parse_time(a, ""), parse_time(b, "")) {
            (Ok(a), Ok(b)) => a <= now && now < b,
            _ => false,
        };
        checks.push(check(
            "planned-window",
            inside,
            if inside {
                format!("Inside the planned window {a} to {b}.")
            } else {
                format!("Outside the planned window {a} to {b}.")
            },
        ));
    }
    let mut current = None;
    match facts {
        None => checks.push(check("preview", false, "The machine no longer exists.")),
        Some(f) => {
            let p = preview_of(
                &r.action,
                &r.namespace,
                &r.name,
                f,
                r.target_node.as_deref(),
                r.strategy.as_deref(),
            );
            let h = preview_hash(&p);
            let same = h == r.preview_hash;
            checks.push(check(
                "preview",
                same,
                if same {
                    "The machine is as it was when the request was filed.".to_string()
                } else {
                    format!(
                        "The machine changed since the request was filed (was {}/{}/{} on '{}', now {}/{}/{} on '{}'). File a new request.",
                        r.preview.uid.chars().take(8).collect::<String>(),
                        r.preview.phase,
                        r.preview.power_state,
                        r.preview.node,
                        p.uid.chars().take(8).collect::<String>(),
                        p.phase,
                        p.power_state,
                        p.node
                    )
                },
            ));
            if r.action == "vm.delete" {
                checks.push(check(
                    "not-protected",
                    !p.protected,
                    if p.protected {
                        "The machine is labelled veyron.io/protected; Veyron does not delete it."
                    } else {
                        "Not labelled protected."
                    },
                ));
            }
            current = Some(h);
        }
    }
    if let Some(d) = window {
        let blocked = d.would_block;
        checks.push(check(
            "maintenance-window",
            !blocked,
            if !d.allowed && !blocked {
                format!(
                    "Outside its maintenance window (advisory, not enforced). {}",
                    d.reason
                )
            } else {
                d.reason.clone()
            },
        ));
    }
    Report {
        id: r.id.clone(),
        dry_run: true,
        would_run: checks.iter().all(|c| c.ok),
        checks,
        filed_preview_hash: r.preview_hash.clone(),
        current_preview_hash: current,
        window: window.cloned(),
        confirm: confirm_text(&r.id),
        notice: NOTICE,
    }
}

/// What is announced for a step.
pub fn change_event(r: &ChangeRequest, step: &str, by: &str, now: DateTime<Utc>) -> Event {
    let (name, severity) = match step {
        "filed" => ("Change request filed", "info"),
        "approved" => ("Change request approved", "info"),
        "rejected" => ("Change request rejected", "info"),
        "cancelled" => ("Change request cancelled", "info"),
        "expired" => ("Change request expired", "warning"),
        "executed" => ("Change executed", "info"),
        "failed" => ("Change failed", "warning"),
        _ => ("Change request", "info"),
    };
    let message = match step {
        "filed" => format!(
            "{by} asks to {} {}/{}: {} (expires {}). Approve with: veyron change-approve {}",
            r.action, r.namespace, r.name, r.reason, r.expires_at, r.id
        ),
        "expired" => format!(
            "Change request {} ({} {}/{}) expired without being completed.",
            r.id, r.action, r.namespace, r.name
        ),
        "executed" | "failed" => format!(
            "{} {}/{} by {by}: {}",
            r.action,
            r.namespace,
            r.name,
            r.result.as_deref().unwrap_or("")
        ),
        _ => format!(
            "{by} {step} change request {} ({} {}/{}).",
            r.id, r.action, r.namespace, r.name
        ),
    };
    Event {
        id: format!("change-{}-{step}", r.id),
        name: name.into(),
        severity: severity.into(),
        message,
        object_kind: "ChangeRequest".into(),
        object_name: r.id.clone(),
        namespace: r.namespace.clone(),
        source: "veyron-change".into(),
        fired_at: now.to_rfc3339(),
    }
}

/// One audit record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audit {
    pub actor: String,
    pub action: String,
    pub outcome: &'static str,
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub detail: String,
}

/// The world the service runs against: the store, the cluster, audit and notifications.
pub trait Env: Sync {
    fn list(&self) -> impl Future<Output = Result<Vec<ChangeRequest>, ChError>> + Send;
    fn get(&self, id: &str) -> impl Future<Output = Result<ChangeRequest, ChError>> + Send;
    fn create(&self, r: &ChangeRequest) -> impl Future<Output = Result<(), ChError>> + Send;
    /// Read, change and write back as one step; a concurrent writer makes it retry or fail with 409.
    fn update(
        &self,
        id: &str,
        f: &(dyn Fn(&mut ChangeRequest) -> Result<(), ChError> + Send + Sync),
    ) -> impl Future<Output = Result<ChangeRequest, ChError>> + Send;
    fn facts(
        &self,
        ns: &str,
        name: &str,
    ) -> impl Future<Output = Result<Option<MachineFacts>, ChError>> + Send;
    fn decision(
        &self,
        t: &Target,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<Decision, ChError>> + Send;
    fn run(&self, r: &ChangeRequest) -> impl Future<Output = Result<String, String>> + Send;
    fn audit(&self, a: Audit) -> impl Future<Output = ()> + Send;
    fn notify(&self, e: Event) -> impl Future<Output = ()> + Send;
}

async fn record<E: Env>(
    env: &E,
    r: &ChangeRequest,
    step: &str,
    by: &str,
    outcome: &'static str,
    detail: &str,
    now: DateTime<Utc>,
) {
    env.audit(Audit {
        actor: by.into(),
        action: format!("change.{step}"),
        outcome,
        id: r.id.clone(),
        namespace: r.namespace.clone(),
        name: r.name.clone(),
        detail: detail.into(),
    })
    .await;
    if outcome == "success" {
        env.notify(change_event(r, step, by, now)).await;
    }
}

pub async fn file<E: Env>(
    env: &E,
    input: &ChangeInput,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<(ChangeRequest, Option<Decision>), ChError> {
    let mut r = validate(input, actor, now)?;
    let facts = env
        .facts(&r.namespace, &r.name)
        .await?
        .ok_or_else(|| ChError::NotFound(format!("No machine {}/{}", r.namespace, r.name)))?;
    let p = preview_of(
        &r.action,
        &r.namespace,
        &r.name,
        &facts,
        r.target_node.as_deref(),
        r.strategy.as_deref(),
    );
    if r.action == "vm.delete" && p.protected {
        return Err(ChError::Conflict(format!(
            "{}/{} is labelled veyron.io/protected; Veyron does not delete it",
            r.namespace, r.name
        )));
    }
    r.preview_hash = preview_hash(&p);
    r.preview = p;
    // In enforce mode the plan itself must fall inside a window that covers the machine.
    let at = r
        .planned_start
        .as_deref()
        .and_then(|s| parse_time(s, "").ok())
        .unwrap_or(now);
    let decision = env.decision(&facts.target(&r.namespace), at).await?;
    if decision.would_block {
        return Err(ChError::Refused(super::window_guard::blocked_body(
            &r.action, &decision,
        )));
    }
    let why = r.reason.clone();
    push(&mut r, now, actor, "filed", &why);
    env.create(&r).await?;
    record(env, &r, "filed", actor, "success", &r.reason, now).await;
    Ok((r, Some(decision).filter(|d| d.covered)))
}

pub async fn approve_or_reject<E: Env>(
    env: &E,
    id: &str,
    actor: &str,
    approve: bool,
    comment: &str,
    now: DateTime<Utc>,
) -> Result<ChangeRequest, ChError> {
    let step = if approve { "approved" } else { "rejected" };
    let out = env
        .update(id, &|r| decide(r, actor, approve, comment, now))
        .await;
    match out {
        Ok(r) => {
            record(env, &r, step, actor, "success", comment, now).await;
            Ok(r)
        }
        Err(e) => {
            if let Ok(r) = env.get(id).await {
                record(env, &r, step, actor, "denied", &e.to_string(), now).await;
            }
            Err(e)
        }
    }
}

pub async fn cancel_request<E: Env>(
    env: &E,
    id: &str,
    actor: &str,
    admin: bool,
    now: DateTime<Utc>,
) -> Result<ChangeRequest, ChError> {
    let r = env.update(id, &|r| cancel(r, actor, admin, now)).await?;
    record(env, &r, "cancelled", actor, "success", "", now).await;
    Ok(r)
}

#[derive(Debug)]
pub enum Executed {
    DryRun(Box<Report>),
    Done(Box<ChangeRequest>),
}

pub async fn execute<E: Env>(
    env: &E,
    id: &str,
    actor: &str,
    dry_run: bool,
    confirm: &str,
    now: DateTime<Utc>,
) -> Result<Executed, ChError> {
    let r = env.get(id).await?;
    let facts = env.facts(&r.namespace, &r.name).await?;
    let target = facts
        .as_ref()
        .map(|f| f.target(&r.namespace))
        .unwrap_or_else(|| Target {
            namespace: Some(r.namespace.clone()),
            ..Default::default()
        });
    let window = env.decision(&target, now).await?;
    let mut report = recheck(&r, facts.as_ref(), Some(&window), now);
    if dry_run {
        return Ok(Executed::DryRun(Box::new(report)));
    }
    if confirm.trim() != confirm_text(&r.id) {
        return Err(ChError::BadRequest(format!(
            "Type the confirmation exactly: {}",
            confirm_text(&r.id)
        )));
    }
    report.dry_run = false;
    if !report.would_run {
        let why: Vec<String> = report
            .checks
            .iter()
            .filter(|c| !c.ok)
            .map(|c| c.detail.clone())
            .collect();
        env.audit(Audit {
            actor: actor.into(),
            action: "change.execute".into(),
            outcome: "denied",
            id: r.id.clone(),
            namespace: r.namespace.clone(),
            name: r.name.clone(),
            detail: why.join(" "),
        })
        .await;
        return Err(ChError::Refused(serde_json::json!({
            "error": "CHANGE_RECHECK_FAILED",
            "message": format!("Not executed: {}", why.join(" ")),
            "report": report,
        })));
    }
    // Claim it: only one caller moves approved to executing.
    let claimed = env
        .update(id, &|r| {
            if effective_status(r, now) != Status::Approved {
                return Err(ChError::Conflict(format!(
                    "Change request {} is {}, not approved",
                    r.id,
                    effective_status(r, now).word()
                )));
            }
            r.status = Status::Executing;
            r.executed_by = Some(actor.to_string());
            r.executed_at = Some(now.to_rfc3339());
            push(r, now, actor, "executing", "");
            Ok(())
        })
        .await?;
    let outcome = env.run(&claimed).await;
    let (step, label) = if outcome.is_ok() {
        ("executed", "success")
    } else {
        ("failed", "failure")
    };
    let text = match &outcome {
        Ok(m) | Err(m) => m.clone(),
    };
    let finished = env
        .update(id, &|r| {
            r.status = if outcome.is_ok() {
                Status::Executed
            } else {
                Status::Failed
            };
            r.result = Some(text.clone());
            push(r, now, actor, step, &text);
            Ok(())
        })
        .await?;
    env.audit(Audit {
        actor: actor.into(),
        action: "change.execute".into(),
        outcome: label,
        id: finished.id.clone(),
        namespace: finished.namespace.clone(),
        name: finished.name.clone(),
        detail: text,
    })
    .await;
    env.notify(change_event(&finished, step, actor, now)).await;
    Ok(Executed::Done(Box::new(finished)))
}

/// Mark open requests that ran out of time as expired, once each.
pub async fn sweep<E: Env>(env: &E, now: DateTime<Utc>) -> Result<usize, ChError> {
    let mut n = 0;
    for r in env.list().await? {
        if r.status.open() && effective_status(&r, now) == Status::Expired {
            let done = env
                .update(&r.id, &|x| {
                    if !x.status.open() {
                        return Err(ChError::Conflict("already settled".into()));
                    }
                    x.status = Status::Expired;
                    push(x, now, "veyron", "expired", "");
                    Ok(())
                })
                .await;
            if let Ok(done) = done {
                record(
                    env,
                    &done,
                    "expired",
                    "veyron",
                    "success",
                    "no decision or execution before expiry",
                    now,
                )
                .await;
                n += 1;
            }
        }
    }
    Ok(n)
}

pub fn overview_counts(list: &[ChangeRequest], now: DateTime<Utc>) -> serde_json::Value {
    let mut c = std::collections::BTreeMap::new();
    for r in list {
        *c.entry(effective_status(r, now).word()).or_insert(0u32) += 1;
    }
    serde_json::json!(c)
}

/// What `GET /change-requests/actions` says.
pub fn actions_body() -> serde_json::Value {
    serde_json::json!({
        "supported": SUPPORTED.iter().map(|(a, d)| serde_json::json!({"action": a, "description": d})).collect::<Vec<_>>(),
        "notImplemented": NOT_IMPLEMENTED.iter().map(|(a, d)| serde_json::json!({"action": a, "reason": d})).collect::<Vec<_>>(),
        "defaultExpiryHours": DEFAULT_EXPIRY_HOURS,
        "maxExpiryHours": MAX_EXPIRY_HOURS,
        "notice": NOTICE,
    })
}

pub use kube_env::{KubeEnv, router, spawn};

mod kube_env {
    use super::*;
    use crate::api::auth_context::{AuthContext, role_rank};
    use crate::api::handlers::maintenance_windows as mw;
    use crate::api::http_server::web::{ApiRole, SharedState};
    use crate::api::vm_backend::{MigrateRequest, VmBackend};
    use crate::kube::KubeClient;
    use axum::{
        Extension, Json, Router,
        extract::{Path, Query, State},
        http::StatusCode,
        routing::{get, post},
    };
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, ListParams, ObjectMeta, PostParams};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    type Reply = (StatusCode, Json<Value>);

    pub struct KubeEnv {
        pub kube: KubeClient,
        pub ns: String,
    }

    impl KubeEnv {
        pub fn new(kube: KubeClient, ns: String) -> Self {
            Self { kube, ns }
        }
        fn cms(&self) -> Api<ConfigMap> {
            Api::namespaced(self.kube.client(), &self.ns)
        }
    }

    fn cluster(e: impl std::fmt::Display) -> ChError {
        ChError::Cluster(e.to_string())
    }

    fn parse(cm: &ConfigMap) -> Option<ChangeRequest> {
        serde_json::from_str(cm.data.as_ref()?.get("request")?).ok()
    }

    fn data(r: &ChangeRequest) -> BTreeMap<String, String> {
        BTreeMap::from([(
            "request".to_string(),
            serde_json::to_string(r).unwrap_or_default(),
        )])
    }

    impl Env for KubeEnv {
        async fn list(&self) -> Result<Vec<ChangeRequest>, ChError> {
            let lp = ListParams::default().labels(&format!("{TYPE_LABEL}={TYPE_VALUE}"));
            let mut out: Vec<ChangeRequest> = self
                .cms()
                .list(&lp)
                .await
                .map_err(cluster)?
                .items
                .iter()
                .filter_map(parse)
                .collect();
            out.sort_by(|a, b| b.requested_at.cmp(&a.requested_at));
            Ok(out)
        }

        async fn get(&self, id: &str) -> Result<ChangeRequest, ChError> {
            if !id.starts_with("cr-") || id.len() > 20 {
                return Err(ChError::NotFound(format!("No change request '{id}'")));
            }
            match self.cms().get_opt(&cm_name(id)).await {
                Ok(Some(cm)) => {
                    parse(&cm).ok_or_else(|| cluster(format!("Change request {id} is unreadable")))
                }
                Ok(None) => Err(ChError::NotFound(format!("No change request '{id}'"))),
                Err(e) => Err(cluster(e)),
            }
        }

        async fn create(&self, r: &ChangeRequest) -> Result<(), ChError> {
            let cm = ConfigMap {
                metadata: ObjectMeta {
                    name: Some(cm_name(&r.id)),
                    namespace: Some(self.ns.clone()),
                    labels: Some(BTreeMap::from([(
                        TYPE_LABEL.to_string(),
                        TYPE_VALUE.to_string(),
                    )])),
                    ..Default::default()
                },
                data: Some(data(r)),
                ..Default::default()
            };
            self.cms()
                .create(&PostParams::default(), &cm)
                .await
                .map(|_| ())
                .map_err(cluster)
        }

        async fn update(
            &self,
            id: &str,
            f: &(dyn Fn(&mut ChangeRequest) -> Result<(), ChError> + Send + Sync),
        ) -> Result<ChangeRequest, ChError> {
            let api = self.cms();
            for _ in 0..4 {
                let mut cm = match api.get_opt(&cm_name(id)).await {
                    Ok(Some(cm)) => cm,
                    Ok(None) => return Err(ChError::NotFound(format!("No change request '{id}'"))),
                    Err(e) => return Err(cluster(e)),
                };
                let mut r = parse(&cm)
                    .ok_or_else(|| cluster(format!("Change request {id} is unreadable")))?;
                f(&mut r)?;
                cm.data = Some(data(&r));
                match api.replace(&cm_name(id), &PostParams::default(), &cm).await {
                    Ok(_) => return Ok(r),
                    // Someone else wrote first: read again, so the checks run on what is stored now.
                    Err(kube::Error::Api(e)) if e.code == 409 => continue,
                    Err(e) => return Err(cluster(e)),
                }
            }
            Err(ChError::Conflict(
                "The change request kept changing; try again".into(),
            ))
        }

        async fn facts(&self, ns: &str, name: &str) -> Result<Option<MachineFacts>, ChError> {
            match VmBackend::for_client(&self.kube).get(ns, name).await {
                Ok(m) => Ok(Some(super::super::window_guard::machine_facts(&m))),
                Err(e) => {
                    let not_found = matches!(e.downcast_ref::<kube::Error>(), Some(kube::Error::Api(a)) if a.code == 404)
                        || e.to_string().to_lowercase().contains("not found");
                    if not_found { Ok(None) } else { Err(cluster(e)) }
                }
            }
        }

        async fn decision(&self, t: &Target, at: DateTime<Utc>) -> Result<Decision, ChError> {
            mw::window_decision(self.kube.client(), &self.ns, t, at)
                .await
                .map_err(cluster)
        }

        async fn run(&self, r: &ChangeRequest) -> Result<String, String> {
            let vm = VmBackend::for_client(&self.kube);
            match r.action.as_str() {
                "vm.stop" => vm
                    .stop(&r.namespace, &r.name)
                    .await
                    .map(|_| format!("Stopped {}/{}", r.namespace, r.name))
                    .map_err(|e| e.to_string()),
                "vm.delete" => vm
                    .delete(&r.namespace, &r.name)
                    .await
                    .map(|_| format!("Deleted {}/{}", r.namespace, r.name))
                    .map_err(|e| e.to_string()),
                "vm.migrate" => {
                    let req = MigrateRequest {
                        target_node: r.target_node.clone(),
                        strategy: r.strategy.clone(),
                        ..Default::default()
                    };
                    match vm.migrate(&r.namespace, &r.name, &req).await {
                        Ok(m) => Ok(format!(
                            "Started migration {m} for {}/{}",
                            r.namespace, r.name
                        )),
                        Err(e) => Err(
                            match e.downcast_ref::<crate::api::vm_backend::MigrationBlocked>() {
                                Some(b) => b.0.clone(),
                                None => e.to_string(),
                            },
                        ),
                    }
                }
                other => Err(format!("'{other}' has no executor")),
            }
        }

        async fn audit(&self, a: Audit) {
            let severity = if a.outcome == "success" {
                "low"
            } else {
                "medium"
            };
            let mut ev = crate::soc::event::SecurityEvent::new(
                "audit",
                severity,
                "veyron-change",
                format!(
                    "{} {}/{} (change {}) - {}",
                    a.action, a.namespace, a.name, a.id, a.outcome
                ),
            )
            .with_actor(&a.actor)
            .with_action(&a.action)
            .with_target(format!("{}/{}", a.namespace, a.name))
            .with_outcome(a.outcome)
            .with_namespace(&a.namespace)
            .with_vm(&a.name);
            ev.labels.insert("change_id".into(), a.id.clone());
            ev.labels.insert("via".into(), "change-approval".into());
            ev.labels
                .insert("detail".into(), a.detail.chars().take(200).collect());
            crate::soc::store::append_events(&self.kube.client(), &self.ns, vec![ev]).await;
        }

        async fn notify(&self, e: Event) {
            let client = self.kube.client();
            let recipients = crate::notifications::worker::recipients(&client, &self.ns).await;
            if !recipients.iter().any(|r| r.channel.enabled) {
                return;
            }
            let t = crate::notifications::worker::Transition::Triggered(e);
            let send = crate::notifications::worker::dispatch(
                &client,
                &self.ns,
                &recipients,
                &t,
                crate::notifications::channels::NetPolicy::from_env(),
            );
            if tokio::time::timeout(std::time::Duration::from_secs(10), send)
                .await
                .is_err()
            {
                log::warn!("change approvals: notification timed out");
            }
        }
    }

    impl ChError {
        pub fn reply(&self) -> Reply {
            let code = match self {
                ChError::BadRequest(_) => StatusCode::BAD_REQUEST,
                ChError::NotFound(_) => StatusCode::NOT_FOUND,
                ChError::Conflict(_) | ChError::Refused(_) => StatusCode::CONFLICT,
                ChError::Forbidden(_) => StatusCode::FORBIDDEN,
                ChError::NotImplemented(_) => StatusCode::NOT_IMPLEMENTED,
                ChError::Cluster(_) => StatusCode::BAD_GATEWAY,
            };
            match self {
                ChError::Refused(v) => (code, Json(v.clone())),
                _ => (code, Json(json!({ "error": self.to_string() }))),
            }
        }
    }

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/change-requests", get(list).post(create))
            .route("/change-requests/actions", get(actions))
            .route("/change-requests/:id", get(show))
            .route("/change-requests/:id/approve", post(approve))
            .route("/change-requests/:id/reject", post(reject))
            .route("/change-requests/:id/cancel", post(cancel_route))
            .route("/change-requests/:id/execute", post(execute_route))
            .with_state(state)
    }

    async fn env(state: &SharedState) -> KubeEnv {
        let s = state.read().await;
        KubeEnv::new(s.kube_client.clone(), s.namespace.clone())
    }

    fn view(mut r: ChangeRequest, now: DateTime<Utc>) -> ChangeRequest {
        r.status = effective_status(&r, now);
        r
    }

    #[derive(Debug, Deserialize, Default)]
    struct ListQuery {
        status: Option<String>,
    }

    async fn list(State(state): State<SharedState>, Query(q): Query<ListQuery>) -> Reply {
        let e = env(&state).await;
        match e.list().await {
            Ok(all) => {
                let now = Utc::now();
                let counts = overview_counts(&all, now);
                let rows: Vec<ChangeRequest> = all
                    .into_iter()
                    .map(|r| view(r, now))
                    .filter(|r| q.status.as_deref().is_none_or(|s| r.status.word() == s))
                    .collect();
                (
                    StatusCode::OK,
                    Json(json!({ "requests": rows, "counts": counts, "notice": NOTICE })),
                )
            }
            Err(e) => e.reply(),
        }
    }

    async fn actions() -> Reply {
        (StatusCode::OK, Json(actions_body()))
    }

    async fn show(State(state): State<SharedState>, Path(id): Path<String>) -> Reply {
        match env(&state).await.get(&id).await {
            Ok(r) => (
                StatusCode::OK,
                Json(json!({ "request": view(r, Utc::now()) })),
            ),
            Err(e) => e.reply(),
        }
    }

    async fn create(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Json(input): Json<ChangeInput>,
    ) -> Reply {
        match file(&env(&state).await, &input, &ctx.subject, Utc::now()).await {
            Ok((r, window)) => (
                StatusCode::CREATED,
                Json(json!({ "request": r, "window": window, "notice": NOTICE })),
            ),
            Err(e) => e.reply(),
        }
    }

    #[derive(Debug, Deserialize, Default)]
    #[serde(deny_unknown_fields)]
    struct CommentBody {
        #[serde(default)]
        comment: String,
    }

    async fn approve(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Path(id): Path<String>,
        body: Option<Json<CommentBody>>,
    ) -> Reply {
        decide_route(state, ctx, id, true, body.map(|b| b.0).unwrap_or_default()).await
    }

    async fn reject(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Path(id): Path<String>,
        body: Option<Json<CommentBody>>,
    ) -> Reply {
        decide_route(state, ctx, id, false, body.map(|b| b.0).unwrap_or_default()).await
    }

    async fn decide_route(
        state: SharedState,
        ctx: AuthContext,
        id: String,
        yes: bool,
        b: CommentBody,
    ) -> Reply {
        match approve_or_reject(
            &env(&state).await,
            &id,
            &ctx.subject,
            yes,
            &b.comment,
            Utc::now(),
        )
        .await
        {
            Ok(r) => (StatusCode::OK, Json(json!({ "request": r }))),
            Err(e) => e.reply(),
        }
    }

    async fn cancel_route(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Path(id): Path<String>,
    ) -> Reply {
        let admin = role_rank(&ctx.role) >= role_rank(&ApiRole::Admin);
        match cancel_request(&env(&state).await, &id, &ctx.subject, admin, Utc::now()).await {
            Ok(r) => (StatusCode::OK, Json(json!({ "request": r }))),
            Err(e) => e.reply(),
        }
    }

    #[derive(Debug, Deserialize, Default)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct ExecuteBody {
        /// Defaults to true: nothing runs unless the body says `dryRun:false` and the confirmation is typed.
        #[serde(default)]
        dry_run: Option<bool>,
        #[serde(default)]
        confirm: String,
    }

    async fn execute_route(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Path(id): Path<String>,
        body: Option<Json<ExecuteBody>>,
    ) -> Reply {
        let b = body.map(|b| b.0).unwrap_or_default();
        let dry = b.dry_run.unwrap_or(true);
        match execute(
            &env(&state).await,
            &id,
            &ctx.subject,
            dry,
            &b.confirm,
            Utc::now(),
        )
        .await
        {
            Ok(Executed::DryRun(rep)) => (
                StatusCode::OK,
                Json(json!({ "dryRun": true, "report": rep })),
            ),
            Ok(Executed::Done(r)) => {
                let code = if r.status == Status::Failed {
                    StatusCode::BAD_GATEWAY
                } else {
                    StatusCode::OK
                };
                (code, Json(json!({ "dryRun": false, "request": r })))
            }
            Err(e) => e.reply(),
        }
    }

    /// Expire requests nobody decided or ran. Runs on the leader replica only.
    pub fn spawn(kube: KubeClient, namespace: String) {
        let secs: u64 = std::env::var("VEYRON_CHANGE_SWEEP_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        if secs == 0 {
            log::info!("change request expiry worker disabled (VEYRON_CHANGE_SWEEP_SECS=0)");
            return;
        }
        let lease_ns =
            std::env::var("VEYRON_SCHEDULER_LEASE_NAMESPACE").unwrap_or(namespace.clone());
        let use_lease = std::env::var("VEYRON_SCHEDULER_LEASE_DISABLED").is_err();
        let holder = crate::snapshots::scheduler_lease::scheduler_holder_identity();
        tokio::spawn(async move {
            let env = KubeEnv::new(kube.clone(), namespace);
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                if use_lease {
                    match crate::snapshots::scheduler_lease::acquire_snapshot_scheduler_leader(
                        kube.client(),
                        &lease_ns,
                        &holder,
                    )
                    .await
                    {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(e) => {
                            log::warn!("change requests: leader lease: {e}");
                            continue;
                        }
                    }
                }
                if let Err(e) = sweep(&env, Utc::now()).await {
                    log::warn!("change requests: expiry sweep: {e}");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::handlers::maintenance_windows::{self as mw, Mode, Window, WindowInput};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn now() -> DateTime<Utc> {
        at("2026-03-02T10:00:00Z") // a Monday
    }

    struct Fake {
        store: Mutex<BTreeMap<String, ChangeRequest>>,
        facts: Mutex<Option<MachineFacts>>,
        windows: Mutex<Vec<Window>>,
        mode: Mutex<Mode>,
        ran: Mutex<Vec<String>>,
        run_result: Mutex<Result<String, String>>,
        audits: Mutex<Vec<Audit>>,
        events: Mutex<Vec<Event>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                store: Mutex::new(BTreeMap::new()),
                facts: Mutex::new(Some(machine("u1", "Running"))),
                windows: Mutex::new(Vec::new()),
                mode: Mutex::new(Mode::Advisory),
                ran: Mutex::new(Vec::new()),
                run_result: Mutex::new(Ok("done".into())),
                audits: Mutex::new(Vec::new()),
                events: Mutex::new(Vec::new()),
            }
        }
        fn steps(&self) -> Vec<String> {
            self.audits
                .lock()
                .unwrap()
                .iter()
                .map(|a| format!("{}:{}", a.action, a.outcome))
                .collect()
        }
    }

    fn machine(uid: &str, phase: &str) -> MachineFacts {
        MachineFacts {
            uid: uid.into(),
            labels: BTreeMap::new(),
            node: Some("n1".into()),
            phase: phase.into(),
            power_state: "Running".into(),
        }
    }

    impl Env for Fake {
        async fn list(&self) -> Result<Vec<ChangeRequest>, ChError> {
            Ok(self.store.lock().unwrap().values().cloned().collect())
        }
        async fn get(&self, id: &str) -> Result<ChangeRequest, ChError> {
            self.store
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .ok_or_else(|| ChError::NotFound(format!("No change request '{id}'")))
        }
        async fn create(&self, r: &ChangeRequest) -> Result<(), ChError> {
            self.store.lock().unwrap().insert(r.id.clone(), r.clone());
            Ok(())
        }
        async fn update(
            &self,
            id: &str,
            f: &(dyn Fn(&mut ChangeRequest) -> Result<(), ChError> + Send + Sync),
        ) -> Result<ChangeRequest, ChError> {
            let mut s = self.store.lock().unwrap();
            let r = s
                .get_mut(id)
                .ok_or_else(|| ChError::NotFound("none".into()))?;
            let mut copy = r.clone();
            f(&mut copy)?;
            *r = copy.clone();
            Ok(copy)
        }
        async fn facts(&self, _: &str, _: &str) -> Result<Option<MachineFacts>, ChError> {
            Ok(self.facts.lock().unwrap().clone())
        }
        async fn decision(&self, t: &Target, at: DateTime<Utc>) -> Result<Decision, ChError> {
            Ok(mw::evaluate(
                &self.windows.lock().unwrap(),
                t,
                *self.mode.lock().unwrap(),
                at,
            ))
        }
        async fn run(&self, r: &ChangeRequest) -> Result<String, String> {
            self.ran.lock().unwrap().push(r.action.clone());
            self.run_result.lock().unwrap().clone()
        }
        async fn audit(&self, a: Audit) {
            self.audits.lock().unwrap().push(a);
        }
        async fn notify(&self, e: Event) {
            self.events.lock().unwrap().push(e);
        }
    }

    fn input(action: &str) -> ChangeInput {
        ChangeInput {
            action: action.into(),
            namespace: "prod".into(),
            name: "db1".into(),
            reason: "kernel update".into(),
            ..Default::default()
        }
    }

    async fn filed(env: &Fake, action: &str) -> ChangeRequest {
        file(env, &input(action), "alice", now()).await.unwrap().0
    }

    async fn approved(env: &Fake, action: &str) -> ChangeRequest {
        let r = filed(env, action).await;
        approve_or_reject(env, &r.id, "bob", true, "ok", now())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn filing_records_a_preview_audits_and_notifies() {
        let env = Fake::new();
        let r = filed(&env, "vm.stop").await;
        assert_eq!(r.status, Status::Pending);
        assert_eq!(r.requested_by, "alice");
        assert_eq!(r.preview.uid, "u1");
        assert_eq!(r.preview_hash.len(), 64);
        assert_eq!(env.steps(), vec!["change.filed:success"]);
        assert_eq!(env.events.lock().unwrap()[0].name, "Change request filed");
    }

    #[tokio::test]
    async fn nobody_approves_their_own_request() {
        let env = Fake::new();
        let r = filed(&env, "vm.stop").await;
        let e = approve_or_reject(&env, &r.id, "alice", true, "", now())
            .await
            .unwrap_err();
        assert!(matches!(e, ChError::Forbidden(_)));
        assert_eq!(env.get(&r.id).await.unwrap().status, Status::Pending);
        assert!(env.steps().contains(&"change.approved:denied".to_string()));
        let e = approve_or_reject(&env, &r.id, "alice", false, "no", now())
            .await
            .unwrap_err();
        assert!(matches!(e, ChError::Forbidden(_)));
        approve_or_reject(&env, &r.id, "bob", true, "", now())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_decision_is_made_once_and_a_rejection_needs_a_reason() {
        let env = Fake::new();
        let r = filed(&env, "vm.stop").await;
        assert!(matches!(
            approve_or_reject(&env, &r.id, "bob", false, "", now())
                .await
                .unwrap_err(),
            ChError::BadRequest(_)
        ));
        let rej = approve_or_reject(&env, &r.id, "bob", false, "not this week", now())
            .await
            .unwrap();
        assert_eq!(rej.status, Status::Rejected);
        assert!(matches!(
            approve_or_reject(&env, &r.id, "carol", true, "", now())
                .await
                .unwrap_err(),
            ChError::Conflict(_)
        ));
    }

    #[tokio::test]
    async fn unsupported_actions_answer_not_implemented_and_unknown_ones_are_bad_requests() {
        let env = Fake::new();
        for a in [
            "restore.start",
            "node.fence",
            "migration.batch",
            "vm.batch",
            "node.drain",
        ] {
            let e = file(&env, &input(a), "alice", now()).await.unwrap_err();
            assert!(matches!(e, ChError::NotImplemented(_)), "{a}");
        }
        assert!(matches!(
            file(&env, &input("vm.explode"), "alice", now())
                .await
                .unwrap_err(),
            ChError::BadRequest(_)
        ));
        assert!(env.store.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn execute_is_a_dry_run_unless_told_otherwise_and_needs_the_typed_confirmation() {
        let env = Fake::new();
        let r = approved(&env, "vm.stop").await;
        match execute(&env, &r.id, "bob", true, "", now()).await.unwrap() {
            Executed::DryRun(rep) => {
                assert!(rep.would_run);
                assert_eq!(rep.confirm, format!("EXECUTE {}", r.id));
            }
            _ => panic!("dry run expected"),
        }
        assert!(env.ran.lock().unwrap().is_empty());
        assert!(matches!(
            execute(&env, &r.id, "bob", false, "yes", now()).await,
            Err(ChError::BadRequest(_))
        ));
        assert!(env.ran.lock().unwrap().is_empty());
        let Executed::Done(done) = execute(&env, &r.id, "bob", false, &confirm_text(&r.id), now())
            .await
            .unwrap()
        else {
            panic!("done expected")
        };
        assert_eq!(done.status, Status::Executed);
        assert_eq!(done.executed_by.as_deref(), Some("bob"));
        assert_eq!(*env.ran.lock().unwrap(), vec!["vm.stop"]);
        let steps = env.steps();
        assert!(steps.contains(&"change.execute:success".to_string()));
        assert_eq!(
            env.events.lock().unwrap().last().unwrap().name,
            "Change executed"
        );
    }

    #[tokio::test]
    async fn a_request_runs_at_most_once() {
        let env = Fake::new();
        let r = approved(&env, "vm.stop").await;
        let c = confirm_text(&r.id);
        execute(&env, &r.id, "bob", false, &c, now()).await.unwrap();
        let e = execute(&env, &r.id, "bob", false, &c, now()).await;
        assert!(matches!(e, Err(ChError::Refused(_))));
        assert_eq!(env.ran.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_pending_request_cannot_run() {
        let env = Fake::new();
        let r = filed(&env, "vm.stop").await;
        let e = execute(&env, &r.id, "bob", false, &confirm_text(&r.id), now()).await;
        assert!(matches!(e, Err(ChError::Refused(_))));
        assert!(env.ran.lock().unwrap().is_empty());
        assert!(env.steps().contains(&"change.execute:denied".to_string()));
    }

    #[tokio::test]
    async fn a_machine_that_changed_since_filing_is_refused() {
        let env = Fake::new();
        let r = approved(&env, "vm.delete").await;
        *env.facts.lock().unwrap() = Some(machine("u2", "Running")); // deleted and recreated
        let e = execute(&env, &r.id, "bob", false, &confirm_text(&r.id), now())
            .await
            .unwrap_err();
        let ChError::Refused(body) = e else {
            panic!("refused expected")
        };
        assert!(body["message"].as_str().unwrap().contains("changed"));
        assert!(env.ran.lock().unwrap().is_empty());
        // The stored request is untouched: still approved, not executing.
        assert_eq!(env.get(&r.id).await.unwrap().status, Status::Approved);
        *env.facts.lock().unwrap() = None;
        assert!(matches!(
            execute(&env, &r.id, "bob", false, &confirm_text(&r.id), now()).await,
            Err(ChError::Refused(_))
        ));
    }

    #[tokio::test]
    async fn expiry_stops_a_request_and_the_sweep_records_it_once() {
        let env = Fake::new();
        let r = approved(&env, "vm.stop").await;
        let later = now() + Duration::hours(DEFAULT_EXPIRY_HOURS as i64 + 1);
        assert_eq!(effective_status(&r, later), Status::Expired);
        assert!(matches!(
            execute(&env, &r.id, "bob", false, &confirm_text(&r.id), later).await,
            Err(ChError::Refused(_))
        ));
        let pending = filed(&env, "vm.stop").await;
        assert!(matches!(
            approve_or_reject(&env, &pending.id, "bob", true, "", later).await,
            Err(ChError::Conflict(_))
        ));
        assert_eq!(sweep(&env, later).await.unwrap(), 2);
        assert_eq!(sweep(&env, later).await.unwrap(), 0);
        assert_eq!(env.get(&r.id).await.unwrap().status, Status::Expired);
        assert!(
            env.steps()
                .iter()
                .filter(|s| *s == "change.expired:success")
                .count()
                == 2
        );
        assert!(
            env.events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.name == "Change request expired")
        );
    }

    #[tokio::test]
    async fn a_planned_window_is_enforced_at_execute() {
        let env = Fake::new();
        let mut i = input("vm.stop");
        i.planned_start = Some("2026-03-02T22:00:00Z".into());
        i.planned_end = Some("2026-03-02T23:00:00Z".into());
        let r = file(&env, &i, "alice", now()).await.unwrap().0;
        approve_or_reject(&env, &r.id, "bob", true, "", now())
            .await
            .unwrap();
        let c = confirm_text(&r.id);
        assert!(matches!(
            execute(&env, &r.id, "bob", false, &c, now()).await,
            Err(ChError::Refused(_))
        ));
        let inside = at("2026-03-02T22:30:00Z");
        assert!(matches!(
            execute(&env, &r.id, "bob", false, &c, inside).await,
            Ok(Executed::Done(_))
        ));
    }

    fn weekend_window() -> Window {
        mw::validate(
            &WindowInput {
                name: "sat".into(),
                kind: "recurring".into(),
                days: vec!["sat".into()],
                start_time: "22:00".into(),
                duration_minutes: 120,
                ..Default::default()
            },
            "a",
            now(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn the_window_policy_applies_only_in_enforce_mode() {
        let env = Fake::new();
        env.windows.lock().unwrap().push(weekend_window());
        // Advisory: a Monday execute goes through, the report only warns.
        let mut long = input("vm.stop");
        long.expiry_hours = Some(240);
        let r = file(&env, &long, "alice", now()).await.unwrap().0;
        approve_or_reject(&env, &r.id, "bob", true, "ok", now())
            .await
            .unwrap();
        let Executed::DryRun(rep) = execute(&env, &r.id, "bob", true, "", now()).await.unwrap()
        else {
            panic!()
        };
        assert!(rep.would_run);
        assert!(
            rep.checks
                .iter()
                .any(|c| c.name == "maintenance-window" && c.detail.contains("advisory"))
        );
        // Enforce: refused with the next window named.
        *env.mode.lock().unwrap() = Mode::Enforce;
        let e = execute(&env, &r.id, "bob", false, &confirm_text(&r.id), now())
            .await
            .unwrap_err();
        let ChError::Refused(b) = e else { panic!() };
        assert!(b["message"].as_str().unwrap().contains("next one"));
        assert!(env.ran.lock().unwrap().is_empty());
        // Inside the window it runs.
        let sat = at("2026-03-07T22:30:00Z");
        assert!(matches!(
            execute(&env, &r.id, "bob", false, &confirm_text(&r.id), sat).await,
            Ok(Executed::Done(_))
        ));
        // Filing a planned time outside the window is refused in enforce mode.
        let mut i = input("vm.stop");
        i.expiry_hours = Some(240);
        i.planned_start = Some("2026-03-03T10:00:00Z".into());
        i.planned_end = Some("2026-03-03T11:00:00Z".into());
        assert!(matches!(
            file(&env, &i, "alice", now()).await,
            Err(ChError::Refused(_))
        ));
        i.planned_start = Some("2026-03-07T22:10:00Z".into());
        i.planned_end = Some("2026-03-07T23:00:00Z".into());
        assert!(file(&env, &i, "alice", now()).await.is_ok());
    }

    #[tokio::test]
    async fn a_failed_run_is_recorded_as_failed() {
        let env = Fake::new();
        *env.run_result.lock().unwrap() = Err("boom".into());
        let r = approved(&env, "vm.migrate").await;
        let Executed::Done(done) = execute(&env, &r.id, "bob", false, &confirm_text(&r.id), now())
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(done.status, Status::Failed);
        assert_eq!(done.result.as_deref(), Some("boom"));
        assert!(env.steps().contains(&"change.execute:failure".to_string()));
        assert_eq!(
            env.events.lock().unwrap().last().unwrap().severity,
            "warning"
        );
    }

    #[tokio::test]
    async fn only_the_requester_or_an_admin_cancels() {
        let env = Fake::new();
        let r = filed(&env, "vm.stop").await;
        assert!(matches!(
            cancel_request(&env, &r.id, "mallory", false, now()).await,
            Err(ChError::Forbidden(_))
        ));
        assert_eq!(
            cancel_request(&env, &r.id, "alice", false, now())
                .await
                .unwrap()
                .status,
            Status::Cancelled
        );
        assert!(matches!(
            cancel_request(&env, &r.id, "alice", false, now()).await,
            Err(ChError::Conflict(_))
        ));
    }

    #[tokio::test]
    async fn a_protected_machine_cannot_be_deleted_and_a_missing_one_cannot_be_asked_about() {
        let env = Fake::new();
        env.facts
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .labels
            .insert("veyron.io/protected".into(), "true".into());
        assert!(matches!(
            file(&env, &input("vm.delete"), "alice", now()).await,
            Err(ChError::Conflict(_))
        ));
        assert!(file(&env, &input("vm.stop"), "alice", now()).await.is_ok());
        *env.facts.lock().unwrap() = None;
        assert!(matches!(
            file(&env, &input("vm.stop"), "alice", now()).await,
            Err(ChError::NotFound(_))
        ));
    }

    #[test]
    fn input_is_validated() {
        let ok = |f: &dyn Fn(&mut ChangeInput)| {
            let mut i = input("vm.migrate");
            f(&mut i);
            validate(&i, "a", now())
        };
        assert!(ok(&|_| {}).is_ok());
        assert!(ok(&|i| i.reason = " ".into()).is_err());
        assert!(ok(&|i| i.name = "Bad_Name".into()).is_err());
        assert!(ok(&|i| i.strategy = Some("teleport".into())).is_err());
        assert!(ok(&|i| i.target_node = Some("n2".into())).is_ok());
        assert!(ok(&|i| i.expiry_hours = Some(0)).is_err());
        assert!(ok(&|i| i.expiry_hours = Some(MAX_EXPIRY_HOURS + 1)).is_err());
        assert!(ok(&|i| i.planned_start = Some("2026-03-03T10:00:00Z".into())).is_err());
        assert!(
            ok(&|i| {
                i.planned_start = Some("2026-03-03T10:00:00Z".into());
                i.planned_end = Some("2026-03-03T09:00:00Z".into());
            })
            .is_err()
        );
        assert!(
            ok(&|i| {
                i.planned_start = Some("2026-06-03T10:00:00Z".into());
                i.planned_end = Some("2026-06-03T11:00:00Z".into());
            })
            .is_err()
        ); // after the default expiry
        let mut i = input("vm.stop");
        i.target_node = Some("n2".into());
        assert!(validate(&i, "a", now()).is_err());
    }

    #[test]
    fn the_preview_hash_follows_what_matters() {
        let a = preview_of("vm.stop", "p", "m", &machine("u1", "Running"), None, None);
        let b = preview_of("vm.stop", "p", "m", &machine("u1", "Running"), None, None);
        assert_eq!(preview_hash(&a), preview_hash(&b));
        let c = preview_of("vm.stop", "p", "m", &machine("u1", "Stopped"), None, None);
        assert_ne!(preview_hash(&a), preview_hash(&c));
        let d = preview_of(
            "vm.stop",
            "p",
            "m",
            &machine("u1", "Running"),
            Some("n2"),
            None,
        );
        assert_ne!(preview_hash(&a), preview_hash(&d));
    }

    #[test]
    fn the_actions_list_names_what_is_not_built() {
        let b = actions_body();
        assert_eq!(b["supported"].as_array().unwrap().len(), SUPPORTED.len());
        assert!(
            b["notImplemented"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["action"] == "node.fence")
        );
        for (a, _) in SUPPORTED {
            assert!(!NOT_IMPLEMENTED.iter().any(|(n, _)| n == a));
        }
    }

    #[test]
    fn ids_are_unique_and_url_safe() {
        let a = new_id(now(), "x");
        let b = new_id(now(), "x");
        assert_ne!(a, b);
        assert!(a.starts_with("cr-") && a.len() == 11);
    }
}
