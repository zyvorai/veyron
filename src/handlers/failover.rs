// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the failover headroom and protection reports. Same code as the API.

use anyhow::{Result, bail};

use crate::api::handlers::failover_headroom as fo;
use crate::api::handlers::protection_report as pr;
use crate::cli::failover::FailoverCommands;

fn structured<T: serde::Serialize>(v: &T, output: &str) -> Result<bool> {
    match output {
        "json" => println!("{}", serde_json::to_string_pretty(v)?),
        "yaml" => println!("{}", serde_yml::to_string(v)?.trim_end()),
        _ => return Ok(false),
    }
    Ok(true)
}

pub async fn run(cmd: FailoverCommands, namespace: &str) -> Result<()> {
    match cmd {
        FailoverCommands::FailoverCheck { node, output } => failover_check(node, &output).await,
        FailoverCommands::ProtectionReport {
            max_age_hours,
            output,
        } => protection_report(namespace, max_age_hours, &output).await,
    }
}

async fn failover_check(node: Option<String>, output: &str) -> Result<()> {
    let client = crate::kube::KubeClient::new().await?.client();
    let (report, note) = match fo::build(&client, node.as_deref()).await {
        Ok(v) => v,
        Err(fo::Error::NoSuchNode(n)) => bail!("Node '{n}' was not found"),
        Err(fo::Error::Kube(e)) => bail!("The cluster could not be read: {e}"),
    };
    if structured(&report, output)? {
        return Ok(());
    }
    println!("{}", report.fleet.summary);
    println!(
        "{} node(s), {} ready, {} running machine(s); free {} cores, {} GiB",
        report.fleet.nodes,
        report.fleet.ready_nodes,
        report.fleet.running_machines,
        report.fleet.free_cpu_cores,
        report.fleet.free_memory_gib
    );
    if let Some(note) = note {
        println!("Note: {note}");
    }
    for n in &report.nodes {
        println!(
            "\nIf {} failed: {} running, {} restartable, {} blocked ({})",
            n.node,
            n.running_machines,
            n.restartable,
            n.blocked,
            if n.survivable {
                "survivable"
            } else {
                "NOT survivable"
            }
        );
        if n.machines.is_empty() {
            continue;
        }
        let mut t = crate::output::table::CliTable::new(vec![
            "MACHINE",
            "CPU",
            "MEM GiB",
            "VERDICT",
            "TARGET / REASON",
        ]);
        for m in &n.machines {
            t.add_row(vec![
                format!("{}/{}", m.namespace, m.name),
                m.cpu_cores.to_string(),
                m.memory_gib.to_string(),
                m.verdict.to_string(),
                m.target
                    .clone()
                    .or_else(|| m.reason.clone())
                    .unwrap_or_default(),
            ]);
        }
        t.print();
    }
    println!("\n{}", report.verification);
    Ok(())
}

async fn protection_report(namespace: &str, max_age_hours: f64, output: &str) -> Result<()> {
    if !max_age_hours.is_finite() || max_age_hours <= 0.0 {
        bail!("--max-age-hours must be a positive number");
    }
    let kube = crate::kube::KubeClient::new().await?;
    let (vms, src) = pr::gather(&kube, namespace)
        .await
        .map_err(|e| anyhow::anyhow!("The machines could not be listed: {e}"))?;
    let report = pr::assess(&vms, &src, max_age_hours, chrono::Utc::now());
    if output == "csv" {
        print!("{}", pr::to_csv(&report));
        return Ok(());
    }
    if structured(&report, output)? {
        return Ok(());
    }
    let s = &report.summary;
    println!(
        "{} machine(s): {} protected, {} at risk, {} unprotected, {} unknown",
        s.total, s.protected, s.at_risk, s.unprotected, s.unknown
    );
    if !report.unreadable.is_empty() {
        println!(
            "Could not read: {} (shown as unknown)",
            report.unreadable.join(", ")
        );
    }
    if report.machines.is_empty() {
        return Ok(());
    }
    let mut t = crate::output::table::CliTable::new(vec![
        "MACHINE",
        "RATING",
        "BACKUP",
        "AGE (h)",
        "SCHEDULE",
        "SNAPSHOT",
        "SELF-HEALING",
        "WHY",
    ]);
    for r in &report.machines {
        t.add_row(vec![
            format!("{}/{}", r.namespace, r.name),
            r.rating.to_string(),
            r.backup.to_string(),
            r.backup_age_hours
                .map(|a| a.to_string())
                .unwrap_or_else(|| "-".into()),
            r.schedule.to_string(),
            r.snapshot.to_string(),
            r.self_healing.to_string(),
            r.reasons.join(" "),
        ]);
    }
    t.print();
    Ok(())
}
