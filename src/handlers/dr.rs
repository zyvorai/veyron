// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of DR plans. The commands call the same code as the API, so a plan made here is the one
//! the console shows, and a test started here is recorded in the same history.

use anyhow::{Context, Result, bail};

use crate::api::handlers::dr_plans::{self as dr, DrPlan, PlanInput, Tier};
use crate::api::handlers::dr_tests as tests;
use crate::cli::dr::{DrCommands, DrPlanArgs};
use crate::kube::KubeClient;

fn one_namespace(ns: &str, what: &str) -> Result<()> {
    if ns == "all" {
        bail!(
            "{what} needs one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    Ok(())
}

async fn kube() -> Result<KubeClient> {
    KubeClient::new().await.context("connect to cluster")
}

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        "table" => Ok(None),
        other => bail!("unknown output format '{other}' (table, yaml, json)"),
    }
}

fn split_pair<'a>(s: &'a str, flag: &str) -> Result<(&'a str, &'a str)> {
    s.split_once('=')
        .map(|(a, b)| (a.trim(), b.trim()))
        .filter(|(a, _)| !a.is_empty())
        .with_context(|| format!("--{flag} expects NAME=value, got '{s}'"))
}

/// Builds the tiers from the repeatable flags.
pub fn parse_tiers(
    tiers: &[String],
    checks: &[String],
    no_wait: &[String],
    timeouts: &[String],
) -> Result<Vec<Tier>> {
    let mut out: Vec<Tier> = Vec::new();
    for t in tiers {
        let (name, list) = split_pair(t, "tier")?;
        out.push(Tier {
            name: name.to_string(),
            machines: list
                .split(',')
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string)
                .collect(),
            wait_ready: true,
            timeout_seconds: dr::DEFAULT_TIER_TIMEOUT,
            post_checks: vec![],
        });
    }
    let find = |out: &mut Vec<Tier>, name: &str, flag: &str| -> Result<usize> {
        out.iter()
            .position(|t| t.name == name)
            .with_context(|| format!("--{flag}: there is no --tier named '{name}'"))
    };
    for c in checks {
        let (name, text) = split_pair(c, "check")?;
        let i = find(&mut out, name, "check")?;
        out[i].post_checks.push(text.to_string());
    }
    for n in no_wait {
        let i = find(&mut out, n.trim(), "no-wait")?;
        out[i].wait_ready = false;
    }
    for t in timeouts {
        let (name, secs) = split_pair(t, "tier-timeout")?;
        let i = find(&mut out, name, "tier-timeout")?;
        out[i].timeout_seconds = secs
            .parse()
            .with_context(|| format!("--tier-timeout: '{secs}' is not a number of seconds"))?;
    }
    Ok(out)
}

fn input(a: DrPlanArgs) -> Result<PlanInput> {
    let tiers = parse_tiers(&a.tiers, &a.checks, &a.no_wait, &a.tier_timeouts)?;
    Ok(PlanInput {
        name: a.name,
        namespace: a.machine_namespace,
        selector: crate::api::handlers::machine_groups::parse_selector(&a.selector)
            .map_err(anyhow::Error::msg)?,
        names: a.machines,
        description: a.description,
        rpo_minutes: a.rpo_minutes,
        rto_minutes: a.rto_minutes,
        restore_test_days: a.restore_test_days,
        backup_source: None,
        backup_schedule: a.backup_schedule,
        tiers,
    })
}

fn selector_text(p: &DrPlan) -> String {
    let s: Vec<String> = p.selector.iter().map(|(k, v)| format!("{k}={v}")).collect();
    if s.is_empty() {
        "-".into()
    } else {
        s.join(",")
    }
}

fn mark(status: &str) -> &'static str {
    match status {
        "pass" => "PASS",
        "fail" => "FAIL",
        _ => "UNKNOWN",
    }
}

