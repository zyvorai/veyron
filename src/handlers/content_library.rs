// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the content library and cluster blueprints. The commands call the same store code as the
//! API, so what is done here is what the console shows.

use anyhow::{Context, Result, bail};

use crate::api::handlers::compliance_fw::ClusterBackend;
use crate::blueprints::Blueprint;
use crate::cli::content_library::ContentCommands;
use crate::content_library::plan::{self, VmCreator};
use crate::content_library::store::{self, GitSourceInput, ImportOptions, SyncOptions};
use crate::content_library::{self as cl, NOTICE};
use crate::kube::KubeClient;
use crate::profiles::Profile;

fn one_namespace(ns: &str) -> Result<()> {
    if ns == "all" {
        bail!(
            "this command needs one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    Ok(())
}

async fn backend(ns: &str) -> Result<(ClusterBackend, KubeClient)> {
    one_namespace(ns)?;
    let k = KubeClient::new().await.context("connect to cluster")?;
    Ok((ClusterBackend::new(&k, ns), k))
}

fn actor() -> String {
    format!(
        "cli:{}",
        std::env::var("USER").unwrap_or_else(|_| "unknown".into())
    )
}

fn read_json(file: &str) -> Result<serde_json::Value> {
    let meta = std::fs::metadata(file).with_context(|| format!("read {file}"))?;
    if meta.len() as usize > cl::MAX_BUNDLE_BYTES {
        bail!("{file} is larger than {} bytes", cl::MAX_BUNDLE_BYTES);
    }
    let text = std::fs::read_to_string(file).with_context(|| format!("read {file}"))?;
    serde_json::from_str(&text).with_context(|| format!("{file} is not JSON"))
}

fn show<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

pub async fn run(cmd: ContentCommands, ns: &str) -> Result<()> {
    let now = chrono::Utc::now;
    match cmd {
        ContentCommands::ContentKeys { output } => {
            let (b, _) = backend(ns).await?;
            let keys = store::list_keys(&b).await?;
            if output == "json" {
                return show(&keys);
            }
            for k in keys {
                println!(
                    "{:<18} {:<24} added by {} at {}",
                    k.id, k.label, k.added_by, k.added_at
                );
            }
        }
        ContentCommands::ContentKeyAdd { public_key, label } => {
            let (b, _) = backend(ns).await?;
            let k = store::add_key(&b, &public_key, &label, &actor(), now()).await?;
            println!("Trusted key {} ({})", k.id, k.label);
        }
        ContentCommands::ContentKeyRemove { id } => {
            let (b, _) = backend(ns).await?;
            store::remove_key(&b, &id, &actor()).await?;
            println!("Removed key {id}");
        }
        ContentCommands::ContentVerify { file } => {
            let (b, _) = backend(ns).await?;
            let keys = store::list_keys(&b).await?;
            match cl::verify(&read_json(&file)?, &keys) {
                Ok(v) => {
                    println!("{NOTICE}");
                    println!(
                        "bundle {}@{}: trust {}",
                        v.manifest.name,
                        v.manifest.version,
                        v.trust.word()
                    );
                    for f in v.files {
                        println!("  {:<10?} {} ({})", f.kind, f.path, &f.sha256[..12]);
                    }
                }
                Err(p) => bail!("the bundle was refused:\n  {}", p.join("\n  ")),
            }
        }
        ContentCommands::ContentImport {
            file,
            allow_unsigned,
            confirm,
        } => {
            let (b, _) = backend(ns).await?;
            let keys = store::list_keys(&b).await?;
            let v = cl::verify(&read_json(&file)?, &keys)
                .map_err(|p| anyhow::anyhow!("the bundle was refused:\n  {}", p.join("\n  ")))?;
            let drafts = store::import(
                &b,
                &v,
                &ImportOptions {
                    allow_unsigned,
                    confirm,
                },
                &actor(),
                now(),
            )
            .await?;
            println!(
                "Stored {} draft(s) from {} (trust {}). Nothing was applied.",
                drafts.len(),
                v.manifest.name,
                v.trust.word()
            );
        }
        ContentCommands::ContentDrafts { output } => {
            let (b, _) = backend(ns).await?;
            let d = store::list_drafts(&b).await?;
            if output == "json" {
                return show(&d.iter().map(cl::Draft::summary).collect::<Vec<_>>());
            }
            for x in d {
                println!(
                    "{:<17} {:<10?} {:<24} {:<22} {}",
                    x.id, x.kind, x.name, x.trust, x.source
                );
            }
        }
        ContentCommands::ContentDraftDelete { id } => {
            let (b, _) = backend(ns).await?;
            store::delete_draft(&b, &id, &actor()).await?;
            println!("Deleted draft {id}");
        }
        ContentCommands::ContentDraftPromote { id } => {
            let (b, _) = backend(ns).await?;
            let bp = store::promote(&b, &id, &actor()).await?;
            println!(
                "Draft {id} is now {} '{}'. Deploying a blueprint is still a dry run until confirmed.",
                bp.0.dir().trim_end_matches('s'),
                bp.1
            );
        }
        ContentCommands::GitSourceList { output } => {
            let (b, _) = backend(ns).await?;
            let s = store::list_sources(&b).await?;
            if output == "json" {
                return show(&s);
            }
            for x in s {
                println!(
                    "{:<20} {} ref {} pinned {}",
                    x.name,
                    x.url,
                    x.reference,
                    x.pinned_sha.as_deref().map(|p| &p[..12]).unwrap_or("-")
                );
            }
        }
        ContentCommands::GitSourceAdd {
            name,
            url,
            reference,
            allow_private,
            confirm,
        } => {
            let (b, _) = backend(ns).await?;
            let s = store::add_source(
                &b,
                &GitSourceInput {
                    name,
                    url,
                    reference,
                    allow_private,
                    confirm,
                },
                &actor(),
                now(),
            )
            .await?;
            println!("Added git source {} -> {}", s.name, s.url);
        }
        ContentCommands::GitSourceRemove { name } => {
            let (b, _) = backend(ns).await?;
            store::remove_source(&b, &name, &actor()).await?;
            println!("Removed git source {name} (its drafts stay)");
        }
        ContentCommands::GitSourceSync {
            name,
            repin,
            dry_run,
        } => {
            let (b, _) = backend(ns).await?;
            let r = store::sync_source(
                &b,
                &cl::git::SystemGit,
                &name,
                &SyncOptions { repin, dry_run },
                &actor(),
                now(),
            )
            .await?;
            println!("{NOTICE}");
            println!(
                "{} at {}: {} draft(s){}",
                r.source,
                &r.sha[..12.min(r.sha.len())],
                r.drafts.len(),
                if r.dry_run {
                    " (dry run, nothing stored)"
                } else {
                    ""
                }
            );
        }
        ContentCommands::BlueprintImportLocal => {
            let (b, _) = backend(ns).await?;
            let local = local_blueprints();
            if local.is_empty() {
                println!("No local blueprint files to import.");
            }
            for bp in local {
                let name = bp.name.clone();
                match store::create_item(&b, bp, &actor()).await {
                    Ok(_) => println!("Imported blueprint {name}"),
                    Err(e) => println!("Skipped {name}: {e}"),
                }
            }
        }
    }
    Ok(())
}

/// Custom blueprints in the old local files; empty when there are none.
pub fn local_blueprints() -> Vec<Blueprint> {
    crate::blueprints::BLUEPRINTS
        .read()
        .map(|m| {
            m.list()
                .into_iter()
                .filter(|b| !m.is_builtin(&b.name))
                .collect()
        })
        .unwrap_or_default()
}

/// Printed once by the blueprint commands when old local files exist.
pub fn local_hint() {
    let n = local_blueprints().len();
    if n > 0 {
        eprintln!(
            "Note: {n} blueprint file(s) exist only on this machine. Run `veyron blueprint-import-local` to move them to the cluster."
        );
    }
}

// ---- cluster blueprints for the existing blueprint commands -------------------------------

pub async fn blueprints(tag: Option<String>, details: bool, ns: &str) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let mut all: Vec<(Blueprint, bool)> = crate::blueprints::builtin_list()
        .into_iter()
        .map(|x| (x, true))
        .collect();
    all.extend(
        store::list_custom::<_, Blueprint>(&b)
            .await?
            .into_iter()
            .map(|x| (x, false)),
    );
    for (bp, builtin) in all
        .iter()
        .filter(|(bp, _)| tag.as_ref().is_none_or(|t| bp.tags.contains(t)))
    {
        println!(
            "{:<24} {:>2} VM(s) {}  {}",
            bp.name,
            bp.vms.len(),
            if *builtin { "built-in" } else { "cluster " },
            bp.description
        );
        if details {
            for v in &bp.vms {
                println!(
                    "    {} <- {} {}",
                    v.name,
                    v.template,
                    v.depends_on.join(",")
                );
            }
        }
    }
    local_hint();
    Ok(())
}

pub async fn find(b: &ClusterBackend, name: &str) -> Result<Blueprint> {
    if let Some(x) = crate::blueprints::builtin_list()
        .into_iter()
        .find(|x| x.name == name)
    {
        return Ok(x);
    }
    store::list_custom::<_, Blueprint>(b)
        .await?
        .into_iter()
        .find(|x| x.name == name)
        .with_context(|| format!("no blueprint '{name}'"))
}

pub async fn blueprint_show(name: String, output: String, ns: &str) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let bp = find(&b, &name).await?;
    if output == "json" {
        show(&bp)
    } else {
        println!("{}", serde_yml::to_string(&bp)?.trim_end());
        Ok(())
    }
}

