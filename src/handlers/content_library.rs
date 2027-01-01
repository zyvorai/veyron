// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the content library and cluster blueprints. The commands call the same store code as the
//! API, so what is done here is what the console shows.

use anyhow::{Context, Result, bail};

use crate::api::handlers::compliance_fw::ClusterBackend;
use crate::blueprints::Blueprint;
use crate::cli::content_library::ContentCommands;
use crate::content_library::applies;
use crate::content_library::plan;
use crate::content_library::store::{self, GitSourceInput, ImportOptions, SyncOptions};
use crate::content_library::templates as ctpl;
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

pub(super) async fn backend(ns: &str) -> Result<(ClusterBackend, KubeClient)> {
    one_namespace(ns)?;
    let k = KubeClient::new().await.context("connect to cluster")?;
    Ok((ClusterBackend::new(&k, ns), k))
}

/// For the read-only list and show commands. The built-ins need no cluster, so when none can be reached (a laptop, the CI
/// smoke tests) say so on stderr and show the built-ins only. Any other failure is still an error.
pub(super) async fn backend_or_builtins(ns: &str) -> Result<Option<ClusterBackend>> {
    one_namespace(ns)?;
    match KubeClient::new().await {
        Ok(k) => Ok(Some(ClusterBackend::new(&k, ns))),
        Err(e) if crate::kube::explicit_kubeconfig().is_some() => Err(e),
        Err(e) => {
            eprintln!("note: no cluster reachable ({e}); showing the built-ins only");
            Ok(None)
        }
    }
}

