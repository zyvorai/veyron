// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of node fencing. It runs the same code as the API against the same ConfigMaps, so a
//! fence started here is advanced by veyron-api and shown in the console. Not verified on hardware.

use anyhow::{Context, Result, bail};

use crate::api::handlers::node_fencing::{self as nf, Env, FenceError, FenceRequest, PlanOptions};
use crate::api::handlers::node_fencing_kube::KubeEnv;
use crate::cli::fencing::FencingCommands;
use crate::output::table::CliTable;

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        _ => Ok(None),
    }
}

fn explain(e: FenceError) -> anyhow::Error {
    if let FenceError::Stale(p) = &e {
        print_plan(p);
    }
    anyhow::anyhow!("{e}")
}

fn age(secs: Option<i64>) -> String {
    match secs {
        None => "-".into(),
        Some(s) if s < 120 => format!("{s}s"),
        Some(s) if s < 7200 => format!("{}m", s / 60),
        Some(s) => format!("{}h", s / 3600),
    }
}

fn print_plan(p: &nf::Plan) {
    println!(
        "Node {}: Ready={}, NotReady for {}, {} other node(s) can take machines.",
        p.node,
        if p.ready_status.is_empty() {
            "-"
        } else {
            &p.ready_status
        },
        age(p.not_ready_seconds),
        p.other_nodes
    );
    let mut t = CliTable::new(vec![
        "ORDER",
        "MACHINE",
        "PRIORITY",
        "PROTECTED",
        "TARGET HINT",
        "NOTES",
    ]);
    for i in &p.items {
        t.add_row(vec![
            i.order.to_string(),
            format!("{}/{}", i.namespace, i.name),
            i.priority.to_string(),
            if i.protected { "yes" } else { "no" }.into(),
            i.target_hint.clone().unwrap_or_else(|| "-".into()),
            i.notes.join(" "),
        ]);
    }
    t.print();
    if !p.skipped.is_empty() {
        println!("\nNot restarted:");
        let mut t = CliTable::new(vec!["MACHINE", "PHASE", "WHY"]);
        for s in &p.skipped {
            t.add_row(vec![
                format!("{}/{}", s.namespace, s.name),
                s.phase.clone(),
                format!("{}: {}", s.reason_code, s.reason),
            ]);
        }
        t.print();
    }
    println!("\nplan_hash: {}", p.plan_hash);
    println!("NOTE: {}", p.note);
}

fn print_record(r: &nf::Record) {
    println!(
        "{}  {:?}  requested {} by {}  plan {}",
        r.node, r.status, r.requested_at, r.requested_by, r.plan_hash
    );
    let mut t = CliTable::new(vec![
        "ORDER",
        "MACHINE",
        "PRIORITY",
        "STATE",
        "PLACED ON",
        "MESSAGE",
    ]);
    for s in &r.steps {
        t.add_row(vec![
            s.order.to_string(),
            format!("{}/{}", s.namespace, s.name),
            s.priority.to_string(),
            format!("{:?}", s.state).to_lowercase(),
            s.placed_on.clone().unwrap_or_else(|| "-".into()),
            s.message.clone().unwrap_or_default(),
        ]);
    }
    t.print();
    println!("NOTE: {}", r.note);
}

fn print_overview(o: &nf::Overview) {
    let mut t = CliTable::new(vec![
        "NODE",
        "READY",
        "NOT READY FOR",
        "SCHEDULABLE",
        "FENCED",
        "MACHINES",
        "RESTARTABLE",
        "BLOCKED",
    ]);
    for n in &o.nodes {
        t.add_row(vec![
            n.node.clone(),
            if n.ready_status.is_empty() {
                "-".into()
            } else {
                n.ready_status.clone()
            },
            age(n.not_ready_seconds),
            if n.schedulable { "yes" } else { "no" }.into(),
            n.fenced_at.clone().unwrap_or_else(|| "-".into()),
            n.machines.len().to_string(),
            n.restartable.to_string(),
            n.blocked.to_string(),
        ]);
    }
    t.print();
    for n in o.nodes.iter().filter(|n| !n.machines.is_empty()) {
        println!("\nMachines on {}:", n.node);
        let mut t = CliTable::new(vec!["MACHINE", "PHASE", "PRIORITY", "VERDICT", "WHY"]);
        for m in &n.machines {
            t.add_row(vec![
                format!("{}/{}", m.namespace, m.name),
                m.phase.clone(),
                m.priority.to_string(),
                m.verdict.to_string(),
                m.reason.clone().unwrap_or_default(),
            ]);
        }
        t.print();
    }
    println!("\nNOTE: {}", o.note);
}

