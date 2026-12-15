// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::security::audit::{AuditEvent, AuditLog, EventSeverity};
use crate::security::compliance::{ComplianceChecker, ComplianceFramework, ComplianceReport};
use crate::security::hardening::{HardeningEngine, HardeningProfile, SecurityBaseline};
use crate::security::scan::ScanType;
use crate::tui::colors::cli as color;
use anyhow::Result;
use std::path::{Path, PathBuf};

const TABLE_JSON_YAML: &[&str] = &["table", "json", "yaml"];
const JSON_YAML: &[&str] = &["json", "yaml"];

/// Reject an output format that the command does not implement, instead of silently
/// falling back to another one.
fn check_output(output: &str, allowed: &[&str]) -> Result<()> {
    if allowed.contains(&output) {
        Ok(())
    } else {
        anyhow::bail!(
            "unknown output format '{output}': use one of {}",
            allowed.join(", ")
        )
    }
}

fn is_structured(output: &str) -> bool {
    output == "json" || output == "yaml"
}

fn print_structured<T: serde::Serialize>(value: &T, output: &str) -> Result<()> {
    if output == "json" {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        println!("{}", serde_yml::to_string(value)?);
    }
    Ok(())
}

fn parse_scan_type(s: &str) -> Result<ScanType> {
    match s {
        "quick" => Ok(ScanType::Quick),
        "standard" => Ok(ScanType::Standard),
        "deep" => Ok(ScanType::Deep),
        "compliance" => Ok(ScanType::Compliance),
        other => anyhow::bail!(
            "unknown scan type '{other}': use one of quick, standard, deep, compliance"
        ),
    }
}

/// Frameworks that have a real checker.
const SUPPORTED_FRAMEWORKS: &str = "pci-dss, hipaa, soc2";

fn parse_framework(s: &str) -> Result<ComplianceFramework> {
    match s {
        "pci-dss" | "pci_dss" => Ok(ComplianceFramework::PCIDSS),
        "hipaa" => Ok(ComplianceFramework::HIPAA),
        "soc2" => Ok(ComplianceFramework::SOC2),
        "iso27001" | "gdpr" | "nist" | "cis" => anyhow::bail!(
            "compliance framework '{s}' is not implemented (no checker exists); supported: {SUPPORTED_FRAMEWORKS}"
        ),
        other => anyhow::bail!(
            "unknown compliance framework '{other}'; supported: {SUPPORTED_FRAMEWORKS}"
        ),
    }
}

fn run_framework_check(
    fw: &ComplianceFramework,
    vm: &str,
    vm_obj: &crate::kube::types::VirtualMachine,
) -> Result<ComplianceReport> {
    match fw {
        ComplianceFramework::PCIDSS => Ok(ComplianceChecker::check_pci_dss(vm, vm_obj)),
        ComplianceFramework::HIPAA => Ok(ComplianceChecker::check_hipaa(vm, vm_obj)),
        ComplianceFramework::SOC2 => Ok(ComplianceChecker::check_soc2(vm, vm_obj)),
        other => anyhow::bail!("compliance framework '{other}' is not implemented"),
    }
}

/// Hardening profiles that have a real ruleset. `security-profiles` lists exactly these and
/// `security-harden` accepts exactly these.
fn hardening_profiles() -> Vec<(&'static str, SecurityBaseline, HardeningProfile)> {
    vec![
        ("cis", SecurityBaseline::CIS, HardeningEngine::cis_profile()),
        (
            "stig",
            SecurityBaseline::STIG,
            HardeningEngine::stig_profile(),
        ),
    ]
}

fn find_hardening_profile(name: &str) -> Result<HardeningProfile> {
    if let Some((_, _, p)) = hardening_profiles()
        .into_iter()
        .find(|(n, _, _)| *n == name)
    {
        return Ok(p);
    }
    match name {
        "pci-dss" | "nist" | "custom" => anyhow::bail!(
            "hardening profile '{name}' is not implemented (no ruleset exists); available: cis, stig"
        ),
        other => anyhow::bail!("unknown hardening profile '{other}'; available: cis, stig"),
    }
}

