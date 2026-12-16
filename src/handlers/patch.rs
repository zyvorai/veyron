// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the Patch Center and the upgrade pre-check. The commands call the same code as the API.

use anyhow::{Context, Result, bail};
use chrono::Utc;

use crate::api::handlers::patch_center as pc;
use crate::api::handlers::upgrade_check as uc;
use crate::cli::patch::PatchCommands;
use crate::kube::KubeClient;

async fn kube() -> Result<KubeClient> {
    KubeClient::new().await.context("connect to cluster")
}

fn one_namespace(ns: &str, what: &str) -> Result<()> {
    if ns == "all" {
        bail!(
            "{what} needs one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    Ok(())
}

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        "table" => Ok(None),
        other => bail!("unknown output format '{other}' (table, yaml, json)"),
    }
}

/// The message of an API-style failure reply.
fn reply_error(r: pc::Reply) -> anyhow::Error {
    let msg =
        r.1.0
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("request failed")
            .to_string();
    anyhow::anyhow!("{msg}")
}

/// `'sat,sun 02:00 120 UTC'` to a window hint.
pub fn parse_window(s: &str) -> Result<pc::WindowHint> {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if !(3..=4).contains(&parts.len()) {
        bail!(
            "--window expects 'DAYS START MINUTES [TZ]', such as 'sat,sun 02:00 120 UTC' (use 'any' for every day)"
        );
    }
    Ok(pc::WindowHint {
        days: if parts[0] == "any" {
            vec![]
        } else {
            parts[0].split(',').map(str::to_string).collect()
        },
        start: parts[1].to_string(),
        duration_minutes: parts[2]
            .parse()
            .with_context(|| format!("--window: '{}' is not a number of minutes", parts[2]))?,
        timezone: parts.get(3).map(|t| t.to_string()).unwrap_or_default(),
    })
}

fn print_plan(p: &pc::Plan) {
    println!("{}", p.summary);
    if let Some(w) = &p.window {
        println!("Window hint: {w} (not enforced)");
    }
    println!("Plan hash: {}", p.plan_hash);
    for w in &p.waves {
        println!("\nWave {}: {}", w.index, w.gate);
        for m in &w.machines {
            let sec = m
                .security_updates
                .map_or("?".to_string(), |s| s.to_string());
            println!(
                "  {}/{}  node={}  {} update(s), {sec} security  rollback={}",
                m.namespace,
                m.name,
                m.node.as_deref().unwrap_or("-"),
                m.updates,
                m.rollback
            );
            for step in &m.steps {
                println!("      {}. {}", step.n, step.title);
            }
            for warn in &m.warnings {
                println!("      ! {warn}");
            }
        }
    }
    if !p.left_out.is_empty() {
        println!("\nLeft out:");
        for l in &p.left_out {
            println!("  {}/{}  [{}]  {}", l.namespace, l.name, l.code, l.reason);
        }
    }
    println!("\n{}", pc::VERIFICATION);
}

fn print_upgrade(r: &uc::Report) {
    println!(
        "Upgrade pre-check for {:?}{}",
        r.component,
        r.target
            .as_deref()
            .map(|t| format!(" to {t}"))
            .unwrap_or_default()
    );
    for c in &r.checks {
        let tag = match c.status {
            uc::Status::Pass => "PASS",
            uc::Status::Fail => "FAIL",
            uc::Status::Unknown => "UNKNOWN",
        };
        println!("  {tag:<8}{:<26}{}", c.title, c.reason);
    }
    for s in &r.skipped {
        println!("  skipped {}: {}", s.id, s.reason);
    }
    println!("\nVerdict: {}. {}", r.verdict.to_uppercase(), r.summary);
    println!("{}", r.verification);
}