pub async fn run(cmd: FencingCommands, namespace: &str) -> Result<()> {
    if namespace == "all" {
        bail!(
            "node fencing needs one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    let kube = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?;
    let env = KubeEnv::new(kube, namespace.to_string());
    let now = chrono::Utc::now();
    let by = format!(
        "cli:{}",
        std::env::var("USER").unwrap_or_else(|_| "cli".into())
    );
    match cmd {
        FencingCommands::FenceStatus { node: None, output } => {
            let snap = env.snapshot().await.map_err(|e| anyhow::anyhow!(e))?;
            let records = env.list().await.map_err(|e| anyhow::anyhow!("{e}"))?;
            let o = nf::overview(&snap, &records, now);
            match render(&o, &output)? {
                Some(t) => println!("{t}"),
                None => print_overview(&o),
            }
        }
        FencingCommands::FenceStatus {
            node: Some(n),
            output,
        } => {
            let Some(r) = env.get(&n).await.map_err(|e| anyhow::anyhow!("{e}"))? else {
                bail!("no fence record for {n}");
            };
            match render(&r, &output)? {
                Some(t) => println!("{t}"),
                None => print_record(&r),
            }
        }
        FencingCommands::FencePlan {
            node,
            exclude_protected,
            output,
        } => {
            let p = nf::plan(&env, &node, &PlanOptions { exclude_protected }, now)
                .await
                .map_err(explain)?;
            match render(&p, &output)? {
                Some(t) => println!("{t}"),
                None => print_plan(&p),
            }
        }
        FencingCommands::FenceApply {
            node,
            plan_hash,
            confirm,
            node_is_powered_off,
            exclude_protected,
            reason,
            output,
        } => {
            let req = FenceRequest {
                plan_hash: Some(plan_hash),
                confirm: Some(confirm),
                node_is_powered_off,
                exclude_protected,
                reason,
            };
            let r = nf::start(&env, &node, &req, &by, now)
                .await
                .map_err(explain)?;
            match render(&r, &output)? {
                Some(t) => println!("{t}"),
                None => {
                    print_record(&r);
                    println!(
                        "veyron-api advances this fence; follow it with: veyron --namespace {namespace} fence-status {node}"
                    );
                }
            }
        }
        FencingCommands::Unfence { node, confirm } => {
            let out = nf::unfence(
                &env,
                &node,
                &nf::UnfenceRequest {
                    confirm: Some(confirm),
                },
                &by,
                now,
            )
            .await
            .map_err(explain)?;
            println!(
                "Node {} unfenced{}.",
                out.node,
                if out.uncordoned {
                    " and uncordoned"
                } else {
                    ""
                }
            );
            println!("{}", out.note);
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
    fn fence_apply_parses_with_the_attestation_flag() {
        let cli = Cli::try_parse_from([
            "veyron",
            "fence-apply",
            "worker-3",
            "--plan-hash",
            "abc",
            "--confirm",
            "FENCE worker-3",
            "--node-is-powered-off",
        ])
        .unwrap();
        let Commands::Fencing(FencingCommands::FenceApply {
            node,
            node_is_powered_off,
            confirm,
            ..
        }) = *cli.command
        else {
            panic!("not fence-apply");
        };
        assert_eq!(node, "worker-3");
        assert!(node_is_powered_off);
        assert_eq!(confirm, "FENCE worker-3");
    }

    #[test]
    fn apply_and_unfence_need_a_hash_and_a_confirmation() {
        assert!(Cli::try_parse_from(["veyron", "fence-apply", "n1"]).is_err());
        assert!(Cli::try_parse_from(["veyron", "fence-apply", "n1", "--plan-hash", "x"]).is_err());
        assert!(Cli::try_parse_from(["veyron", "unfence", "n1"]).is_err());
        assert!(
            Cli::try_parse_from(["veyron", "unfence", "n1", "--confirm", "UNFENCE n1"]).is_ok()
        );
    }

    #[test]
    fn the_power_off_attestation_defaults_to_false() {
        let cli = Cli::try_parse_from([
            "veyron",
            "fence-apply",
            "n1",
            "--plan-hash",
            "x",
            "--confirm",
            "FENCE n1",
        ])
        .unwrap();
        let Commands::Fencing(FencingCommands::FenceApply {
            node_is_powered_off,
            ..
        }) = *cli.command
        else {
            panic!()
        };
        assert!(!node_is_powered_off);
    }
}
