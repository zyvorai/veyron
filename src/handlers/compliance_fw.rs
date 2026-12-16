// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the compliance frameworks. The commands call the same code as the API, so a run made
//! here is the one the console shows, and a waiver recorded here writes the same audit event.

use anyhow::{Context, Result, bail};

use crate::api::handlers::compliance_fw::{ClusterBackend, run_framework};
use crate::cli::compliance_fw::ComplianceFwCommands;
use crate::compliance_fw::store;
use crate::compliance_fw::{
    ControlResult, NOTICE, Run, RunHeader, Status, Waiver, WaiverInput, catalog, to_csv,
};
use crate::kube::KubeClient;

fn one_namespace(ns: &str) -> Result<()> {
    if ns == "all" {
        bail!(
            "compliance commands need one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    Ok(())
}

async fn kube() -> Result<KubeClient> {
    KubeClient::new().await.context("connect to cluster")
}

fn framework(id: &str) -> Result<&'static catalog::FrameworkDef> {
    catalog::framework(id).with_context(|| {
        format!(
            "compliance framework '{id}' is not implemented; supported: {}",
            catalog::SUPPORTED
        )
    })
}

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        _ => Ok(None),
    }
}

fn mark(c: &ControlResult) -> &'static str {
    match (c.status, c.waiver.is_some()) {
        (Status::Pass, _) => "PASS",
        (Status::Fail, true) => "WAIVED",
        (Status::Fail, false) => "FAIL",
        (Status::Manual, _) if !c.automated => "MANUAL",
        (Status::Manual, _) if c.data_unavailable => "UNREADABLE",
        (Status::Manual, _) => "REVIEW",
        (Status::NotApplicable, _) => "N/A",
    }
}

/// The human report. Failing controls come with evidence and remediation; manual controls are listed
/// apart from the score.
pub fn print_run(run: &Run) {
    let s = &run.summary;
    println!(
        "{} {} ({})",
        run.framework_title, run.framework_version, run.id
    );
    println!("Run at {} by {}", run.started_at.to_rfc3339(), run.run_by);
    println!("{NOTICE}");
    println!();
    println!(
        "Score: {} over {} scored automated controls ({} passed, {} failed)",
        s.score
            .map(|v| format!("{v}%"))
            .unwrap_or_else(|| "n/a (nothing could be scored)".into()),
        s.passed + s.failed,
        s.passed,
        s.failed
    );
    println!(
        "Not scored: {} waived, {} not applicable, {} unreadable, {} need review",
        s.waived, s.not_applicable, s.unreadable, s.needs_review
    );
    println!("Manual (a person must answer; never passed): {}", s.manual);
    for e in &run.read_errors {
        println!("Could not read {e}");
    }
    println!();
    println!("{:<11} {:<22} CONTROL", "STATUS", "ID");
    for c in &run.controls {
        println!("{:<11} {:<22} {}", mark(c), c.id, c.title);
    }
    for c in run.controls.iter().filter(|c| c.status == Status::Fail) {
        println!();
        println!("{} {} {}", mark(c), c.id, c.title);
        for o in c.checks.iter().filter(|o| o.status == Status::Fail) {
            for e in &o.evidence {
                println!("  - {e}");
            }
        }
        if let Some(w) = &c.waiver {
            println!(
                "  Waived by {} until {}: {}",
                w.approver,
                w.expires_at.to_rfc3339(),
                w.reason
            );
        } else {
            println!("  Fix: {}", c.remediation);
            if let Some(id) = &c.expired_waiver {
                println!("  (waiver {id} has expired)");
            }
        }
    }
    let manual: Vec<&ControlResult> = run.controls.iter().filter(|c| !c.automated).collect();
    if !manual.is_empty() {
        println!();
        println!("Manual controls, to answer with evidence:");
        for c in manual {
            println!("  {} {}: {}", c.id, c.title, c.guidance);
        }
    }
}

fn print_headers(h: &[RunHeader]) {
    if h.is_empty() {
        println!("No stored runs. Run one with: veyron compliance-run --framework pci-dss");
        return;
    }
    println!(
        "{:<34} {:<26} {:<7} {:>6} {:>6} {:>6} {:>6}",
        "RUN", "AT", "SCORE", "PASS", "FAIL", "WAIVED", "MANUAL"
    );
    for r in h {
        println!(
            "{:<34} {:<26} {:<7} {:>6} {:>6} {:>6} {:>6}",
            r.id,
            r.started_at.to_rfc3339(),
            r.summary
                .score
                .map(|v| format!("{v}%"))
                .unwrap_or_else(|| "n/a".into()),
            r.summary.passed,
            r.summary.failed,
            r.summary.waived,
            r.summary.manual
        );
    }
}

