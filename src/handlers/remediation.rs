// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the remediation engine. It runs the same code as the API against the same
//! ConfigMaps. Mock-only: not verified on hardware.

use anyhow::{Context, Result, bail};

use crate::api::handlers::remediation::{self as rem, ControlError, Env, MOCK_ONLY, Mode};
use crate::api::handlers::remediation_kube::KubeEnv;
use crate::cli::remediation::RemediationCommands;
use crate::output::table::CliTable;

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        _ => Ok(None),
    }
}

fn explain(e: ControlError) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

fn print_decisions(ds: &[rem::Decision]) {
    if ds.is_empty() {
        println!("(none)");
        return;
    }
    let mut t = CliTable::new(vec![
        "AT", "OUTCOME", "WHY", "RULE", "MACHINE", "ACTION", "DETAIL",
    ]);
    for d in ds {
        t.add_row(vec![
            d.at.clone(),
            d.outcome_word().to_string(),
            d.code.clone(),
            if d.rule.is_empty() {
                "-".into()
            } else {
                d.rule.clone()
            },
            if d.name.is_empty() {
                "-".into()
            } else {
                format!("{}/{}", d.namespace, d.name)
            },
            d.action.clone(),
            d.detail.clone(),
        ]);
    }
    t.print();
}

fn print_rules(rules: &[rem::Rule]) {
    if rules.is_empty() {
        println!("(no rules)");
        return;
    }
    let mut t = CliTable::new(vec![
        "RULE",
        "ENABLED",
        "TRIGGER",
        "ACTION",
        "APPROVAL",
        "NAMESPACES",
        "OWN LIMITS",
    ]);
    for r in rules {
        t.add_row(vec![
            r.name.clone(),
            if r.enabled { "yes" } else { "no" }.into(),
            r.trigger.summary(),
            r.action.word().to_string(),
            if r.approval_required { "required" } else { "-" }.into(),
            if r.namespaces.is_empty() {
                "all".into()
            } else {
                r.namespaces.join(",")
            },
            {
                let mut bits = Vec::new();
                if let Some(n) = r.max_per_hour {
                    bits.push(format!("{n}/h"));
                }
                if let Some(c) = r.cooldown_secs {
                    bits.push(format!("cooldown {c}s"));
                }
                if let Some(n) = r.breaker_failures {
                    bits.push(format!("breaker {n}"));
                }
                if bits.is_empty() {
                    "-".to_string()
                } else {
                    bits.join(", ")
                }
            },
        ]);
    }
    t.print();
}

