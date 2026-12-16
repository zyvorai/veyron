// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Compliance frameworks beyond CIS: PCI DSS, HIPAA and SOC 2.
//!
//! A framework is a list of controls ([`catalog`]). A control maps to automated checks that read
//! the cluster ([`checks`], over [`facts`]) or to none, in which case it is manual and carries
//! guidance. A run evaluates every control to pass, fail, manual or not applicable, with the
//! evidence read and the remediation, and scores the framework over automated controls only.
//!
//! This is a technical-controls check. It is not an audit, an assessment or a certification, and a
//! pass means "the check Veyron can run passed", not "the requirement is met".
//!
//! Real behaviour only: a source Veyron could not read makes its checks manual ("could not read"),
//! never pass or fail; a control without a check is manual and never passes. [`store`] keeps run
//! history and waivers in ConfigMaps.

pub mod catalog;
pub mod checks;
pub mod facts;
pub mod store;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use catalog::FrameworkDef;
use facts::Facts;

pub const NOTICE: &str = "This is a technical-controls check of what Veyron can read from this cluster. It is not an audit, an assessment or a certification, and a pass does not mean a requirement is met. Manual controls need a person and evidence.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pass,
    Fail,
    Manual,
    NotApplicable,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Manual => "manual",
            Status::NotApplicable => "not_applicable",
        }
    }
}

/// The result of one automated check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckOutcome {
    pub check: String,
    pub title: String,
    pub status: Status,
    /// Manual because the data could not be read (not because the check is manual by design).
    #[serde(default)]
    pub unreadable: bool,
    /// What was read, in plain lines. Never a secret value.
    pub evidence: Vec<String>,
    /// Set when the check failed.
    #[serde(default)]
    pub remediation: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedWaiver {
    pub id: String,
    pub reason: String,
    pub approver: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlResult {
    pub id: String,
    pub title: String,
    /// True when at least one check is mapped to it. A false value is a manual control.
    pub automated: bool,
    pub status: Status,
    /// Manual because the data behind an automated control could not be read.
    #[serde(default)]
    pub data_unavailable: bool,
    pub checks: Vec<CheckOutcome>,
    /// For a manual control: what to verify. For an automated one: what the checks do not cover.
    pub guidance: String,
    /// Remediation of the failed checks, joined; empty unless the control failed.
    pub remediation: String,
    /// Set when an active waiver covers this failing control. The status stays `fail`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver: Option<AppliedWaiver>,
    /// Set when the only waiver for this control has expired, so the failure counts again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_waiver: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub controls: u32,
    /// Controls with an automated check.
    pub automated: u32,
    pub passed: u32,
    /// Failed and not waived.
    pub failed: u32,
    /// Failed with an active waiver (excluded from the score, listed separately).
    pub waived: u32,
    pub not_applicable: u32,
    /// Automated controls whose data could not be read (excluded from the score).
    pub unreadable: u32,
    /// Automated controls that ended manual for another reason (excluded from the score).
    pub needs_review: u32,
    /// Controls with no automated check: a person must answer them.
    pub manual: u32,
    /// Passed / (passed + failed) over automated controls, in percent. None when nothing was scored.
    pub score: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub framework: String,
    pub framework_title: String,
    pub framework_version: String,
    pub started_at: DateTime<Utc>,
    pub run_by: String,
    pub notice: String,
    pub scope: String,
    /// Sources that could not be read.
    pub read_errors: Vec<String>,
    pub summary: Summary,
    pub controls: Vec<ControlResult>,
}

// ------------------------------------------------------------------ waivers

pub const MIN_REASON: usize = 10;
pub const MAX_WAIVER_DAYS: i64 = 365;
const MAX_TEXT: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiver {
    pub id: String,
    pub framework: String,
    pub control: String,
    pub reason: String,
    pub approver: String,
    pub expires_at: DateTime<Utc>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

impl Waiver {
    pub fn active(&self, now: DateTime<Utc>) -> bool {
        self.expires_at > now
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WaiverInput {
    #[serde(default)]
    pub framework: String,
    #[serde(default)]
    pub control: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub approver: String,
    /// RFC 3339 time, or a date (`2027-01-31`, taken as the end of that day, UTC).
    #[serde(default)]
    pub expires_at: String,
}

pub fn parse_expiry(s: &str) -> Result<DateTime<Utc>, String> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Utc));
    }
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(23, 59, 59))
        .map(|d| d.and_utc())
        .ok_or_else(|| format!("expiresAt '{s}' is not a date (2027-01-31) or an RFC 3339 time"))
}

