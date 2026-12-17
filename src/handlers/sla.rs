// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the SLA dashboard and the status page. The commands call the same code as the API,
//! so the page made here is the one the console shows. A change writes a SOC audit event, as the
//! API does.

use anyhow::{Context, Result, bail};
use chrono::Utc;

use crate::api::handlers::sla as api;
use crate::cli::sla::SlaCommands;
use crate::kube::KubeClient;
use crate::sla::status_page::{self as sp, EditInput, StatusPage};
use crate::sla::{self, Row, Targets};

fn one_namespace(ns: &str, what: &str) -> Result<()> {
    if ns == "all" {
        bail!(
            "{what} needs one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    Ok(())
}

async fn kube() -> Result<KubeClient> {
    KubeClient::new().await.context("connect to cluster")
}

fn who() -> String {
    format!(
        "cli:{}",
        std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "unknown".into())
    )
}

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        "table" => Ok(None),
        other => bail!("unknown output format '{other}' (table, yaml, json)"),
    }
}

async fn audit(client: &kube::Client, ns: &str, path: &str, detail: &str) {
    let ev = crate::soc::collect::api_audit_event(&who(), "CLI", path, "success", None)
        .with_audit_subject(&crate::soc::collect::AuditSubject {
            name: "status page".into(),
            detail: detail.to_string(),
            ..Default::default()
        });
    crate::soc::store::append_events(client, ns, vec![ev]).await;
}

fn pair(s: &str, flag: &str) -> Result<(String, f64)> {
    let (n, p) = s
        .split_once('=')
        .with_context(|| format!("--{flag} expects NAME=PERCENT, got '{s}'"))?;
    Ok((
        n.trim().to_string(),
        p.trim()
            .parse::<f64>()
            .with_context(|| format!("'{p}' is not a percentage"))?,
    ))
}

fn read_input(path: &str) -> Result<EditInput> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {path}"))?;
    if path.ends_with(".json") {
        serde_json::from_str(&text).with_context(|| format!("{path} is not a valid page"))
    } else {
        serde_yml::from_str(&text).with_context(|| format!("{path} is not a valid page"))
    }
}

fn cell(r: &Row, w: &str) -> String {
    match r.windows.get(w) {
        None => "-".into(),
        Some(s) => match s.availability_pct {
            None => format!("no data (cov {}%)", s.coverage_pct),
            Some(a) => format!("{a:.3}% (cov {}%) {}", s.coverage_pct, s.status),
        },
    }
}

fn print_rows(title: &str, rows: &[Row]) {
    if rows.is_empty() {
        return;
    }
    println!("\n{title}");
    let mut t = crate::output::table::CliTable::new(vec!["NAME", "TARGET", "24H", "7D", "30D"]);
    for r in rows {
        let name = match &r.namespace {
            Some(ns) => format!("{ns}/{}", r.name),
            None => r.name.clone(),
        };
        t.add_row(vec![
            name,
            format!("{}%", r.target_pct),
            cell(r, "24h"),
            cell(r, "7d"),
            cell(r, "30d"),
        ]);
    }
    t.print();
}

fn print_report(r: &sla::Report) {
    println!("{}", r.recorder.summary);
    for w in &r.windows {
        println!(
            "  {}: coverage {}%, {} gap(s){}",
            w.name,
            w.coverage_pct,
            w.gap_count,
            if w.history_limited {
                " (recording is shorter than this window)"
            } else {
                ""
            }
        );
    }
    print_rows("TENANTS", &r.tenants);
    print_rows("GROUPS", &r.groups);
    print_rows(
        &format!(
            "MACHINES (worst first, {} of {})",
            r.machines.len(),
            r.machines_total
        ),
        &r.machines,
    );
    if r.breaches.is_empty() {
        println!("\nNo breaches.");
    } else {
        println!("\nBREACHES");
        let mut t = crate::output::table::CliTable::new(vec![
            "SCOPE",
            "NAME",
            "WINDOW",
            "AVAILABLE",
            "TARGET",
            "COVERAGE",
            "BURN",
            "BUDGET USED",
        ]);
        for b in &r.breaches {
            t.add_row(vec![
                b.scope.to_string(),
                b.name.clone(),
                b.window.clone(),
                b.availability_pct
                    .map_or("-".into(), |a| format!("{a:.3}%")),
                format!("{}%", b.target_pct),
                format!("{}%", b.coverage_pct),
                b.burn_rate.map_or("-".into(), |x| format!("{x:.2}x")),
                b.error_budget_used_pct
                    .map_or("-".into(), |x| format!("{x:.0}%")),
            ]);
        }
        t.print();
    }
    for n in &r.notes {
        println!("Note: {n}");
    }
    println!("\n{}", r.basis);
}