pub async fn handle_security_scan(
    vm: String,
    scan_type: String,
    containers: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::security::scan::{ScanConfig, VulnerabilityScanner};

    log::debug!("Using namespace: {}", namespace);
    check_output(&output, TABLE_JSON_YAML)?;
    let s_type = parse_scan_type(&scan_type)?;
    let structured = is_structured(&output);

    let mut config = ScanConfig::new(&vm, s_type);
    if containers {
        config = config.enable_containers();
    }

    if !structured {
        println!("{}", color::header(&format!("Scanning VM: {}", vm)));
        println!();
        println!("  Scan Type:  {}", color::value(&scan_type));
        println!("  Containers: {}", if containers { "Yes" } else { "No" });
        println!();
        println!("Scanning...");
    }

    let result = VulnerabilityScanner::scan(&config).await;

    if !result.was_scanned() {
        // The machine-readable result still says what happened; no counts are printed.
        if structured {
            print_structured(&result, &output)?;
        }
        anyhow::bail!(
            "{vm} was not scanned: {} (set VEYRON_TRIVY_URL to a scanner API)",
            result.error_message.as_deref().unwrap_or("unknown error")
        );
    }

    if structured {
        return print_structured(&result, &output);
    }

    println!();
    println!("Scan Results:");
    println!(
        "  Status:     {}",
        color::success(&result.status.to_string())
    );
    println!(
        "  Total:      {}",
        color::value(&result.statistics.total.to_string())
    );
    println!(
        "  Critical:   {}",
        if result.statistics.critical > 0 {
            color::error(&result.statistics.critical.to_string())
        } else {
            color::success("0")
        }
    );
    println!(
        "  High:       {}",
        if result.statistics.high > 0 {
            color::warning(&result.statistics.high.to_string())
        } else {
            color::success("0")
        }
    );
    println!("  Medium:     {}", result.statistics.medium);
    println!("  Low:        {}", result.statistics.low);
    Ok(())
}

/// Load vulnerability findings from `dir`. Returns the findings, whether at least one file
/// was read, and the files that could not be read or parsed.
fn load_vulnerability_files(
    dir: &Path,
) -> (Vec<crate::security::Vulnerability>, bool, Vec<String>) {
    use crate::security::Vulnerability;
    let mut found = Vec::new();
    let mut loaded = false;
    let mut skipped = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (found, loaded, skipped);
    };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !matches!(ext, "yaml" | "yml" | "json") {
            continue;
        }
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                skipped.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let parsed: Result<Vec<Vulnerability>, String> = if ext == "json" {
            serde_json::from_str(&content).map_err(|e| e.to_string())
        } else {
            serde_yml::from_str(&content).map_err(|e| e.to_string())
        };
        match parsed {
            Ok(v) => {
                found.extend(v);
                loaded = true;
            }
            Err(e) => skipped.push(format!("{}: {e}", path.display())),
        }
    }
    (found, loaded, skipped)
}

pub async fn handle_security_assess(vm: String, output: String, namespace: &str) -> Result<()> {
    use crate::security::SecurityAssessment;

    log::debug!("Using namespace: {}", namespace);
    check_output(&output, JSON_YAML)?;

    let mut assessment = SecurityAssessment::new(&vm);

    // Load vulnerabilities from config directory if available
    let vuln_dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("veyron")
        .join("vulnerabilities");

    let (found, loaded_from_file, skipped) = load_vulnerability_files(&vuln_dir);
    for s in &skipped {
        eprintln!("warning: skipped unreadable vulnerability file {s}");
    }
    if loaded_from_file {
        eprintln!(
            "note: findings come from files in {} and are not tied to a VM; they are applied to {vm} as given",
            vuln_dir.display()
        );
    }
    for v in found {
        assessment.add_vulnerability(v);
    }

    // Without findings on file, only a scan that really ran can be scored.
    if !loaded_from_file {
        use crate::security::scan::{ScanConfig, VulnerabilityScanner};
        let scan_config = ScanConfig::new(&vm, ScanType::Standard);
        let result = VulnerabilityScanner::scan(&scan_config).await;
        if !result.was_scanned() {
            anyhow::bail!(
                "{vm} was not assessed: {} (set VEYRON_TRIVY_URL to a scanner API, or put findings in {})",
                result.error_message.as_deref().unwrap_or("unknown error"),
                vuln_dir.display()
            );
        }

        for vuln in result.vulnerabilities {
            assessment.add_vulnerability(vuln);
        }
    }

    assessment.calculate_score();

    // Both output formats are machine-readable: the summary goes to stderr.
    eprintln!("{}", color::header(&format!("Security Assessment: {}", vm)));
    eprintln!(
        "  Score: {}  Risk: {}  Vulnerabilities: {} (critical {}, high {})",
        assessment.overall_score,
        assessment.risk_level,
        assessment.vulnerabilities.len(),
        assessment.critical_count(),
        assessment.high_count()
    );

    print_structured(&assessment, &output)
}

