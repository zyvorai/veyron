// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of notification channels and stored alert rules. The commands use the same
//! cluster objects and the same code as the API, so a channel made here is the one the console
//! shows and the alert worker uses.

use anyhow::{Context, Result, bail};

use crate::api::handlers::notification_channels as nc;
use crate::cli::notify::NotifyCommands;
use crate::notifications::channel_store::{self, StoreError};
use crate::notifications::channels::{self, ChannelInput, NetPolicy};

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

pub async fn run(cmd: NotifyCommands, namespace: &str) -> Result<()> {
    match cmd {
        NotifyCommands::ChannelList { output } => channel_list(namespace, &output).await,
        NotifyCommands::ChannelCreate {
            name,
            kind,
            min_severity,
            events,
            disabled,
            url,
            secret,
            routing_key,
            api_url,
            host,
            port,
            security,
            username,
            password,
            from,
            to,
        } => {
            let input = ChannelInput {
                name,
                kind,
                enabled: Some(!disabled),
                min_severity: Some(min_severity),
                events: (!events.is_empty()).then_some(events),
                url,
                secret,
                routing_key,
                api_url,
                host,
                port,
                security,
                username,
                password,
                from,
                to: (!to.is_empty()).then_some(to),
            };
            channel_create(namespace, input).await
        }
        NotifyCommands::ChannelDelete { name, yes } => channel_delete(namespace, &name, yes).await,
        NotifyCommands::ChannelUpdate {
            name,
            enable,
            disable,
            min_severity,
        } => {
            one_namespace(namespace, "channel-update")?;
            if !enable && !disable && min_severity.is_none() {
                bail!("nothing to change: pass --enable, --disable or --min-severity");
            }
            if let Some(s) = &min_severity
                && !["info", "warning", "critical"].contains(&s.as_str())
            {
                bail!("--min-severity must be info, warning or critical");
            }
            let enabled = if enable {
                Some(true)
            } else if disable {
                Some(false)
            } else {
                None
            };
            channel_store::update(
                client().await?,
                namespace,
                &name,
                enabled,
                min_severity.as_deref(),
            )
            .await
            .map_err(explain)?;
            println!("Channel '{name}' updated");
            Ok(())
        }
        NotifyCommands::ChannelTest { name } => {
            one_namespace(namespace, "channel-test")?;
            let c = client().await?;
            let rec = channel_store::get(c.clone(), namespace, &name)
                .await
                .map_err(explain)?;
            report_test(nc::run_test(c, namespace, &rec, NetPolicy::from_env()).await)
        }
        NotifyCommands::AlertsTest => alerts_test(namespace).await,
        NotifyCommands::WebhookTest { webhook } => webhook_test(namespace, &webhook).await,
    }
}

fn report_test(r: nc::TestResult) -> Result<()> {
    if r.outcome.success {
        println!(
            "{} ({}): delivered in {} ms ({})",
            r.channel, r.kind, r.outcome.latency_ms, r.outcome.detail
        );
        Ok(())
    } else {
        bail!(
            "{} ({}): delivery FAILED: {}",
            r.channel,
            r.kind,
            r.outcome.detail
        )
    }
}

async fn channel_list(namespace: &str, output: &str) -> Result<()> {
    one_namespace(namespace, "channel-list")?;
    let recs = channel_store::list(client().await?, namespace)
        .await
        .map_err(explain)?;
    let views: Vec<_> = recs.iter().map(|r| r.view()).collect();
    if let Some(text) = render(&views, output)? {
        println!("{text}");
        return Ok(());
    }
    if views.is_empty() {
        println!(
            "No notification channels in '{namespace}'. Create one with: veyron channel-create <name> --kind slack --url https://..."
        );
        return Ok(());
    }
    let mut t = crate::output::table::CliTable::new(vec![
        "NAME",
        "KIND",
        "STATE",
        "MIN SEVERITY",
        "TARGET",
        "LAST DELIVERY",
    ]);
    for v in &views {
        let c = &v.channel;
        t.add_row(vec![
            c.name.clone(),
            c.kind.clone(),
            if c.enabled { "enabled" } else { "disabled" }.to_string(),
            c.min_severity.clone(),
            v.target.clone(),
            match (c.last_delivery_ok, &c.last_delivery_at) {
                (Some(true), Some(at)) => format!("ok {at}"),
                (Some(false), Some(at)) => {
                    format!("FAILED {at}: {}", c.last_error.clone().unwrap_or_default())
                }
                _ => "never".to_string(),
            },
        ]);
    }
    t.print();
    Ok(())
}

async fn channel_create(namespace: &str, input: ChannelInput) -> Result<()> {
    one_namespace(namespace, "channel-create")?;
    let policy = NetPolicy::from_env();
    let rec = input.into_record(policy, &chrono::Utc::now().to_rfc3339())?;
    channels::check_target(&rec, policy).await?;
    channel_store::create(client().await?, namespace, &rec)
        .await
        .map_err(explain)?;
    let v = rec.view();
    println!(
        "Channel '{}' ({}) created in '{namespace}' -> {}",
        v.channel.name, v.channel.kind, v.target
    );
    println!(
        "  Sends:   {} at {} and above",
        v.channel.events.join(","),
        v.channel.min_severity
    );
    if v.secret_configured {
        println!("  Secret:  stored in the cluster (not shown)");
    }
    println!("  Check it works: veyron channel-test {}", v.channel.name);
    Ok(())
}