fn print_page(p: &StatusPage) {
    println!(
        "{} ({}), revision {}, edited by {} at {}",
        p.title,
        if p.enabled { "PUBLISHED" } else { "off" },
        p.revision,
        p.updated_by,
        p.updated_at
    );
    if p.enabled {
        println!("  published by {} at {}", p.published_by, p.published_at);
    }
    let mut t =
        crate::output::table::CliTable::new(vec!["ID", "NAME", "SOURCE", "SHOWN", "OVERRIDE"]);
    for c in &p.components {
        let src = match c.source.kind.as_str() {
            "machine" => format!("machine {}/{}", c.source.namespace, c.source.name),
            k => format!("{k} {}", c.source.name),
        };
        t.add_row(vec![
            c.id.clone(),
            c.name.clone(),
            src,
            if c.expose_source { "yes" } else { "no" }.into(),
            c.manual.as_ref().map_or("-".into(), |o| {
                format!("{} by {} at {} ({})", o.status, o.by, o.at, o.reason)
            }),
        ]);
    }
    t.print();
    for i in &p.incidents {
        println!("Incident {} [{}] {}: {}", i.id, i.status, i.title, i.body);
    }
}

pub async fn run(cmd: SlaCommands, namespace: &str) -> Result<()> {
    match cmd {
        SlaCommands::SlaReport { machines, output } => {
            one_namespace(namespace, "sla-report")?;
            let k = kube().await?;
            let r = api::build_sla_report(&k, namespace, machines.clamp(1, 300)).await?;
            match render(&r, &output)? {
                Some(t) => println!("{t}"),
                None => print_report(&r),
            }
            Ok(())
        }
        SlaCommands::SlaTargets { output } => {
            one_namespace(namespace, "sla-targets")?;
            let t = api::load_targets(&kube().await?.client(), namespace).await?;
            match render(&t, &output)? {
                Some(s) => println!("{s}"),
                None => {
                    println!("default: {}%", t.default);
                    for (n, p) in &t.groups {
                        println!("group  {n}: {p}%");
                    }
                    for (n, p) in &t.tenants {
                        println!("tenant {n}: {p}%");
                    }
                }
            }
            Ok(())
        }
        SlaCommands::SlaTargetSet {
            default,
            groups,
            tenants,
            clear_groups,
            clear_tenants,
        } => {
            one_namespace(namespace, "sla-target-set")?;
            let client = kube().await?.client();
            let mut t: Targets = api::load_targets(&client, namespace).await?;
            if let Some(d) = default {
                t.default = d;
            }
            for g in &groups {
                let (n, p) = pair(g, "group")?;
                t.groups.insert(n, p);
            }
            for g in &tenants {
                let (n, p) = pair(g, "tenant")?;
                t.tenants.insert(n, p);
            }
            for n in &clear_groups {
                t.groups.remove(n);
            }
            for n in &clear_tenants {
                t.tenants.remove(n);
            }
            api::save_targets(&client, namespace, &t).await?;
            let ev = crate::soc::collect::api_audit_event(
                &who(),
                "CLI",
                "/api/v1/sla/targets",
                "success",
                None,
            );
            crate::soc::store::append_events(&client, namespace, vec![ev]).await;
            println!("SLA targets saved (default {}%)", t.default);
            Ok(())
        }
        SlaCommands::StatusPageShow { output } => {
            one_namespace(namespace, "status-page-show")?;
            let (p, _) = api::load_page(&kube().await?.client(), namespace).await?;
            match render(&p, &output)? {
                Some(s) => println!("{s}"),
                None => print_page(&p),
            }
            Ok(())
        }
        SlaCommands::StatusPageApply { file } => {
            one_namespace(namespace, "status-page-apply")?;
            let input = read_input(&file)?;
            let client = kube().await?.client();
            let (old, cm) = api::load_page(&client, namespace).await?;
            let page = sp::apply_edit(&old, input, &who(), Utc::now())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            api::save_page(&client, namespace, &page, cm).await?;
            audit(&client, namespace, "/api/v1/status-page", "edit").await;
            println!(
                "Status page '{}' saved (revision {}). It is {}.",
                page.title,
                page.revision,
                if page.enabled {
                    "published: this change is already public"
                } else {
                    "not published"
                }
            );
            println!("Next: veyron status-page-preview");
            Ok(())
        }
        SlaCommands::StatusPagePreview { file, html, output } => {
            one_namespace(namespace, "status-page-preview")?;
            let k = kube().await?;
            let (saved, _) = api::load_page(&k.client(), namespace).await?;
            let now = Utc::now();
            let page = match &file {
                Some(f) => sp::apply_edit(&saved, read_input(f)?, &who(), now)
                    .map_err(|e| anyhow::anyhow!("{e}"))?,
                None => saved.clone(),
            };
            let public = api::compute_public(&k, namespace, &page, now).await?;
            let hash = sp::config_hash(&page);
            let warnings = sp::leak_warnings(&page);
            if html {
                println!("{}", sp::render_html(&public));
                return Ok(());
            }
            let body = serde_json::json!({
                "enabled": saved.enabled,
                "draft": file.is_some(),
                "matchesSaved": hash == sp::config_hash(&saved),
                "planHash": hash,
                "public": public,
                "warnings": warnings,
            });
            if let Some(s) = render(&body, &output)? {
                println!("{s}");
                return Ok(());
            }
            println!("{} [{}]", public.title, public.overall);
            for c in &public.components {
                println!(
                    "  {:<30} {:<16} {}",
                    c.name,
                    c.status,
                    c.last_update.as_deref().unwrap_or("-")
                );
            }
            for i in &public.incidents {
                println!("  incident [{}] {}: {}", i.status, i.title, i.text);
            }
            for w in &warnings {
                println!("WARNING: {w}");
            }
            println!("plan hash: {hash}");
            if file.is_some() {
                println!("This is a draft; save it with status-page-apply before publishing.");
            }
            Ok(())
        }
        SlaCommands::StatusPagePublish { plan_hash, confirm } => {
            one_namespace(namespace, "status-page-publish")?;
            let client = kube().await?.client();
            let (old, cm) = api::load_page(&client, namespace).await?;
            let page = sp::publish(&old, &plan_hash, &confirm, &who(), Utc::now())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            api::save_page(&client, namespace, &page, cm).await?;
            audit(&client, namespace, "/api/v1/status-page/publish", "publish").await;
            println!(
                "Published. Anyone can now read {} and {}",
                api::PUBLIC_JSON,
                api::PUBLIC_HTML
            );
            Ok(())
        }
        SlaCommands::StatusPageUnpublish => {
            one_namespace(namespace, "status-page-unpublish")?;
            let client = kube().await?.client();
            let (old, cm) = api::load_page(&client, namespace).await?;
            let page =
                sp::unpublish(&old, &who(), Utc::now()).map_err(|e| anyhow::anyhow!("{e}"))?;
            api::save_page(&client, namespace, &page, cm).await?;
            audit(
                &client,
                namespace,
                "/api/v1/status-page/unpublish",
                "unpublish",
            )
            .await;
            println!(
                "The status page is off. The public endpoints answer 404 (up to 15 seconds later on other replicas)."
            );
            Ok(())
        }
        SlaCommands::StatusPageOverride {
            component,
            status,
            reason,
            expires_minutes,
        } => {
            one_namespace(namespace, "status-page-override")?;
            let client = kube().await?.client();
            let (old, cm) = api::load_page(&client, namespace).await?;
            let page = sp::set_override(
                &old,
                &component,
                &status,
                &reason,
                expires_minutes,
                &who(),
                Utc::now(),
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            api::save_page(&client, namespace, &page, cm).await?;
            audit(
                &client,
                namespace,
                "/api/v1/status-page/components/override",
                &format!("override {component} {status}"),
            )
            .await;
            println!(
                "Component '{component}' is now {status} by hand ({}).",
                who()
            );
            Ok(())
        }
        SlaCommands::StatusPageOverrideClear { component } => {
            one_namespace(namespace, "status-page-override-clear")?;
            let client = kube().await?.client();
            let (old, cm) = api::load_page(&client, namespace).await?;
            let page = sp::clear_override(&old, &component, &who(), Utc::now())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            api::save_page(&client, namespace, &page, cm).await?;
            audit(
                &client,
                namespace,
                "/api/v1/status-page/components/override",
                &format!("clear override {component}"),
            )
            .await;
            println!("Component '{component}' follows the recording again.");
            Ok(())
        }
    }
}
