// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of batch live migration. It runs the same code as the API against the same
//! ConfigMaps, so a batch started here is advanced by veyron-api and shown in the console.
//! Not verified on hardware: see `migration::fleet`.

use anyhow::{Context, Result, bail};

use crate::cli::migrate_batch::{BatchSelect, MigrateBatchCommands};
use crate::migration::fleet::{self, Batch, BatchStore, Cluster, FleetError, Plan, PlanRequest};
use crate::migration::fleet_kube::{CmStore, KubeCluster};
use crate::output::table::CliTable;

pub fn request(s: &BatchSelect) -> Result<PlanRequest> {
    let mut labels = std::collections::BTreeMap::new();
    for l in &s.labels {
        let (k, v) = l
            .split_once('=')
            .filter(|(k, _)| !k.is_empty())
            .with_context(|| format!("label '{l}' must be key=value"))?;
        labels.insert(k.to_string(), v.to_string());
    }
    Ok(PlanRequest {
        machines: s.machines.clone(),
        labels,
        namespace: s.in_namespace.clone(),
        source_node: s.source_node.clone(),
        target_node: s.target_node.clone(),
        strategy: Some(s.strategy.clone()),
        concurrency: Some(s.concurrency),
        plan_hash: None,
    })
}

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        _ => Ok(None),
    }
}

fn explain(e: FleetError) -> anyhow::Error {
    match &e {
        FleetError::Stale(p) | FleetError::Nothing(p) => {
            print_plan(p);
            anyhow::anyhow!("{e}")
        }
        _ => anyhow::anyhow!("{e}"),
    }
}

fn print_plan(p: &Plan) {
    let mut t = CliTable::new(vec!["MACHINE", "FROM", "TO", "VERDICT", "WHY"]);
    for i in &p.items {
        t.add_row(vec![
            format!("{}/{}", i.namespace, i.name),
            i.source_node.clone().unwrap_or_else(|| "-".into()),
            i.target_node.clone().unwrap_or_else(|| "-".into()),
            i.verdict.clone(),
            i.blockers
                .iter()
                .map(|b| format!("{}: {}", b.code, b.message))
                .collect::<Vec<_>>()
                .join("; "),
        ]);
    }
    t.print();
    println!(
        "{} Machines: {} can migrate, {} blocked. Strategy {}, concurrency {}.",
        p.summary.total, p.summary.ok, p.summary.blocked, p.strategy, p.concurrency
    );
    println!("plan_hash: {}", p.plan_hash);
    println!("NOTE: {}", p.note);
}

fn print_batch(b: &Batch) {
    println!(
        "{}  status {:?}  concurrency {}  strategy {}  by {}  started {}{}",
        b.id,
        b.status,
        b.concurrency,
        b.strategy,
        b.created_by,
        b.created_at,
        if b.abort_requested {
            "  (abort requested)"
        } else {
            ""
        }
    );
    let mut t = CliTable::new(vec![
        "MACHINE",
        "FROM",
        "TO",
        "STATE",
        "MIGRATION",
        "ROLLBACK",
        "MESSAGE",
    ]);
    for i in &b.items {
        t.add_row(vec![
            format!("{}/{}", i.namespace, i.name),
            i.source_node.clone().unwrap_or_else(|| "-".into()),
            i.target_node.clone().unwrap_or_else(|| "-".into()),
            format!("{:?}", i.state).to_lowercase(),
            i.migration.clone().unwrap_or_else(|| "-".into()),
            i.rollback
                .as_ref()
                .map(|r| r.command.clone())
                .unwrap_or_else(|| "-".into()),
            i.message.clone().unwrap_or_default(),
        ]);
    }
    t.print();
    println!("NOTE: {}", b.note);
}