pub fn handle_security_harden(
    vm: String,
    profile: String,
    output: String,
    namespace: &str,
) -> Result<()> {
    log::debug!("Using namespace: {}", namespace);
    check_output(&output, TABLE_JSON_YAML)?;
    let hardening_profile = find_hardening_profile(&profile)?;

    if is_structured(&output) {
        return print_structured(&hardening_profile, &output);
    }

    println!("{}", color::header(&format!("Security Hardening: {}", vm)));
    println!();
    println!(
        "  Profile:     {}",
        color::value(&hardening_profile.baseline.to_string())
    );
    println!("  Rules:       {}", hardening_profile.rule_count());
    println!();
    println!("Checklist (nothing is applied or checked; apply inside the guest):");
    for rule in &hardening_profile.rules {
        println!("  {}  {}", rule.id, rule.title);
        if !rule.remediation.is_empty() {
            println!("      {}", rule.remediation);
        }
    }
    Ok(())
}

pub fn handle_security_profiles(details: bool, output: String) -> Result<()> {
    check_output(&output, TABLE_JSON_YAML)?;
    let profiles = hardening_profiles();

    if is_structured(&output) {
        let list: Vec<&HardeningProfile> = profiles.iter().map(|(_, _, p)| p).collect();
        return print_structured(&list, &output);
    }

    println!("{}", color::header("Security Hardening Profiles"));
    println!();

    if details {
        for (key, baseline, profile) in profiles {
            println!("Profile: {} ({})", color::value(&baseline.to_string()), key);
            println!("  Name:        {}", profile.name);
            println!("  Description: {}", profile.description);
            println!("  Rules:       {}", profile.rule_count());
            println!();
        }
    } else {
        println!(
            "{:<8} {:<20} {:<50} {}",
            color::label("NAME"),
            color::label("PROFILE"),
            color::label("DESCRIPTION"),
            color::label("RULES")
        );
        println!("{}", "-".repeat(88));

        for (key, baseline, profile) in profiles {
            println!(
                "{:<8} {:<20} {:<50} {}",
                key,
                baseline.to_string(),
                profile.description,
                profile.rule_count()
            );
        }
    }

    Ok(())
}

pub async fn handle_compliance_check(
    vm: String,
    framework: String,
    output: String,
    namespace: &str,
) -> Result<()> {
    log::debug!("Using namespace: {}", namespace);
    check_output(&output, TABLE_JSON_YAML)?;
    let fw = parse_framework(&framework)?;
    let structured = is_structured(&output);

    let client = crate::kube::KubeClient::new()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to connect to Kubernetes: {}", e))?;
    let vm_obj = client
        .get_vm(namespace, &vm)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to get VM '{}': {}", vm, e))?;

    let report = run_framework_check(&fw, &vm, &vm_obj)?;

    if structured {
        print_structured(&report, &output)?;
    } else {
        print_compliance_table(&vm, &fw, &report);
    }

    compliance_verdict(&vm, &fw, &report)
}

/// Non-compliance is a failure for scripts: the command exits non-zero.
fn compliance_verdict(vm: &str, fw: &ComplianceFramework, report: &ComplianceReport) -> Result<()> {
    if report.compliant {
        Ok(())
    } else {
        anyhow::bail!(
            "{vm} is not compliant with {fw}: {} failed, {} need manual review",
            report.summary.failed,
            report.summary.manual_review
        )
    }
}