pub async fn run(cmd: DrCommands, namespace: &str) -> Result<()> {
    match cmd {
        DrCommands::DrPlanList { output } => {
            one_namespace(namespace, "dr-plan-list")?;
            let plans = dr::list_plans(kube().await?.client(), namespace).await?;
            if let Some(t) = render(&plans, &output)? {
                println!("{t}");
                return Ok(());
            }
            if plans.is_empty() {
                println!(
                    "No DR plans in '{namespace}'. Create one with: veyron dr-plan-create web --machine-namespace prod --machines web-1 --rpo-minutes 1440 --rto-minutes 60"
                );
                return Ok(());
            }
            let mut t = crate::output::table::CliTable::new(vec![
                "NAME",
                "NAMESPACE",
                "MACHINES",
                "RPO",
                "RTO",
                "TIERS",
            ]);
            for p in &plans {
                t.add_row(vec![
                    p.name.clone(),
                    p.namespace.clone(),
                    if p.names.is_empty() {
                        selector_text(p)
                    } else {
                        p.names.join(",")
                    },
                    dr::human_minutes(p.rpo_minutes as i64),
                    dr::human_minutes(p.rto_minutes as i64),
                    p.tiers.len().to_string(),
                ]);
            }
            t.print();
            Ok(())
        }
        DrCommands::DrPlanShow { name, output } => {
            one_namespace(namespace, "dr-plan-show")?;
            let p = dr::get_plan(kube().await?.client(), namespace, &name).await?;
            if let Some(t) = render(&p, &output)? {
                println!("{t}");
                return Ok(());
            }
            println!(
                "Plan {} in namespace {}: RPO {}, RTO {}, restore tests count for {} days",
                p.name,
                p.namespace,
                dr::human_minutes(p.rpo_minutes as i64),
                dr::human_minutes(p.rto_minutes as i64),
                p.restore_test_days
            );
            println!(
                "Backup source: {} (Velero backups are not read)",
                p.backup_source
            );
            println!(
                "Machines: labels {}, named {}",
                selector_text(&p),
                if p.names.is_empty() {
                    "-".into()
                } else {
                    p.names.join(",")
                }
            );
            if let Some(s) = &p.backup_schedule {
                println!("Backup schedule that must cover them: {s}");
            }
            for (i, t) in p.tiers.iter().enumerate() {
                println!(
                    "Tier {}: {} = {}{}",
                    i + 1,
                    t.name,
                    t.machines.join(","),
                    if t.wait_ready {
                        format!(" (wait up to {} s)", t.timeout_seconds)
                    } else {
                        " (no wait)".into()
                    }
                );
                for c in &t.post_checks {
                    println!("    check: {c}");
                }
            }
            Ok(())
        }
        DrCommands::DrPlanCreate(args) => {
            one_namespace(namespace, "dr-plan-create")?;
            let p = dr::save_plan(kube().await?.client(), namespace, &input(args)?, false).await?;
            println!("DR plan '{}' created in '{namespace}'", p.name);
            println!("  Check it: veyron dr-readiness {}", p.name);
            Ok(())
        }
        DrCommands::DrPlanUpdate(args) => {
            one_namespace(namespace, "dr-plan-update")?;
            let p = dr::save_plan(kube().await?.client(), namespace, &input(args)?, true).await?;
            println!("DR plan '{}' updated", p.name);
            Ok(())
        }
        DrCommands::DrPlanDelete { name, yes } => {
            one_namespace(namespace, "dr-plan-delete")?;
            let k = kube().await?;
            dr::get_plan(k.client(), namespace, &name).await?;
            if !yes
                && !super::confirm(&format!(
                    "Delete DR plan '{name}' and its restore-test history? Machines and backups are not touched."
                ))?
            {
                println!("Cancelled; plan '{name}' was not deleted");
                return Ok(());
            }
            dr::delete_plan(k.client(), namespace, &name).await?;
            println!("DR plan '{name}' deleted");
            Ok(())
        }
        DrCommands::DrReadiness { name, output } => {
            one_namespace(namespace, "dr-readiness")?;
            let (_, r) = dr::plan_readiness(&kube().await?, namespace, &name).await?;
            if let Some(t) = render(&r, &output)? {
                println!("{t}");
                return Ok(());
            }
            let mut t =
                crate::output::table::CliTable::new(vec!["MACHINE", "CHECK", "RESULT", "WHY"]);
            for c in &r.plan_checks {
                t.add_row(vec![
                    "(plan)".into(),
                    c.id.into(),
                    mark(c.status).into(),
                    c.reason.clone(),
                ]);
            }
            for m in &r.machines {
                for c in &m.checks {
                    t.add_row(vec![
                        m.name.clone(),
                        c.id.into(),
                        mark(c.status).into(),
                        c.reason.clone(),
                    ]);
                }
            }
            t.print();
            println!(
                "Plan {}: {} (RPO {}, RTO {}); {} pass, {} fail, {} unknown",
                r.plan,
                mark(r.status),
                dr::human_minutes(r.rpo_minutes as i64),
                dr::human_minutes(r.rto_minutes as i64),
                r.summary.pass,
                r.summary.fail,
                r.summary.unknown
            );
            for u in &r.unreadable {
                println!("Could not read {u}: the checks that need it are UNKNOWN");
            }
            println!("{}", r.basis);
            Ok(())
        }
        DrCommands::DrTest {
            name,
            apply,
            confirm,
            machines,
            timeout_seconds,
            output,
        } => {
            one_namespace(namespace, "dr-test")?;
            let k = kube().await?;
            let timeout = tests::check_timeout(timeout_seconds)?;
            let only = (!machines.is_empty()).then_some(machines.as_slice());
            let prepared = tests::prepare(&k, namespace, &name, only).await?;
            if !apply {
                if let Some(t) = render(&prepared.lines, &output)? {
                    println!("{t}");
                    return Ok(());
                }
                print_lines(&prepared.lines);
                for b in &prepared.blockers {
                    println!("Blocked: {b}");
                }
                println!(
                    "Dry run: nothing was created. A real test makes a throwaway copy of each machine on its node, so it needs spare CPU and memory there. Run it with: veyron dr-test {name} --apply --confirm {name}"
                );
                return Ok(());
            }
            tests::check_start(&prepared, confirm.as_deref())?;
            let (ctx, run) = tests::context(&prepared, "cli", timeout);
            let engine = tests::KubeEngine {
                kube: k.clone(),
                veyron_ns: namespace.to_string(),
            };
            println!(
                "Testing {} machine(s) one at a time (up to {timeout} s per step); this can take several minutes...",
                prepared.jobs.len()
            );
            let done = tests::drive(&engine, &ctx, run, prepared.jobs).await;
            if let Some(t) = render(&done, &output)? {
                println!("{t}");
            } else {
                print_run(&done);
            }
            let bad = done
                .machines
                .iter()
                .filter(|m| m.outcome == "failed")
                .count();
            if bad > 0 || !done.leftovers.is_empty() {
                bail!(
                    "{bad} machine(s) failed; leftovers: {}",
                    done.leftovers.join(", ")
                );
            }
            Ok(())
        }
        DrCommands::DrRuns { name, output } => {
            one_namespace(namespace, "dr-runs")?;
            let k = kube().await?;
            dr::get_plan(k.client(), namespace, &name).await?;
            let runs = tests::list_runs(k.client(), namespace, &name)
                .await
                .map_err(anyhow::Error::msg)?;
            if let Some(t) = render(&runs, &output)? {
                println!("{t}");
                return Ok(());
            }
            if runs.is_empty() {
                println!(
                    "No restore tests recorded for '{name}'. Run one: veyron dr-test {name} --apply --confirm {name}"
                );
                return Ok(());
            }
            for r in &runs {
                print_run(r);
            }
            Ok(())
        }
        DrCommands::DrRunbook { name, output } => {
            one_namespace(namespace, "dr-runbook")?;
            let k = kube().await?;
            let plan = dr::get_plan(k.client(), namespace, &name).await?;
            let machines = k.list_machines_strict(&plan.namespace).await?;
            let (members, missing) =
                crate::api::handlers::machine_groups::members(&dr::as_group(&plan), &machines);
            let rb = dr::runbook(&plan, &members, &missing);
            if let Some(t) = render(&rb, &output)? {
                println!("{t}");
                return Ok(());
            }
            println!("{}\n", rb.notice);
            println!("FAILOVER");
            for s in &rb.failover {
                println!("{:>3}. {}\n     {}", s.n, s.title, s.detail);
            }
            println!("\nFAILBACK");
            for s in &rb.failback {
                println!("{:>3}. {}\n     {}", s.n, s.title, s.detail);
            }
            Ok(())
        }
    }
}