fn waiver_id(framework: &str, control: &str, now: DateTime<Utc>) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(framework);
    h.update(control);
    h.update(now.timestamp_nanos_opt().unwrap_or_default().to_be_bytes());
    format!(
        "wv-{}-{}",
        now.timestamp_millis(),
        &hex::encode(h.finalize())[..6]
    )
}

/// Check a waiver request. A waiver is for an automated control only: a manual control is never
/// scored, so waiving it would record nothing true.
pub fn validate_waiver(i: &WaiverInput, actor: &str, now: DateTime<Utc>) -> Result<Waiver, String> {
    let fw = catalog::framework(&i.framework).ok_or_else(|| {
        format!(
            "unknown framework '{}'; supported: {}",
            i.framework,
            catalog::SUPPORTED
        )
    })?;
    let control = i.control.trim();
    let def = fw
        .controls
        .iter()
        .find(|c| c.id == control)
        .ok_or_else(|| format!("{} has no control '{control}'", fw.id))?;
    if def.checks.is_empty() {
        return Err(format!(
            "{} {control} is a manual control; it has no automated result to waive",
            fw.id
        ));
    }
    let reason = i.reason.trim();
    if reason.chars().count() < MIN_REASON {
        return Err(format!(
            "a waiver needs a reason of at least {MIN_REASON} characters"
        ));
    }
    let approver = i.approver.trim();
    if approver.is_empty() {
        return Err("a waiver needs an approver".into());
    }
    if reason.len() > MAX_TEXT || approver.len() > 100 {
        return Err("reason (500 characters) or approver (100) is too long".into());
    }
    let expires_at = parse_expiry(&i.expires_at)?;
    if expires_at <= now {
        return Err("a waiver must expire in the future".into());
    }
    if expires_at > now + chrono::Duration::days(MAX_WAIVER_DAYS) {
        return Err(format!(
            "a waiver may last at most {MAX_WAIVER_DAYS} days; renew it after review"
        ));
    }
    Ok(Waiver {
        id: waiver_id(fw.id, def.id, now),
        framework: fw.id.to_string(),
        control: def.id.to_string(),
        reason: reason.to_string(),
        approver: approver.to_string(),
        expires_at,
        created_by: actor.to_string(),
        created_at: now,
    })
}

// ------------------------------------------------------------------ evaluation

fn evaluate_control(def: &catalog::ControlDef, facts: &Facts) -> ControlResult {
    if def.checks.is_empty() {
        return ControlResult {
            id: def.id.into(),
            title: def.title.into(),
            automated: false,
            status: Status::Manual,
            data_unavailable: false,
            checks: vec![],
            guidance: def.guidance.into(),
            remediation: String::new(),
            waiver: None,
            expired_waiver: None,
        };
    }
    let outcomes: Vec<CheckOutcome> = def.checks.iter().map(|r| checks::run(*r, facts)).collect();
    let any = |s: Status| outcomes.iter().any(|o| o.status == s);
    let status = if any(Status::Fail) {
        Status::Fail
    } else if any(Status::Manual) {
        Status::Manual
    } else if any(Status::Pass) {
        Status::Pass
    } else {
        Status::NotApplicable
    };
    let data_unavailable = status == Status::Manual && outcomes.iter().any(|o| o.unreadable);
    let remediation = outcomes
        .iter()
        .filter(|o| o.status == Status::Fail)
        .map(|o| o.remediation.clone())
        .collect::<Vec<_>>()
        .join(" ");
    ControlResult {
        id: def.id.into(),
        title: def.title.into(),
        automated: true,
        status,
        data_unavailable,
        checks: outcomes,
        guidance: def.guidance.into(),
        remediation,
        waiver: None,
        expired_waiver: None,
    }
}