fn print_compliance_table(vm: &str, fw: &ComplianceFramework, report: &ComplianceReport) {
    use crate::security::compliance::CheckStatus;
    println!("{}", color::header(&format!("Compliance Check: {}", vm)));
    println!();
    println!("  Framework:   {}", color::value(&fw.to_string()));
    println!(
        "  Status:      {}",
        if report.compliant {
            color::success("Compliant")
        } else {
            color::error("Non-Compliant")
        }
    );
    println!("  Score:       {}%", report.summary.compliance_score as u8);
    println!("  Total:       {}", report.summary.total_checks);
    println!(
        "  Passed:      {}",
        color::success(&report.summary.passed.to_string())
    );
    println!(
        "  Failed:      {}",
        if report.summary.failed > 0 {
            color::error(&report.summary.failed.to_string())
        } else {
            color::success("0")
        }
    );
    println!("  Manual:      {}", report.summary.manual_review);
    println!(
        "  Critical:    {}",
        if report.summary.critical_failures > 0 {
            color::error(&report.summary.critical_failures.to_string())
        } else {
            color::success("0")
        }
    );
    let rows: Vec<_> = report
        .check_results
        .iter()
        .filter(|r| matches!(r.status, CheckStatus::Failed | CheckStatus::ManualReview))
        .collect();
    if !rows.is_empty() {
        println!();
        println!(
            "{:<14} {:<10} {:<10} {}",
            color::label("STATUS"),
            color::label("CONTROL"),
            color::label("SEVERITY"),
            color::label("CHECK")
        );
        for r in rows {
            println!(
                "{:<14} {:<10} {:<10} {}: {}",
                r.status.to_string(),
                r.control_id,
                format!("{:?}", r.severity),
                r.title,
                r.message
            );
        }
    }
}

pub async fn handle_compliance_report(
    vm: String,
    framework: String,
    report_id: Option<String>,
    output: String,
    namespace: &str,
) -> Result<()> {
    log::debug!("Using namespace: {}", namespace);
    check_output(&output, JSON_YAML)?;
    let fw = parse_framework(&framework)?;
    if let Some(id) = report_id {
        anyhow::bail!(
            "cannot show report '{id}': stored compliance reports are not implemented; omit --report-id to generate a fresh report"
        );
    }

    let client = crate::kube::KubeClient::new()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to connect to Kubernetes: {}", e))?;
    let vm_obj = client
        .get_vm(namespace, &vm)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to get VM '{}': {}", vm, e))?;

    let report = run_framework_check(&fw, &vm, &vm_obj)?;
    eprintln!(
        "Compliance report for {vm} ({fw}), generated now: {}",
        report.report_id
    );
    print_structured(&report, &output)
}

// ---------- audit ----------

fn audit_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("veyron")
        .join("audit")
}

/// Everything read from the local audit directory.
#[derive(Default)]
struct LoadedAudit {
    logs: Vec<AuditLog>,
    /// Each event with the VM name of the log file it came from, if any.
    events: Vec<(Option<String>, AuditEvent)>,
    skipped: Vec<String>,
}

fn parse_audit_text(text: &str, json: bool) -> Result<(Option<AuditLog>, Vec<AuditEvent>), String> {
    fn de<T: serde::de::DeserializeOwned>(text: &str, json: bool) -> Result<T, String> {
        if json {
            serde_json::from_str(text).map_err(|e| e.to_string())
        } else {
            serde_yml::from_str(text).map_err(|e| e.to_string())
        }
    }
    if let Ok(log) = de::<AuditLog>(text, json) {
        let events = log.events.iter().cloned().collect();
        return Ok((Some(log), events));
    }
    if let Ok(events) = de::<Vec<AuditEvent>>(text, json) {
        return Ok((None, events));
    }
    de::<AuditEvent>(text, json)
        .map(|e| (None, vec![e]))
        .map_err(|e| format!("not an audit log or event: {e}"))
}

fn load_audit_dir(dir: &Path) -> LoadedAudit {
    let mut out = LoadedAudit::default();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !matches!(ext, "yaml" | "yml" | "json") {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                out.skipped.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        match parse_audit_text(&text, ext == "json") {
            Ok((log, events)) => {
                let vm_name = log.as_ref().and_then(|l| l.vm_name.clone());
                for e in events {
                    out.events.push((vm_name.clone(), e));
                }
                if let Some(l) = log {
                    out.logs.push(l);
                }
            }
            Err(e) => out.skipped.push(format!("{}: {e}", path.display())),
        }
    }
    out.events.sort_by_key(|(_, e)| e.timestamp);
    out
}

fn warn_skipped(skipped: &[String]) {
    for s in skipped {
        eprintln!("warning: skipped audit file {s}");
    }
}

fn parse_severity(s: &str) -> Result<EventSeverity> {
    match s.to_lowercase().as_str() {
        "critical" => Ok(EventSeverity::Critical),
        "high" => Ok(EventSeverity::High),
        "medium" => Ok(EventSeverity::Medium),
        "low" => Ok(EventSeverity::Low),
        "info" => Ok(EventSeverity::Info),
        _ => anyhow::bail!("unknown severity '{s}': use one of critical, high, medium, low, info"),
    }
}