pub(super) fn actor() -> String {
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

pub(super) fn show<T: serde::Serialize>(v: &T) -> Result<()> {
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
        ContentCommands::ProfileImportLocal => {
            let (b, _) = backend(ns).await?;
            let local = local_profiles();
            if local.is_empty() {
                println!("No local profile files to import.");
            }
            for p in local {
                let name = p.name.clone();
                match store::create_item(&b, p, &actor()).await {
                    Ok(_) => println!("Imported profile {name}"),
                    Err(e) => println!("Skipped {name}: {e}"),
                }
            }
        }
        ContentCommands::ContentExport {
            name,
            version,
            publisher,
            blueprints,
            profiles,
            out,
        } => {
            let (b, _) = backend(ns).await?;
            let req = store::ExportRequest {
                name,
                version,
                publisher,
                blueprints,
                profiles,
            };
            let bundle = store::export(&b, &req, &actor(), now()).await?;
            let text = serde_json::to_string_pretty(&bundle)?;
            match out {
                Some(path) => {
                    write_new(&path, &text, false)?;
                    eprintln!(
                        "Wrote the UNSIGNED bundle to {path}. Sign it: veyron bundle-sign {path} --key <key file> --out <signed file>"
                    );
                }
                None => println!("{text}"),
            }
        }
        ContentCommands::BundleKeygen { out } => {
            let (key_text, public, id) = cl::generate_signing_key().map_err(anyhow::Error::msg)?;
            write_new(&out, &key_text, true)?;
            println!(
                "Wrote the private key to {out} (mode 0600). Keep it secret; it is never printed."
            );
            println!("public key: {public}");
            println!("key id:     {id}");
            println!(
                "Trust it on a cluster with: veyron content-key-add --public-key {public} --label <label>"
            );
        }
        ContentCommands::BundleSign { file, key, out } => {
            check_key_permissions(&key)?;
            let key_text = std::fs::read_to_string(&key)
                .with_context(|| format!("read the key file {key}"))?;
            let mut bundle = read_json(&file)?;
            let id = cl::sign_bundle(&mut bundle, &key_text).map_err(anyhow::Error::msg)?;
            let text = serde_json::to_string_pretty(&bundle)?;
            match out {
                Some(path) => {
                    write_new(&path, &text, false)?;
                    eprintln!("Signed with key {id}; wrote {path}.");
                }
                None => println!("{text}"),
            }
        }
        ContentCommands::TemplateList { output } => {
            super::template_store::template_list(output, ns).await?;
        }
        ContentCommands::TemplateShow { name, output } => {
            super::template_store::template_show(name, output, ns).await?;
        }
        ContentCommands::TemplateCreate {
            name,
            from_file,
            description,
            cpus,
            memory,
            disk_size,
            os_type,
            tags,
        } => {
            super::template_store::template_create(
                name,
                from_file,
                description,
                cpus,
                memory,
                disk_size,
                os_type,
                tags,
                ns,
            )
            .await?;
        }
        ContentCommands::TemplateDelete { name, yes } => {
            super::template_store::template_delete(name, yes, ns).await?;
        }
        ContentCommands::BlueprintApplies { blueprint, output } => {
            super::template_store::blueprint_applies(blueprint, output, ns).await?;
        }
        ContentCommands::BlueprintRollback {
            blueprint,
            apply_id,
            apply,
            plan_hash,
            confirm,
        } => {
            super::template_store::blueprint_rollback(
                blueprint, apply_id, apply, plan_hash, confirm, ns,
            )
            .await?;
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
    let b = backend_or_builtins(ns).await?;
    let mut all: Vec<(Blueprint, bool)> = crate::blueprints::builtin_list()
        .into_iter()
        .map(|x| (x, true))
        .collect();
    if let Some(b) = &b {
        all.extend(
            store::list_custom::<_, Blueprint>(b)
                .await?
                .into_iter()
                .map(|x| (x, false)),
        );
    }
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
    let bp = match crate::blueprints::builtin_list()
        .into_iter()
        .find(|x| x.name == name)
    {
        Some(x) => x,
        None => {
            let (b, _) = backend(ns).await?;
            find(&b, &name).await?
        }
    };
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
    let custom_templates = ctpl::list(&b).await?;
    let builtin = crate::profiles::builtin_list();
    let prefix = prefix.unwrap_or_else(|| blueprint.clone());
    let (p, steps) = plan::build(
        &bp,
        &prefix,
        target_ns,
        start,
        |t| ctpl::resolve(t, &custom_templates),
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
    let now = chrono::Utc::now();
    let apply_id = applies::new_id(&blueprint, &p.hash, now);
    let out = plan::apply(
        &steps,
        &crate::api::handlers::content_library::ClusterCreator(k),
        &apply_id,
    )
    .await;
    let rec = applies::ApplyRecord {
        id: apply_id.clone(),
        blueprint: blueprint.clone(),
        namespace: target_ns.to_string(),
        prefix: p.prefix.clone(),
        plan_hash: p.hash.clone(),
        actor: actor(),
        at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        created: out.created_machines.clone(),
        failed: out.failed.clone(),
        rollback: None,
    };
    let offered = rec.rollback_offered();
    if let Err(e) = applies::record(&b, rec).await {
        eprintln!(
            "warning: the apply record could not be stored ({e}); a rollback is not possible"
        );
    }
    println!("apply id: {apply_id}");
    for c in &out.created {
        println!("created {c}");
    }
    for f in &out.failed {
        eprintln!("failed {}: {}", f.vm, f.reason);
    }
    if !out.failed.is_empty() {
        if offered {
            eprintln!(
                "Nothing was rolled back. To see what a rollback would delete: veyron blueprint-rollback {blueprint} {apply_id}"
            );
        }
        bail!(
            "{} of {} VM(s) were not created (the others stay)",
            out.failed.len(),
            p.steps.len()
        );
    }
    Ok(())
}

/// Write a new file; never overwrite. `private` makes it mode 0600 from the start.
fn write_new(path: &str, text: &str, private: bool) -> Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut f = o
        .open(path)
        .with_context(|| format!("create {path} (it must not exist already)"))?;
    f.write_all(text.as_bytes())
        .with_context(|| format!("write {path}"))
}

/// A signing key that other users can read is refused.
fn check_key_permissions(path: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .with_context(|| format!("read the key file {path}"))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            bail!(
                "the key file {path} is readable by others (mode {:o}); run chmod 600 on it",
                mode & 0o777
            );
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Custom profiles in the old local files; empty when there are none.
pub fn local_profiles() -> Vec<Profile> {
    crate::profiles::PROFILES
        .read()
        .map(|m| {
            m.list()
                .into_iter()
                .filter(|p| !m.is_builtin(&p.name))
                .collect()
        })
        .unwrap_or_default()
}

fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect()
}

pub async fn profiles(details: bool, output: String, ns: &str) -> Result<()> {
    let b = backend_or_builtins(ns).await?;
    let mut all: Vec<(Profile, bool)> = crate::profiles::builtin_list()
        .into_iter()
        .map(|p| (p, true))
        .collect();
    if let Some(b) = &b {
        all.extend(
            store::list_custom::<_, Profile>(b)
                .await?
                .into_iter()
                .map(|p| (p, false)),
        );
    }
    if output == "json" || output == "yaml" {
        let rows: Vec<_> = all
            .iter()
            .map(|(p, builtin)| serde_json::json!({"profile": p, "builtin": builtin}))
            .collect();
        if output == "json" {
            return show(&rows);
        }
        println!("{}", serde_yml::to_string(&rows)?.trim_end());
        return Ok(());
    }
    for (p, builtin) in &all {
        println!(
            "{} {:<20} {}",
            if *builtin { "•" } else { "★" },
            p.name,
            p.description
        );
        if details {
            println!(
                "    {} cores ({} sockets, {} threads), memory {}, disk {}",
                p.cpu_cores, p.cpu_sockets, p.cpu_threads, p.memory, p.disk_size
            );
            println!(
                "    use cases: {}; recommended OS: {}",
                p.use_cases.join(", "),
                p.recommended_os.join(", ")
            );
        }
    }
    println!(
        "★ = cluster profile, • = built in. Profiles are kept in the cluster (--namespace = where veyron-api runs)."
    );
    if !local_profiles().is_empty() {
        eprintln!(
            "Note: {} profile file(s) exist only on this machine. Run `veyron profile-import-local` to move them to the cluster.",
            local_profiles().len()
        );
    }
    Ok(())
}

pub async fn profile_show(name: String, output: String, ns: &str) -> Result<()> {
    let p = match crate::profiles::builtin_list()
        .into_iter()
        .find(|p| p.name == name)
    {
        Some(p) => p,
        None => {
            let (b, _) = backend(ns).await?;
            store::list_custom::<_, Profile>(&b)
                .await?
                .into_iter()
                .find(|p| p.name == name)
                .with_context(|| format!("no profile '{name}'"))?
        }
    };
    if output == "json" {
        show(&p)
    } else {
        println!("{}", serde_yml::to_string(&p)?.trim_end());
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn profile_create(
    name: String,
    cpus: Option<u32>,
    sockets: u32,
    threads: u32,
    memory: Option<String>,
    disk_size: Option<String>,
    description: Option<String>,
    use_cases: Option<String>,
    recommended_os: Option<String>,
    from_file: Option<String>,
    ns: &str,
) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let profile = if let Some(path) = from_file {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read the profile file '{path}'"))?;
        let v: serde_json::Value =
            serde_yml::from_str(&text).with_context(|| format!("'{path}' is not valid YAML"))?;
        let p = cl::parse_profile(v).map_err(anyhow::Error::msg)?;
        if p.name != name {
            bail!(
                "the profile file defines '{}' but NAME is '{name}'; make them match",
                p.name
            );
        }
        p
    } else {
        Profile {
            description: description.unwrap_or_else(|| format!("Custom profile: {name}")),
            name: name.clone(),
            cpu_cores: cpus.context("--cpus is required unless --from-file is given")?,
            cpu_sockets: sockets,
            cpu_threads: threads,
            memory: memory.context("--memory is required unless --from-file is given")?,
            disk_size: disk_size.context("--disk-size is required unless --from-file is given")?,
            use_cases: use_cases.map(|s| split_list(&s)).unwrap_or_default(),
            recommended_os: recommended_os.map(|s| split_list(&s)).unwrap_or_default(),
        }
    };
    store::create_item(&b, profile, &actor()).await?;
    println!("Profile '{name}' stored in the cluster.");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn profile_edit(
    name: String,
    cpus: Option<u32>,
    sockets: Option<u32>,
    threads: Option<u32>,
    memory: Option<String>,
    disk_size: Option<String>,
    description: Option<String>,
    use_cases: Option<String>,
    recommended_os: Option<String>,
    ns: &str,
) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let mut p = store::list_custom::<_, Profile>(&b)
        .await?
        .into_iter()
        .find(|p| p.name == name)
        .with_context(|| {
            format!("no cluster profile '{name}' (built-in profiles cannot be edited)")
        })?;
    if let Some(v) = cpus {
        p.cpu_cores = v;
    }
    if let Some(v) = sockets {
        p.cpu_sockets = v;
    }
    if let Some(v) = threads {
        p.cpu_threads = v;
    }
    if let Some(v) = memory {
        p.memory = v;
    }
    if let Some(v) = disk_size {
        p.disk_size = v;
    }
    if let Some(v) = description {
        p.description = v;
    }
    if let Some(v) = use_cases {
        p.use_cases = split_list(&v);
    }
    if let Some(v) = recommended_os {
        p.recommended_os = split_list(&v);
    }
    store::replace_item(&b, p, &actor()).await?;
    println!("Profile '{name}' updated.");
    Ok(())
}

pub async fn profile_delete(name: String, yes: bool, ns: &str) -> Result<()> {
    let (b, _) = backend(ns).await?;
    if !super::proceed(yes, &format!("Delete cluster profile '{name}'?"))? {
        println!("Cancelled.");
        return Ok(());
    }
    store::delete_item::<_, Profile>(&b, &name, &actor()).await?;
    println!("Deleted profile '{name}'.");
    Ok(())
}

/// Replace a cluster blueprint: a new description, or a whole definition from a file.
pub async fn blueprint_edit(
    name: String,
    description: Option<String>,
    from_file: Option<String>,
    ns: &str,
) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let mut bp = store::list_custom::<_, Blueprint>(&b)
        .await?
        .into_iter()
        .find(|x| x.name == name)
        .with_context(|| {
            format!("no cluster blueprint '{name}' (built-in blueprints cannot be edited)")
        })?;
    if let Some(path) = from_file {
        let text = std::fs::read_to_string(&path).with_context(|| format!("read {path}"))?;
        let mut v: serde_json::Value =
            serde_yml::from_str(&text).context("parse blueprint YAML")?;
        if let Some(o) = v.as_object_mut() {
            o.insert("name".into(), name.clone().into());
        }
        let serde_json::Value::Object(map) = v else {
            bail!("the blueprint file must be a mapping")
        };
        bp = cl::parse_blueprint(&name, map).map_err(anyhow::Error::msg)?;
    }
    if let Some(d) = description {
        bp.description = d;
    }
    store::replace_item(&b, bp, &actor()).await?;
    println!("Blueprint '{name}' updated (the change is in the audit log).");
    Ok(())
}

/// Validate a blueprint file against this cluster (templates, profiles, dependencies). Creates nothing.
pub async fn blueprint_validate(file: String, detailed: bool, ns: &str) -> Result<()> {
    let (b, _) = backend(ns).await?;
    let text = std::fs::read_to_string(&file).with_context(|| format!("read {file}"))?;
    let v: serde_json::Value = serde_yml::from_str(&text).context("parse blueprint YAML")?;
    let hint = v
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("blueprint")
        .to_string();
    let serde_json::Value::Object(map) = v else {
        bail!("the blueprint file must be a mapping")
    };
    let bp = match cl::parse_blueprint(&hint, map) {
        Ok(bp) => bp,
        Err(e) => bail!("invalid: {e}"),
    };
    let custom = store::list_custom::<_, Profile>(&b).await?;
    let templates = ctpl::list(&b).await?;
    let r = plan::validate(&bp, "default", &custom, &templates);
    if !r.valid {
        bail!("invalid:\n  {}", r.problems.join("\n  "));
    }
    println!(
        "Blueprint '{}' is valid ({} VM(s)). Nothing was created.",
        bp.name,
        bp.vms.len()
    );
    if detailed && let Some(p) = r.plan {
        for s in p.steps {
            println!(
                "  {} from {} ({} cpu, {}, disk {})",
                s.spec, s.template, s.cpus, s.memory, s.disk
            );
        }
    }
    Ok(())
}
