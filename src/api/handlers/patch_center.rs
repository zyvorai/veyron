// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Patch Center: what is patchable across Machines, and a plan for patching it. Plan-only.
//!
//! * `GET  /patch-center/status[?namespace=ns]`            inventory: capability gate and last guest read per Machine
//! * `POST /patch-center/machines/:ns/:name/check`         read the guest's pending updates (read-only), keep the result
//! * `POST /patch-center/plan`                             fleet plan: waves, rollback snapshot first, `plan_hash`
//! * `POST /patch-center/machines/:ns/:name/plan`          the same for one Machine
//! * `POST /patch-center/apply`                            Admin; answers 501, nothing is applied
//!
//! What is real: the guest read runs a read-only script through the same guest-exec relay as the rest of
//! Veyron (apt, dnf, yum or zypper; it never installs, never runs `apt-get update`) and keeps the answer in
//! a ConfigMap, so a restart loses nothing. A Machine whose state was never read is `unknown`, never
//! "current". Windows guests are gated: Veyron does not read Windows Update state.
//!
//! What is not built: executing a fleet patch run (waves, health gates, timeouts, reboot handling). The
//! one primitive that exists, `POST /vms/:ns/:name/guest/patch`, is a one-shot package upgrade with none
//! of those, so the apply endpoint refuses and says so. Plan logic is tested with fixtures; the guest read
//! has not been run against a live guest ("Not verified on hardware").

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::api::snapshot_caps::Mechanism;

pub const VERIFICATION: &str = "Not verified on hardware: the plan logic is tested with fixtures and the guest read has not been run against a live guest.";

pub const APPLY_UNAVAILABLE: &str = "Patch apply is not implemented. Veyron plans patching but does not run it: a fleet run needs waves, health gates, per-machine timeouts and reboot handling, and the only primitive that exists (POST /api/v1/vms/{ns}/{name}/guest/patch) is a one-shot package upgrade with none of those. Use this plan as a checklist and patch each machine yourself.";

pub const READ_NOTE: &str = "The guest read only reads. apt uses the package lists already on the guest and never runs apt-get update, so its counts are only as fresh as those lists (the index age is reported); dnf, yum and zypper may refresh their own metadata cache.";

/// Newest names kept per Machine, so a stored state stays small.
pub const MAX_PACKAGES: usize = 50;
/// A stored read older than this is shown with a warning in plans.
pub const STALE_HOURS: i64 = 24;
pub const MAX_MACHINES_NAMED: usize = 200;

const PKG_MANAGERS: &[&str] = &["apt", "dnf", "yum", "zypper"];

// ── Guest read ─────────────────────────────────────────────────────

/// Read-only. Prints `KEY=value` lines; see [`parse_check_output`].
pub const CHECK_SCRIPT: &str = r#"
. /etc/os-release 2>/dev/null
echo "OS=${ID:-unknown} ${VERSION_ID:-}"
echo "KERNEL=$(uname -r 2>/dev/null)"
if command -v apt-get >/dev/null 2>&1; then
  echo PKGMGR=apt
  L=$(apt-get -s -o Debug::NoLocking=1 upgrade 2>/dev/null | grep '^Inst ')
  echo "UPDATES=$(printf '%s\n' "$L" | grep -c '^Inst ')"
  echo "SECURITY=$(printf '%s\n' "$L" | grep -c -i 'security')"
  printf '%s\n' "$L" | sed -n 's/^Inst \([^ ]*\) .*/PKG=\1/p' | head -50
  if [ -f /var/run/reboot-required ]; then echo REBOOT=yes; else echo REBOOT=no; fi
  T=$(stat -c %Y /var/lib/apt/periodic/update-success-stamp 2>/dev/null || stat -c %Y /var/lib/apt/lists 2>/dev/null)
  if [ -n "$T" ]; then echo "INDEX_AGE_SECS=$(( $(date +%s) - T ))"; fi
elif command -v dnf >/dev/null 2>&1 || command -v yum >/dev/null 2>&1; then
  PM=dnf; command -v dnf >/dev/null 2>&1 || PM=yum
  echo "PKGMGR=$PM"
  L=$($PM -q check-update 2>/dev/null | awk '/^Obsoleting/{exit} NF==3 && $1 ~ /\./ {print $1}')
  echo "UPDATES=$(printf '%s\n' "$L" | grep -c .)"
  printf '%s\n' "$L" | grep . | head -50 | sed 's/^/PKG=/'
  if S=$($PM -q updateinfo list security 2>/dev/null); then echo "SECURITY=$(printf '%s\n' "$S" | awk 'NF>=3' | wc -l | tr -d ' ')"; fi
  needs-restarting -r >/dev/null 2>&1; R=$?
  if [ "$R" = 1 ]; then echo REBOOT=yes; elif [ "$R" = 0 ]; then echo REBOOT=no; else echo REBOOT=unknown; fi
elif command -v zypper >/dev/null 2>&1; then
  echo PKGMGR=zypper
  L=$(zypper -q --non-interactive lu 2>/dev/null | awk -F'|' '$1 ~ /^ *v *$/ {gsub(/ /,"",$3); print $3}')
  echo "UPDATES=$(printf '%s\n' "$L" | grep -c .)"
  printf '%s\n' "$L" | grep . | head -50 | sed 's/^/PKG=/'
  echo REBOOT=unknown
else
  echo PKGMGR=none
fi
exit 0
"#;

/// What one read of a guest found. Counts are `None` when the guest could not say.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuestPatchState {
    pub checked_at: DateTime<Utc>,
    /// `apt`, `dnf`, `yum`, `zypper`, or `none` when the guest has none of them.
    pub package_manager: String,
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub kernel: Option<String>,
    #[serde(default)]
    pub updates: Option<u32>,
    #[serde(default)]
    pub security_updates: Option<u32>,
    #[serde(default)]
    pub reboot_required: Option<bool>,
    /// How old the guest's package lists are (apt only), in hours.
    #[serde(default)]
    pub index_age_hours: Option<u64>,
    #[serde(default)]
    pub packages: Vec<String>,
}

