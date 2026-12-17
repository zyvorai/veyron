// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI for the custom template store (`template-*`) and for the rollback of a failed blueprint apply
//! (`blueprint-applies`, `blueprint-rollback`). They call the same store code as the API.

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::content_library::{actor, backend, backend_or_builtins, show};
use crate::api::handlers::content_library::ClusterGate;
use crate::content_library::applies;
use crate::content_library::store;
use crate::content_library::templates::{self as ctpl, CustomTemplate};

/// Built-in and custom templates, custom ones marked. Without a cluster only the built-ins are shown.
pub async fn template_list(output: String, ns: &str) -> Result<()> {
    let custom = match backend_or_builtins(ns).await? {
        Some(b) => ctpl::list(&b).await?,
        None => vec![],
    };
    if output == "json" {
        let mut rows: Vec<serde_json::Value> = crate::templates::TEMPLATES
            .list()
            .iter()
            .map(|n| json!({"name": n, "custom": false}))
            .collect();
        rows.extend(custom.iter().map(|t| {
            let mut v = serde_json::to_value(t).unwrap_or_default();
            v["custom"] = json!(true);
            v
        }));
        return show(&rows);
    }
    for t in &custom {
        println!(
            "{:<28} custom   {} cpu, {}, disk {}  {}",
            t.name, t.cpus, t.memory, t.disk_size, t.description
        );
    }
    for n in crate::templates::TEMPLATES.list() {
        println!("{n:<28} built-in");
    }
    if !custom.is_empty() {
        eprintln!("note: a custom template has no boot image (size preset with one blank disk).");
    }
    Ok(())
}

pub async fn template_show(name: String, output: String, ns: &str) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let t = ctpl::list(&b)
        .await?
        .into_iter()
        .find(|t| t.name == name)
        .with_context(|| {
            format!("no custom template '{name}' (built-in templates: veyron templates)")
        })?;
    if output == "json" {
        return show(&t);
    }
    println!("{} (custom)\n  {}", t.name, t.description);
    println!(
        "  {} cpu, memory {}, disk {}, os {}",
        t.cpus,
        t.memory,
        t.disk_size,
        t.os_type.as_deref().unwrap_or("-")
    );
    println!("  tags: {}", t.tags.join(", "));
    println!("  No boot image: a VM from it gets one blank disk.");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn template_create(
    name: String,
    from_file: Option<String>,
    description: Option<String>,
    cpus: Option<u32>,
    memory: Option<String>,
    disk_size: Option<String>,
    os_type: Option<String>,
    tags: Vec<String>,
    ns: &str,
) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let mut v = match from_file {
        Some(path) => {
            let text = std::fs::read_to_string(&path).with_context(|| format!("read {path}"))?;
            if text.len() > crate::content_library::MAX_FILE_BYTES {
                bail!(
                    "{path} is larger than {} bytes",
                    crate::content_library::MAX_FILE_BYTES
                );
            }
            serde_yml::from_str::<serde_json::Value>(&text)
                .context("parse the template file (JSON or YAML)")?
        }
        None => json!({}),
    };
    let Some(o) = v.as_object_mut() else {
        bail!("the template file must be a mapping");
    };
    o.insert("name".into(), name.clone().into());
    if let Some(d) = description {
        o.insert("description".into(), d.into());
    }
    if let Some(c) = cpus {
        o.insert("cpus".into(), c.into());
    }
    if let Some(m) = memory {
        o.insert("memory".into(), m.into());
    }
    if let Some(d) = disk_size {
        o.insert("disk_size".into(), d.into());
    }
    if let Some(t) = os_type {
        o.insert("os_type".into(), t.into());
    }
    if !tags.is_empty() {
        o.insert("tags".into(), json!(tags));
    }
    let t = ctpl::parse_template(v).map_err(anyhow::Error::msg)?;
    store::create_item(&b, t, &actor()).await?;
    println!("Custom template '{name}' stored in the cluster (it has no boot image).");
    Ok(())
}

pub async fn template_delete(name: String, yes: bool, ns: &str) -> Result<()> {
    let (b, _) = backend(ns).await?;
    if !super::proceed(yes, &format!("Delete custom template '{name}'?"))? {
        println!("Cancelled.");
        return Ok(());
    }
    store::delete_item::<_, CustomTemplate>(&b, &name, &actor()).await?;
    println!("Deleted custom template '{name}'.");
    Ok(())
}

/// The recorded applies of a blueprint, newest first.
pub async fn blueprint_applies(blueprint: String, output: String, ns: &str) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let all = applies::list(&b, &blueprint).await?;
    if output == "json" {
        return show(&all);
    }
    for r in &all {
        println!(
            "{:<17} {} ns {} created {} failed {}{}{}",
            r.id,
            r.at,
            r.namespace,
            r.created.len(),
            r.failed.len(),
            if r.rollback_offered() {
                "  (rollback offered)"
            } else {
                ""
            },
            if r.rollback.is_some() {
                "  (rolled back)"
            } else {
                ""
            },
        );
    }
    if all.is_empty() {
        println!("No recorded applies of '{blueprint}'.");
    }
    Ok(())
}

/// Roll back a failed apply: a dry run that lists what would be deleted, unless `apply` comes with the plan
/// hash and the typed phrase. Only machines this apply created (UID and label verified) are deleted.
pub async fn blueprint_rollback(
    blueprint: String,
    apply_id: String,
    apply: bool,
    plan_hash: Option<String>,
    confirm: Option<String>,
    ns: &str,
) -> Result<()> {
    let (b, k) = backend(ns).await?;
    let gate = ClusterGate(k);
    let rec = applies::get(&b, &blueprint, &apply_id).await?;
    let plan = applies::plan_rollback(&rec, &gate).await?;
    println!(
        "Rollback of apply {} of '{}' in namespace {}:",
        plan.apply_id, plan.blueprint, plan.namespace
    );
    for c in &plan.will_delete {
        println!("  will delete {} (uid {})", c.name, c.uid);
    }
    for s in &plan.skipped {
        println!("  leaves {}: {}", s.vm, s.reason);
    }
    println!("plan hash: {}", plan.hash);
    if !apply {
        println!(
            "Dry run: nothing was deleted. To delete the machines above: --apply --plan-hash {} --confirm \"{}\"",
            plan.hash, plan.confirm_phrase
        );
        return Ok(());
    }
    let (_, out) = applies::run_rollback(
        &b,
        &gate,
        &blueprint,
        &apply_id,
        plan_hash.as_deref(),
        confirm.as_deref(),
        &actor(),
        chrono::Utc::now(),
    )
    .await?;
    for d in &out.deleted {
        println!("deleted {d}");
    }
    for s in &out.skipped {
        println!("left {}: {}", s.vm, s.reason);
    }
    for f in &out.failed {
        eprintln!("failed {}: {}", f.vm, f.reason);
    }
    if !out.failed.is_empty() {
        bail!("{} machine(s) could not be deleted", out.failed.len());
    }
    Ok(())
}