async fn channel_delete(namespace: &str, name: &str, yes: bool) -> Result<()> {
    one_namespace(namespace, "channel-delete")?;
    let c = client().await?;
    // Not-found is reported before anything is asked or changed.
    channel_store::get(c.clone(), namespace, name)
        .await
        .map_err(explain)?;
    if !yes && !super::confirm(&format!("Delete notification channel '{name}'?"))? {
        println!("Cancelled; channel '{name}' was not deleted");
        return Ok(());
    }
    channel_store::delete(c, namespace, name)
        .await
        .map_err(explain)?;
    println!("Channel '{name}' deleted");
    Ok(())
}

async fn alerts_test(namespace: &str) -> Result<()> {
    one_namespace(namespace, "alerts-test")?;
    let c = client().await?;
    let recs = channel_store::list(c.clone(), namespace)
        .await
        .map_err(explain)?;
    let enabled: Vec<_> = recs.iter().filter(|r| r.channel.enabled).collect();
    if enabled.is_empty() {
        bail!(
            "no enabled notification channel in '{namespace}': nothing was sent. Create one with `veyron channel-create`"
        );
    }
    let mut failed = 0;
    for rec in enabled {
        let r = nc::run_test(c.clone(), namespace, rec, NetPolicy::from_env()).await;
        if let Err(e) = report_test(r) {
            eprintln!("{e}");
            failed += 1;
        }
    }
    if failed > 0 {
        bail!("{failed} channel(s) failed");
    }
    Ok(())
}

async fn webhook_test(namespace: &str, key: &str) -> Result<()> {
    one_namespace(namespace, "webhook-test")?;
    let c = client().await?;
    let hooks = channel_store::list_webhooks(c.clone(), namespace)
        .await
        .map_err(explain)?;
    let rec = crate::api::handlers::webhooks::find_webhook(&hooks, key)?;
    report_test(nc::run_test(c, namespace, rec, NetPolicy::from_env()).await)
}

// ------------------------------------------------------------------ alert rules and alerts

/// `veyron alerts-list`: the rules stored in the cluster.
pub async fn alerts_list(namespace: &str, severity: Option<String>, output: &str) -> Result<()> {
    one_namespace(namespace, "alerts-list")?;
    let mut rules = nc::list_rule_views(client().await?, namespace)
        .await
        .map_err(explain)?;
    if let Some(s) = &severity {
        rules.retain(|r| r.severity.eq_ignore_ascii_case(s));
    }
    if let Some(text) = render(&rules, output)? {
        println!("{text}");
        return Ok(());
    }
    if rules.is_empty() {
        println!(
            "No alert rules in '{namespace}'. Create one with: veyron alerts-create <name> --severity warning --metric cpu --operator gt --threshold 90"
        );
    } else {
        let mut t =
            crate::output::table::CliTable::new(vec!["NAME", "SEVERITY", "CONDITION", "DURATION"]);
        for r in &rules {
            t.add_row(vec![
                r.name.clone(),
                r.severity.clone(),
                format!("{} {} {}", r.metric, r.operator, r.threshold),
                r.duration.clone(),
            ]);
        }
        t.print();
    }
    eprintln!(
        "Rules are stored in the cluster (the console and API see them) but nothing evaluates a metric against them yet. Alerts that fire come from cluster warnings: see `veyron alerts-active`."
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn alerts_create(
    namespace: &str,
    name: &str,
    severity: &str,
    metric: &str,
    operator: &str,
    threshold: f64,
    duration: i64,
) -> Result<()> {
    one_namespace(namespace, "alerts-create")?;
    let r = nc::create_rule(
        client().await?,
        namespace,
        name,
        &severity.to_ascii_lowercase(),
        metric,
        &operator.to_ascii_lowercase(),
        threshold,
        duration,
    )
    .await
    .map_err(explain)?;
    println!("Saved alert rule '{}' in namespace '{namespace}'", r.name);
    println!("  Severity:  {}", r.severity);
    println!("  Condition: {} {} {}", r.metric, r.operator, r.threshold);
    println!("  Duration:  {}", r.duration);
    eprintln!(
        "Note: the rule is stored in the cluster, but nothing evaluates a metric against it yet. To be told about alerts, add a channel: veyron channel-create"
    );
    Ok(())
}

/// `veyron alerts-active`: what `GET /alerts` shows.
pub async fn alerts_active(namespace: &str, severity: Option<String>, output: &str) -> Result<()> {
    let kube = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?;
    let scope = if namespace.is_empty() {
        "all"
    } else {
        namespace
    };
    let mut alerts = crate::api::handlers::alerts::collect_alerts(&kube, namespace, scope).await;
    alerts.retain(|a| a.status == "firing");
    if let Some(s) = &severity {
        alerts.retain(|a| a.severity.eq_ignore_ascii_case(s));
    }
    if let Some(text) = render(&alerts, output)? {
        println!("{text}");
        return Ok(());
    }
    if alerts.is_empty() {
        println!("Nothing is firing in '{scope}'.");
        return Ok(());
    }
    let mut t =
        crate::output::table::CliTable::new(vec!["ID", "NAME", "SEVERITY", "ABOUT", "MESSAGE"]);
    for a in &alerts {
        t.add_row(vec![
            a.id.clone(),
            a.name.clone(),
            a.severity.clone(),
            format!("{}/{}/{}", a.namespace, a.object_kind, a.object_name),
            a.message.chars().take(80).collect(),
        ]);
    }
    t.print();
    Ok(())
}