fn clean(v: &str) -> String {
    v.chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Turns the script's output into a state. An answer that is not in the expected shape is an error, never a guess.
pub fn parse_check_output(out: &str, now: DateTime<Utc>) -> Result<GuestPatchState, String> {
    let mut s = GuestPatchState {
        checked_at: now,
        package_manager: String::new(),
        os: None,
        kernel: None,
        updates: None,
        security_updates: None,
        reboot_required: None,
        index_age_hours: None,
        packages: vec![],
    };
    for line in out.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = clean(v);
        match k.trim() {
            "PKGMGR" => s.package_manager = v,
            "OS" if !v.is_empty() => s.os = Some(v),
            "KERNEL" if !v.is_empty() => s.kernel = Some(v),
            "UPDATES" => s.updates = v.parse().ok(),
            "SECURITY" => s.security_updates = v.parse().ok(),
            "REBOOT" => {
                s.reboot_required = match v.as_str() {
                    "yes" => Some(true),
                    "no" => Some(false),
                    _ => None,
                }
            }
            "INDEX_AGE_SECS" => s.index_age_hours = v.parse::<u64>().ok().map(|secs| secs / 3600),
            "PKG" if !v.is_empty() && s.packages.len() < MAX_PACKAGES => s.packages.push(v),
            _ => {}
        }
    }
    if s.package_manager == "none" {
        s.updates = None;
        s.security_updates = None;
        s.reboot_required = None;
        return Ok(s);
    }
    if !PKG_MANAGERS.contains(&s.package_manager.as_str()) {
        return Err(
            "the guest did not report a package manager in the expected format".to_string(),
        );
    }
    let Some(updates) = s.updates else {
        return Err("the guest did not report how many updates are pending".to_string());
    };
    if let Some(sec) = s.security_updates
        && sec > updates
        && s.package_manager == "apt"
    {
        s.security_updates = Some(updates);
    }
    Ok(s)
}

// ── Inventory ──────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct RollbackIn {
    pub mechanism: Mechanism,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct MachineIn {
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub phase: String,
    pub node: Option<String>,
    pub agent_enabled: bool,
    pub control_lost: bool,
    /// Catalog image or image path, only used to recognise Windows.
    pub guest_os: Option<String>,
    pub rollback: RollbackIn,
}

fn is_windows(m: &MachineIn) -> bool {
    m.guest_os
        .as_deref()
        .is_some_and(|o| o.to_ascii_lowercase().contains("windows"))
}

/// Why this Machine cannot be read or patched by Veyron. Empty means it can.
pub fn gate_reasons(m: &MachineIn, state: Option<&GuestPatchState>) -> Vec<String> {
    let mut r = Vec::new();
    if m.phase != "Running" {
        r.push(format!(
            "the Machine is {}; only a Running Machine can be read or patched",
            m.phase
        ));
    }
    if !m.agent_enabled {
        r.push("the guest agent is not enabled (spec.guestAgent.enabled is false), so Veyron cannot reach the guest".to_string());
    }
    if m.control_lost {
        r.push("FluxVM lost control of this Machine (control socket missing); only a power cycle helps".to_string());
    }
    if is_windows(m) {
        r.push("Windows guest: Veyron does not read Windows Update state, so the OS family is not supported".to_string());
    }
    if state.is_some_and(|s| s.package_manager == "none") {
        r.push("the guest has no supported package manager (apt, dnf, yum or zypper)".to_string());
    }
    r
}

fn os_family(m: &MachineIn, state: Option<&GuestPatchState>) -> &'static str {
    if is_windows(m) {
        "windows"
    } else if state.is_some_and(|s| PKG_MANAGERS.contains(&s.package_manager.as_str())) {
        "linux"
    } else {
        "unknown"
    }
}

fn age_hours(s: &GuestPatchState, now: DateTime<Utc>) -> i64 {
    (now - s.checked_at).num_hours().max(0)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Row {
    pub namespace: String,
    pub name: String,
    pub phase: String,
    pub node: Option<String>,
    pub os_family: &'static str,
    pub agent_enabled: bool,
    /// Veyron can read and plan this Machine.
    pub capable: bool,
    pub gated_by: Vec<String>,
    /// `current`, `updates`, `security` (from the last read) or `unknown` (never read).
    pub patch_status: &'static str,
    pub detail: String,
    pub last_read: Option<GuestPatchState>,
    pub last_read_age_hours: Option<i64>,
    pub rollback: &'static str,
}

fn mech_name(m: Mechanism) -> &'static str {
    match m {
        Mechanism::Disk => "disk",
        Mechanism::Checkpoint => "checkpoint",
        Mechanism::None => "none",
    }
}

pub fn row(m: &MachineIn, state: Option<&GuestPatchState>, now: DateTime<Utc>) -> Row {
    let gated_by = gate_reasons(m, state);
    let (patch_status, detail) = match state {
        None => (
            "unknown",
            "The guest has never been read. Run a check; nothing is assumed.".to_string(),
        ),
        Some(s) if s.updates.is_none() => (
            "unknown",
            "The guest has no supported package manager, so its patch state is unknown."
                .to_string(),
        ),
        Some(s) => {
            let n = s.updates.unwrap_or(0);
            let sec = s.security_updates;
            let status = if sec.is_some_and(|x| x > 0) {
                "security"
            } else if n > 0 {
                "updates"
            } else {
                "current"
            };
            let sec_text = match sec {
                Some(x) => format!("{x} security"),
                None => "security count not available".to_string(),
            };
            (
                status,
                format!(
                    "{n} update(s) pending ({sec_text}) by {} as of {} h ago",
                    s.package_manager,
                    age_hours(s, now)
                ),
            )
        }
    };
    Row {
        namespace: m.namespace.clone(),
        name: m.name.clone(),
        phase: m.phase.clone(),
        node: m.node.clone(),
        os_family: os_family(m, state),
        agent_enabled: m.agent_enabled,
        capable: gated_by.is_empty(),
        gated_by,
        patch_status,
        detail,
        last_read: state.cloned(),
        last_read_age_hours: state.map(|s| age_hours(s, now)),
        rollback: mech_name(m.rollback.mechanism),
    }
}

pub fn status_body(
    machines: &[(MachineIn, Option<GuestPatchState>)],
    scope: &str,
    now: DateTime<Utc>,
) -> Value {
    let rows: Vec<Row> = machines
        .iter()
        .map(|(m, s)| row(m, s.as_ref(), now))
        .collect();
    let count = |f: &dyn Fn(&Row) -> bool| rows.iter().filter(|r| f(r)).count();
    json!({
        "generated_at": now,
        "scope": scope,
        "machines": rows,
        "summary": {
            "machines": rows.len(),
            "capable": count(&|r| r.capable),
            "gated": count(&|r| !r.capable),
            "read": count(&|r| r.last_read.is_some()),
            "unknown": count(&|r| r.patch_status == "unknown"),
            "updates": count(&|r| r.patch_status == "updates"),
            "security": count(&|r| r.patch_status == "security"),
            "current": count(&|r| r.patch_status == "current"),
        },
        "capabilities": {
            "guest_read": {"available": true, "note": READ_NOTE},
            "plan": {"available": true},
            "apply": {"available": false, "reason": APPLY_UNAVAILABLE},
        },
        "verification": VERIFICATION,
    })
}

