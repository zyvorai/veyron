// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of machine leases and the health score. The commands call the same code as the API.

use anyhow::{Context, Result, bail};

use crate::api::handlers::machine_health;
use crate::api::handlers::machine_leases::{self as leases, LeaseRequest, LeaseView};
use crate::cli::lease::LeaseCommands;
use crate::kube::KubeClient;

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

fn one_namespace(ns: &str, what: &str) -> Result<()> {
    if ns == "all" {
        bail!("{what} needs one namespace; pass --namespace <ns>");
    }
    Ok(())
}

fn left(secs: Option<i64>) -> String {
    match secs {
        None => "-".into(),
        Some(0) => "ended".into(),
        Some(s) if s >= 86_400 => format!("{}d {}h", s / 86_400, s % 86_400 / 3600),
        Some(s) if s >= 3600 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        Some(s) => format!("{}m", s / 60),
    }
}

fn print_leases(rows: &[LeaseView]) {
    let mut t = crate::output::table::CliTable::new(vec![
        "MACHINE",
        "NAMESPACE",
        "ENDS",
        "LEFT",
        "THEN",
        "STATE",
        "NOTE",
    ]);
    for l in rows {
        t.add_row(vec![
            l.name.clone(),
            l.namespace.clone(),
            l.expires_at.clone().unwrap_or_default(),
            left(l.seconds_left),
            l.action.clone(),
            l.state.clone(),
            l.note.clone().unwrap_or_default(),
        ]);
    }
    t.print();
}

pub async fn run(cmd: LeaseCommands, namespace: &str) -> Result<()> {
    match cmd {
        LeaseCommands::LeaseSet {
            name,
            hours,
            minutes,
            until,
            action,
            allow_delete,
        } => {
            one_namespace(namespace, "lease-set")?;
            if action == "delete" && !allow_delete {
                bail!(
                    "--action delete deletes the machine and its disk when the lease ends: add --allow-delete to confirm"
                );
            }
            let req = LeaseRequest {
                expires_at: until,
                hours,
                minutes,
                action: Some(action),
                confirm_delete: allow_delete,
            };
            let l = leases::set_lease(&kube().await?.client(), namespace, &name, &req, false, true)
                .await?;
            println!(
                "{}/{} has a lease until {} ({}); then it is {}",
                l.namespace,
                l.name,
                l.expires_at.unwrap_or_default(),
                left(l.seconds_left),
                if l.action == "delete" {
                    "deleted"
                } else {
                    "stopped"
                }
            );
            Ok(())
        }
        LeaseCommands::LeaseExtend {
            name,
            hours,
            minutes,
        } => {
            one_namespace(namespace, "lease-extend")?;
            let req = LeaseRequest {
                hours,
                minutes,
                ..Default::default()
            };
            let l = leases::set_lease(&kube().await?.client(), namespace, &name, &req, true, false)
                .await?;
            println!(
                "{}/{} now ends {} ({})",
                l.namespace,
                l.name,
                l.expires_at.unwrap_or_default(),
                left(l.seconds_left)
            );
            Ok(())
        }
        LeaseCommands::LeaseClear { name } => {
            one_namespace(namespace, "lease-clear")?;
            leases::clear_lease(&kube().await?.client(), namespace, &name).await?;
            println!("{namespace}/{name} has no lease now");
            Ok(())
        }
        LeaseCommands::LeaseShow {
            name,
            all_namespaces,
            output,
        } => {
            let scope = if all_namespaces { "all" } else { namespace };
            let mut rows = leases::list_leases(&kube().await?, scope, "").await?;
            if let Some(n) = &name {
                rows.retain(|l| &l.name == n);
                if rows.is_empty() {
                    bail!("{n} has no lease (set one with: veyron lease-set {n} --hours 8)");
                }
            }
            if let Some(t) = render(&rows, &output)? {
                println!("{t}");
            } else if rows.is_empty() {
                println!("No machine has a lease in '{scope}'.");
            } else {
                print_leases(&rows);
            }
            Ok(())
        }
        LeaseCommands::MachineHealth {
            name,
            all_namespaces,
            below,
            explain,
            output,
        } => {
            let scope = if all_namespaces { "all" } else { namespace };
            let mut rows = machine_health::gather(&kube().await?, scope, name.as_deref()).await?;
            if let Some(n) = &name
                && rows.is_empty()
            {
                bail!("No machine {n} in '{scope}'");
            }
            if let Some(b) = below {
                rows.retain(|h| h.score < b);
            }
            if let Some(t) = render(&rows, &output)? {
                println!("{t}");
                return Ok(());
            }
            if rows.is_empty() {
                println!("No machines to show.");
                return Ok(());
            }
            let mut t = crate::output::table::CliTable::new(vec![
                "MACHINE",
                "NAMESPACE",
                "SCORE",
                "GRADE",
                "PHASE",
                "WHY",
            ]);
            for h in &rows {
                t.add_row(vec![
                    h.name.clone(),
                    h.namespace.clone(),
                    h.score.to_string(),
                    h.grade.clone(),
                    h.phase.clone(),
                    h.reasons
                        .first()
                        .map(|r| r.detail.clone())
                        .unwrap_or_else(|| "-".into()),
                ]);
            }
            t.print();
            if explain || name.is_some() {
                for h in &rows {
                    println!("\n{}/{}: {} ({})", h.namespace, h.name, h.score, h.grade);
                    for r in &h.reasons {
                        println!("  -{:<3} {}: {}", r.points, r.signal, r.detail);
                    }
                    for n in &h.notes {
                        println!("  note: {n}");
                    }
                    for r in &h.repairs {
                        println!("  try: {}  ->  {}", r.title, r.cli);
                    }
                }
            }
            Ok(())
        }
    }
}
