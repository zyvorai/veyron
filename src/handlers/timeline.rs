// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the Time Machine. Reads the same chunks the API reads and uses the same query code.

use anyhow::{Result, bail};
use chrono::Utc;

use crate::cli::timeline::TimelineCommands;
use crate::timeline::query as q;
use crate::timeline::record::Config;
use crate::timeline::store::{KubeStore, Store};
use crate::timeline::{Chunk, parse_time};

fn structured<T: serde::Serialize>(v: &T, output: &str) -> Result<bool> {
    match output {
        "json" => println!("{}", serde_json::to_string_pretty(v)?),
        "yaml" => println!("{}", serde_yml::to_string(v)?.trim_end()),
        _ => return Ok(false),
    }
    Ok(true)
}

async fn load(namespace: &str) -> Result<Vec<Chunk>> {
    if namespace.is_empty() || namespace == "all" {
        bail!(
            "timeline commands need one namespace; pass --namespace <ns> (the namespace veyron-api runs in, usually veyron-system)"
        );
    }
    let client = crate::kube::KubeClient::new().await?.client();
    KubeStore::new(client, namespace)
        .load()
        .await
        .map_err(anyhow::Error::msg)
}

fn secs(s: &str, name: &str) -> Result<i64> {
    parse_time(s, Utc::now())
        .map(|t| t.timestamp())
        .map_err(|e| anyhow::anyhow!("{name}: {e}"))
}

pub async fn run(cmd: TimelineCommands, namespace: &str) -> Result<()> {
    let chunks = load(namespace).await?;
    let now = Utc::now().timestamp();
    let info = q::recorder_info(&chunks, &Config::from_env(), now);
    match cmd {
        TimelineCommands::TimelineDiff { from, to, output } => {
            let d = q::diff(&chunks, secs(&from, "from")?, secs(&to, "to")?, now);
            if structured(&serde_json::json!({ "diff": d, "recorder": info }), &output)? {
                return Ok(());
            }
            print_diff(&d, &info);
        }
        TimelineCommands::TimelineAt { time, output } => {
            let t = secs(&time, "time")?;
            if t > now {
                bail!("time is in the future");
            }
            let a = q::at(&chunks, t);
            if structured(&serde_json::json!({ "at": a, "recorder": info }), &output)? {
                return Ok(());
            }
            println!("{}", a.message);
            if let Some(ms) = &a.machines {
                println!(
                    "{:<14} {:<24} {:<10} {:<14} {:<8} {:<10}",
                    "NAMESPACE", "MACHINE", "PHASE", "NODE", "CPU", "MEMORY"
                );
                for m in ms {
                    println!(
                        "{:<14} {:<24} {:<10} {:<14} {:<8} {:<10}",
                        m.ns,
                        m.name,
                        m.phase,
                        m.node.as_deref().unwrap_or("-"),
                        m.cpu,
                        m.mem
                    );
                }
            }
            if let Some(ns) = &a.nodes {
                println!();
                for n in ns {
                    println!(
                        "node {}: {}, {} machine(s)",
                        n.name,
                        if n.ready { "Ready" } else { "NotReady" },
                        n.machines
                    );
                }
            }
            if a.status != "ok" {
                if let Some(p) = &a.previous_frame {
                    println!("Previous frame: {p}");
                }
                if let Some(n) = &a.next_frame {
                    println!("Next frame: {n}");
                }
                println!("{}", info.summary);
            }
        }
        TimelineCommands::TimelineMachine {
            name,
            from,
            to,
            output,
        } => {
            let (ns, name) = match name.split_once('/') {
                Some((ns, n)) => (ns.to_string(), n.to_string()),
                None => {
                    let found = q::namespaces_of(&chunks, &name);
                    match found.as_slice() {
                        [one] => (one.clone(), name),
                        [] => bail!(
                            "{name} does not appear in any recorded frame. {}",
                            info.summary
                        ),
                        many => bail!(
                            "{name} exists in several namespaces ({}); use NAMESPACE/NAME",
                            many.join(", ")
                        ),
                    }
                }
            };
            let h = q::machine_history(
                &chunks,
                &ns,
                &name,
                secs(&from, "from")?,
                secs(&to, "to")?,
                now,
            );
            if structured(
                &serde_json::json!({ "history": h, "recorder": info }),
                &output,
            )? {
                return Ok(());
            }
            println!("{ns}/{name}");
            if let Some(c) = &h.current {
                println!(
                    "latest frame: {} on {}, {} vCPU / {}, restarts {}",
                    c.phase,
                    c.node.as_deref().unwrap_or("-"),
                    c.cpu,
                    c.mem,
                    c.restarts
                );
            }
            if h.changes.is_empty() {
                println!("No changes recorded in this range. {}", info.summary);
            }
            for c in &h.changes {
                println!(
                    "{}  {:<11} {} -> {}{}",
                    c.at,
                    c.kind,
                    c.from.as_deref().unwrap_or("-"),
                    c.to.as_deref().unwrap_or("-"),
                    if c.after_gap {
                        "  (during a gap in the recording)"
                    } else {
                        ""
                    }
                );
            }
            for e in &h.events {
                println!(
                    "{}  event {} {}: {}",
                    q::rfc(e.at),
                    e.type_,
                    e.reason,
                    e.message
                );
            }
            for g in &h.gaps {
                println!(
                    "gap in recording: {} to {}",
                    g.from,
                    g.to.as_deref().unwrap_or("now")
                );
            }
        }
    }
    Ok(())
}

fn print_diff(d: &q::DiffReport, info: &q::RecorderInfo) {
    println!("Requested {} to {}", d.requested_from, d.requested_to);
    if let (Some(a), Some(b)) = (&d.from_frame, &d.to_frame) {
        println!("Compared frames {a} and {b}");
    }
    for n in &d.notes {
        println!("Note: {n}");
    }
    let m = &d.machines;
    let total = m.created.len()
        + m.deleted.len()
        + m.phase_changed.len()
        + m.moved_node.len()
        + m.resized.len()
        + m.restarted.len()
        + d.nodes.added.len()
        + d.nodes.removed.len()
        + d.nodes.state_changed.len();
    if total == 0 {
        println!("No changes found. {}", info.summary);
    }
    for x in &m.created {
        println!("created   {}/{} ({})", x.ns, x.name, x.phase);
    }
    for x in &m.deleted {
        println!("deleted   {}/{}", x.ns, x.name);
    }
    for (label, list) in [
        ("phase    ", &m.phase_changed),
        ("moved    ", &m.moved_node),
        ("resized  ", &m.resized),
        ("restarts ", &m.restarted),
    ] {
        for c in list {
            println!("{label} {}/{}: {} -> {}", c.ns, c.name, c.from, c.to);
        }
    }
    for n in &d.nodes.added {
        println!("node added   {}", n.name);
    }
    for n in &d.nodes.removed {
        println!("node removed {}", n.name);
    }
    for c in &d.nodes.state_changed {
        println!("node {}: {} -> {}", c.name, c.from, c.to);
    }
    for g in &d.gaps {
        println!(
            "gap in recording: {} to {}",
            g.from,
            g.to.as_deref().unwrap_or("now")
        );
    }
    if !d.events.is_empty() {
        println!(
            "\n{} event(s) in the range{}:",
            d.events.len(),
            if d.events_truncated {
                " (latest shown)"
            } else {
                ""
            }
        );
        for e in &d.events {
            println!(
                "{}  {} {}/{} {}: {}",
                q::rfc(e.at),
                e.type_,
                e.kind,
                e.name,
                e.reason,
                e.message
            );
        }
    }
}
