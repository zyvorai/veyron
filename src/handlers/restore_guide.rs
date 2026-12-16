// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of guided restore. It runs the same code as the API against the same ConfigMaps, so a
//! restore started here is followed by veyron-api and shown in the console. Not verified on
//! hardware: see `api::handlers::guided_restore_core`.

use anyhow::{Context, Result, bail};

use crate::api::handlers::guided_restore::{CmStore, KubeEngine};
use crate::api::handlers::guided_restore_core::{
    self as core, Options, Preview, RestoreError, RestoreRequest, Run, RunStore, Source, Target,
};
use crate::cli::restore_guide::{RestoreGuideCommands, RestoreSelect};
use crate::output::table::CliTable;

pub fn request(s: &RestoreSelect, preview_hash: Option<String>) -> RestoreRequest {
    let (kind, name) = match (&s.backup, &s.snapshot) {
        (Some(b), _) => ("backup", b.clone()),
        (None, Some(n)) => ("snapshot", n.clone()),
        (None, None) => ("", String::new()),
    };
    RestoreRequest {
        source: Source {
            kind: kind.into(),
            name,
            namespace: Some(s.source_namespace.clone()),
        },
        target: Target {
            name: s.target.clone(),
            namespace: s.target_namespace.clone(),
        },
        options: Options {
            start: s.start,
            warn_age_days: s.warn_age_days,
        },
        preview_hash,
    }
}

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(v)?)),
        "yaml" => Ok(Some(serde_yml::to_string(v)?.trim_end().to_string())),
        _ => Ok(None),
    }
}

/// A blocked or changed restore prints the fresh preview, then fails.
fn explain(e: RestoreError) -> anyhow::Error {
    match &e {
        RestoreError::Blocked(p) | RestoreError::Changed(p) => {
            print_preview(p);
            anyhow::anyhow!("{e}")
        }
        _ => anyhow::anyhow!("{e}"),
    }
}

pub fn print_preview(p: &Preview) {
    println!(
        "Restore {} '{}' ({}) into NEW Machine {}/{}",
        p.source.kind,
        p.source.name,
        p.source
            .status
            .clone()
            .unwrap_or_else(|| "not found".into()),
        p.target_namespace,
        p.target_name
    );
    if !p.will_create.is_empty() {
        let mut t = CliTable::new(vec!["CREATES", "NAME", "DETAIL"]);
        for i in &p.will_create {
            t.add_row(vec![i.kind.clone(), i.name.clone(), i.detail.clone()]);
        }
        t.print();
    }
    for i in &p.already_exists {
        println!("EXISTS   {} {}/{}", i.kind, i.namespace, i.name);
    }
    for b in &p.blockers {
        println!("BLOCKER  {}: {}", b.code, b.message);
    }
    for w in &p.warnings {
        println!("WARNING  {}: {}", w.code, w.message);
    }
    println!(
        "{}",
        if p.ok {
            "No blockers. The restore can start."
        } else {
            "Blocked: fix the blockers above (a taken name needs a new --target) and preview again."
        }
    );
    println!("preview_hash: {}", p.preview_hash);
    println!("NOTE: {}", p.note);
}

pub fn print_run(r: &Run) {
    println!(
        "{}  {:?}  phase {}  {} '{}' -> {}/{}  by {}  started {}{}",
        r.id,
        r.status,
        r.phase,
        r.kind,
        r.source_name,
        r.target_namespace,
        r.target_name,
        r.requested_by,
        r.created_at,
        if r.abort_requested {
            "  (abort requested)"
        } else {
            ""
        }
    );
    let mut t = CliTable::new(vec!["PHASE", "STATE", "STARTED", "ENDED", "MESSAGE"]);
    for p in &r.phases {
        t.add_row(vec![
            p.name.clone(),
            p.state.clone(),
            p.started_at.clone(),
            p.finished_at.clone().unwrap_or_else(|| "-".into()),
            p.message.clone().unwrap_or_default(),
        ]);
    }
    t.print();
    if let Some(m) = &r.message {
        println!("{m}");
    }
    println!("NOTE: {}", r.note);
}

