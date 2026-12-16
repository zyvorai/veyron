// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of change approvals and maintenance windows. It runs the same code as the API against the
//! same ConfigMaps, so a request filed here shows in the console. Not verified on hardware.

use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;

use crate::api::handlers::change_requests::{
    self as cr, ChangeInput, ChangeRequest, Env, Executed, KubeEnv,
};
use crate::api::handlers::maintenance_windows::{self as mw, Mode, Scope, Target, WindowInput};
use crate::cli::change::ChangeCommands;
use crate::output::table::CliTable;

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        "table" => Ok(None),
        other => bail!("unknown output format '{other}' (table, yaml, json)"),
    }
}

fn pairs(list: &[String], flag: &str) -> Result<BTreeMap<String, String>> {
    list.iter()
        .map(|s| {
            s.split_once('=')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .filter(|(k, _)| !k.is_empty())
                .with_context(|| format!("--{flag} expects key=value, got '{s}'"))
        })
        .collect()
}

fn print_request(r: &ChangeRequest) {
    println!(
        "{}  {}  {}/{}  status {}",
        r.id,
        r.action,
        r.namespace,
        r.name,
        r.status.word()
    );
    println!(
        "  filed by {} at {}: {}",
        r.requested_by, r.requested_at, r.reason
    );
    println!("  expires {}", r.expires_at);
    if let (Some(a), Some(b)) = (&r.planned_start, &r.planned_end) {
        println!("  planned window {a} to {b}");
    }
    if let Some(by) = &r.decided_by {
        println!(
            "  decided by {by} at {}: {}",
            r.decided_at.as_deref().unwrap_or("-"),
            r.decision_comment
        );
    }
    if let Some(res) = &r.result {
        println!("  result: {res}");
    }
    println!("  preview hash {}", r.preview_hash);
}

fn explain(e: cr::ChError) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