const EVENT_TYPE_NAMES: &[&str] = &[
    "Authentication",
    "Authorization",
    "VM Operation",
    "Configuration",
    "Security Violation",
    "Policy Violation",
    "Data Access",
    "Network Access",
    "System Change",
];

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Validate an `--event-type` filter: it must match at least one known event type.
fn check_event_type_filter(s: &str) -> Result<()> {
    let q = normalize(s);
    if !q.is_empty() && EVENT_TYPE_NAMES.iter().any(|n| normalize(n).contains(&q)) {
        Ok(())
    } else {
        anyhow::bail!(
            "unknown event type '{s}': use one of {}",
            EVENT_TYPE_NAMES.join(", ")
        )
    }
}

fn event_matches_vm(vm_name: &Option<String>, e: &AuditEvent, vm: &str) -> bool {
    e.target == vm
        || vm_name.as_deref() == Some(vm)
        || e.details.get("vm").map(String::as_str) == Some(vm)
}

#[derive(Default)]
struct AuditFilter {
    vm: Option<String>,
    event_type: Option<String>,
    severity: Option<EventSeverity>,
    security_only: bool,
    since: Option<chrono::DateTime<chrono::Utc>>,
}

fn filter_events<'a>(loaded: &'a LoadedAudit, f: &AuditFilter) -> Vec<&'a AuditEvent> {
    loaded
        .events
        .iter()
        .filter(|(vm_name, e)| {
            f.vm.as_deref()
                .map(|vm| event_matches_vm(vm_name, e, vm))
                .unwrap_or(true)
                && (!f.security_only || e.is_security_event())
                && f.event_type
                    .as_deref()
                    .map(|et| normalize(&e.event_type.to_string()).contains(&normalize(et)))
                    .unwrap_or(true)
                && f.severity
                    .as_ref()
                    .map(|s| &e.severity == s)
                    .unwrap_or(true)
                && f.since.map(|t| e.timestamp >= t).unwrap_or(true)
        })
        .map(|(_, e)| e)
        .collect()
}

pub fn handle_audit_list(
    vm: Option<String>,
    event_type: Option<String>,
    severity: Option<String>,
    security_only: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    log::debug!("Using namespace: {}", namespace);
    check_output(&output, TABLE_JSON_YAML)?;
    if let Some(et) = &event_type {
        check_event_type_filter(et)?;
    }
    let severity = severity.as_deref().map(parse_severity).transpose()?;

    let dir = audit_dir();
    let loaded = load_audit_dir(&dir);
    warn_skipped(&loaded.skipped);

    let filter = AuditFilter {
        vm: vm.clone(),
        event_type,
        severity,
        security_only,
        since: None,
    };
    let events = filter_events(&loaded, &filter);

    if is_structured(&output) {
        return print_structured(&events, &output);
    }

    println!("{}", color::header("Audit Events (local audit files)"));
    if let Some(ref vm_name) = vm {
        println!("  VM: {}", color::value(vm_name));
    }
    println!();

    if events.is_empty() {
        eprintln!("No audit events found in {}", dir.display());
        return Ok(());
    }

    println!(
        "{:<25} {:<20} {:<15} {:<10} {}",
        color::label("TIMESTAMP"),
        color::label("TYPE"),
        color::label("ACTOR"),
        color::label("SEVERITY"),
        color::label("ACTION")
    );
    println!("{}", "-".repeat(90));

    for event in events {
        let severity_str = match event.severity {
            EventSeverity::Critical => color::error("Critical"),
            EventSeverity::High => color::error("High"),
            EventSeverity::Medium => color::warning("Medium"),
            EventSeverity::Low => color::info("Low"),
            EventSeverity::Info => color::muted("Info"),
        };

        println!(
            "{:<25} {:<20} {:<15} {:<10} {}",
            event.timestamp.format("%Y-%m-%d %H:%M:%S"),
            event.event_type.to_string(),
            event.actor,
            severity_str,
            event.action
        );
    }

    Ok(())
}

/// What `audit-get` can find: a stored log by `log_id`, or one event by `event_id`.
enum AuditFound<'a> {
    Log(&'a AuditLog),
    Event(&'a AuditEvent),
}

fn find_audit<'a>(loaded: &'a LoadedAudit, id: &str) -> Option<AuditFound<'a>> {
    if let Some(l) = loaded.logs.iter().find(|l| l.log_id == id) {
        return Some(AuditFound::Log(l));
    }
    loaded
        .events
        .iter()
        .find(|(_, e)| e.event_id == id)
        .map(|(_, e)| AuditFound::Event(e))
}