// ── Plan ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct WindowHint {
    /// `mon`..`sun`; empty means any day.
    pub days: Vec<String>,
    /// `HH:MM`
    pub start: String,
    pub duration_minutes: u32,
    pub timezone: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PlanRequest {
    /// One namespace; omitted or `all` means every namespace.
    pub namespace: Option<String>,
    /// `ns/name` entries; when given, only these are planned.
    pub machines: Vec<String>,
    /// Plan only machines with security updates.
    pub security_only: bool,
    /// Machines patched at once within a wave (default 2).
    pub max_concurrency: Option<u32>,
    pub window: Option<WindowHint>,
    /// Include machines that cannot be snapshotted first.
    pub allow_without_snapshot: bool,
}

#[derive(Debug, Clone)]
pub struct PlanOptions {
    pub namespace: Option<String>,
    pub machines: Vec<(String, String)>,
    pub security_only: bool,
    pub max_concurrency: u32,
    pub window: Option<WindowHint>,
    pub allow_without_snapshot: bool,
}

const DAYS: &[&str] = &["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn dns_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

fn parse_hhmm(s: &str) -> Option<(u32, u32)> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && s.len() == 5).then_some((h, m))
}

pub fn validate(req: &PlanRequest) -> Result<PlanOptions, String> {
    let namespace = match req.namespace.as_deref().map(str::trim) {
        None | Some("") | Some("all") => None,
        Some(n) if dns_label(n) => Some(n.to_string()),
        Some(n) => return Err(format!("namespace '{n}' is not a valid namespace name")),
    };
    if req.machines.len() > MAX_MACHINES_NAMED {
        return Err(format!("name at most {MAX_MACHINES_NAMED} machines"));
    }
    let mut machines = Vec::new();
    for m in &req.machines {
        match m.split_once('/') {
            Some((ns, name)) if dns_label(ns) && !name.is_empty() && !name.contains('/') => {
                let pair = (ns.to_string(), name.to_string());
                if !machines.contains(&pair) {
                    machines.push(pair);
                }
            }
            _ => return Err(format!("machine '{m}' must be written namespace/name")),
        }
    }
    let max_concurrency = req.max_concurrency.unwrap_or(2);
    if !(1..=20).contains(&max_concurrency) {
        return Err("max_concurrency must be between 1 and 20".to_string());
    }
    let window = match &req.window {
        None => None,
        Some(w) => {
            let mut days = Vec::new();
            for d in &w.days {
                let d = d.trim().to_ascii_lowercase();
                let d3: String = d.chars().take(3).collect();
                if !DAYS.contains(&d3.as_str()) {
                    return Err(format!("window day '{d}' is not a weekday (mon..sun)"));
                }
                if !days.contains(&d3) {
                    days.push(d3);
                }
            }
            if parse_hhmm(w.start.trim()).is_none() {
                return Err("window start must be HH:MM (24 hour)".to_string());
            }
            if !(15..=1440).contains(&w.duration_minutes) {
                return Err("window duration_minutes must be between 15 and 1440".to_string());
            }
            let tz = if w.timezone.trim().is_empty() {
                "UTC"
            } else {
                w.timezone.trim()
            };
            if tz.len() > 40
                || !tz
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "/_+-:".contains(c))
            {
                return Err(
                    "window timezone must be a short name such as UTC or Europe/Berlin".to_string(),
                );
            }
            Some(WindowHint {
                days,
                start: w.start.trim().to_string(),
                duration_minutes: w.duration_minutes,
                timezone: tz.to_string(),
            })
        }
    };
    Ok(PlanOptions {
        namespace,
        machines,
        security_only: req.security_only,
        max_concurrency,
        window,
        allow_without_snapshot: req.allow_without_snapshot,
    })
}