fn print_lines(lines: &[tests::PlanLine]) {
    let mut t =
        crate::output::table::CliTable::new(vec!["MACHINE", "BACKUP", "COPY", "RESULT", "DETAIL"]);
    for l in lines {
        t.add_row(vec![
            l.machine.clone(),
            l.backup.clone().unwrap_or_else(|| "-".into()),
            l.copy.clone().unwrap_or_else(|| "-".into()),
            if l.verdict == "will_test" {
                "would test".into()
            } else {
                "refused".into()
            },
            l.reason.clone(),
        ]);
    }
    t.print();
}

fn print_run(r: &tests::Run) {
    println!(
        "Run {} of plan {} ({}) started {} by {}",
        r.id, r.plan, r.status, r.started_at, r.actor
    );
    let n = |v: Option<f64>| v.map(|s| format!("{s}")).unwrap_or_else(|| "-".into());
    let mut t = crate::output::table::CliTable::new(vec![
        "MACHINE",
        "RESULT",
        "RESTORE S",
        "START S",
        "MEASURED RTO S",
        "CLEANUP",
        "DETAIL",
    ]);
    for m in &r.machines {
        t.add_row(vec![
            m.machine.clone(),
            m.outcome.clone(),
            n(m.restore_seconds),
            n(m.start_seconds),
            n(m.measured_rto_seconds),
            m.cleanup.clone(),
            m.reason.clone(),
        ]);
    }
    t.print();
    if !r.leftovers.is_empty() {
        println!("LEFT BEHIND (delete them): {}", r.leftovers.join(", "));
    }
    println!("{}", r.note);
}