pub fn handle_audit_get(log_id: String, output: String, namespace: &str) -> Result<()> {
    log::debug!("Using namespace: {}", namespace);
    check_output(&output, JSON_YAML)?;

    let dir = audit_dir();
    let loaded = load_audit_dir(&dir);
    warn_skipped(&loaded.skipped);

    match find_audit(&loaded, &log_id) {
        Some(AuditFound::Log(l)) => print_structured(l, &output),
        Some(AuditFound::Event(e)) => print_structured(e, &output),
        None => anyhow::bail!(
            "audit log or event '{log_id}' not found in local audit files ({})",
            dir.display()
        ),
    }
}

/// Parse `24h`, `7d`, `30d`, ... into a duration.
fn parse_period(s: &str) -> Result<chrono::Duration> {
    let bad = || {
        anyhow::anyhow!("invalid period '{s}': use a number with h or d, e.g. 24h, 7d, 30d, 90d")
    };
    let (num, unit) = s.split_at(s.len().saturating_sub(1));
    let n: i64 = num.parse().map_err(|_| bad())?;
    if n <= 0 {
        return Err(bad());
    }
    match unit {
        "h" => Ok(chrono::Duration::hours(n)),
        "d" => Ok(chrono::Duration::days(n)),
        _ => Err(bad()),
    }
}

fn compute_stats(
    loaded: &LoadedAudit,
    filter: &AuditFilter,
    vm: Option<String>,
) -> crate::security::audit::AuditStatistics {
    let mut log = AuditLog::new(vm);
    log.max_entries = usize::MAX;
    for e in filter_events(loaded, filter) {
        log.add_event(e.clone());
    }
    crate::security::audit::AuditStatistics::from_log(&log)
}

