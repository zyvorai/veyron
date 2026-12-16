// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of machine groups and machine compare. The commands call the same code as the API, so
//! a group made here is the one the console shows.

use anyhow::{Context, Result, bail};

use crate::api::handlers::machine_compare;
use crate::api::handlers::machine_groups::{self as mg, GroupInput, RunReport};
use crate::cli::mgroup::MgroupCommands;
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

fn render<T: serde::Serialize>(rows: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(rows)?)),
        "yaml" => Ok(Some(serde_yml::to_string(rows)?.trim_end().to_string())),
        "table" => Ok(None),
        other => bail!("unknown output format '{other}' (table, yaml, json)"),
    }
}

fn input(
    name: String,
    machine_namespace: String,
    selector: &str,
    machines: Vec<String>,
    concurrency: Option<usize>,
    description: String,
) -> Result<GroupInput> {
    Ok(GroupInput {
        name,
        namespace: machine_namespace,
        selector: mg::parse_selector(selector).map_err(anyhow::Error::msg)?,
        names: machines,
        description,
        concurrency,
    })
}

fn selector_text(g: &mg::MachineGroup) -> String {
    let s: Vec<String> = g.selector.iter().map(|(k, v)| format!("{k}={v}")).collect();
    if s.is_empty() {
        "-".into()
    } else {
        s.join(",")
    }
}

pub async fn run(cmd: MgroupCommands, namespace: &str) -> Result<()> {
    match cmd {
        MgroupCommands::MgroupList { output } => {
            one_namespace(namespace, "mgroup-list")?;
            let groups = mg::list_groups(kube().await?.client(), namespace).await?;
            if let Some(t) = render(&groups, &output)? {
                println!("{t}");
                return Ok(());
            }
            if groups.is_empty() {
                println!(
                    "No machine groups in '{namespace}'. Create one with: veyron mgroup-create web --machine-namespace prod --selector tier=web"
                );
                return Ok(());
            }
            let mut t = crate::output::table::CliTable::new(vec![
                "NAME",
                "NAMESPACE",
                "SELECTOR",
                "MACHINES",
                "AT ONCE",
            ]);
            for g in &groups {
                t.add_row(vec![
                    g.name.clone(),
                    g.namespace.clone(),
                    selector_text(g),
                    if g.names.is_empty() {
                        "-".into()
                    } else {
                        g.names.join(",")
                    },
                    g.concurrency.to_string(),
                ]);
            }
            t.print();
            Ok(())
        }
        MgroupCommands::MgroupShow { name, output } => {
            one_namespace(namespace, "mgroup-show")?;
            let k = kube().await?;
            let g = mg::get_group(k.client(), namespace, &name).await?;
            let machines = crate::api::vm_backend::list_machines(&k, &g.namespace).await?;
            let (found, missing) = mg::members(&g, &machines);
            if let Some(t) = render(
                &serde_json::json!({ "group": g, "members": found, "missing": missing }),
                &output,
            )? {
                println!("{t}");
                return Ok(());
            }
            println!(
                "Group {} in namespace {} (selector {}, up to {} at once)",
                g.name,
                g.namespace,
                selector_text(&g),
                g.concurrency
            );
            let mut t = crate::output::table::CliTable::new(vec!["MACHINE", "STATUS", "PROTECTED"]);
            for m in &found {
                t.add_row(vec![
                    m.name.clone(),
                    m.status.clone(),
                    if m.protected { "yes" } else { "" }.into(),
                ]);
            }
            t.print();
            for n in &missing {
                println!("Named but not found: {n}");
            }
            Ok(())
        }
        MgroupCommands::MgroupCreate {
            name,
            machine_namespace,
            selector,
            machines,
            concurrency,
            description,
        } => {
            one_namespace(namespace, "mgroup-create")?;
            let i = input(
                name,
                machine_namespace,
                &selector,
                machines,
                concurrency,
                description,
            )?;
            let g = mg::save_group(kube().await?.client(), namespace, &i, false).await?;
            println!("Machine group '{}' created in '{namespace}'", g.name);
            println!("  See what it holds: veyron mgroup-show {}", g.name);
            Ok(())
        }
        MgroupCommands::MgroupUpdate {
            name,
            machine_namespace,
            selector,
            machines,
            concurrency,
            description,
        } => {
            one_namespace(namespace, "mgroup-update")?;
            let i = input(
                name,
                machine_namespace,
                &selector,
                machines,
                concurrency,
                description,
            )?;
            let g = mg::save_group(kube().await?.client(), namespace, &i, true).await?;
            println!("Machine group '{}' updated", g.name);
            Ok(())
        }
        MgroupCommands::MgroupDelete { name, yes } => {
            one_namespace(namespace, "mgroup-delete")?;
            let k = kube().await?;
            mg::get_group(k.client(), namespace, &name).await?;
            if !yes
                && !super::confirm(&format!(
                    "Delete machine group '{name}'? Its machines are not touched."
                ))?
            {
                println!("Cancelled; group '{name}' was not deleted");
                return Ok(());
            }
            mg::delete_group(k.client(), namespace, &name).await?;
            println!("Machine group '{name}' deleted");
            Ok(())
        }
        MgroupCommands::MgroupRun {
            name,
            action,
            apply,
            confirm,
            output,
        } => {
            one_namespace(namespace, "mgroup-run")?;
            let k = kube().await?;
            crate::api::power::set_audit_namespace(namespace);
            let r =
                mg::run_action(&k, namespace, &name, &action, !apply, confirm.as_deref()).await?;
            print_report(&r, &output)?;
            if r.failed > 0 {
                bail!("{} machine(s) failed", r.failed);
            }
            Ok(())
        }
        MgroupCommands::MachineCompare {
            machines,
            diff_only,
            output,
        } => {
            let pairs = machine_compare::parse_names(&machines.join(","), namespace)
                .map_err(anyhow::Error::msg)?;
            let c = machine_compare::fetch(kube().await?.client(), &pairs)
                .await
                .map_err(|(_, e)| anyhow::anyhow!(e))?;
            print_compare(&c, diff_only, &output)
        }
    }
}

