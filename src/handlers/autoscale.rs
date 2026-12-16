// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the VM autoscaler. Uses the same cluster objects and the same code as the API, so
//! a policy made here is the one the console shows and the worker runs.

use anyhow::{Context, Result, bail};

use crate::autoscaler::store::{self, StoreError};
use crate::autoscaler::worker::{self, UsageCache};
use crate::autoscaler::{Action, Decision, Mode, Policy, Target, TargetKind, Threshold, Window};
use crate::cli::autoscale::AutoscaleCommands;

fn one_namespace(ns: &str, what: &str) -> Result<()> {
    if ns == "all" {
        bail!(
            "{what} needs one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    Ok(())
}

async fn client() -> Result<kube::Client> {
    Ok(crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?
        .client())
}

fn explain(e: StoreError) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

fn render<T: serde::Serialize>(rows: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(rows)?)),
        "yaml" => Ok(Some(serde_yml::to_string(rows)?.trim_end().to_string())),
        "table" => Ok(None),
        other => bail!("unknown output format '{other}' (table, yaml, json)"),
    }
}

/// `mon-fri`, `sat,sun` or `mon` to day names.
fn parse_days(s: &str) -> Result<Vec<String>> {
    const ALL: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let mut out = Vec::new();
    for part in s.split(',').filter(|p| !p.is_empty()) {
        if let Some((a, b)) = part.split_once('-') {
            let (Some(i), Some(j)) = (
                ALL.iter().position(|d| *d == a),
                ALL.iter().position(|d| *d == b),
            ) else {
                bail!("unknown day range '{part}' (use e.g. mon-fri)");
            };
            if i > j {
                bail!("day range '{part}' runs backwards; list the days instead (sat,sun,mon)");
            }
            out.extend(ALL[i..=j].iter().map(|d| d.to_string()));
        } else {
            out.push(part.to_string());
        }
    }
    Ok(out)
}

/// `name=business days=mon-fri start=08:00 end=18:00 min=4 max=8`.
pub fn parse_window(spec: &str) -> Result<Window> {
    let mut w = Window {
        name: String::new(),
        days: vec![],
        start: String::new(),
        end: String::new(),
        min_replicas: None,
        max_replicas: None,
    };
    for kv in spec.split_whitespace() {
        let Some((k, v)) = kv.split_once('=') else {
            bail!("window '{spec}': '{kv}' is not key=value");
        };
        match k {
            "name" => w.name = v.into(),
            "days" => w.days = parse_days(v)?,
            "start" => w.start = v.into(),
            "end" => w.end = v.into(),
            "min" => w.min_replicas = Some(v.parse().context("window min")?),
            "max" => w.max_replicas = Some(v.parse().context("window max")?),
            other => {
                bail!("window '{spec}': unknown key '{other}' (name, days, start, end, min, max)")
            }
        }
    }
    Ok(w)
}