pub fn handle_audit_stats(
    vm: Option<String>,
    period: String,
    output: String,
    namespace: &str,
) -> Result<()> {
    log::debug!("Using namespace: {}", namespace);
    check_output(&output, TABLE_JSON_YAML)?;
    let window = parse_period(&period)?;

    let dir = audit_dir();
    let loaded = load_audit_dir(&dir);
    warn_skipped(&loaded.skipped);

    let filter = AuditFilter {
        vm: vm.clone(),
        since: Some(chrono::Utc::now() - window),
        ..Default::default()
    };
    let stats = compute_stats(&loaded, &filter, vm.clone());

    if is_structured(&output) {
        return print_structured(&stats, &output);
    }

    println!("{}", color::header("Audit Statistics (local audit files)"));
    if let Some(ref vm_name) = vm {
        println!("  VM:          {}", color::value(vm_name));
    }
    println!("  Period:      {}", period);
    println!();
    println!("Summary:");
    println!("  Total Events:      {}", stats.total_events);
    println!("  Security Events:   {}", stats.security_events);
    println!(
        "  Critical Events:   {}",
        if stats.critical_events > 0 {
            color::error(&stats.critical_events.to_string())
        } else {
            color::success("0")
        }
    );
    println!(
        "  Failed Events:     {}",
        if stats.failed_events > 0 {
            color::warning(&stats.failed_events.to_string())
        } else {
            color::success("0")
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::audit::{EventOutcome, EventType};
    use crate::security::{SecurityAssessment, Severity, Vulnerability};

    fn ev(t: EventType, sev: EventSeverity, target: &str) -> AuditEvent {
        AuditEvent::new(t, "alice", target, "do").with_severity(sev)
    }

    fn write_events(dir: &Path, name: &str, events: &[AuditEvent]) {
        std::fs::write(dir.join(name), serde_json::to_string(events).unwrap()).unwrap();
    }

    #[test]
    fn output_format_is_validated() {
        assert!(check_output("table", TABLE_JSON_YAML).is_ok());
        assert!(check_output("xml", TABLE_JSON_YAML).is_err());
        assert!(check_output("table", JSON_YAML).is_err());
    }

    #[test]
    fn scan_type_rejects_unknown() {
        assert_eq!(parse_scan_type("deep").unwrap(), ScanType::Deep);
        assert_eq!(parse_scan_type("standard").unwrap(), ScanType::Standard);
        let e = parse_scan_type("bogus").unwrap_err().to_string();
        assert!(e.contains("quick, standard, deep, compliance"), "{e}");
    }

    #[test]
    fn framework_rejects_unimplemented_and_unknown() {
        assert_eq!(
            parse_framework("hipaa").unwrap(),
            ComplianceFramework::HIPAA
        );
        assert_eq!(
            parse_framework("pci_dss").unwrap(),
            ComplianceFramework::PCIDSS
        );
        for f in ["iso27001", "gdpr", "nist", "cis"] {
            let e = parse_framework(f).unwrap_err().to_string();
            assert!(
                e.contains("not implemented") && e.contains("pci-dss, hipaa, soc2"),
                "{e}"
            );
        }
        assert!(
            parse_framework("nope")
                .unwrap_err()
                .to_string()
                .contains("unknown")
        );
    }

    #[test]
    fn harden_profiles_and_listing_agree() {
        for (key, _, p) in hardening_profiles() {
            assert_eq!(find_hardening_profile(key).unwrap().name, p.name);
        }
        for bad in ["pci-dss", "nist", "custom"] {
            assert!(
                find_hardening_profile(bad)
                    .unwrap_err()
                    .to_string()
                    .contains("not implemented")
            );
        }
        assert!(
            find_hardening_profile("x")
                .unwrap_err()
                .to_string()
                .contains("unknown")
        );
        assert!(find_hardening_profile("cis").unwrap().rule_count() >= 3);
    }

    #[test]
    fn compliance_verdict_fails_when_non_compliant() {
        let mut r = ComplianceReport::new("vm", ComplianceFramework::PCIDSS);
        r.add_result(crate::security::compliance::CheckResult::new("c", "1.1", "t").failed("bad"));
        r.finalize();
        let e = compliance_verdict("vm", &ComplianceFramework::PCIDSS, &r).unwrap_err();
        assert!(e.to_string().contains("1 failed"), "{e}");
        let mut ok = ComplianceReport::new("vm", ComplianceFramework::PCIDSS);
        ok.add_result(crate::security::compliance::CheckResult::new("c", "1.1", "t").passed());
        ok.finalize();
        assert!(compliance_verdict("vm", &ComplianceFramework::PCIDSS, &ok).is_ok());
    }

    #[test]
    fn audit_loader_reads_formats_and_reports_skipped() {
        let d = tempfile::tempdir().unwrap();
        write_events(
            d.path(),
            "a.json",
            &[ev(EventType::Authentication, EventSeverity::High, "vm1")],
        );
        let mut log = AuditLog::new(Some("vm2".into()));
        let e2 = ev(EventType::VMOperation, EventSeverity::Info, "other");
        let e2_id = e2.event_id.clone();
        log.add_event(e2);
        std::fs::write(d.path().join("b.yaml"), serde_yml::to_string(&log).unwrap()).unwrap();
        std::fs::write(d.path().join("bad.json"), "{nope").unwrap();
        std::fs::write(d.path().join("note.txt"), "ignored").unwrap();

        let loaded = load_audit_dir(d.path());
        assert_eq!(loaded.events.len(), 2);
        assert_eq!(loaded.logs.len(), 1);
        assert_eq!(loaded.skipped.len(), 1);
        assert!(loaded.skipped[0].contains("bad.json"));

        // audit-get: by log id and by event id; unknown id is not found.
        assert!(
            matches!(find_audit(&loaded, &log.log_id), Some(AuditFound::Log(l)) if l.events.len() == 1)
        );
        assert!(matches!(
            find_audit(&loaded, &e2_id),
            Some(AuditFound::Event(_))
        ));
        assert!(find_audit(&loaded, "log-does-not-exist").is_none());
    }

    #[test]
    fn audit_missing_dir_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let loaded = load_audit_dir(&d.path().join("nope"));
        assert!(loaded.events.is_empty() && loaded.skipped.is_empty());
    }

    #[test]
    fn audit_filters_all_apply_together() {
        let d = tempfile::tempdir().unwrap();
        write_events(
            d.path(),
            "a.json",
            &[
                ev(EventType::Authentication, EventSeverity::High, "vm1"),
                ev(EventType::Authentication, EventSeverity::Low, "vm1"),
                ev(EventType::SecurityViolation, EventSeverity::High, "vm2"),
                ev(EventType::VMOperation, EventSeverity::High, "vm1"),
            ],
        );
        let loaded = load_audit_dir(d.path());
        let all = filter_events(&loaded, &AuditFilter::default());
        assert_eq!(all.len(), 4);
        let by_vm = filter_events(
            &loaded,
            &AuditFilter {
                vm: Some("vm1".into()),
                ..Default::default()
            },
        );
        assert_eq!(by_vm.len(), 3);
        // --security-only combined with --severity and --event-type is not ignored.
        let combined = filter_events(
            &loaded,
            &AuditFilter {
                security_only: true,
                severity: Some(EventSeverity::High),
                event_type: Some("authentication".into()),
                ..Default::default()
            },
        );
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].target, "vm1");
    }

    #[test]
    fn audit_filter_values_are_validated() {
        assert!(parse_severity("HIGH").is_ok());
        assert!(parse_severity("urgent").is_err());
        assert!(check_event_type_filter("vm-operation").is_ok());
        assert!(check_event_type_filter("auth").is_ok());
        assert!(check_event_type_filter("bogus").is_err());
    }

    #[test]
    fn stats_are_computed_and_respect_period() {
        let d = tempfile::tempdir().unwrap();
        let mut old = ev(EventType::Authentication, EventSeverity::Critical, "vm1");
        old.timestamp = chrono::Utc::now() - chrono::Duration::days(40);
        let recent = ev(EventType::Authorization, EventSeverity::Critical, "vm1")
            .with_outcome(EventOutcome::Failure);
        write_events(d.path(), "a.json", &[old, recent]);
        let loaded = load_audit_dir(d.path());
        let week = AuditFilter {
            since: Some(chrono::Utc::now() - parse_period("7d").unwrap()),
            ..Default::default()
        };
        let s = compute_stats(&loaded, &week, None);
        assert_eq!(
            (
                s.total_events,
                s.critical_events,
                s.failed_events,
                s.security_events
            ),
            (1, 1, 1, 1)
        );
        let s90 = compute_stats(
            &loaded,
            &AuditFilter {
                since: Some(chrono::Utc::now() - parse_period("90d").unwrap()),
                ..Default::default()
            },
            None,
        );
        assert_eq!(s90.total_events, 2);
    }

    #[test]
    fn period_parsing() {
        assert_eq!(parse_period("24h").unwrap(), chrono::Duration::hours(24));
        assert_eq!(parse_period("7d").unwrap(), chrono::Duration::days(7));
        for bad in ["", "d", "7", "7w", "0d", "-1d", "xd"] {
            assert!(parse_period(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn vulnerability_loader_reports_skipped_files() {
        let d = tempfile::tempdir().unwrap();
        let v = Vulnerability::new("V1", "t", Severity::High);
        std::fs::write(
            d.path().join("ok.json"),
            serde_json::to_string(&vec![v]).unwrap(),
        )
        .unwrap();
        std::fs::write(d.path().join("bad.yaml"), "{{{{").unwrap();
        let (found, loaded, skipped) = load_vulnerability_files(d.path());
        assert!(loaded);
        assert_eq!(found.len(), 1);
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].contains("bad.yaml"));
        let (f, l, s) = load_vulnerability_files(&d.path().join("missing"));
        assert!(f.is_empty() && !l && s.is_empty());
    }

    #[tokio::test]
    async fn compliance_report_rejects_report_id_and_bad_framework_before_cluster() {
        let e = handle_compliance_report(
            "vm".into(),
            "pci-dss".into(),
            Some("r-1".into()),
            "yaml".into(),
            "ns",
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("not implemented") && e.contains("r-1"), "{e}");
        let e = handle_compliance_report("vm".into(), "gdpr".into(), None, "yaml".into(), "ns")
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("gdpr"), "{e}");
        let e = handle_compliance_report("vm".into(), "pci-dss".into(), None, "table".into(), "ns")
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown output format"), "{e}");
    }

    #[test]
    fn hardening_profiles_have_rules() {
        assert!(HardeningEngine::cis_profile().rule_count() >= 3);
        assert!(HardeningEngine::stig_profile().rule_count() >= 2);
    }

    #[test]
    fn test_security_assessment_score_calculation() {
        let mut assessment = SecurityAssessment::new("test-vm");
        assessment.add_vulnerability(Vulnerability::new("V1", "Crit1", Severity::Critical));
        assessment.add_vulnerability(Vulnerability::new("V2", "Crit2", Severity::Critical));
        assessment.add_vulnerability(Vulnerability::new("V3", "High1", Severity::High));
        assessment.calculate_score();
        assert_eq!(assessment.overall_score, 50);
        assert_eq!(assessment.critical_count(), 2);
    }
}