pub async fn run(cmd: ChangeCommands, namespace: &str) -> Result<()> {
    if namespace == "all" {
        bail!(
            "change approvals and maintenance windows need one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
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
        ChangeCommands::ChangeRequest {
            action,
            machine,
            reason,
            target_node,
            strategy,
            planned_start,
            planned_end,
            expiry_hours,
            output,
        } => {
            let (ns, name) = machine
                .split_once('/')
                .filter(|(a, b)| !a.is_empty() && !b.is_empty())
                .context("--machine must be NAMESPACE/NAME")?;
            let input = ChangeInput {
                action,
                namespace: ns.into(),
                name: name.into(),
                reason,
                target_node,
                strategy,
                planned_start,
                planned_end,
                expiry_hours,
            };
            let (r, window) = cr::file(&env, &input, &by, now).await.map_err(explain)?;
            match render(&r, &output)? {
                Some(t) => println!("{t}"),
                None => {
                    print_request(&r);
                    if let Some(w) = window {
                        println!("  window: {}", w.reason);
                    }
                    println!(
                        "A different person approves it: veyron --namespace {namespace} change-approve {}",
                        r.id
                    );
                }
            }
        }
        ChangeCommands::ChangeList {
            id: Some(id),
            output,
            ..
        } => {
            let mut r = env.get(&id).await.map_err(explain)?;
            r.status = cr::effective_status(&r, now);
            match render(&r, &output)? {
                Some(t) => println!("{t}"),
                None => {
                    print_request(&r);
                    println!("  history:");
                    for s in &r.history {
                        println!("    {}  {:<10} {}  {}", s.at, s.step, s.by, s.note);
                    }
                }
            }
        }
        ChangeCommands::ChangeList {
            id: None,
            status,
            output,
        } => {
            let mut all = env.list().await.map_err(explain)?;
            for r in &mut all {
                r.status = cr::effective_status(r, now);
            }
            all.retain(|r| status.as_deref().is_none_or(|s| r.status.word() == s));
            match render(&all, &output)? {
                Some(t) => println!("{t}"),
                None => {
                    let mut t = CliTable::new(vec![
                        "ID",
                        "ACTION",
                        "MACHINE",
                        "STATUS",
                        "FILED BY",
                        "DECIDED BY",
                        "EXPIRES",
                    ]);
                    for r in &all {
                        t.add_row(vec![
                            r.id.clone(),
                            r.action.clone(),
                            format!("{}/{}", r.namespace, r.name),
                            r.status.word().into(),
                            r.requested_by.clone(),
                            r.decided_by.clone().unwrap_or_else(|| "-".into()),
                            r.expires_at.clone(),
                        ]);
                    }
                    t.print();
                    println!("\nNOTE: {}", cr::NOTICE);
                }
            }
        }
        ChangeCommands::ChangeApprove { id, comment } => {
            let r = cr::approve_or_reject(&env, &id, &by, true, &comment, now)
                .await
                .map_err(explain)?;
            println!(
                "Approved {}. Run it with: veyron --namespace {namespace} change-execute {}",
                r.id, r.id
            );
        }
        ChangeCommands::ChangeReject { id, comment } => {
            let r = cr::approve_or_reject(&env, &id, &by, false, &comment, now)
                .await
                .map_err(explain)?;
            println!("Rejected {}.", r.id);
        }
        ChangeCommands::ChangeCancel { id } => {
            // The CLI has the cluster's credentials; it acts as the requester or an admin only by name.
            let r = cr::cancel_request(&env, &id, &by, false, now)
                .await
                .map_err(explain)?;
            println!("Cancelled {}.", r.id);
        }
        ChangeCommands::ChangeExecute {
            id,
            run,
            confirm,
            output,
        } => {
            match cr::execute(&env, &id, &by, !run, &confirm, now)
                .await
                .map_err(|e| match e {
                    cr::ChError::Refused(v) => anyhow::anyhow!(
                        "{}",
                        serde_json::to_string_pretty(&v).unwrap_or_else(|_| "refused".into())
                    ),
                    other => explain(other),
                })? {
                Executed::DryRun(rep) => match render(&rep, &output)? {
                    Some(t) => println!("{t}"),
                    None => {
                        let mut t = CliTable::new(vec!["CHECK", "OK", "DETAIL"]);
                        for c in &rep.checks {
                            t.add_row(vec![
                                c.name.into(),
                                if c.ok { "yes" } else { "NO" }.into(),
                                c.detail.clone(),
                            ]);
                        }
                        t.print();
                        if rep.would_run {
                            println!(
                                "\nDry run: it would run. To run it: veyron --namespace {namespace} change-execute {id} --run --confirm '{}'",
                                rep.confirm
                            );
                        } else {
                            println!("\nDry run: it would NOT run.");
                        }
                    }
                },
                Executed::Done(r) => match render(&r, &output)? {
                    Some(t) => println!("{t}"),
                    None => {
                        print_request(&r);
                        if r.status == cr::Status::Failed {
                            bail!("the change failed: {}", r.result.unwrap_or_default());
                        }
                    }
                },
            }
        }
        ChangeCommands::WindowList { output } => {
            let (mode, _) = mw::get_mode(env.kube.client(), namespace)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let ws = mw::list_windows(env.kube.client(), namespace)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let rows: Vec<serde_json::Value> = ws
                .iter()
                .map(|w| {
                    let occ = mw::occurrences(w, now);
                    let open = occ.iter().find(|o| o.start <= now && now < o.end);
                    let next = occ.iter().filter(|o| o.start > now).min_by_key(|o| o.start);
                    serde_json::json!({"window": w, "openNow": open.is_some() && w.enabled, "next": next})
                })
                .collect();
            match render(&serde_json::json!({"mode": mode, "windows": rows}), &output)? {
                Some(t) => println!("{t}"),
                None => {
                    println!(
                        "Policy: {} (advisory never refuses; enforce answers 409 outside a window)",
                        mode.word()
                    );
                    let mut t = CliTable::new(vec![
                        "NAME",
                        "KIND",
                        "WHEN",
                        "ZONE",
                        "SCOPE",
                        "ON",
                        "OPEN NOW",
                        "NEXT OPENS",
                    ]);
                    for w in &ws {
                        let occ = mw::occurrences(w, now);
                        let open = occ.iter().any(|o| o.start <= now && now < o.end) && w.enabled;
                        let next = occ.iter().filter(|o| o.start > now).min_by_key(|o| o.start);
                        let when = if w.kind == "recurring" {
                            format!(
                                "{} {} for {}m",
                                w.days.join(","),
                                w.start_time,
                                w.duration_minutes
                            )
                        } else {
                            format!("{} to {}", w.starts_at, w.ends_at)
                        };
                        let mut scope: Vec<String> = Vec::new();
                        if !w.scope.namespaces.is_empty() {
                            scope.push(format!("ns {}", w.scope.namespaces.join(",")));
                        }
                        if !w.scope.nodes.is_empty() {
                            scope.push(format!("nodes {}", w.scope.nodes.join(",")));
                        }
                        for (k, v) in &w.scope.labels {
                            scope.push(format!("{k}={v}"));
                        }
                        t.add_row(vec![
                            w.name.clone(),
                            w.kind.clone(),
                            when,
                            w.timezone.clone(),
                            if scope.is_empty() {
                                "everything".into()
                            } else {
                                scope.join(" ")
                            },
                            if w.enabled { "yes" } else { "no" }.into(),
                            if open { "OPEN" } else { "no" }.into(),
                            next.map(|n| n.starts_at.clone())
                                .unwrap_or_else(|| "-".into()),
                        ]);
                    }
                    t.print();
                    println!("\nNOTE: {}", mw::NOTICE);
                }
            }
        }
        ChangeCommands::WindowCreate {
            name,
            recurring: _,
            oneoff,
            days,
            start,
            duration,
            starts,
            ends,
            timezone,
            namespace_scope,
            labels,
            node,
            description,
            disabled,
        } => {
            let input = WindowInput {
                name,
                description,
                kind: if oneoff { "oneoff" } else { "recurring" }.into(),
                enabled: Some(!disabled),
                timezone,
                days,
                start_time: start.unwrap_or_default(),
                duration_minutes: duration.unwrap_or(0),
                starts_at: starts.unwrap_or_default(),
                ends_at: ends.unwrap_or_default(),
                scope: Scope {
                    namespaces: namespace_scope,
                    labels: pairs(&labels, "label")?,
                    nodes: node,
                },
            };
            let w = mw::save_window(env.kube.client(), namespace, &input, &by, false)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!(
                "Created window {} ({}). Policy applies it only when set to enforce: veyron window-policy enforce",
                w.name, w.kind
            );
        }
        ChangeCommands::WindowDelete { name } => {
            mw::delete_window(env.kube.client(), namespace, &name)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("Deleted window {name}.");
        }
        ChangeCommands::WindowCheck {
            target_namespace,
            target_node,
            target_labels,
            output,
        } => {
            let t = Target {
                namespace: target_namespace,
                node: target_node,
                labels: pairs(&target_labels, "target-label")?,
            };
            let d = mw::window_decision(env.kube.client(), namespace, &t, now)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            match render(&d, &output)? {
                Some(t) => println!("{t}"),
                None => {
                    println!(
                        "{}  (policy {}{})",
                        if d.allowed {
                            "ALLOWED"
                        } else {
                            "OUTSIDE WINDOW"
                        },
                        d.mode.word(),
                        if d.would_block {
                            ", would be refused"
                        } else {
                            ""
                        }
                    );
                    println!("{}", d.reason);
                }
            }
        }
        ChangeCommands::WindowPolicy { mode: None } => {
            let (m, meta) = mw::get_mode(env.kube.client(), namespace)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("Policy: {}  {}", m.word(), meta);
        }
        ChangeCommands::WindowPolicy { mode: Some(m) } => {
            let mode = Mode::parse(&m).context("mode must be advisory or enforce")?;
            mw::set_mode(env.kube.client(), namespace, mode, &by)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("Window policy is now {}.", mode.word());
        }
    }
    Ok(())
}