fn print_waivers(w: &[Waiver], now: chrono::DateTime<chrono::Utc>) {
    if w.is_empty() {
        println!("No waivers.");
        return;
    }
    println!(
        "{:<30} {:<9} {:<12} {:<9} {:<26} APPROVER",
        "ID", "FRAMEWORK", "CONTROL", "STATE", "EXPIRES"
    );
    for x in w {
        println!(
            "{:<30} {:<9} {:<12} {:<9} {:<26} {}",
            x.id,
            x.framework,
            x.control,
            if x.active(now) { "active" } else { "expired" },
            x.expires_at.to_rfc3339(),
            x.approver
        );
    }
}

fn show_run(run: &Run, format: &str) -> Result<()> {
    if format == "csv" {
        print!("{}", to_csv(run));
    } else if let Some(t) = render(run, format)? {
        println!("{t}");
    } else {
        print_run(run);
    }
    Ok(())
}

pub async fn run(cmd: ComplianceFwCommands, namespace: &str) -> Result<()> {
    match cmd {
        ComplianceFwCommands::ComplianceFrameworks { framework, output } => {
            let defs: Vec<&catalog::FrameworkDef> = match &framework {
                Some(f) => vec![framework_def(f)?],
                None => catalog::FRAMEWORKS.to_vec(),
            };
            let rows: Vec<serde_json::Value> = defs
                .iter()
                .map(|f| {
                    serde_json::json!({
                        "id": f.id, "title": f.title, "version": f.version,
                        "controls": f.controls.iter().map(|c| serde_json::json!({
                            "id": c.id, "title": c.title, "automated": !c.checks.is_empty(),
                            "checks": c.checks.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                            "guidance": c.guidance,
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            if let Some(t) = render(&rows, &output)? {
                println!("{t}");
                return Ok(());
            }
            println!("{NOTICE}\n");
            for f in defs {
                let auto = f.controls.iter().filter(|c| !c.checks.is_empty()).count();
                println!(
                    "{} {} [{}]: {auto} automated, {} manual",
                    f.title,
                    f.version,
                    f.id,
                    f.controls.len() - auto
                );
                if framework.is_some() {
                    for c in f.controls {
                        let kind = if c.checks.is_empty() {
                            "manual"
                        } else {
                            "auto"
                        };
                        let checks: Vec<&str> = c.checks.iter().map(|r| r.id.as_str()).collect();
                        println!(
                            "  {:<22} {:<7} {}{}",
                            c.id,
                            kind,
                            c.title,
                            if checks.is_empty() {
                                String::new()
                            } else {
                                format!("  [{}]", checks.join(", "))
                            }
                        );
                    }
                }
            }
            Ok(())
        }
        ComplianceFwCommands::ComplianceRun {
            framework: f,
            output,
            exit_code,
        } => {
            let def = framework_def(&f)?;
            one_namespace(namespace)?;
            let actor = whoami();
            let run = run_framework(&kube().await?, namespace, def, &actor)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            show_run(&run, &output)?;
            if exit_code && run.summary.failed > 0 {
                bail!(
                    "{} automated control(s) failed and are not waived",
                    run.summary.failed
                );
            }
            Ok(())
        }
        ComplianceFwCommands::ComplianceReport {
            framework: f,
            run_id,
            history,
            format,
        } => {
            if let Some(f) = &f {
                framework_def(f)?;
            }
            one_namespace(namespace)?;
            let backend = ClusterBackend::new(&kube().await?, namespace);
            if history {
                let def = framework_def(f.as_deref().context("--history needs --framework")?)?;
                let h = store::list_headers(&backend, def.id, store::MAX_RUNS)
                    .await
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                if let Some(t) = render(&h, &format)? {
                    println!("{t}");
                } else if format == "csv" {
                    bail!("--history has no csv form; use json or table");
                } else {
                    print_headers(&h);
                }
                return Ok(());
            }
            let run = match run_id {
                Some(id) => {
                    let fw = store::framework_of_run(&id)
                        .with_context(|| format!("'{id}' is not a compliance run id"))?;
                    store::get_run(&backend, fw, &id)
                        .await
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                None => {
                    let def = framework_def(f.as_deref().context("pass --framework or --run-id")?)?;
                    let h = store::list_headers(&backend, def.id, 1)
                        .await
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    let Some(newest) = h.first() else {
                        bail!(
                            "no stored {} run; run one with: veyron compliance-run --framework {}",
                            def.id,
                            def.id
                        );
                    };
                    store::get_run(&backend, def.id, &newest.id)
                        .await
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
            };
            show_run(&run, &format)
        }
        ComplianceFwCommands::ComplianceWaive {
            framework: f,
            control,
            reason,
            approver,
            expires,
            revoke,
            list,
            apply,
            output,
        } => {
            if let Some(f) = &f {
                framework_def(f)?;
            }
            one_namespace(namespace)?;
            let now = chrono::Utc::now();
            if list {
                let backend = ClusterBackend::new(&kube().await?, namespace);
                let mut all = store::load_waivers(&backend)
                    .await
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                if let Some(f) = &f {
                    let id = framework_def(f)?.id;
                    all.retain(|w| w.framework == id);
                }
                if let Some(t) = render(&all, &output)? {
                    println!("{t}");
                } else {
                    print_waivers(&all, now);
                }
                return Ok(());
            }
            if let Some(id) = revoke {
                if !apply {
                    println!(
                        "Would revoke waiver {id}. Add --apply to do it; the revoke is written to the audit log."
                    );
                    return Ok(());
                }
                let backend = ClusterBackend::new(&kube().await?, namespace);
                let w = store::revoke_waiver(&backend, &id, &whoami(), now)
                    .await
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                println!("Revoked waiver {} ({} {}).", w.id, w.framework, w.control);
                return Ok(());
            }
            let input = WaiverInput {
                framework: f.context("--framework is required")?,
                control: control.context("--control is required")?,
                reason: reason.context("--reason is required")?,
                approver: approver.context("--approver is required")?,
                expires_at: expires.context("--expires is required")?,
            };
            // Checked the same way the server checks it, so a dry run needs no cluster and tells the truth.
            let w = crate::compliance_fw::validate_waiver(&input, &whoami(), now)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if !apply {
                println!(
                    "Would waive {} {} until {} (approver {}): {}\nAdd --apply to record it; it is written to the audit log.",
                    w.framework,
                    w.control,
                    w.expires_at.to_rfc3339(),
                    w.approver,
                    w.reason
                );
                return Ok(());
            }
            let backend = ClusterBackend::new(&kube().await?, namespace);
            let w = store::add_waiver(&backend, &input, &whoami(), now)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if let Some(t) = render(&w, &output)? {
                println!("{t}");
            } else {
                println!(
                    "Recorded waiver {} for {} {} until {}.",
                    w.id,
                    w.framework,
                    w.control,
                    w.expires_at.to_rfc3339()
                );
            }
            Ok(())
        }
    }
}

fn framework_def(id: &str) -> Result<&'static catalog::FrameworkDef> {
    framework(id)
}

/// The name written to the audit log for a change made from the CLI.
fn whoami() -> String {
    let user = std::env::var("USER").unwrap_or_else(|_| "unknown".into());
    format!("cli:{user}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_frameworks_say_not_implemented_and_name_the_supported_ones() {
        let e = framework("iso27001").unwrap_err().to_string();
        assert!(
            e.contains("not implemented") && e.contains("pci-dss, hipaa, soc2"),
            "{e}"
        );
        assert!(framework("hipaa").is_ok());
    }

    #[test]
    fn all_is_not_a_namespace_for_the_stores() {
        assert!(one_namespace("all").is_err());
        assert!(one_namespace("veyron-system").is_ok());
    }

    #[test]
    fn marks_never_call_a_manual_or_unreadable_control_a_pass() {
        use crate::compliance_fw::{evaluate, facts::Facts};
        let mut f = Facts::empty(chrono::Utc::now());
        f.cluster_roles = Err("x".into());
        let run = evaluate(catalog::framework("pci-dss").unwrap(), &f, &[], "t", "all");
        for c in &run.controls {
            if c.status != Status::Pass {
                assert_ne!(mark(c), "PASS", "{}", c.id);
            }
        }
        let manual = run.controls.iter().find(|c| !c.automated).unwrap();
        assert_eq!(mark(manual), "MANUAL");
        let unreadable = run.controls.iter().find(|c| c.data_unavailable).unwrap();
        assert_eq!(mark(unreadable), "UNREADABLE");
    }
}
