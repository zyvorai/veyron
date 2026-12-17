// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! CLI side of multi-hypervisor discovery. It calls the same service as the API, against the same
//! cluster objects, so a source made here is the one the console shows.

use anyhow::{Context, Result, bail};

use crate::api::handlers::import_lifecycle::KubeStore;
use crate::api::handlers::import_mappings::KubeMappingStore;
use crate::cli::discovery::DiscoveryCommands as C;
use crate::discovery::jobs::{self, JobStore, KubeJobs};
use crate::discovery::model::SourceInput;
use crate::discovery::plan::{ExportRef, PlanOptions};
use crate::discovery::service::{self, ExecRequest, HttpsConnector, PlanRequest};
use crate::discovery::store::{KubeSources, SourceStore};

fn render<T: serde::Serialize>(v: &T, output: &str) -> Result<()> {
    match output {
        "yaml" => println!("{}", serde_yml::to_string(v)?.trim_end()),
        _ => println!("{}", serde_json::to_string_pretty(v)?),
    }
    Ok(())
}

fn opts(
    ns: String,
    prefix: String,
    select: Vec<String>,
    mapping: Option<String>,
    concurrency: usize,
    boot_only: bool,
) -> PlanOptions {
    PlanOptions {
        namespace: ns,
        name_prefix: prefix,
        select,
        mapping,
        concurrency,
        allow_boot_disk_only: boot_only,
        ..Default::default()
    }
}