pub async fn blueprint_create(
    name: String,
    from_file: String,
    description: Option<String>,
    ns: &str,
) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let text = std::fs::read_to_string(&from_file).with_context(|| format!("read {from_file}"))?;
    let mut v: serde_json::Value = serde_yml::from_str(&text).context("parse blueprint YAML")?;
    if let Some(o) = v.as_object_mut() {
        o.insert("name".into(), name.clone().into());
        if let Some(d) = description {
            o.insert("description".into(), d.into());
        }
    }
    let serde_json::Value::Object(map) = v else {
        bail!("the blueprint file must be a mapping")
    };
    let bp = cl::parse_blueprint(&name, map).map_err(anyhow::Error::msg)?;
    store::create_item(&b, bp, &actor()).await?;
    println!("Blueprint '{name}' stored in the cluster.");
    Ok(())
}

pub async fn blueprint_delete(name: String, yes: bool, ns: &str) -> Result<()> {
    let (b, _) = backend(ns).await?;
    if !super::proceed(yes, &format!("Delete cluster blueprint '{name}'?"))? {
        println!("Cancelled.");
        return Ok(());
    }
    store::delete_item::<_, Blueprint>(&b, &name, &actor()).await?;
    println!("Deleted blueprint '{name}'.");
    Ok(())
}