pub async fn run(cmd: RemediationCommands, namespace: &str) -> Result<()> {
    if namespace == "all" {
        bail!(
            "remediation needs one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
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
        RemediationCommands::RemediationStatus { decisions, output } => {
            let mut v = rem::status(&env, now)
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
            if let Some(a) = v["decisions"].as_array_mut() {
                a.truncate(decisions);
            }
            if let Some(t) = render(&v, &output)? {
                println!("{t}");
                return Ok(());
            }
            let e = &v["engine"];
            println!(
                "Remediation engine: {}",
                e["state"].as_str().unwrap_or("?").to_uppercase()
            );
            if let Some(t) = e["tripped"].as_object() {
                println!(
                    "  Circuit breaker tripped at {}: {} ({} failures). Fix the cause, then remediation-enable.",
                    t["at"].as_str().unwrap_or("?"),
                    t["reason"].as_str().unwrap_or("?"),
                    t["failures"]
                );
            }
            println!(
                "  last tick: {}   actions in the last hour: {}   awaiting verification: {}   failures in a row: {}",
                e["last_tick"].as_str().unwrap_or("never"),
                e["actions_last_hour"],
                e["awaiting_verification"],
                e["consecutive_failures"]
            );
            let l = &v["limits"];
            println!(
                "  limits: {}/h total, {}/h per machine, {} at once, cooldown {}s, breaker after {} failures",
                l["max_actions_per_hour"],
                l["max_actions_per_machine_per_hour"],
                l["max_concurrent"],
                l["cooldown_secs"],
                l["breaker_failures"]
            );
            println!(
                "  never touches: protected machines, namespaces {}",
                l["protected_namespaces"]
            );
            let rules: Vec<rem::Rule> = v["rules"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|r| serde_json::from_value(r["rule"].clone()).ok())
                        .collect()
                })
                .unwrap_or_default();
            println!("\nRules:");
            print_rules(&rules);
            println!("\nLatest decisions:");
            let ds: Vec<rem::Decision> =
                serde_json::from_value(v["decisions"].clone()).unwrap_or_default();
            print_decisions(&ds);
            println!("\nNOTE: {MOCK_ONLY}");
        }
        RemediationCommands::RemediationRules {
            name,
            apply,
            enable,
            disable,
            delete,
            output,
        } => {
            if let Some(file) = apply {
                let raw = std::fs::read_to_string(&file).with_context(|| format!("read {file}"))?;
                let rule: rem::Rule = if file.ends_with(".json") {
                    serde_json::from_str(&raw)?
                } else {
                    serde_yml::from_str(&raw)?
                };
                let r = rem::put_rule(&env, &by, rule, now).await.map_err(explain)?;
                println!(
                    "Rule {} saved ({}).",
                    r.name,
                    if r.enabled { "enabled" } else { "disabled" }
                );
                return Ok(());
            }
            if let Some(n) = delete {
                rem::delete_rule(&env, &by, &n).await.map_err(explain)?;
                println!("Rule {n} deleted.");
                return Ok(());
            }
            for (n, on) in [(enable, true), (disable, false)] {
                if let Some(n) = n {
                    let rules = env.rules().await.map_err(|e| anyhow::anyhow!(e))?;
                    let Some(mut r) = rules.into_iter().find(|r| r.name == n) else {
                        bail!("no rule named {n}");
                    };
                    r.enabled = on;
                    rem::put_rule(&env, &by, r, now).await.map_err(explain)?;
                    println!("Rule {n} {}.", if on { "enabled" } else { "disabled" });
                    return Ok(());
                }
            }
            let mut rules = env.rules().await.map_err(|e| anyhow::anyhow!(e))?;
            if let Some(n) = name {
                rules.retain(|r| r.name == n);
                if rules.is_empty() {
                    bail!("no rule named {n}");
                }
            }
            match render(&rules, &output)? {
                Some(t) => println!("{t}"),
                None => print_rules(&rules),
            }
        }
        RemediationCommands::RemediationDryrun { output } => {
            let r = rem::tick(&env, now, Mode::Preview)
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
            if let Some(t) = render(&r, &output)? {
                println!("{t}");
                return Ok(());
            }
            println!(
                "Dry run over {} rule(s) and {} machine(s). Nothing was changed.",
                r.rules_checked, r.machines_checked
            );
            print_decisions(&r.decisions);
            if !r.waiting.is_empty() {
                println!("\nMatching, but not for long enough yet:");
                for w in &r.waiting {
                    println!(
                        "  {} on {}: about {} more minute(s)",
                        w["rule"].as_str().unwrap_or("?"),
                        w["machine"].as_str().unwrap_or("?"),
                        w["waiting_minutes"]
                    );
                }
            }
            println!("\nNOTE: {MOCK_ONLY}");
        }
        RemediationCommands::RemediationEnable { mode, confirm } => {
            let c = rem::enable(&env, &by, &mode, confirm.as_deref(), now)
                .await
                .map_err(explain)?;
            println!(
                "Remediation engine is now {}. {MOCK_ONLY}",
                c.state().to_uppercase()
            );
        }
        RemediationCommands::RemediationKill { reason } => {
            let c = rem::kill(&env, &by, &reason, now).await.map_err(explain)?;
            println!("Remediation engine switched {}.", c.state().to_uppercase());
        }
    }
    Ok(())
}