pub async fn run(cmd: PatchCommands, namespace: &str) -> Result<()> {
    match cmd {
        PatchCommands::PatchStatus {
            machine_namespace,
            output,
        } => {
            one_namespace(namespace, "patch-status")?;
            let machines = pc::load(&kube().await?, namespace, machine_namespace.as_deref())
                .await
                .map_err(reply_error)?;
            let body = pc::status_body(
                &machines,
                machine_namespace.as_deref().unwrap_or("all"),
                Utc::now(),
            );
            if let Some(t) = render(&body, &output)? {
                println!("{t}");
                return Ok(());
            }
            println!(
                "{:<28}{:<10}{:<9}{:<10}DETAIL",
                "MACHINE", "PHASE", "PATCHABLE", "PATCHES"
            );
            for (m, s) in &machines {
                let r = pc::row(m, s.as_ref(), Utc::now());
                let detail = if r.capable {
                    r.detail.clone()
                } else {
                    format!("gated: {}", r.gated_by.join("; "))
                };
                println!(
                    "{:<28}{:<10}{:<9}{:<10}{detail}",
                    format!("{}/{}", r.namespace, r.name),
                    r.phase,
                    if r.capable { "yes" } else { "no" },
                    r.patch_status
                );
            }
            println!("\n{}", pc::VERIFICATION);
        }
        PatchCommands::PatchCheck { machine, output } => {
            one_namespace(namespace, "patch-check")?;
            let (mns, name) = machine
                .split_once('/')
                .filter(|(a, b)| !a.is_empty() && !b.is_empty())
                .context("the machine must be written namespace/name")?;
            let row = pc::run_check(&kube().await?, namespace, mns, name)
                .await
                .map_err(reply_error)?;
            if let Some(t) = render(&row, &output)? {
                println!("{t}");
                return Ok(());
            }
            println!(
                "{}/{}: {}: {}",
                row.namespace, row.name, row.patch_status, row.detail
            );
            println!("{}", pc::READ_NOTE);
        }
        PatchCommands::PatchPlan {
            machine_namespace,
            machines,
            security_only,
            max_concurrency,
            window,
            allow_without_snapshot,
            output,
        } => {
            one_namespace(namespace, "patch-plan")?;
            let req = pc::PlanRequest {
                namespace: machine_namespace,
                machines,
                security_only,
                max_concurrency,
                window: window.as_deref().map(parse_window).transpose()?,
                allow_without_snapshot,
            };
            let opts = pc::validate(&req).map_err(anyhow::Error::msg)?;
            let scope = if opts.machines.is_empty() {
                opts.namespace.clone()
            } else {
                None
            };
            let loaded = pc::load(&kube().await?, namespace, scope.as_deref())
                .await
                .map_err(reply_error)?;
            let plan = pc::build_plan(&opts, &loaded, Utc::now());
            if let Some(t) = render(&plan, &output)? {
                println!("{t}");
                return Ok(());
            }
            print_plan(&plan);
        }
        PatchCommands::UpgradeCheck {
            component,
            target,
            backup_max_age_hours,
            output,
        } => {
            let req = uc::request_from(Some(&component), target.as_deref(), backup_max_age_hours)
                .map_err(anyhow::Error::msg)?;
            let facts = uc::gather(&kube().await?).await;
            let report = uc::evaluate(&facts, &req, Utc::now());
            if let Some(t) = render(&report, &output)? {
                println!("{t}");
                return Ok(());
            }
            print_upgrade(&report);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_flag_is_parsed_or_explained() {
        let w = parse_window("sat,sun 02:00 120 Europe/Berlin").unwrap();
        assert_eq!(
            (
                w.days.len(),
                w.start.as_str(),
                w.duration_minutes,
                w.timezone.as_str()
            ),
            (2, "02:00", 120, "Europe/Berlin")
        );
        assert!(parse_window("any 01:00 60").unwrap().days.is_empty());
        assert!(
            parse_window("sat")
                .unwrap_err()
                .to_string()
                .contains("DAYS START MINUTES")
        );
        assert!(parse_window("sat 02:00 lots").is_err());
    }
}