struct Creator(KubeClient);
impl VmCreator for Creator {
    async fn create(&self, c: &crate::config::VMConfig) -> Result<(), String> {
        self.0.create_vm(c).await.map_err(|e| e.to_string())
    }
}

/// Deploy a blueprint: a dry run that prints the plan and its hash, unless `apply` is set together with
/// the hash and the blueprint name as `confirm`. `api_ns` is where veyron-api keeps its state; `target_ns`
/// is where the VMs go.
#[allow(clippy::too_many_arguments)]
pub async fn deploy(
    blueprint: String,
    prefix: Option<String>,
    start: bool,
    apply: bool,
    plan_hash: Option<String>,
    confirm: Option<String>,
    api_ns: &str,
    target_ns: &str,
) -> Result<()> {
    let (b, k) = backend(api_ns).await?;
    let bp = find(&b, &blueprint).await?;
    let custom = store::list_custom::<_, Profile>(&b).await?;
    let builtin = crate::profiles::builtin_list();
    let prefix = prefix.unwrap_or_else(|| blueprint.clone());
    let (p, steps) = plan::build(
        &bp,
        &prefix,
        target_ns,
        start,
        |t| crate::templates::TEMPLATES.get(t),
        |n| {
            custom
                .iter()
                .chain(builtin.iter())
                .find(|x| x.name == n)
                .cloned()
        },
    )?;
    println!(
        "Blueprint {} -> namespace {} ({} VM(s))",
        blueprint,
        target_ns,
        p.steps.len()
    );
    for (i, s) in p.steps.iter().enumerate() {
        println!(
            "  {}. {} from {} ({} cpu, {}, disk {}){}",
            i + 1,
            s.vm,
            s.template,
            s.cpus,
            s.memory,
            s.disk,
            if s.depends_on.is_empty() {
                String::new()
            } else {
                format!(" after {}", s.depends_on.join(","))
            }
        );
    }
    println!("plan hash: {}", p.hash);
    if !apply {
        println!(
            "Dry run: nothing was created. To create these VMs: --apply --plan-hash {} --confirm {}",
            p.hash, blueprint
        );
        return Ok(());
    }
    if plan_hash.as_deref() != Some(p.hash.as_str()) {
        bail!("--plan-hash does not match the plan above; review it and pass its hash");
    }
    if confirm.as_deref() != Some(blueprint.as_str()) {
        bail!(
            "pass --confirm {blueprint} to create {} VM(s)",
            p.steps.len()
        );
    }
    let out = plan::apply(&steps, &Creator(k)).await;
    for c in &out.created {
        println!("created {c}");
    }
    for f in &out.failed {
        eprintln!("failed {}: {}", f.vm, f.reason);
    }
    if !out.failed.is_empty() {
        bail!(
            "{} of {} VM(s) were not created (no rollback: the others stay)",
            out.failed.len(),
            p.steps.len()
        );
    }
    Ok(())
}
