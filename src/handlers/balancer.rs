// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the balancer. It runs the same code as the API, so what the console shows is
//! what these commands show and change.

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::api::handlers::balancer as core;
use crate::cli::balancer::BalancerCommands;
use crate::kube::KubeClient;

fn one_namespace(ns: &str) -> Result<()> {
    if ns == "all" {
        bail!(
            "balancer commands need one namespace; pass --namespace veyron-system (where veyron-api runs)"
        );
    }
    Ok(())
}

fn s(v: &Value, k: &str) -> String {
    match &v[k] {
        Value::String(x) => x.clone(),
        Value::Null => "-".into(),
        other => other.to_string(),
    }
}

pub fn render_status(v: &Value) -> String {
    let mut out = format!(
        "Mode: {}   State: {}   Score: {} (threshold {})\n{}\n{}\n\n",
        s(v, "mode"),
        s(v, "state"),
        s(v, "score"),
        s(v, "threshold"),
        s(v, "message"),
        s(v, "verification"),
    );
    out.push_str(&format!(
        "{:<20} {:>5} {:>8} {:>8} {:>7}  {}\n",
        "NODE", "VMS", "CPU %", "MEM %", "LOAD %", "NOTE"
    ));
    for n in v["nodes"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "{:<20} {:>5} {:>8} {:>8} {:>7}  {}\n",
            s(n, "name"),
            s(n, "machines"),
            s(n, "cpu_ratio"),
            s(n, "mem_ratio"),
            s(n, "load"),
            if n["note"].is_null() {
                String::new()
            } else {
                s(n, "note")
            },
        ));
    }
    let u = &v["utilisation"];
    if u["available"] == true {
        out.push_str(&format!("\nLive CPU from {}.\n", s(u, "source")));
    } else {
        out.push_str(&format!(
            "\nNo live utilisation (requests only): {}\n",
            s(u, "reason")
        ));
    }
    let a = &v["auto"];
    if !a["halted"].is_null() {
        out.push_str(&format!(
            "\nAUTOMATIC MODE STOPPED: {} ({}). Resume with: balancer-settings --resume\n",
            s(&a["halted"], "reason"),
            s(&a["halted"], "at"),
        ));
    }
    out.push_str(&format!(
        "Moves in the last hour: {} of {}; cooldown left: {}s\n",
        s(a, "movesLastHour"),
        s(a, "maxMovesPerHour"),
        s(a, "cooldownRemainingSeconds"),
    ));
    out
}

pub fn render_suggestions(v: &Value) -> String {
    let mut out = format!("{}\n{}\n", s(v, "message"), s(v, "verification"));
    let list = v["suggestions"].as_array().cloned().unwrap_or_default();
    if !list.is_empty() {
        out.push_str(&format!(
            "\n{:<14} {:<28} {:<14} {:<14} {:>9}\n",
            "ID", "MACHINE", "FROM", "TO", "GAIN"
        ));
    }
    for x in &list {
        out.push_str(&format!(
            "{:<14} {:<28} {:<14} {:<14} {:>9}\n  {}\n",
            s(x, "id"),
            s(x, "vm"),
            s(x, "from"),
            s(x, "to"),
            format!("{} -> {}", s(x, "score_before"), s(x, "score_after")),
            s(x, "reason"),
        ));
    }
    let skipped = v["skipped"].as_array().cloned().unwrap_or_default();
    if !skipped.is_empty() {
        out.push_str("\nNot moved:\n");
        for k in &skipped {
            let why: Vec<String> = k["reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| r.as_str().map(String::from))
                .collect();
            out.push_str(&format!(
                "  {} on {}: {}\n",
                s(k, "vm"),
                s(k, "node"),
                why.join("; ")
            ));
        }
    }
    out
}

pub async fn run(cmd: BalancerCommands, namespace: &str) -> Result<()> {
    one_namespace(namespace)?;
    let kube = KubeClient::new().await.context("connect to cluster")?;
    let actor = "cli";
    match cmd {
        BalancerCommands::BalancerStatus { output } => {
            let c = core::compute(&kube.client())
                .await
                .map_err(anyhow::Error::msg)?;
            let v = core::status_json(&c, chrono::Utc::now());
            if output == "json" {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print!("{}", render_status(&v));
            }
        }
        BalancerCommands::BalancerSuggest { output } => {
            let c = core::compute(&kube.client())
                .await
                .map_err(anyhow::Error::msg)?;
            let v = core::suggestions_json(&c);
            if output == "json" {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print!("{}", render_suggestions(&v));
            }
        }
        BalancerCommands::BalancerApply { id, execute, yes } => {
            if execute && !yes {
                bail!(
                    "--execute needs --yes: run without them first to see the move, then confirm it"
                );
            }
            let confirm = (execute && yes).then_some(id.as_str());
            let (_, v) = core::apply_suggestion(&kube, namespace, actor, &id, !execute, confirm)
                .await
                .map_err(|(code, e)| anyhow::anyhow!("{e} ({code})"))?;
            println!("{}", serde_json::to_string_pretty(&v)?);
            if !execute {
                println!("\nDry run. To start it: balancer-apply {id} --execute --yes");
            }
        }
        BalancerCommands::BalancerSettings {
            mode,
            threshold,
            cooldown_minutes,
            max_moves_per_hour,
            exclude_namespaces,
            exclude_labels,
            resume,
        } => {
            let patch = core::SettingsPatch {
                mode,
                threshold,
                cooldown_minutes,
                max_moves_per_hour,
                excluded_namespaces: exclude_namespaces,
                excluded_labels: exclude_labels,
                resume,
            };
            let v = if patch.mode.is_none()
                && patch.threshold.is_none()
                && patch.cooldown_minutes.is_none()
                && patch.max_moves_per_hour.is_none()
                && patch.excluded_namespaces.is_none()
                && patch.excluded_labels.is_none()
                && !patch.resume
            {
                let c = core::compute(&kube.client())
                    .await
                    .map_err(anyhow::Error::msg)?;
                serde_json::json!({ "settings": c.settings, "halted": c.state.halted })
            } else {
                core::update_settings(&kube, namespace, actor, &patch)
                    .await
                    .map_err(|(code, e)| anyhow::anyhow!("{e} ({code})"))?
            };
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_and_suggestions_render_without_panicking_on_sparse_json() {
        let st = json!({
            "mode": "suggest", "state": "one-node", "score": 0.0, "threshold": 15.0,
            "message": "One node: nothing to balance.", "verification": "fixtures",
            "nodes": [{"name":"n1","machines":2,"cpu_ratio":10.0,"mem_ratio":20.0,"load":20.0,"note":null}],
            "utilisation": {"available": false, "reason": "no source"},
            "auto": {"halted": {"reason":"boom","at":"now"}, "movesLastHour": 0, "maxMovesPerHour": 2, "cooldownRemainingSeconds": 0},
        });
        let t = render_status(&st);
        assert!(t.contains("One node: nothing to balance."));
        assert!(t.contains("AUTOMATIC MODE STOPPED: boom"));
        let sg = json!({"message":"m","verification":"v","suggestions":[
            {"id":"abc","vm":"a/b","from":"n1","to":"n2","score_before":20.0,"score_after":5.0,"reason":"r"}],
            "skipped":[{"vm":"a/c","node":"n1","reasons":["pinned to a node"]}]});
        let t = render_suggestions(&sg);
        assert!(t.contains("abc") && t.contains("20.0 -> 5.0") && t.contains("pinned to a node"));
    }
}