fn print_report(r: &RunReport, output: &str) -> Result<()> {
    if let Some(t) = render(r, output)? {
        println!("{t}");
        return Ok(());
    }
    let mut t = crate::output::table::CliTable::new(vec!["MACHINE", "RESULT", "DETAIL"]);
    for l in &r.results {
        t.add_row(vec![l.name.clone(), l.outcome.clone(), l.message.clone()]);
    }
    t.print();
    if r.dry_run {
        println!(
            "Dry run: nothing changed. Run it for real with: veyron mgroup-run {} {} --apply{}",
            r.group,
            r.action,
            if matches!(r.action.as_str(), "stop" | "restart" | "delete") {
                format!(" --confirm {}", r.group)
            } else {
                String::new()
            }
        );
    } else {
        println!(
            "{} of {} done, {} failed, {} skipped",
            r.succeeded, r.total, r.failed, r.skipped
        );
    }
    Ok(())
}

fn print_compare(c: &machine_compare::Comparison, diff_only: bool, output: &str) -> Result<()> {
    if let Some(t) = render(c, output)? {
        println!("{t}");
        return Ok(());
    }
    let mut heads = vec!["FIELD".to_string()];
    heads.extend(
        c.machines
            .iter()
            .map(|m| format!("{}/{}", m.namespace, m.name)),
    );
    let mut t = crate::output::table::CliTable::new(heads.iter().map(String::as_str).collect());
    for s in &c.sections {
        for r in s.rows.iter().filter(|r| !diff_only || !r.same) {
            let mut cells = vec![format!(
                "{}{}: {}",
                if r.same { "" } else { "* " },
                s.title,
                r.field
            )];
            cells.extend(r.values.iter().cloned());
            t.add_row(cells);
        }
    }
    t.print();
    println!("{} row(s) differ (marked with *)", c.differences);
    Ok(())
}