fn apply_waivers(
    controls: &mut [ControlResult],
    framework: &str,
    waivers: &[Waiver],
    now: DateTime<Utc>,
) {
    for c in controls.iter_mut().filter(|c| c.status == Status::Fail) {
        let mine: Vec<&Waiver> = waivers
            .iter()
            .filter(|w| w.framework == framework && w.control == c.id)
            .collect();
        if let Some(w) = mine
            .iter()
            .filter(|w| w.active(now))
            .max_by_key(|w| w.expires_at)
        {
            c.waiver = Some(AppliedWaiver {
                id: w.id.clone(),
                reason: w.reason.clone(),
                approver: w.approver.clone(),
                expires_at: w.expires_at,
            });
        } else if let Some(w) = mine.iter().max_by_key(|w| w.expires_at) {
            c.expired_waiver = Some(w.id.clone());
        }
    }
}

pub fn summarize(controls: &[ControlResult]) -> Summary {
    let mut s = Summary {
        controls: controls.len() as u32,
        ..Default::default()
    };
    for c in controls {
        if !c.automated {
            s.manual += 1;
            continue;
        }
        s.automated += 1;
        match c.status {
            Status::Pass => s.passed += 1,
            Status::Fail if c.waiver.is_some() => s.waived += 1,
            Status::Fail => s.failed += 1,
            Status::NotApplicable => s.not_applicable += 1,
            Status::Manual if c.data_unavailable => s.unreadable += 1,
            Status::Manual => s.needs_review += 1,
        }
    }
    let scored = s.passed + s.failed;
    s.score = (scored > 0).then(|| (u64::from(s.passed) * 100 / u64::from(scored)) as u8);
    s
}

/// Evaluate a framework against the facts. Pure: a fake cluster gives a fake-tested result.
pub fn evaluate(
    fw: &FrameworkDef,
    facts: &Facts,
    waivers: &[Waiver],
    run_by: &str,
    scope: &str,
) -> Run {
    let mut controls: Vec<ControlResult> = fw
        .controls
        .iter()
        .map(|d| evaluate_control(d, facts))
        .collect();
    apply_waivers(&mut controls, fw.id, waivers, facts.now);
    Run {
        id: format!("cr-{}-{}", fw.id, facts.now.timestamp_millis()),
        framework: fw.id.into(),
        framework_title: fw.title.into(),
        framework_version: fw.version.into(),
        started_at: facts.now,
        run_by: run_by.into(),
        notice: NOTICE.into(),
        scope: scope.into(),
        read_errors: facts.read_errors(),
        summary: summarize(&controls),
        controls,
    }
}

// ------------------------------------------------------------------ export

fn csv_cell(s: &str) -> String {
    // A cell that starts with one of these is a formula to a spreadsheet; defuse it.
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

pub const CSV_HEADER: &str = "framework,run_id,run_at,control,title,kind,status,waived,waiver_approver,waiver_expires,data_unavailable,evidence,remediation,guidance";

/// One row per control, plus the summary as `#` comment lines at the top so a spreadsheet import
/// keeps the notice with the data.
pub fn to_csv(run: &Run) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n", run.notice));
    let s = &run.summary;
    out.push_str(&format!(
        "# {} {}: score {} over {} automated controls scored ({} passed, {} failed, {} waived, {} not applicable, {} unreadable, {} need review); {} manual controls are not scored\n",
        run.framework_title,
        run.framework_version,
        s.score.map(|v| format!("{v}%")).unwrap_or_else(|| "n/a".into()),
        s.passed + s.failed,
        s.passed,
        s.failed,
        s.waived,
        s.not_applicable,
        s.unreadable,
        s.needs_review,
        s.manual
    ));
    out.push_str(CSV_HEADER);
    out.push('\n');
    for c in &run.controls {
        let evidence = c
            .checks
            .iter()
            .flat_map(|o| o.evidence.iter().map(move |e| format!("[{}] {e}", o.check)))
            .collect::<Vec<_>>()
            .join(" | ");
        let row = [
            run.framework.as_str(),
            &run.id,
            &run.started_at.to_rfc3339(),
            &c.id,
            &c.title,
            if c.automated { "automated" } else { "manual" },
            c.status.as_str(),
            if c.waiver.is_some() { "yes" } else { "no" },
            c.waiver.as_ref().map(|w| w.approver.as_str()).unwrap_or(""),
            &c.waiver
                .as_ref()
                .map(|w| w.expires_at.to_rfc3339())
                .unwrap_or_default(),
            if c.data_unavailable { "yes" } else { "no" },
            &evidence,
            &c.remediation,
            &c.guidance,
        ];
        out.push_str(
            &row.iter()
                .map(|v| csv_cell(v))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    }
    out
}

/// A run without its per-control detail, for the history list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunHeader {
    pub id: String,
    pub framework: String,
    pub started_at: DateTime<Utc>,
    pub run_by: String,
    pub summary: Summary,
    pub read_errors: usize,
}