pub fn window_text(w: &WindowHint) -> String {
    let days = if w.days.is_empty() {
        "any day".to_string()
    } else {
        w.days.join(", ")
    };
    format!(
        "{days} from {} for {} min ({})",
        w.start, w.duration_minutes, w.timezone
    )
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Step {
    pub n: usize,
    pub title: String,
    pub detail: String,
    /// Always false: Veyron does not execute plan steps.
    pub executed: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlanMachine {
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub node: Option<String>,
    pub package_manager: String,
    pub updates: u32,
    pub security_updates: Option<u32>,
    pub reboot_required: Option<bool>,
    pub packages_sample: Vec<String>,
    pub rollback: &'static str,
    pub rollback_how: String,
    pub read_age_hours: i64,
    pub warnings: Vec<String>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Wave {
    pub index: usize,
    pub machines: Vec<PlanMachine>,
    pub gate: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Left {
    pub namespace: String,
    pub name: String,
    /// `not_found`, `gated`, `unread`, `no_snapshot`, `current`, `no_security`, `security_unknown`.
    pub code: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Plan {
    pub generated_at: DateTime<Utc>,
    pub scope: String,
    pub security_only: bool,
    pub max_concurrency: u32,
    pub window: Option<String>,
    pub window_note: Option<&'static str>,
    pub waves: Vec<Wave>,
    /// Not in the waves, with the reason; a machine in `unread` needs a check first.
    pub left_out: Vec<Left>,
    pub plan_hash: String,
    pub plan_only: bool,
    pub executable: bool,
    pub apply: Value,
    pub summary: String,
    pub verification: &'static str,
}

fn rollback_how(r: &RollbackIn) -> String {
    match r.mechanism {
        Mechanism::Disk => "Take a disk snapshot first. To roll back, restore it (Snapshots, or Guided restore into a new Machine).".to_string(),
        Mechanism::Checkpoint => "Take a VM checkpoint first. To roll back, restore the checkpoint.".to_string(),
        Mechanism::None => format!("No snapshot mechanism is available, so there is no rollback point: {}", r.reason),
    }
}

fn steps_for(m: &MachineIn, s: &GuestPatchState, security_only: bool) -> Vec<Step> {
    let updates = s.updates.unwrap_or(0);
    let scope = if security_only {
        "security updates only".to_string()
    } else {
        format!("all {updates} pending update(s)")
    };
    let reboot = match s.reboot_required {
        Some(true) => {
            "The guest reports a reboot is required: reboot it and wait for the guest agent to answer."
        }
        Some(false) => {
            "The guest does not report a reboot as required now; check again after the update, kernel and libc updates often need one."
        }
        None => {
            "Whether a reboot is required is unknown: check after the update and reboot if it says so."
        }
    };
    let raw = [
        (
            "Take the rollback snapshot".to_string(),
            format!("{} Name it {}-prepatch-<UTC time>.", rollback_how(&m.rollback), m.name),
        ),
        (
            format!("Apply {scope}"),
            format!("In the guest, run the {} upgrade for {scope}. Veyron does not run this step.", s.package_manager),
        ),
        ("Reboot if required".to_string(), reboot.to_string()),
        (
            "Verify".to_string(),
            "Confirm the Machine is Running and the guest agent answers, then run the check again: pending updates should be 0 (or only the ones you held back).".to_string(),
        ),
    ];
    raw.into_iter()
        .enumerate()
        .map(|(i, (title, detail))| Step {
            n: i + 1,
            title,
            detail,
            executed: false,
        })
        .collect()
}

fn hash_plan(opts: &PlanOptions, waves: &[Wave], left: &[Left]) -> String {
    let w: Vec<Value> = waves
        .iter()
        .map(|w| {
            Value::Array(
                w.machines
                    .iter()
                    .map(|m| {
                        json!([
                            m.namespace,
                            m.name,
                            m.uid,
                            m.updates,
                            m.security_updates,
                            m.reboot_required,
                            m.rollback
                        ])
                    })
                    .collect(),
            )
        })
        .collect();
    let l: Vec<Value> = left
        .iter()
        .map(|x| json!([x.namespace, x.name, x.code]))
        .collect();
    let canonical = json!([
        opts.namespace,
        opts.security_only,
        opts.max_concurrency,
        opts.window.as_ref().map(window_text),
        opts.allow_without_snapshot,
        w,
        l
    ]);
    hex::encode(Sha256::digest(canonical.to_string().as_bytes()))
}

/// Builds the plan from what is known now. Nothing is read from or changed on any guest.
pub fn build_plan(
    opts: &PlanOptions,
    machines: &[(MachineIn, Option<GuestPatchState>)],
    now: DateTime<Utc>,
) -> Plan {
    let mut left: Vec<Left> = Vec::new();
    let mut candidates: Vec<(&MachineIn, &GuestPatchState)> = Vec::new();

    let selected: Vec<&(MachineIn, Option<GuestPatchState>)> = if opts.machines.is_empty() {
        machines
            .iter()
            .filter(|(m, _)| opts.namespace.as_deref().is_none_or(|n| n == m.namespace))
            .collect()
    } else {
        let mut v = Vec::new();
        for (ns, name) in &opts.machines {
            match machines
                .iter()
                .find(|(m, _)| &m.namespace == ns && &m.name == name)
            {
                Some(x) => v.push(x),
                None => left.push(Left {
                    namespace: ns.clone(),
                    name: name.clone(),
                    code: "not_found",
                    reason: "no Machine with this name exists".to_string(),
                }),
            }
        }
        v
    };

    for (m, state) in selected {
        let mut push = |code: &'static str, reason: String| {
            left.push(Left {
                namespace: m.namespace.clone(),
                name: m.name.clone(),
                code,
                reason,
            })
        };
        let gates = gate_reasons(m, state.as_ref());
        if !gates.is_empty() {
            push("gated", gates.join("; "));
            continue;
        }
        let Some(s) = state else {
            push("unread", "the guest has never been read; run a check first, so the plan does not guess what would be patched".to_string());
            continue;
        };
        let n = s.updates.unwrap_or(0);
        if opts.security_only {
            match s.security_updates {
                None => {
                    push(
                        "security_unknown",
                        format!(
                            "the {} guest cannot say which of its {n} update(s) are security updates",
                            s.package_manager
                        ),
                    );
                    continue;
                }
                Some(0) => {
                    push("no_security", "no security updates are pending".to_string());
                    continue;
                }
                Some(_) => {}
            }
        } else if n == 0 {
            push(
                "current",
                "no updates are pending as of the last read".to_string(),
            );
            continue;
        }
        if m.rollback.mechanism == Mechanism::None && !opts.allow_without_snapshot {
            push(
                "no_snapshot",
                format!(
                    "no rollback point can be taken ({}); set allow_without_snapshot to plan it anyway",
                    m.rollback.reason
                ),
            );
            continue;
        }
        candidates.push((m, s));
    }

    // One queue per node so a wave spreads over nodes where it can.
    let mut queues: BTreeMap<String, VecDeque<(&MachineIn, &GuestPatchState)>> = BTreeMap::new();
    candidates.sort_by(|a, b| (&a.0.namespace, &a.0.name).cmp(&(&b.0.namespace, &b.0.name)));
    for c in candidates {
        queues
            .entry(c.0.node.clone().unwrap_or_default())
            .or_default()
            .push_back(c);
    }
    let cap = opts.max_concurrency as usize;
    let mut waves: Vec<Wave> = Vec::new();
    loop {
        let mut batch = Vec::new();
        'fill: loop {
            let mut took = false;
            for q in queues.values_mut() {
                if batch.len() >= cap {
                    break 'fill;
                }
                if let Some(c) = q.pop_front() {
                    batch.push(c);
                    took = true;
                }
            }
            if !took {
                break;
            }
        }
        if batch.is_empty() {
            break;
        }
        let index = waves.len() + 1;
        let machines = batch
            .into_iter()
            .map(|(m, s)| {
                let age = age_hours(s, now);
                let mut warnings = Vec::new();
                if age >= STALE_HOURS {
                    warnings.push(format!("the guest was last read {age} h ago; check again before acting"));
                }
                if let Some(h) = s.index_age_hours
                    && h >= STALE_HOURS as u64
                {
                    warnings.push(format!("the guest's package lists are {h} h old, so newer updates may not be counted"));
                }
                if m.rollback.mechanism == Mechanism::None {
                    warnings.push("planned without a rollback point".to_string());
                }
                PlanMachine {
                    namespace: m.namespace.clone(),
                    name: m.name.clone(),
                    uid: m.uid.clone(),
                    node: m.node.clone(),
                    package_manager: s.package_manager.clone(),
                    updates: s.updates.unwrap_or(0),
                    security_updates: s.security_updates,
                    reboot_required: s.reboot_required,
                    packages_sample: s.packages.iter().take(10).cloned().collect(),
                    rollback: mech_name(m.rollback.mechanism),
                    rollback_how: rollback_how(&m.rollback),
                    read_age_hours: age,
                    warnings,
                    steps: steps_for(m, s, opts.security_only),
                }
            })
            .collect();
        let gate = if index == 1 {
            "Start here.".to_string()
        } else {
            format!(
                "Start only when every machine of wave {} is Running, answers on its guest agent and shows no pending updates in a new check.",
                index - 1
            )
        };
        waves.push(Wave {
            index,
            machines,
            gate,
        });
    }

    let planned: usize = waves.iter().map(|w| w.machines.len()).sum();
    let unread = left.iter().filter(|l| l.code == "unread").count();
    let scope = match (&opts.namespace, opts.machines.len()) {
        (_, n) if n > 0 => format!("{n} named machine(s)"),
        (Some(ns), _) => format!("namespace {ns}"),
        _ => "all namespaces".to_string(),
    };
    let summary = format!(
        "{planned} machine(s) in {} wave(s) of up to {} at once; {} left out ({unread} still need a check). Plan-only: Veyron does not apply it.",
        waves.len(),
        opts.max_concurrency,
        left.len()
    );
    let plan_hash = hash_plan(opts, &waves, &left);
    Plan {
        generated_at: now,
        scope,
        security_only: opts.security_only,
        max_concurrency: opts.max_concurrency,
        window: opts.window.as_ref().map(window_text),
        window_note: opts.window.as_ref().map(|_| "A hint only: Veyron does not schedule or enforce this window. It is part of the plan hash so reviewers see what was agreed."),
        waves,
        left_out: left,
        plan_hash,
        plan_only: true,
        executable: false,
        apply: json!({"status": "not_implemented", "message": APPLY_UNAVAILABLE}),
        summary,
        verification: VERIFICATION,
    }
}

// ── State in the cluster ───────────────────────────────────────────

pub const STATE_CM: &str = "veyron-patch-state";
pub const STATE_LABEL: &str = "veyron.zyvor.dev/type";
pub const STATE_LABEL_VALUE: &str = "patch-state";

pub fn state_key(ns: &str, name: &str) -> String {
    format!("{ns}.{name}")
}

pub fn states_from_data(d: &BTreeMap<String, String>) -> BTreeMap<String, GuestPatchState> {
    d.iter()
        .filter_map(|(k, v)| Some((k.clone(), serde_json::from_str(v).ok()?)))
        .collect()
}

// ── HTTP ───────────────────────────────────────────────────────────

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use k8s_openapi::api::core::v1::{ConfigMap, PersistentVolumeClaim};
use kube::api::{Api, ListParams, ObjectMeta, Patch, PatchParams, PostParams};

use crate::api::http_server::web::SharedState;
use crate::api::snapshot_caps as caps;
use crate::kairon::Machine;
use crate::kube::KubeClient;

pub type Reply = (StatusCode, Json<Value>);

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/patch-center/status", get(status))
        .route("/patch-center/plan", post(fleet_plan))
        .route("/patch-center/apply", post(apply))
        .route("/patch-center/machines/:ns/:name/check", post(check))
        .route("/patch-center/machines/:ns/:name/plan", post(machine_plan))
        .with_state(state)
}

fn err(code: StatusCode, msg: impl Into<String>) -> Reply {
    (code, Json(json!({ "error": msg.into() })))
}

fn bad_gateway(what: &str, e: impl std::fmt::Display) -> Reply {
    log::error!("patch center: {what}: {e}");
    err(
        StatusCode::BAD_GATEWAY,
        format!("{what}; see the Veyron server log"),
    )
}

async fn context(state: &SharedState) -> (KubeClient, String) {
    let s = state.read().await;
    (s.kube_client.clone(), s.namespace.clone())
}

async fn read_states(
    client: &kube::Client,
    ns: &str,
) -> Result<BTreeMap<String, GuestPatchState>, kube::Error> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
    Ok(cms
        .get_opt(STATE_CM)
        .await?
        .and_then(|cm| cm.data)
        .map(|d| states_from_data(&d))
        .unwrap_or_default())
}

async fn save_state(
    client: &kube::Client,
    ns: &str,
    key: &str,
    s: &GuestPatchState,
) -> Result<(), kube::Error> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
    let value = serde_json::to_string(s).unwrap_or_default();
    let patch = json!({ "data": { key: value } });
    match cms
        .patch(STATE_CM, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(e)) if e.code == 404 => {
            let cm = ConfigMap {
                metadata: ObjectMeta {
                    name: Some(STATE_CM.to_string()),
                    namespace: Some(ns.to_string()),
                    labels: Some(BTreeMap::from([(
                        STATE_LABEL.to_string(),
                        STATE_LABEL_VALUE.to_string(),
                    )])),
                    ..Default::default()
                },
                data: Some(BTreeMap::from([(
                    key.to_string(),
                    serde_json::to_string(s).unwrap_or_default(),
                )])),
                ..Default::default()
            };
            match cms.create(&PostParams::default(), &cm).await {
                Ok(_) => Ok(()),
                // Someone created it between our two calls.
                Err(kube::Error::Api(e)) if e.code == 409 => cms
                    .patch(STATE_CM, &PatchParams::default(), &Patch::Merge(&patch))
                    .await
                    .map(|_| ()),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn machine_in(m: &Machine, rollback: RollbackIn) -> MachineIn {
    let image = &m.spec.image;
    MachineIn {
        namespace: m.namespace().to_string(),
        name: m.name().to_string(),
        uid: m.metadata.uid.clone().unwrap_or_default(),
        phase: m.phase().to_string(),
        node: m.node().map(str::to_string),
        agent_enabled: m.spec.guest_agent.as_ref().is_some_and(|g| g.enabled),
        control_lost: m.control_lost(),
        guest_os: image
            .catalog_name
            .clone()
            .or_else(|| image.image_ref.clone())
            .or_else(|| image.path.clone())
            .filter(|s| !s.is_empty()),
        rollback,
    }
}

pub async fn load(
    kube: &KubeClient,
    veyron_ns: &str,
    scope: Option<&str>,
) -> Result<Vec<(MachineIn, Option<GuestPatchState>)>, Reply> {
    let client = kube.client();
    let machines = kube
        .list_machines_strict(scope.unwrap_or("all"))
        .await
        .map_err(|e| bad_gateway("the machines could not be listed", e))?;
    let cluster = super::snapshot_capabilities::gather_cluster(&client).await;
    let mut classes: BTreeMap<(String, String), String> = BTreeMap::new();
    if let Ok(list) = Api::<PersistentVolumeClaim>::all(client.clone())
        .list(&ListParams::default())
        .await
    {
        for p in list.items {
            if let Some(class) = p.spec.and_then(|s| s.storage_class_name) {
                classes.insert(
                    (
                        p.metadata.namespace.unwrap_or_default(),
                        p.metadata.name.unwrap_or_default(),
                    ),
                    class,
                );
            }
        }
    }
    let states = read_states(&client, veyron_ns)
        .await
        .map_err(|e| bad_gateway("the stored patch state could not be read", e))?;
    Ok(machines
        .iter()
        .map(|m| {
            let ns = m.namespace().to_string();
            let facts = caps::machine_facts(m, &|claim| {
                classes.get(&(ns.clone(), claim.to_string())).cloned()
            });
            let csi = caps::csi_machine(&cluster, &facts);
            let ckpt = caps::checkpoint_machine(&facts);
            let mechanism = caps::choose(&csi, &ckpt);
            let reason = format!(
                "disk snapshots: {}; checkpoints: {}",
                csi.reason, ckpt.reason
            );
            let state = states.get(&state_key(&ns, m.name())).cloned();
            (machine_in(m, RollbackIn { mechanism, reason }), state)
        })
        .collect())
}

#[derive(Debug, Deserialize)]
struct StatusQuery {
    namespace: Option<String>,
}

async fn status(State(state): State<SharedState>, Query(q): Query<StatusQuery>) -> Reply {
    let (kube, ns) = context(&state).await;
    let scope = q
        .namespace
        .as_deref()
        .filter(|n| !n.is_empty() && *n != "all");
    if let Some(n) = scope
        && !dns_label(n)
    {
        return err(
            StatusCode::BAD_REQUEST,
            format!("namespace '{n}' is not a valid namespace name"),
        );
    }
    match load(&kube, &ns, scope).await {
        Ok(m) => (
            StatusCode::OK,
            Json(status_body(&m, scope.unwrap_or("all"), Utc::now())),
        ),
        Err(r) => r,
    }
}

async fn fleet_plan(State(state): State<SharedState>, Json(req): Json<PlanRequest>) -> Reply {
    let opts = match validate(&req) {
        Ok(o) => o,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    plan_reply(&state, opts).await
}

async fn machine_plan(
    State(state): State<SharedState>,
    Path((mns, name)): Path<(String, String)>,
    Json(mut req): Json<PlanRequest>,
) -> Reply {
    if req.namespace.is_some() || !req.machines.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "this route plans the Machine in the path; leave namespace and machines out",
        );
    }
    req.machines = vec![format!("{mns}/{name}")];
    let opts = match validate(&req) {
        Ok(o) => o,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    plan_reply(&state, opts).await
}

async fn plan_reply(state: &SharedState, opts: PlanOptions) -> Reply {
    let (kube, ns) = context(state).await;
    // Named machines may sit in several namespaces; read them all and pick.
    let scope = if opts.machines.is_empty() {
        opts.namespace.as_deref()
    } else {
        None
    };
    match load(&kube, &ns, scope).await {
        Ok(m) => (
            StatusCode::OK,
            Json(serde_json::to_value(build_plan(&opts, &m, Utc::now())).unwrap_or_default()),
        ),
        Err(r) => r,
    }
}

/// Why a guest command that ran did not succeed; `None` only for exit code 0.
fn exit_failure(result: &Value) -> Option<String> {
    let code = result.get("exit_code").and_then(Value::as_i64);
    if code == Some(0) {
        return None;
    }
    let stderr = result.get("stderr").and_then(Value::as_str).unwrap_or("");
    let tail: String = stderr
        .trim()
        .lines()
        .next_back()
        .unwrap_or("")
        .chars()
        .take(300)
        .collect();
    let code = code.map_or_else(|| "unknown".to_string(), |c| c.to_string());
    Some(if tail.is_empty() {
        format!("the read script exited with code {code}")
    } else {
        format!("the read script exited with code {code}: {tail}")
    })
}

/// Reads one guest and stores the result. The Err side is a ready-to-send reply.
pub async fn run_check(kube: &KubeClient, ns: &str, mns: &str, name: &str) -> Result<Row, Reply> {
    let client = kube.client();
    let m = match Api::<Machine>::namespaced(client.clone(), mns)
        .get_opt(name)
        .await
    {
        Ok(Some(m)) => m,
        Ok(None) => {
            return Err(err(
                StatusCode::NOT_FOUND,
                format!("Machine '{mns}/{name}' was not found"),
            ));
        }
        Err(e) => return Err(bad_gateway("the machine could not be read", e)),
    };
    let min = machine_in(
        &m,
        RollbackIn {
            mechanism: Mechanism::None,
            reason: String::new(),
        },
    );
    let gates = gate_reasons(&min, None);
    if !gates.is_empty() {
        return Err((
            StatusCode::CONFLICT,
            Json(
                json!({ "error": format!("Machine '{mns}/{name}' cannot be read: {}", gates.join("; ")), "gated_by": gates }),
            ),
        ));
    }
    let params = json!({ "command": CHECK_SCRIPT, "timeout_seconds": 120 });
    let result = crate::api::kairon_ops::guest_exec(kube, mns, name, &params)
        .await
        .map_err(|e| {
            err(
                StatusCode::BAD_GATEWAY,
                format!(
                    "the guest could not be reached, so its patch state stays as it was: {e:#}"
                ),
            )
        })?;
    if let Some(why) = exit_failure(&result) {
        return Err(err(
            StatusCode::BAD_GATEWAY,
            format!("{why}; the stored patch state is unchanged"),
        ));
    }
    let out = result.get("stdout").and_then(Value::as_str).unwrap_or("");
    let parsed = parse_check_output(out, Utc::now()).map_err(|e| {
        err(
            StatusCode::BAD_GATEWAY,
            format!("{e}; the stored patch state is unchanged"),
        )
    })?;
    save_state(&client, ns, &state_key(mns, name), &parsed)
        .await
        .map_err(|e| bad_gateway("the result could not be stored", e))?;
    Ok(row(&min, Some(&parsed), Utc::now()))
}

async fn check(
    State(state): State<SharedState>,
    Path((mns, name)): Path<(String, String)>,
) -> Reply {
    let (kube, ns) = context(&state).await;
    match run_check(&kube, &ns, &mns, &name).await {
        Ok(row) => (
            StatusCode::OK,
            Json(json!({ "machine": row, "note": READ_NOTE, "verification": VERIFICATION })),
        ),
        Err(r) => r,
    }
}

/// Always refuses: see [`APPLY_UNAVAILABLE`]. Admin-only, so only an admin learns this from the route itself.
async fn apply() -> Reply {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "error": APPLY_UNAVAILABLE,
            "implemented": false,
            "plan_only": true,
            "per_machine_primitive": "POST /api/v1/vms/{ns}/{name}/guest/patch (Write): a one-shot package upgrade in one guest; not wrapped by the Patch Center",
        })),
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

    fn machine(name: &str, node: &str) -> MachineIn {
        MachineIn {
            namespace: "prod".into(),
            name: name.into(),
            uid: format!("uid-{name}"),
            phase: "Running".into(),
            node: Some(node.into()),
            agent_enabled: true,
            control_lost: false,
            guest_os: Some("ubuntu-22.04".into()),
            rollback: RollbackIn {
                mechanism: Mechanism::Disk,
                reason: String::new(),
            },
        }
    }

    fn state(updates: u32, security: Option<u32>) -> GuestPatchState {
        GuestPatchState {
            checked_at: now() - chrono::Duration::hours(2),
            package_manager: "apt".into(),
            os: Some("ubuntu 22.04".into()),
            kernel: Some("5.15.0".into()),
            updates: Some(updates),
            security_updates: security,
            reboot_required: Some(false),
            index_age_hours: Some(3),
            packages: vec!["openssl".into(), "libc6".into()],
        }
    }

    fn opts() -> PlanOptions {
        validate(&PlanRequest::default()).unwrap()
    }

    #[test]
    fn apt_output_is_parsed_with_numbers() {
        let out = "OS=ubuntu 22.04\nKERNEL=5.15.0-91\nPKGMGR=apt\nUPDATES=12\nSECURITY=3\nPKG=openssl\nPKG=libc6\nREBOOT=yes\nINDEX_AGE_SECS=7300\n";
        let s = parse_check_output(out, now()).unwrap();
        assert_eq!(s.package_manager, "apt");
        assert_eq!((s.updates, s.security_updates), (Some(12), Some(3)));
        assert_eq!(s.reboot_required, Some(true));
        assert_eq!(s.index_age_hours, Some(2));
        assert_eq!(s.packages, vec!["openssl", "libc6"]);
        assert_eq!(s.os.as_deref(), Some("ubuntu 22.04"));
    }

    #[test]
    fn a_guest_without_a_package_manager_has_no_counts() {
        let s = parse_check_output("PKGMGR=none\nUPDATES=0\n", now()).unwrap();
        assert_eq!(s.updates, None);
        assert_eq!(s.reboot_required, None);
    }

    #[test]
    fn unexpected_output_is_an_error_not_zero_updates() {
        assert!(parse_check_output("", now()).is_err());
        assert!(parse_check_output("PKGMGR=pacman\nUPDATES=1\n", now()).is_err());
        assert!(parse_check_output("PKGMGR=apt\n", now()).is_err());
        assert!(parse_check_output("PKGMGR=apt\nUPDATES=lots\n", now()).is_err());
    }

    #[test]
    fn unknown_reboot_and_missing_security_stay_unknown() {
        let s = parse_check_output("PKGMGR=zypper\nUPDATES=4\nREBOOT=unknown\n", now()).unwrap();
        assert_eq!(s.security_updates, None);
        assert_eq!(s.reboot_required, None);
    }

    #[test]
    fn gates_say_why() {
        let mut m = machine("a", "n1");
        m.phase = "Stopped".into();
        m.agent_enabled = false;
        m.guest_os = Some("Windows-2022".into());
        let g = gate_reasons(&m, None);
        assert_eq!(g.len(), 3, "{g:?}");
        assert!(g[0].contains("Stopped"));
        assert!(g[1].contains("guest agent"));
        assert!(g[2].contains("Windows"));
        let mut none = state(0, None);
        none.package_manager = "none".into();
        assert!(
            gate_reasons(&machine("b", "n1"), Some(&none))[0]
                .contains("no supported package manager")
        );
        assert!(gate_reasons(&machine("c", "n1"), Some(&state(1, None))).is_empty());
    }

    #[test]
    fn an_unread_guest_is_unknown_never_current() {
        let r = row(&machine("a", "n1"), None, now());
        assert_eq!(r.patch_status, "unknown");
        assert!(r.capable);
        assert_eq!(r.os_family, "unknown");
        let r = row(&machine("a", "n1"), Some(&state(0, Some(0))), now());
        assert_eq!(r.patch_status, "current");
        assert_eq!(r.os_family, "linux");
        let r = row(&machine("a", "n1"), Some(&state(5, Some(2))), now());
        assert_eq!(r.patch_status, "security");
        assert_eq!(r.last_read_age_hours, Some(2));
        let r = row(&machine("a", "n1"), Some(&state(5, None)), now());
        assert_eq!(r.patch_status, "updates");
        assert!(r.detail.contains("security count not available"));
    }

    #[test]
    fn the_plan_leaves_out_what_it_cannot_honestly_plan() {
        let mut stopped = machine("stopped", "n1");
        stopped.phase = "Stopped".into();
        let mut nosnap = machine("nosnap", "n1");
        nosnap.rollback = RollbackIn {
            mechanism: Mechanism::None,
            reason: "no CSI".into(),
        };
        let inputs = vec![
            (machine("ok", "n1"), Some(state(3, Some(1)))),
            (machine("unread", "n1"), None),
            (machine("current", "n1"), Some(state(0, Some(0)))),
            (stopped, Some(state(3, Some(1)))),
            (nosnap, Some(state(3, Some(1)))),
        ];
        let p = build_plan(&opts(), &inputs, now());
        let planned: Vec<&str> = p
            .waves
            .iter()
            .flat_map(|w| w.machines.iter().map(|m| m.name.as_str()))
            .collect();
        assert_eq!(planned, vec!["ok"]);
        let code = |n: &str| p.left_out.iter().find(|l| l.name == n).unwrap().code;
        assert_eq!(code("unread"), "unread");
        assert_eq!(code("current"), "current");
        assert_eq!(code("stopped"), "gated");
        assert_eq!(code("nosnap"), "no_snapshot");
        assert!(!p.executable && p.plan_only);
        assert!(p.verification.contains("Not verified on hardware"));
        assert!(p.waves[0].machines[0].steps.iter().all(|s| !s.executed));
        assert!(
            p.waves[0].machines[0].steps[0]
                .title
                .contains("rollback snapshot")
        );
    }

    #[test]
    fn allow_without_snapshot_plans_it_with_a_warning() {
        let mut nosnap = machine("nosnap", "n1");
        nosnap.rollback = RollbackIn {
            mechanism: Mechanism::None,
            reason: "no CSI".into(),
        };
        let mut o = opts();
        o.allow_without_snapshot = true;
        let p = build_plan(&o, &[(nosnap, Some(state(3, None)))], now());
        assert_eq!(
            p.waves[0].machines[0].warnings,
            vec!["planned without a rollback point"]
        );
    }

    #[test]
    fn security_only_needs_a_known_security_count() {
        let inputs = vec![
            (machine("sec", "n1"), Some(state(5, Some(2)))),
            (machine("nosec", "n1"), Some(state(5, Some(0)))),
            (machine("dunno", "n1"), Some(state(5, None))),
        ];
        let mut o = opts();
        o.security_only = true;
        let p = build_plan(&o, &inputs, now());
        assert_eq!(p.waves[0].machines.len(), 1);
        assert_eq!(p.waves[0].machines[0].name, "sec");
        let code = |n: &str| p.left_out.iter().find(|l| l.name == n).unwrap().code;
        assert_eq!(code("nosec"), "no_security");
        assert_eq!(code("dunno"), "security_unknown");
    }

    #[test]
    fn waves_respect_the_cap_and_spread_over_nodes() {
        let inputs: Vec<_> = [
            ("a1", "n1"),
            ("a2", "n1"),
            ("b1", "n2"),
            ("b2", "n2"),
            ("c1", "n3"),
        ]
        .iter()
        .map(|(n, node)| (machine(n, node), Some(state(2, None))))
        .collect();
        let mut o = opts();
        o.max_concurrency = 2;
        let p = build_plan(&o, &inputs, now());
        assert_eq!(p.waves.len(), 3);
        assert!(p.waves.iter().all(|w| w.machines.len() <= 2));
        let nodes = |w: &Wave| {
            w.machines
                .iter()
                .map(|m| m.node.clone().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(nodes(&p.waves[0]), vec!["n1", "n2"]);
        assert_eq!(p.waves.iter().map(|w| w.machines.len()).sum::<usize>(), 5);
        assert!(p.waves[1].gate.contains("wave 1"));
    }

    #[test]
    fn the_hash_changes_with_the_plan_and_not_with_the_clock() {
        let inputs = vec![(machine("a", "n1"), Some(state(2, None)))];
        let a = build_plan(&opts(), &inputs, now());
        let b = build_plan(&opts(), &inputs, now() + chrono::Duration::minutes(5));
        assert_eq!(a.plan_hash, b.plan_hash);
        let mut changed = inputs.clone();
        changed[0].1 = Some(state(3, None));
        assert_ne!(a.plan_hash, build_plan(&opts(), &changed, now()).plan_hash);
        let mut o = opts();
        o.security_only = true;
        assert_ne!(a.plan_hash, build_plan(&o, &inputs, now()).plan_hash);
        assert_eq!(a.plan_hash.len(), 64);
    }

    #[test]
    fn named_machines_that_do_not_exist_are_reported() {
        let inputs = vec![(machine("a", "n1"), Some(state(2, None)))];
        let o = validate(&PlanRequest {
            machines: vec!["prod/a".into(), "prod/ghost".into()],
            ..Default::default()
        })
        .unwrap();
        let p = build_plan(&o, &inputs, now());
        assert_eq!(p.waves[0].machines[0].name, "a");
        assert_eq!(p.left_out[0].code, "not_found");
    }

    #[test]
    fn stale_reads_and_old_package_lists_warn() {
        let mut s = state(2, None);
        s.checked_at = now() - chrono::Duration::hours(30);
        s.index_age_hours = Some(72);
        let p = build_plan(&opts(), &[(machine("a", "n1"), Some(s))], now());
        let w = &p.waves[0].machines[0].warnings;
        assert!(
            w[0].contains("30 h ago") && w[1].contains("72 h old"),
            "{w:?}"
        );
    }

    #[test]
    fn validation_refuses_bad_input() {
        let bad = |r: PlanRequest| validate(&r).unwrap_err();
        assert!(
            bad(PlanRequest {
                namespace: Some("Bad_NS".into()),
                ..Default::default()
            })
            .contains("namespace")
        );
        assert!(
            bad(PlanRequest {
                machines: vec!["justaname".into()],
                ..Default::default()
            })
            .contains("namespace/name")
        );
        assert!(
            bad(PlanRequest {
                max_concurrency: Some(0),
                ..Default::default()
            })
            .contains("max_concurrency")
        );
        let w = |days: &[&str], start: &str, dur: u32| PlanRequest {
            window: Some(WindowHint {
                days: days.iter().map(|d| d.to_string()).collect(),
                start: start.into(),
                duration_minutes: dur,
                timezone: String::new(),
            }),
            ..Default::default()
        };
        assert!(bad(w(&["funday"], "02:00", 60)).contains("weekday"));
        assert!(bad(w(&[], "2:00", 60)).contains("HH:MM"));
        assert!(bad(w(&[], "02:00", 5)).contains("duration"));
        let ok = validate(&w(&["Sat", "saturday", "sun"], "02:00", 120)).unwrap();
        assert_eq!(
            window_text(ok.window.as_ref().unwrap()),
            "sat, sun from 02:00 for 120 min (UTC)"
        );
        assert_eq!(
            validate(&PlanRequest {
                namespace: Some("all".into()),
                ..Default::default()
            })
            .unwrap()
            .namespace,
            None
        );
    }

    #[test]
    fn unknown_request_fields_are_rejected() {
        assert!(serde_json::from_value::<PlanRequest>(json!({"apply": true})).is_err());
        assert!(serde_json::from_value::<PlanRequest>(json!({"security_only": true})).is_ok());
    }

    #[test]
    fn the_window_is_a_hint_in_the_plan() {
        let o = validate(&PlanRequest {
            window: Some(WindowHint {
                days: vec!["sat".into()],
                start: "02:00".into(),
                duration_minutes: 120,
                timezone: "UTC".into(),
            }),
            ..Default::default()
        })
        .unwrap();
        let p = build_plan(&o, &[], now());
        assert_eq!(
            p.window.as_deref(),
            Some("sat from 02:00 for 120 min (UTC)")
        );
        assert!(p.window_note.unwrap().contains("does not schedule"));
        assert!(p.waves.is_empty());
    }

    #[test]
    fn status_counts_and_never_claims_apply() {
        let inputs = vec![
            (machine("a", "n1"), Some(state(2, Some(1)))),
            (machine("b", "n1"), None),
        ];
        let b = status_body(&inputs, "all", now());
        assert_eq!(b["summary"]["machines"], 2);
        assert_eq!(b["summary"]["unknown"], 1);
        assert_eq!(b["summary"]["security"], 1);
        assert_eq!(b["capabilities"]["apply"]["available"], false);
    }

    #[test]
    fn state_data_round_trips_and_skips_garbage() {
        let s = state(2, None);
        let d = BTreeMap::from([
            (state_key("prod", "a"), serde_json::to_string(&s).unwrap()),
            ("prod.bad".to_string(), "not json".to_string()),
        ]);
        let m = states_from_data(&d);
        assert_eq!(m.len(), 1);
        assert_eq!(m["prod.a"], s);
    }

    #[test]
    fn exit_failures_name_the_cause() {
        assert_eq!(exit_failure(&json!({"exit_code": 0})), None);
        let why = exit_failure(&json!({"exit_code": 126, "stderr": "a\ncapability denied: shell exec disabled by policy\n"})).unwrap();
        assert!(
            why.contains("126") && why.ends_with("disabled by policy"),
            "{why}"
        );
    }

    #[test]
    fn the_apply_message_is_honest() {
        assert!(APPLY_UNAVAILABLE.contains("not implemented"));
        assert!(CHECK_SCRIPT.contains("-s -o Debug::NoLocking=1 upgrade"));
        assert!(!CHECK_SCRIPT.contains("apt-get update"));
        assert!(!CHECK_SCRIPT.contains(" -y "));
    }
}