pub async fn run(cmd: AutoscaleCommands, namespace: &str) -> Result<()> {
    match cmd {
        AutoscaleCommands::AutoscaleList { output } => list(namespace, &output).await,
        AutoscaleCommands::AutoscaleCreate {
            name,
            machineset,
            machine,
            target_namespace,
            mode,
            min,
            max,
            max_cpus,
            max_memory,
            cpu_up,
            cpu_down,
            memory_up,
            memory_down,
            window_hours,
            cooldown,
            max_step,
            memory_step,
            windows,
        } => {
            one_namespace(namespace, "autoscale-create")?;
            let (kind, tname) = match (machineset, machine) {
                (Some(s), None) => (TargetKind::MachineSet, s),
                (None, Some(m)) => (TargetKind::Machine, m),
                _ => bail!("give exactly one of --machineset or --machine"),
            };
            let th = |up: Option<f64>, down: Option<f64>| match (up, down) {
                (Some(up_above), Some(down_below)) => Some(Threshold {
                    up_above,
                    down_below,
                }),
                _ => None,
            };
            let p = Policy {
                name,
                mode: if mode == "enforce" {
                    Mode::Enforce
                } else {
                    Mode::DryRun
                },
                paused: false,
                target: Target {
                    kind,
                    namespace: target_namespace,
                    name: tname,
                },
                min_replicas: min,
                max_replicas: max,
                max_cpus,
                max_memory,
                cpu: th(cpu_up, cpu_down),
                memory: th(memory_up, memory_down),
                window_hours,
                cooldown_secs: cooldown,
                max_step,
                memory_step,
                schedule: windows
                    .iter()
                    .map(|w| parse_window(w))
                    .collect::<Result<_>>()?,
                created_at: chrono::Utc::now().to_rfc3339(),
            };
            p.validate().map_err(|m| anyhow::anyhow!(m))?;
            let c = client().await?;
            let observed = worker::observe(&c, &p)
                .await
                .map_err(|m| anyhow::anyhow!(m))?;
            p.check_target(&observed).map_err(|m| anyhow::anyhow!(m))?;
            store::create(c, namespace, &p).await.map_err(explain)?;
            println!("Policy '{}' created in '{namespace}' ({mode})", p.name);
            println!("  Check it:  veyron autoscale-evaluate {}", p.name);
            if p.mode == Mode::DryRun {
                println!(
                    "  It only records what it would do; recreate with --mode enforce to act."
                );
            }
            Ok(())
        }
        AutoscaleCommands::AutoscaleShow { name, output } => {
            one_namespace(namespace, "autoscale-show")?;
            let c = client().await?;
            let p = store::get(c.clone(), namespace, &name)
                .await
                .map_err(explain)?;
            let h = store::history(c, namespace, Some(&name))
                .await
                .map_err(explain)?;
            let both = serde_json::json!({ "policy": p, "history": &h[..h.len().min(10)] });
            if let Some(t) = render(&both, &output)? {
                println!("{t}");
                return Ok(());
            }
            println!("{}", serde_yml::to_string(&p)?.trim_end());
            print_history(&h[..h.len().min(10)]);
            Ok(())
        }
        AutoscaleCommands::AutoscaleEvaluate { name, output } => {
            one_namespace(namespace, "autoscale-evaluate")?;
            let c = client().await?;
            let p = store::get(c.clone(), namespace, &name)
                .await
                .map_err(explain)?;
            let d = worker::evaluate(&c, namespace, &p, &mut UsageCache::new())
                .await
                .map_err(|m| anyhow::anyhow!(m))?;
            if let Some(t) = render(&d, &output)? {
                println!("{t}");
                return Ok(());
            }
            print_decision(&p, &d);
            Ok(())
        }
        AutoscaleCommands::AutoscaleDelete { name, yes } => {
            one_namespace(namespace, "autoscale-delete")?;
            let c = client().await?;
            store::get(c.clone(), namespace, &name)
                .await
                .map_err(explain)?;
            if !yes
                && !super::confirm(&format!(
                    "Delete autoscaler policy '{name}' and its history?"
                ))?
            {
                println!("Cancelled; policy '{name}' was not deleted");
                return Ok(());
            }
            store::delete(c, namespace, &name).await.map_err(explain)?;
            println!("Policy '{name}' deleted");
            Ok(())
        }
        AutoscaleCommands::AutoscalePause { name, resume } => {
            one_namespace(namespace, "autoscale-pause")?;
            let c = client().await?;
            let mut p = store::get(c.clone(), namespace, &name)
                .await
                .map_err(explain)?;
            p.paused = !resume;
            store::replace(c, namespace, &p).await.map_err(explain)?;
            println!(
                "Policy '{name}' {}",
                if resume { "resumed" } else { "paused" }
            );
            Ok(())
        }
        AutoscaleCommands::AutoscaleHistory {
            policy,
            limit,
            output,
        } => {
            one_namespace(namespace, "autoscale-history")?;
            let mut h = store::history(client().await?, namespace, policy.as_deref())
                .await
                .map_err(explain)?;
            h.truncate(limit);
            if let Some(t) = render(&h, &output)? {
                println!("{t}");
                return Ok(());
            }
            print_history(&h);
            Ok(())
        }
    }
}

fn target_text(p: &Policy) -> String {
    format!(
        "{:?} {}/{}",
        p.target.kind, p.target.namespace, p.target.name
    )
}

