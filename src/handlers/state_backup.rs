// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of the state backup. Same code as the API, against the same cluster objects.

use anyhow::{Context, Result, bail};

use crate::cli::state_backup::StateBackupCommands;
use crate::output::table::CliTable;
use crate::state_backup::{self as sb, Bundle, KubeStore};

pub async fn run(cmd: StateBackupCommands) -> Result<()> {
    match cmd {
        StateBackupCommands::StateBackup {
            output,
            include_secrets,
            passphrase_env,
            force,
        } => backup(&output, include_secrets, passphrase_env.as_deref(), force).await,
        StateBackupCommands::StateRestore {
            file,
            preview,
            preview_hash,
            confirm,
            overwrite,
            passphrase_env,
            format,
        } => {
            restore(
                &file,
                preview,
                preview_hash,
                confirm,
                overwrite,
                passphrase_env.as_deref(),
                &format,
            )
            .await
        }
    }
}

async fn connect() -> Result<(crate::kube::KubeClient, KubeStore, String)> {
    let kc = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?;
    let home = kc.home_or_self().await;
    let ns = crate::api::state_records::STATE_NS.to_string();
    Ok((home.clone(), KubeStore::new(home.client(), &ns), ns))
}

fn write_private(path: &str, bytes: &[u8], force: bool) -> Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true);
    if force {
        o.create(true).truncate(true);
    } else {
        o.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).with_context(|| {
        if force {
            format!("could not write {path}")
        } else {
            format!("could not create {path} (it may exist: use --force to replace it)")
        }
    })?;
    f.write_all(bytes)?;
    Ok(())
}

async fn backup(output: &str, include_secrets: bool, env: Option<&str>, force: bool) -> Result<()> {
    let pass = if include_secrets || env.is_some() {
        Some(sb::passphrase_from(env, true)?)
    } else {
        None
    };
    let (client, store, ns) = connect().await?;
    let bundle = sb::export(
        &store,
        &ns,
        include_secrets,
        pass.as_deref(),
        chrono::Utc::now(),
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    write_private(output, &serde_json::to_vec_pretty(&bundle)?, force)?;
    let m = &bundle.manifest;
    println!(
        "Wrote {} objects to {output}{}.",
        m.objects.len(),
        if m.encrypted {
            " (encrypted)"
        } else {
            " (not encrypted, no Secrets)"
        }
    );
    crate::api::handlers::state_backup::audit_export(&client, &ns, &super::state_cli::actor(), m)
        .await;
    Ok(())
}

fn read_bundle(file: &str) -> Result<Bundle> {
    let raw = std::fs::read(file).with_context(|| format!("could not read {file}"))?;
    serde_json::from_slice(&raw).with_context(|| format!("{file} is not a Veyron state backup"))
}

async fn restore(
    file: &str,
    preview_only: bool,
    hash: Option<String>,
    confirm: bool,
    overwrite: bool,
    env: Option<&str>,
    format: &str,
) -> Result<()> {
    if !preview_only && !(confirm && hash.is_some()) {
        bail!(
            "state-restore changes the cluster: run with --preview first, then pass its hash with --preview-hash H --confirm"
        );
    }
    let bundle = read_bundle(file)?;
    let pass = if bundle.manifest.encrypted {
        Some(sb::passphrase_from(env, false)?)
    } else {
        None
    };
    let (client, store, ns) = connect().await?;
    if preview_only {
        let objects = sb::open(&bundle, pass.as_deref()).map_err(|e| anyhow::anyhow!("{e}"))?;
        let (pv, _) = sb::preview(&store, &bundle, &objects, overwrite)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        if format == "json" {
            println!("{}", serde_json::to_string_pretty(&pv)?);
            return Ok(());
        }
        let mut t = CliTable::new(vec!["KIND", "NAME", "ACTION", "WHY"]);
        for i in &pv.items {
            let action = if i.added > 0 {
                format!("{} (+{})", i.action, i.added)
            } else {
                i.action.clone()
            };
            t.add_row(vec![
                i.kind.clone(),
                i.name.clone(),
                action,
                i.reason.clone(),
            ]);
        }
        t.print();
        let c = &pv.counts;
        println!(
            "{} create, {} update, {} merge, {} unchanged, {} skipped. Bundle taken {} by Veyron {}{}.",
            c.create,
            c.update,
            c.merge,
            c.unchanged,
            c.skipped,
            pv.created_at,
            pv.veyron_version,
            if pv.encrypted { ", encrypted" } else { "" }
        );
        println!("preview_hash: {}", pv.preview_hash);
        println!(
            "To restore: veyron state-restore {file} --preview-hash {} --confirm{}",
            pv.preview_hash,
            if overwrite { " --overwrite" } else { "" }
        );
        return Ok(());
    }
    let out = sb::restore(
        &store,
        &bundle,
        pass.as_deref(),
        overwrite,
        hash.as_deref().unwrap_or(""),
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    crate::api::handlers::state_backup::audit_restore(
        &client,
        &ns,
        &super::state_cli::actor(),
        &out,
    )
    .await;
    if format == "json" {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!(
            "Restored: {} created, {} updated, {} merged, {} unchanged, {} skipped, {} failed.",
            out.created, out.updated, out.merged, out.unchanged, out.skipped, out.failed
        );
        for f in &out.failures {
            println!("  failed: {f}");
        }
    }
    if out.failed > 0 {
        bail!("{} objects could not be written", out.failed);
    }
    Ok(())
}