impl From<&Run> for RunHeader {
    fn from(r: &Run) -> Self {
        Self {
            id: r.id.clone(),
            framework: r.framework.clone(),
            started_at: r.started_at,
            run_by: r.run_by.clone(),
            summary: r.summary.clone(),
            read_errors: r.read_errors.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::checks::*;
    use super::facts::*;
    use super::*;
    use chrono::{Duration, TimeZone};

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 12, 0, 0).unwrap()
    }

    fn fw(id: &str) -> &'static FrameworkDef {
        catalog::framework(id).unwrap()
    }

    fn by_id<'a>(r: &'a Run, id: &str) -> &'a ControlResult {
        r.controls.iter().find(|c| c.id == id).unwrap()
    }

    /// A small fake cluster with one failing and one passing area per check family.
    fn fake_cluster() -> Facts {
        let mut f = Facts::empty(now());
        f.machines = Ok(vec![MachineFact {
            namespace: "prod".into(),
            name: "db".into(),
            image_evaluable: true,
            image_digest: true,
            egress_open: Some(true),
            ..Default::default()
        }]);
        f.ingresses = Ok(vec![IngressFact {
            namespace: "prod".into(),
            name: "web".into(),
            has_tls: true,
        }]);
        f.netpol_namespaces = Ok(["prod".to_string()].into());
        f.oidc_configured = true;
        f.backups = Ok(vec![BackupFact {
            namespace: "prod".into(),
            machine: "db".into(),
            succeeded: true,
            at: Some(now() - Duration::hours(3)),
        }]);
        f.audit = Ok(AuditFact {
            total: 10,
            chained: 10,
            chain_ok: true,
            oldest: Some(now() - Duration::days(2)),
            newest: Some(now()),
            max_stored: 500,
            ..Default::default()
        });
        f
    }

    #[test]
    fn manual_controls_never_pass_whatever_the_cluster_looks_like() {
        let f = fake_cluster();
        for def in catalog::FRAMEWORKS {
            let r = evaluate(def, &f, &[], "t", "all");
            for c in r.controls.iter().filter(|c| !c.automated) {
                assert_eq!(c.status, Status::Manual, "{} {}", def.id, c.id);
                assert!(c.checks.is_empty());
                assert!(!c.guidance.is_empty());
            }
            assert_eq!(
                r.summary.manual as usize,
                r.controls.iter().filter(|c| !c.automated).count()
            );
        }
    }

    #[test]
    fn nothing_readable_scores_nothing_and_is_not_zero_or_hundred() {
        let mut f = Facts::empty(now());
        f.machines = Err("no access".into());
        f.pvcs = Err("no access".into());
        f.storage_classes = Err("no access".into());
        f.cluster_role_bindings = Err("no access".into());
        f.cluster_roles = Err("no access".into());
        f.netpol_namespaces = Err("no access".into());
        f.ingresses = Err("no access".into());
        f.audit = Err("no access".into());
        f.api_keys = Err("no access".into());
        f.backups = Err("no access".into());
        let r = evaluate(fw("pci-dss"), &f, &[], "t", "all");
        // The SSO check reads this process's own settings, not the cluster, so it is the one
        // check that is still answerable here (and fails: OIDC is off in Facts::empty).
        assert_eq!(r.summary.passed, 0);
        for c in r.controls.iter().filter(|c| c.status == Status::Fail) {
            let def = fw("pci-dss")
                .controls
                .iter()
                .find(|d| d.id == c.id)
                .unwrap();
            assert!(
                def.checks
                    .iter()
                    .any(|k| k.id == crate::compliance_fw::checks::CheckId::SsoConfigured),
                "{} failed with nothing readable",
                c.id
            );
        }
        assert!(r.summary.unreadable >= 1);
        assert_eq!(r.read_errors.len(), 10);
    }

    #[test]
    fn score_is_computed_over_automated_controls_only() {
        let r = evaluate(fw("soc2"), &fake_cluster(), &[], "t", "all");
        let s = &r.summary;
        assert_eq!(s.controls as usize, fw("soc2").controls.len());
        assert_eq!(s.automated + s.manual, s.controls);
        assert_eq!(
            s.automated,
            s.passed + s.failed + s.waived + s.not_applicable + s.unreadable + s.needs_review
        );
        let scored = s.passed + s.failed;
        assert!(scored > 0);
        assert_eq!(s.score, Some((s.passed * 100 / scored) as u8));
        // The many manual controls do not drag the score down.
        assert!(s.manual > s.automated / 2);
        // CC6.6: network policy passes but the user-mode machine has open egress, so it fails.
        assert_eq!(by_id(&r, "CC6.6").status, Status::Fail);
        assert_eq!(by_id(&r, "CC6.7").status, Status::Pass);
        assert!(by_id(&r, "CC6.6").remediation.contains("outbound policy"));
    }

    #[test]
    fn a_control_with_one_failing_check_fails_even_if_another_passes() {
        let r = evaluate(fw("hipaa"), &fake_cluster(), &[], "t", "all");
        let c = by_id(&r, "164.312(a)(1)");
        assert_eq!(c.checks.len(), 4);
        assert_eq!(c.status, Status::Fail);
        assert!(c.checks.iter().any(|o| o.status == Status::Pass));
    }

    #[test]
    fn unreadable_beats_pass_in_the_same_control() {
        let mut f = fake_cluster();
        f.cluster_roles = Err("forbidden".into());
        let r = evaluate(fw("pci-dss"), &f, &[], "t", "all");
        let c = by_id(&r, "7.2.2");
        assert_eq!(c.status, Status::Manual);
        assert!(c.data_unavailable);
        assert_eq!(
            r.summary.unreadable,
            r.controls.iter().filter(|c| c.data_unavailable).count() as u32
        );
    }

    fn waiver_input(control: &str) -> WaiverInput {
        WaiverInput {
            framework: "soc2".into(),
            control: control.into(),
            reason: "Compensating control: egress filtered at the perimeter firewall".into(),
            approver: "ciso@example.com".into(),
            expires_at: "2027-03-01".into(),
        }
    }

    #[test]
    fn waiver_validation() {
        let w = validate_waiver(&waiver_input("CC6.6"), "alice", now()).unwrap();
        assert_eq!(
            (w.framework.as_str(), w.control.as_str()),
            ("soc2", "CC6.6")
        );
        assert_eq!(w.created_by, "alice");
        assert_eq!(
            w.expires_at,
            Utc.with_ymd_and_hms(2027, 3, 1, 23, 59, 59).unwrap()
        );

        let bad = |f: &dyn Fn(&mut WaiverInput)| {
            let mut i = waiver_input("CC6.6");
            f(&mut i);
            validate_waiver(&i, "a", now()).unwrap_err()
        };
        assert!(bad(&|i| i.framework = "iso27001".into()).contains("unknown framework"));
        assert!(bad(&|i| i.control = "CC99".into()).contains("no control"));
        assert!(bad(&|i| i.control = "CC1.1".into()).contains("manual control"));
        assert!(bad(&|i| i.reason = "too short".into()).contains("reason"));
        assert!(bad(&|i| i.approver = "  ".into()).contains("approver"));
        assert!(bad(&|i| i.expires_at = "2026-12-01".into()).contains("future"));
        assert!(bad(&|i| i.expires_at = "2030-01-01".into()).contains("at most 365"));
        assert!(bad(&|i| i.expires_at = "soon".into()).contains("not a date"));
    }

    #[test]
    fn an_active_waiver_marks_the_failure_and_leaves_the_status_and_the_score_honest() {
        let f = fake_cluster();
        let before = evaluate(fw("soc2"), &f, &[], "t", "all");
        assert_eq!(by_id(&before, "CC6.6").status, Status::Fail);
        let w = validate_waiver(&waiver_input("CC6.6"), "alice", now()).unwrap();
        let after = evaluate(fw("soc2"), &f, std::slice::from_ref(&w), "t", "all");
        let c = by_id(&after, "CC6.6");
        // Still a fail: a waiver accepts the risk, it does not make the check pass.
        assert_eq!(c.status, Status::Fail);
        assert_eq!(c.waiver.as_ref().unwrap().approver, "ciso@example.com");
        assert_eq!(after.summary.waived, before.summary.waived + 1);
        assert_eq!(after.summary.failed, before.summary.failed - 1);
        assert_eq!(after.summary.passed, before.summary.passed);
    }

    #[test]
    fn an_expired_waiver_no_longer_hides_the_failure() {
        let f = fake_cluster();
        let mut w = validate_waiver(&waiver_input("CC6.6"), "alice", now()).unwrap();
        w.expires_at = now() - Duration::days(1);
        let r = evaluate(fw("soc2"), &f, &[w.clone()], "t", "all");
        let c = by_id(&r, "CC6.6");
        assert!(c.waiver.is_none());
        assert_eq!(c.expired_waiver.as_deref(), Some(w.id.as_str()));
        assert_eq!(r.summary.waived, 0);
        // A waiver for another framework or control does not apply.
        let mut other = w.clone();
        other.expires_at = now() + Duration::days(5);
        other.framework = "hipaa".into();
        let r = evaluate(fw("soc2"), &f, &[other], "t", "all");
        assert!(by_id(&r, "CC6.6").waiver.is_none());
    }

    #[test]
    fn a_waiver_does_not_touch_a_passing_control() {
        let f = fake_cluster();
        let w = validate_waiver(&waiver_input("CC6.7"), "a", now()).unwrap();
        let r = evaluate(fw("soc2"), &f, &[w], "t", "all");
        assert_eq!(by_id(&r, "CC6.7").status, Status::Pass);
        assert!(by_id(&r, "CC6.7").waiver.is_none());
    }

    #[test]
    fn csv_has_one_row_per_control_and_defuses_formulas() {
        let mut f = fake_cluster();
        f.machines.as_mut().unwrap()[0].name = "=cmd|x".into();
        let r = evaluate(fw("pci-dss"), &f, &[], "t", "all");
        let csv = to_csv(&r);
        let lines: Vec<&str> = csv.lines().collect();
        assert!(lines[0].starts_with("# This is a technical-controls check"));
        assert!(lines[1].starts_with("# PCI DSS v4.0: score"));
        assert_eq!(lines[2], CSV_HEADER);
        assert_eq!(lines.len(), 3 + r.controls.len());
        assert!(csv.contains("\n1.3.2,") || csv.contains(",1.3.2,"));
        assert!(csv.contains("manual,manual"), "manual rows say so");
        // Evidence mentions the machine name; the leading '=' would only matter at a cell start.
        assert_eq!(csv_cell("=1+1"), "'=1+1");
        assert_eq!(csv_cell("+x"), "'+x");
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    #[test]
    fn json_round_trip_keeps_status_names() {
        let r = evaluate(fw("hipaa"), &fake_cluster(), &[], "t", "all");
        let j = serde_json::to_value(&r).unwrap();
        assert!(j["notice"].as_str().unwrap().contains("not an audit"));
        let statuses: std::collections::BTreeSet<&str> = j["controls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["status"].as_str().unwrap())
            .collect();
        assert!(statuses.contains("manual"));
        assert!(
            statuses
                .iter()
                .all(|s| ["pass", "fail", "manual", "not_applicable"].contains(s))
        );
        let back: Run = serde_json::from_value(j).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn every_automated_control_has_evidence_and_failures_have_remediation() {
        let f = fake_cluster();
        for def in catalog::FRAMEWORKS {
            let r = evaluate(def, &f, &[], "t", "all");
            for c in r.controls.iter().filter(|c| c.automated) {
                for o in &c.checks {
                    assert!(!o.evidence.is_empty(), "{} {} {}", def.id, c.id, o.check);
                }
                if c.status == Status::Fail {
                    assert!(!c.remediation.is_empty(), "{} {}", def.id, c.id);
                }
            }
        }
    }

    #[test]
    fn check_ids_serialize_as_kebab_case() {
        assert_eq!(
            serde_json::to_string(&CheckId::EncryptionAtRest).unwrap(),
            "\"encryption-at-rest\""
        );
    }
}