async fn list(namespace: &str, output: &str) -> Result<()> {
    one_namespace(namespace, "autoscale-list")?;
    let ps = store::list(client().await?, namespace)
        .await
        .map_err(explain)?;
    if let Some(t) = render(&ps, output)? {
        println!("{t}");
        return Ok(());
    }
    if ps.is_empty() {
        println!(
            "No autoscaler policies in '{namespace}'. Create one with: veyron autoscale-create <name> --machineset <set> --min 1 --max 4 --cpu-up 70 --cpu-down 20"
        );
        return Ok(());
    }
    let mut t = crate::output::table::CliTable::new(vec![
        "NAME", "TARGET", "MODE", "STATE", "BOUNDS", "SIGNALS",
    ]);
    for p in &ps {
        let bounds = match p.target.kind {
            TargetKind::MachineSet => format!(
                "{}..{} replicas",
                p.min_replicas.unwrap_or(0),
                p.max_replicas.unwrap_or(0)
            ),
            TargetKind::Machine => format!(
                "up to {} vCPU / {}",
                p.max_cpus.map_or("-".into(), |c| c.to_string()),
                p.max_memory.clone().unwrap_or_else(|| "-".into())
            ),
        };
        let sig = |n: &str, t: &Option<Threshold>| {
            t.map(|t| format!("{n} {}/{}%", t.up_above, t.down_below))
        };
        t.add_row(vec![
            p.name.clone(),
            target_text(p),
            format!("{:?}", p.mode).to_lowercase(),
            if p.paused { "paused" } else { "active" }.to_string(),
            bounds,
            [sig("cpu", &p.cpu), sig("mem", &p.memory)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", "),
        ]);
    }
    t.print();
    Ok(())
}

fn action_text(a: &Action) -> String {
    match a {
        Action::None => "no change".into(),
        Action::Scale { from, to } => format!("scale replicas {from} -> {to}"),
        Action::Resize {
            from_cpus,
            to_cpus,
            from_memory,
            to_memory,
        } => {
            format!("hot-resize {from_cpus} -> {to_cpus} vCPUs, {from_memory} -> {to_memory}")
        }
    }
}

fn print_decision(p: &Policy, d: &Decision) {
    println!(
        "Policy:    {} ({}, {})",
        p.name,
        format!("{:?}", d.mode).to_lowercase(),
        target_text(p)
    );
    println!("Decision:  {}", action_text(&d.action));
    println!("Reason:    {}", d.reason);
    if let Some(b) = &d.blocked {
        println!("Blocked:   {:?}: {}", b.kind, b.message);
    }
    let i = &d.inputs;
    if let Some(r) = i.current_replicas {
        println!(
            "Replicas:  {r} (allowed {}..{})",
            i.effective_min.unwrap_or(0),
            i.effective_max.unwrap_or(0)
        );
    }
    if let (Some(c), Some(m)) = (i.current_cpus, &i.current_memory) {
        println!("Machine:   {c} vCPUs, {m}");
    }
    if !i.active_windows.is_empty() {
        println!("Windows:   {}", i.active_windows.join(", "));
    }
    if let Some(u) = &i.utilisation {
        let f = |v: Option<f64>| v.map_or("no data".into(), |v| format!("{v:.1}%"));
        println!(
            "Measured:  cpu {} memory {} ({} of {} Machines had data, fewest samples {}, {}h from {})",
            f(u.cpu_percent),
            f(u.memory_percent),
            u.machines_with_cpu.max(u.machines_with_memory),
            u.machines,
            u.min_samples,
            u.window_hours,
            u.source
        );
    }
    if i.cooldown_remaining_secs > 0 {
        println!("Cooldown:  {}s left", i.cooldown_remaining_secs);
    }
    if p.paused {
        println!("Note:      the policy is paused; the worker skips it");
    } else if p.mode == Mode::DryRun {
        println!("Note:      dry-run policy; nothing is changed");
    }
}

fn print_history(h: &[store::HistoryEntry]) {
    if h.is_empty() {
        println!("No decisions recorded yet.");
        return;
    }
    let mut t =
        crate::output::table::CliTable::new(vec!["TIME", "POLICY", "OUTCOME", "ACTION", "REASON"]);
    for e in h {
        t.add_row(vec![
            e.at.clone(),
            e.policy.clone(),
            e.outcome.clone(),
            action_text(&e.action),
            e.reason.chars().take(110).collect(),
        ]);
    }
    t.print();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_parse_with_day_ranges() {
        let w = parse_window("name=business days=mon-fri start=08:00 end=18:00 min=4").unwrap();
        assert_eq!(w.days, vec!["mon", "tue", "wed", "thu", "fri"]);
        assert_eq!((w.min_replicas, w.max_replicas), (Some(4), None));
        let w = parse_window("name=we days=sat,sun start=00:00 end=23:59 max=1").unwrap();
        assert_eq!(w.days, vec!["sat", "sun"]);
        assert!(parse_window("name=x days=fri-mon").is_err());
        assert!(parse_window("name=x bogus=1").is_err());
        assert!(parse_window("name=x days").is_err());
    }
}