pub async fn run(cmd: MigrateBatchCommands, namespace: &str) -> Result<()> {
    if namespace == "all" {
        bail!(
            "batch migration needs one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    let kube = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?;
    let store = CmStore::new(kube.client(), namespace);
    let cluster = KubeCluster(kube);
    match cmd {
        MigrateBatchCommands::MigrateBatchPlan { select, output } => {
            let snap = cluster.snapshot().await.map_err(|e| anyhow::anyhow!(e))?;
            let p = fleet::plan(&request(&select)?, &snap).map_err(explain)?;
            match render(&p, &output)? {
                Some(t) => println!("{t}"),
                None => print_plan(&p),
            }
        }
        MigrateBatchCommands::MigrateBatchRun {
            select,
            plan_hash,
            output,
        } => {
            let mut req = request(&select)?;
            req.plan_hash = Some(plan_hash);
            let by = std::env::var("USER").unwrap_or_else(|_| "cli".into());
            let now = chrono::Utc::now();
            let b = fleet::create(&cluster, &store, &req, &format!("cli:{by}"), now)
                .await
                .map_err(explain)?;
            // First migrations start now; veyron-api carries on from here.
            let b = fleet::advance(&cluster, &store, &b.id, now)
                .await
                .unwrap_or(b);
            match render(&b, &output)? {
                Some(t) => println!("{t}"),
                None => {
                    print_batch(&b);
                    println!(
                        "veyron-api advances this batch; follow it with: veyron --namespace {namespace} migrate-batch-status {}",
                        b.id
                    );
                }
            }
        }
        MigrateBatchCommands::MigrateBatchStatus { id, output } => match id {
            Some(id) => {
                let b = store.get(&id).await.map_err(|e| anyhow::anyhow!("{e}"))?;
                match render(&b, &output)? {
                    Some(t) => println!("{t}"),
                    None => print_batch(&b),
                }
            }
            None => {
                let all = store.list().await.map_err(|e| anyhow::anyhow!("{e}"))?;
                if let Some(t) = render(&all, &output)? {
                    println!("{t}");
                } else if all.is_empty() {
                    println!(
                        "No batch migrations in '{namespace}'. Start with: veyron migrate-batch-plan"
                    );
                } else {
                    let mut t = CliTable::new(vec![
                        "ID", "STATUS", "MACHINES", "DONE", "FAILED", "STARTED", "BY",
                    ]);
                    for b in &all {
                        t.add_row(vec![
                            b.id.clone(),
                            format!("{:?}", b.status),
                            b.items.len().to_string(),
                            b.count(fleet::ItemState::Succeeded).to_string(),
                            b.count(fleet::ItemState::Failed).to_string(),
                            b.created_at.clone(),
                            b.created_by.clone(),
                        ]);
                    }
                    t.print();
                }
            }
        },
        MigrateBatchCommands::MigrateBatchAbort { id } => {
            let b = fleet::abort(&store, &id, chrono::Utc::now())
                .await
                .map_err(explain)?;
            print_batch(&b);
            println!("Aborted: no new migrations start; running ones finish.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Commands};
    use clap::Parser;

    #[test]
    fn plan_and_run_commands_parse_into_one_request() {
        let cli = Cli::try_parse_from([
            "veyron",
            "migrate-batch-run",
            "--labels",
            "tier=web,env=prod",
            "--source-node",
            "n1",
            "--concurrency",
            "3",
            "--plan-hash",
            "abc",
        ])
        .unwrap();
        let Commands::MigrateBatch(MigrateBatchCommands::MigrateBatchRun {
            select, plan_hash, ..
        }) = *cli.command
        else {
            panic!("not migrate-batch-run");
        };
        let req = request(&select).unwrap();
        assert_eq!(plan_hash, "abc");
        assert_eq!(req.labels["env"], "prod");
        assert_eq!(req.source_node.as_deref(), Some("n1"));
        assert_eq!(req.concurrency, Some(3));
        assert_eq!(req.strategy.as_deref(), Some("live"));
    }

    #[test]
    fn run_needs_a_plan_hash_and_labels_need_a_value() {
        assert!(
            Cli::try_parse_from(["veyron", "migrate-batch-run", "--source-node", "n1"]).is_err()
        );
        let cli =
            Cli::try_parse_from(["veyron", "migrate-batch-plan", "--labels", "novalue"]).unwrap();
        let Commands::MigrateBatch(MigrateBatchCommands::MigrateBatchPlan { select, .. }) =
            *cli.command
        else {
            panic!()
        };
        assert!(request(&select).is_err());
    }
}