pub async fn run(cmd: C, namespace: &str) -> Result<()> {
    if namespace == "all" {
        bail!(
            "discovery commands need one namespace; pass --namespace <ns> (the namespace veyron-api runs in)"
        );
    }
    let client = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?
        .client();
    let store = KubeSources {
        client: client.clone(),
        namespace: namespace.to_string(),
    };
    let now = chrono::Utc::now().to_rfc3339();
    let who = "cli";
    eprintln!("note: {}", crate::discovery::VERIFIED_NOTE);
    match cmd {
        C::DiscoverySourceList { output } => {
            let v = service::list(&store).await?;
            if output == "table" {
                println!(
                    "{:<20} {:<9} {:<10} {:<10} URL",
                    "NAME", "KIND", "TLS", "LAST-TEST"
                );
                for s in &v {
                    let t = match s.last_test_ok {
                        Some(true) => "ok",
                        Some(false) => "failed",
                        None => "-",
                    };
                    println!(
                        "{:<20} {:<9} {:<10} {:<10} {}",
                        s.name, s.kind, s.tls, t, s.url
                    );
                    for w in &s.warnings {
                        println!("  warning: {w}");
                    }
                }
                Ok(())
            } else {
                render(&v, &output)
            }
        }
        C::DiscoverySourceAdd {
            name,
            kind,
            url,
            username,
            password,
            token_id,
            token_secret,
            ca_file,
            insecure_skip_tls_verify,
            allow_private,
        } => {
            let ca_pem = ca_file
                .map(|p| std::fs::read_to_string(&p).with_context(|| format!("read {p}")))
                .transpose()?;
            let input = SourceInput {
                name,
                kind,
                url,
                ca_pem,
                insecure_skip_tls_verify,
                allow_private,
                username,
                password,
                token_id,
                token_secret,
            };
            let v = service::register(&store, input, who, &now).await?;
            println!("Source '{}' registered (tls: {})", v.name, v.tls);
            for w in &v.warnings {
                println!("warning: {w}");
            }
            Ok(())
        }
        C::DiscoverySourceDelete { name, yes } => {
            if !yes {
                bail!("deleting source '{name}' removes its stored credentials; re-run with --yes");
            }
            store.delete(&name).await?;
            println!("Source '{name}' deleted");
            Ok(())
        }
        C::DiscoverySourceTest { name } => {
            let t = service::test_source(&store, &HttpsConnector, &name).await?;
            println!("{}: {}", if t.ok { "OK" } else { "FAILED" }, t.message);
            if !t.ok {
                bail!("source '{name}' test failed");
            }
            Ok(())
        }
        C::DiscoveryScan { source, output } => {
            let r = service::scan(&store, &HttpsConnector, &source, &now).await?;
            render(&r, &output)
        }
        C::DiscoveryPlan {
            source,
            target_namespace,
            name_prefix,
            select,
            mapping,
            concurrency,
            allow_boot_disk_only,
            output,
        } => {
            let req = PlanRequest {
                source,
                options: opts(
                    target_namespace,
                    name_prefix,
                    select,
                    mapping,
                    concurrency,
                    allow_boot_disk_only,
                ),
            };
            let p = service::make_plan(&store, &HttpsConnector, &req).await?;
            render(&p, &output)
        }
        C::DiscoveryMigrate {
            source,
            target_namespace,
            name_prefix,
            select,
            mapping,
            concurrency,
            allow_boot_disk_only,
            exports_file,
            plan_hash,
            run,
            confirm,
        } => {
            let exports: std::collections::BTreeMap<String, ExportRef> = match exports_file {
                Some(p) => serde_json::from_str(
                    &std::fs::read_to_string(&p).with_context(|| format!("read {p}"))?,
                )
                .with_context(|| format!("parse {p}"))?,
                None => Default::default(),
            };
            let machines = KubeStore {
                client: client.clone(),
            };
            let mappings = KubeMappingStore {
                client: client.clone(),
                namespace: namespace.to_string(),
            };
            let req = ExecRequest {
                source,
                options: opts(
                    target_namespace,
                    name_prefix,
                    select,
                    mapping,
                    concurrency,
                    allow_boot_disk_only,
                ),
                plan_hash,
                dry_run: !run,
                confirm,
                exports,
            };
            if !run {
                return match service::execute(&store, &HttpsConnector, &machines, &mappings, req)
                    .await
                {
                    Ok(o) => render(&o, "json"),
                    Err(e) => fail(e),
                };
            }
            let jobs_store = KubeJobs {
                client: client.clone(),
                namespace: namespace.to_string(),
            };
            let source_name = req.source.clone();
            let rec = match service::start_migrate(
                &store,
                &HttpsConnector,
                &machines,
                &mappings,
                &jobs_store,
                req,
                who,
                jobs::RUNNER_CLI,
                &now,
            )
            .await
            {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            audit(
                &client,
                namespace,
                "discovery.migrate.start",
                &source_name,
                &format!("job {} (cli): {} VMs", rec.id, rec.vms.len()),
            )
            .await;
            eprintln!(
                "job {} started; abort from another terminal with: veyron discovery-migrate-abort {}",
                rec.id, rec.id
            );
            foreground(&client, namespace, &jobs_store, &rec.id).await
        }
        C::DiscoveryMigrateStatus { id, output } => {
            let jobs_store = KubeJobs {
                client: client.clone(),
                namespace: namespace.to_string(),
            };
            match id {
                Some(id) => render(&jobs_store.get(&id).await?.view(), &output),
                None => {
                    let all: Vec<_> = jobs_store.list().await?.iter().map(|j| j.view()).collect();
                    render(&all, &output)
                }
            }
        }
        C::DiscoveryMigrateAbort { id } => {
            let jobs_store = KubeJobs {
                client: client.clone(),
                namespace: namespace.to_string(),
            };
            let r = jobs::abort(&jobs_store, &id).await?;
            audit(
                &client,
                namespace,
                "discovery.migrate.abort",
                &r.source,
                &format!("job {id}"),
            )
            .await;
            println!(
                "abort requested for {id}: it stops before its next VM; machines already created are kept"
            );
            Ok(())
        }
        C::DiscoveryMigrateResume { id } => {
            let jobs_store = KubeJobs {
                client: client.clone(),
                namespace: namespace.to_string(),
            };
            let rec = jobs_store.get(&id).await?;
            store.get(&rec.source).await?;
            let rec = jobs::resume(&jobs_store, &id, &now).await?;
            // This process is the runner now, so an API restart must not judge the job.
            let mut mine = rec.clone();
            mine.runner = jobs::RUNNER_CLI.into();
            jobs_store.save(&mine).await?;
            audit(
                &client,
                namespace,
                "discovery.migrate.resume",
                &rec.source,
                &format!("job {id} (cli)"),
            )
            .await;
            foreground(&client, namespace, &jobs_store, &id).await
        }
    }
}

fn fail(e: service::SvcError) -> Result<()> {
    let (_, body) = crate::api::handlers::discovery::failure(e);
    bail!("{}", serde_json::to_string_pretty(&body)?)
}

async fn audit(client: &kube::Client, ns: &str, action: &str, target: &str, detail: &str) {
    crate::discovery::audit::emit(
        client,
        ns,
        crate::discovery::audit::event("cli", action, target, "success", "medium", detail),
    )
    .await;
}

/// Run the job in this process. Ctrl-C leaves it `interrupted` so it can be resumed.
async fn foreground(client: &kube::Client, ns: &str, store: &KubeJobs, id: &str) -> Result<()> {
    let run = crate::api::handlers::discovery::run_job_kube(
        client.clone(),
        ns.to_string(),
        id.to_string(),
        "cli",
    );
    tokio::select! {
        _ = run => {}
        _ = tokio::signal::ctrl_c() => {
            let _ = jobs::interrupt(store, id, &chrono::Utc::now().to_rfc3339()).await;
            eprintln!("interrupted: resume with veyron discovery-migrate-resume {id}");
        }
    }
    let rec = store.get(id).await?;
    render(&rec.view(), "json")?;
    if rec.state == jobs::FAILED {
        bail!("job {id} finished with failures");
    }
    Ok(())
}