#[cfg(test)]
mod tests_cli {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn tiers_come_from_the_flags_in_order() {
        let t = parse_tiers(
            &s(&["db=db-1, db-2", "web=web-1"]),
            &s(&["web=Open the home page", "db=Run the query"]),
            &s(&["web"]),
            &s(&["db=900"]),
        )
        .unwrap();
        assert_eq!(t[0].name, "db");
        assert_eq!(t[0].machines, vec!["db-1", "db-2"]);
        assert_eq!(t[0].timeout_seconds, 900);
        assert!(t[0].wait_ready);
        assert_eq!(t[0].post_checks, vec!["Run the query"]);
        assert!(!t[1].wait_ready);
        assert_eq!(t[1].post_checks, vec!["Open the home page"]);
    }

    #[test]
    fn bad_flags_say_which_one() {
        let e = |r: Result<Vec<Tier>>| format!("{:#}", r.unwrap_err());
        assert!(
            e(parse_tiers(&s(&["nodash"]), &[], &[], &[])).contains("--tier expects NAME=value")
        );
        assert!(
            e(parse_tiers(&s(&["a=x"]), &s(&["b=hi"]), &[], &[])).contains("no --tier named 'b'")
        );
        assert!(e(parse_tiers(&s(&["a=x"]), &[], &[], &s(&["a=soon"]))).contains("not a number"));
    }
}