pub async fn run(cmd: RestoreGuideCommands, namespace: &str) -> Result<()> {
    if namespace == "all" {
        bail!(
            "guided restore needs one namespace for its records; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    let kube = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?;
    let store = CmStore::new(kube.client(), namespace);
    let engine = KubeEngine::new(kube, namespace);
    let now = chrono::Utc::now();
    match cmd {
        RestoreGuideCommands::RestorePreview { select, output } => {
            let p = core::make_preview(&engine, &store, &request(&select, None), "default", now)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            match render(&p, &output)? {
                Some(t) => println!("{t}"),
                None => print_preview(&p),
            }
        }
        RestoreGuideCommands::RestoreStart {
            select,
            preview_hash,
            output,
        } => {
            let by = std::env::var("USER").unwrap_or_else(|_| "cli".into());
            let req = request(&select, Some(preview_hash));
            let r = core::start(&engine, &store, &req, "default", &format!("cli:{by}"), now)
                .await
                .map_err(explain)?;
            // Create the Kairon objects now; veyron-api follows the run from here.
            let r = core::advance(&engine, &store, &r.id, now)
                .await
                .unwrap_or(r);
            match render(&r, &output)? {
                Some(t) => println!("{t}"),
                None => {
                    print_run(&r);
                    println!(
                        "veyron-api follows this restore; check it with: veyron --namespace {namespace} restore-status {}",
                        r.id
                    );
                }
            }
        }
        RestoreGuideCommands::RestoreStatus { id, output } => match id {
            Some(id) => {
                let r = store.get(&id).await.map_err(|e| anyhow::anyhow!("{e}"))?;
                match render(&r, &output)? {
                    Some(t) => println!("{t}"),
                    None => print_run(&r),
                }
            }
            None => {
                let all = store.list().await.map_err(|e| anyhow::anyhow!("{e}"))?;
                if let Some(t) = render(&all, &output)? {
                    println!("{t}");
                } else if all.is_empty() {
                    println!(
                        "No guided restores in '{namespace}'. Start with: veyron restore-preview"
                    );
                } else {
                    let mut t = CliTable::new(vec![
                        "ID",
                        "STATUS",
                        "PHASE",
                        "SOURCE",
                        "NEW MACHINE",
                        "STARTED",
                        "BY",
                    ]);
                    for r in &all {
                        t.add_row(vec![
                            r.id.clone(),
                            format!("{:?}", r.status),
                            r.phase.clone(),
                            format!("{} {}", r.kind, r.source_name),
                            format!("{}/{}", r.target_namespace, r.target_name),
                            r.created_at.clone(),
                            r.requested_by.clone(),
                        ]);
                    }
                    t.print();
                }
            }
        },
        RestoreGuideCommands::RestoreAbort { id } => {
            let by = std::env::var("USER").unwrap_or_else(|_| "cli".into());
            let r = core::abort(&engine, &store, &id, &format!("cli:{by}"), now)
                .await
                .map_err(explain)?;
            print_run(&r);
            println!("{}", r.abort_note);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Commands};
    use clap::Parser;

    #[test]
    fn preview_and_start_parse_into_one_request() {
        let cli = Cli::try_parse_from([
            "veyron",
            "restore-start",
            "--backup",
            "b1",
            "--target",
            "web-copy",
            "--start",
            "--preview-hash",
            "abc",
        ])
        .unwrap();
        let Commands::RestoreGuide(RestoreGuideCommands::RestoreStart {
            select,
            preview_hash,
            ..
        }) = *cli.command
        else {
            panic!("not restore-start");
        };
        let req = request(&select, Some(preview_hash));
        assert_eq!(req.source.kind, "backup");
        assert_eq!(req.source.name, "b1");
        assert_eq!(req.source.namespace.as_deref(), Some("default"));
        assert_eq!(req.target.name, "web-copy");
        assert!(req.options.start);
        assert_eq!(req.preview_hash.as_deref(), Some("abc"));
    }

    #[test]
    fn a_source_and_a_hash_are_required() {
        assert!(Cli::try_parse_from(["veyron", "restore-preview", "--target", "t"]).is_err());
        assert!(
            Cli::try_parse_from([
                "veyron",
                "restore-preview",
                "--backup",
                "b",
                "--snapshot",
                "s",
                "--target",
                "t"
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "veyron",
                "restore-start",
                "--snapshot",
                "s",
                "--target",
                "t"
            ])
            .is_err()
        );
        let cli = Cli::try_parse_from([
            "veyron",
            "restore-preview",
            "--snapshot",
            "s",
            "--target",
            "t",
        ])
        .unwrap();
        let Commands::RestoreGuide(RestoreGuideCommands::RestorePreview { select, .. }) =
            *cli.command
        else {
            panic!()
        };
        assert_eq!(request(&select, None).source.kind, "snapshot");
    }
}
