// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! # Veyron
//!
//! Craft VMs for KubeVirt with Rust power.
//!
//! Veyron provides a CLI and library for managing Kairon virtual machines (Machines on FluxVM)
//! on Kubernetes clusters. It handles VM configuration, template management,
//! snapshots, backups, monitoring, and more.
//!
//! ## Quick Start (Library Usage)
//!
//! ```
//! use veyron::{VMConfigBuilder, machine_from_config, to_yaml};
//!
//! // Build a VM configuration
//! let config = VMConfigBuilder::new("web-server")
//!     .namespace("production")
//!     .cpu(4, 1, 1)
//!     .memory("8Gi")
//!     .add_blank_disk("rootdisk", "40Gi", 1)
//!     .add_pod_network("eth0")
//!     .label("app", "nginx")
//!     .build();
//!
//! // Convert to a Kairon Machine manifest
//! let machine = machine_from_config(&config).unwrap();
//!
//! // Serialize to YAML
//! let yaml = to_yaml(&config).unwrap();
//! assert!(yaml.contains("web-server"));
//! ```

pub mod cli;
pub mod cloud_detect;
pub mod config;
pub mod copilot;
pub mod error_render;
pub mod kube;
pub mod network;
pub mod output;
pub mod preflight;
pub mod storage;
pub mod templates;
pub mod trial;
pub mod tui;
pub mod utils;

// Innovative features
pub mod api;
pub mod automation;
pub mod backup;
pub mod blueprints;
pub mod capacity;
pub mod catalog;
pub mod compliance;
pub mod compliance_fw;
pub mod content_library;
pub mod cost;
pub mod devexp;
pub mod discovery;
pub mod disk;
pub mod enterprise;
pub mod finops;
pub mod gitops;
pub mod handlers;
pub mod health;
pub mod migration;
pub mod monitoring;
pub mod multitenancy;
pub mod networking;
pub mod observability;
pub mod profiles;
pub mod security;
pub mod sla;
pub mod snapshots;
pub mod soc;
pub mod state_backup;
pub mod timeline;

// AI platform: tool registry, agent loop, proposals, MCP, sandboxes
#[cfg(feature = "web")]
pub mod ai;
#[cfg(feature = "web")]
pub mod mcp;
#[cfg(feature = "web")]
pub mod sandbox;

// Operator CRD types (veyron.io/v1alpha1)
pub mod operator_crds;

// Kairon VM platform CRDs (kairon.zyvor.dev)
pub mod kairon;

// Features ported from v9s
pub mod advanced_filter;
pub mod ai_troubleshoot;
pub mod apps;
pub mod audit_trail;
pub mod autoscaler;
pub mod cluster_health;
pub mod console_panel;
pub mod dependency_graph;
pub mod disk_conversion;
pub mod hypervisor;
pub mod macros;
pub mod multi_cluster;
pub mod nlp_search;
pub mod notifications;
pub mod placement;
pub mod recommendation;
pub mod search_history;
pub mod state_persistence;
pub mod topology;

// Convenience re-exports for public API
pub use config::{VMConfig, VMConfigBuilder};
pub use kairon::machine_from_config;
pub use output::{OutputFormat, format_output, to_json, to_yaml};
pub use utils::{
    VeyronError, format_bytes, generate_id, parse_cpu_nanocores, parse_memory_bytes,
    parse_memory_gib, percent_to_u8,
};

use anyhow::Result;
use cli::{Cli, Commands};
use config::AppConfig;

/// Main entry point for the library
/// Select the process-wide rustls crypto provider (aws-lc-rs). Both aws-lc-rs and ring are
/// compiled in (kube-client and jsonwebtoken bring ring), so rustls cannot pick one by
/// itself and any `ClientConfig::builder()` panics until a default is installed. Safe to call
/// any number of times; a default installed earlier wins.
pub fn install_crypto_provider() {
    #[cfg(feature = "web")]
    {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
}

pub async fn run(mut cli: Cli) -> Result<()> {
    // No-op unless built with --features trial (the standalone client tarball's
    // evaluation build) — see src/trial.rs. Runs before anything else so an expired
    // or missing trial license blocks every command, not just `api-serve`.
    trial::enforce_trial();

    // Disable colored output if --no-color, NO_COLOR is set, or stdout is not a TTY
    use std::io::IsTerminal;
    if cli.no_color || std::env::var_os("NO_COLOR").is_some() || !std::io::stdout().is_terminal() {
        colored::control::set_override(false);
    }

    // Load application config file. A file that was named, or that is there, must load: it may
    // name the kubeconfig, so going on with defaults could act on another cluster. The error is
    // held until the command is known.
    let loaded = match cli.config.as_deref() {
        // An empty $VEYRON_CONFIG means unset.
        Some("") if std::env::var_os("VEYRON_CONFIG").is_some_and(|v| v.is_empty()) => {
            AppConfig::load()
        }
        Some(path) => AppConfig::load_required(std::path::PathBuf::from(path)),
        None => AppConfig::load(),
    };
    let (app_config, config_error) = match loaded {
        Ok(c) => (c, None),
        Err(e) => (AppConfig::default(), Some(format!("{e:#}"))),
    };

    // Apply config file defaults where CLI didn't override.
    // We detect "not explicitly set" by checking against clap's default_value.
    // $KUBECONFIG is left to the kube layer; it still ranks above the config file.
    if let Some(ref kc) = cli.kubeconfig {
        crate::kube::set_kubeconfig_path(kc.clone());
    } else if std::env::var_os("KUBECONFIG").is_none_or(|v| v.is_empty()) {
        if let Some(ref kc) = app_config.kubeconfig {
            crate::kube::set_kubeconfig_path_from_config_file(kc.clone());
        }
    }
    // VEYRON_NAMESPACE wins when CLI still has clap default and VEYRON_NAMESPACE unset.
    if cli.namespace == "default" {
        if let Ok(ns) = std::env::var("VEYRON_NAMESPACE") {
            let ns = ns.trim().to_string();
            if !ns.is_empty() {
                cli.namespace = ns;
            }
        }
    }
    // Only apply config namespace if CLI still has the clap default
    if cli.namespace == "default" && app_config.namespace != "default" {
        cli.namespace = app_config.namespace.clone();
    }

    // Initialize logging based on config + CLI
    let log_level = if cli.verbose {
        log::LevelFilter::Debug
    } else {
        match app_config.logging.level.as_str() {
            "error" => log::LevelFilter::Error,
            "warn" => log::LevelFilter::Warn,
            "debug" => log::LevelFilter::Debug,
            "trace" => log::LevelFilter::Trace,
            _ => log::LevelFilter::Info,
        }
    };

    // A one-shot command prints its own result. The INFO lines (`[2026-.. INFO  veyron::handlers::vm]
    // Creating VM`) are for servers, so cap ordinary commands at WARN unless the user asked for more
    // with -v or RUST_LOG.
    let long_running = matches!(
        &*cli.command,
        Commands::ApiServe { .. } | Commands::Mcp { .. } | Commands::Tui { .. }
    );
    let log_level = if !cli.verbose
        && !long_running
        && std::env::var_os("RUST_LOG").is_none()
        && log_level == log::LevelFilter::Info
    {
        log::LevelFilter::Warn
    } else {
        log_level
    };

    let mut logger = env_logger::Builder::from_default_env();
    logger.filter_level(log_level);
    if quiet_kube_client_warnings(std::env::var("RUST_LOG").ok().as_deref()) {
        logger.filter_module("kube_client::client", log::LevelFilter::Error);
    }
    logger.try_init().ok();

    // Commands that report the error themselves, or are needed to repair the file, go on.
    if let Some(ref e) = config_error {
        if !matches!(
            &*cli.command,
            Commands::Doctor { .. }
                | Commands::Preflight { .. }
                | Commands::Completions { .. }
                | Commands::CommandList
                | Commands::ConfigInit { .. }
                | Commands::ConfigShow { path: true }
        ) {
            anyhow::bail!("{e}");
        }
    }

    // A kubeconfig the user named must work: stop before any command can act on another cluster.
    // `doctor` and `preflight` report it themselves; the others here never contact a cluster and
    // are needed to repair the setting.
    if !matches!(
        &*cli.command,
        Commands::Doctor { .. }
            | Commands::Preflight { .. }
            | Commands::Completions { .. }
            | Commands::CommandList
            | Commands::ConfigInit { .. }
            | Commands::ConfigShow { .. }
    ) {
        crate::kube::check_explicit_kubeconfig()?;
    }

    match *cli.command {
        // ========== CORE VM MANAGEMENT ==========
        Commands::Create {
            name,
            template,
            from_file,
            cpus,
            memory,
            disk_size,
            storage_class,
            container_disk,
            cloud_init,
            no_internet,
            gpu,
            backend,
            network,
            netns,
            image_path,
            dry_run,
            output,
        } => {
            let runtime = (backend.is_some() || network.is_some() || netns || image_path.is_some())
                .then_some(config::RuntimeConfig {
                    backend,
                    network,
                    netns,
                    image_path,
                });
            handlers::vm::handle_create(
                name,
                template,
                from_file,
                cpus,
                memory,
                disk_size,
                storage_class,
                container_disk,
                cloud_init,
                no_internet,
                gpu,
                runtime,
                dry_run,
                output,
                &cli.namespace,
            )
            .await?;
        }

        Commands::List {
            all_namespaces,
            output,
        } => {
            handlers::vm::handle_list(all_namespaces, output, &cli.namespace).await?;
        }

        Commands::Get { name, output } => {
            handlers::vm::handle_get(name, output, &cli.namespace).await?;
        }

        Commands::Delete { name, yes } => {
            handlers::vm::handle_delete(name, yes, &cli.namespace).await?;
        }

        Commands::EgressShow { vm, output } => {
            handlers::egress_cli::handle_egress_show(vm, output, &cli.namespace).await?;
        }

        Commands::EgressPresets { output } => {
            handlers::egress_cli::handle_egress_presets(output)?;
        }

        Commands::EgressApply {
            vm,
            preset,
            dry_run,
            yes,
        } => {
            handlers::egress_cli::handle_egress_apply(vm, preset, dry_run, yes, &cli.namespace)
                .await?;
        }

        Commands::EgressAdd {
            vm,
            cidr,
            port,
            proto,
            note,
            dry_run,
            yes,
        } => {
            handlers::egress_cli::handle_egress_add(
                vm,
                cidr,
                port,
                proto,
                note,
                dry_run,
                yes,
                &cli.namespace,
            )
            .await?;
        }

        Commands::Start { name } => {
            handlers::vm::handle_start(name, &cli.namespace).await?;
        }

        Commands::Stop { name } => {
            handlers::vm::handle_stop(name, &cli.namespace).await?;
        }

        Commands::Restart { name } => {
            handlers::vm::handle_restart(name, &cli.namespace).await?;
        }

        Commands::GuestReboot { name, yes } => {
            handlers::guest_cli::handle_guest_reboot(name, yes, &cli.namespace).await?;
        }
        Commands::GuestFilesystems { name, output } => {
            handlers::guest_cli::handle_guest_filesystems(name, output, &cli.namespace).await?;
        }
        Commands::GuestStatus { name, output } => {
            handlers::guest_cli::handle_guest_status(name, output, &cli.namespace).await?;
        }

        Commands::Pause { name } => {
            handlers::vm::handle_pause(name, &cli.namespace).await?;
        }

        Commands::Unpause { name } => {
            handlers::vm::handle_unpause(name, &cli.namespace).await?;
        }

        Commands::VolumeAdd {
            name,
            volume_name,
            pvc,
            dry_run,
        } => {
            handlers::vm::handle_volume_add(name, volume_name, pvc, dry_run, &cli.namespace)
                .await?;
        }

        Commands::VolumeRemove {
            name,
            volume_name,
            yes,
            dry_run,
        } => {
            handlers::vm::handle_volume_remove(name, volume_name, yes, dry_run, &cli.namespace)
                .await?;
        }

        Commands::Resize {
            name,
            cpus,
            memory,
            dry_run,
        } => {
            handlers::vm::handle_resize(name, cpus, memory, dry_run, &cli.namespace).await?;
        }
        Commands::Hotplug {
            name,
            cpus,
            memory,
            dry_run,
        } => {
            handlers::vm::handle_hotplug(name, cpus, memory, dry_run, &cli.namespace).await?;
        }
        Commands::RunStrategy {
            name,
            strategy,
            dry_run,
        } => {
            handlers::vm::handle_run_strategy(name, strategy, dry_run, &cli.namespace).await?;
        }
        Commands::Cordon { node } => {
            handlers::vm::handle_cordon(node, false).await?;
        }
        Commands::Uncordon { node } => {
            handlers::vm::handle_cordon(node, true).await?;
        }

        Commands::Ssh { name, user } => {
            handlers::vm::handle_ssh(name, user, &cli.namespace).await?;
        }

        Commands::Logs { name, follow, tail } => {
            handlers::vm::handle_logs(name, follow, tail, &cli.namespace).await?;
        }

        Commands::Generate {
            name,
            template,
            from_file,
            cpus,
            memory,
            disk_size,
            output,
            format,
            machine,
        } => {
            // Same agent download list `create` builds: ask the cluster for its NodePort.
            handlers::vm::learn_api_endpoint().await;
            handlers::vm::handle_generate(
                name,
                template,
                from_file,
                cpus,
                memory,
                disk_size,
                output,
                format,
                machine,
                &cli.namespace,
            )?;
        }

        Commands::Templates {
            by_family,
            source,
            output,
        } => {
            handlers::vm::handle_templates(by_family, source.as_deref(), output).await?;
        }

        Commands::Catalog { action } => match action {
            cli::CatalogAction::Export { output } => {
                handlers::catalog::handle_catalog_export(output)?;
            }
            cli::CatalogAction::Sync { namespace } => {
                handlers::catalog::handle_catalog_sync(namespace).await?;
            }
            cli::CatalogAction::List {
                templates,
                profiles,
            } => {
                handlers::catalog::handle_catalog_list(templates, profiles).await?;
            }
        },

        Commands::Template { name, output } => {
            handlers::vm::handle_template(name, output)?;
        }

        Commands::Validate { file } => {
            handlers::vm::handle_validate(file)?;
        }

        Commands::Status {
            name,
            watch,
            interval,
            output,
        } => {
            handlers::vm::handle_status(name, watch, interval, &cli.namespace, output).await?;
        }

        Commands::Clone {
            source,
            target,
            start,
        } => {
            handlers::vm::handle_clone(source, target, start, &cli.namespace).await?;
        }

        Commands::Resources {
            all_namespaces,
            sort_by,
            output,
        } => {
            handlers::vm::handle_resources(all_namespaces, sort_by, &cli.namespace, output).await?;
        }

        Commands::Export {
            name,
            output,
            machine,
        } => {
            handlers::vm::handle_export(name, output, machine, &cli.namespace).await?;
        }

        Commands::Wizard { name } => {
            handlers::vm::handle_wizard(name, &cli.namespace).await?;
        }

        Commands::Batch {
            file,
            namespace,
            dry_run,
            continue_on_error,
        } => {
            handlers::vm::handle_batch(file, namespace, dry_run, continue_on_error, &cli.namespace)
                .await?;
        }

        // ========== INNOVATIVE FEATURES ==========
        Commands::Profiles { details, output } => {
            handlers::content_library::profiles(details, output, &cli.namespace).await?;
        }

        Commands::Profile { name, output } => {
            handlers::content_library::profile_show(name, output, &cli.namespace).await?;
        }

        Commands::ProfileCreate {
            name,
            cpus,
            sockets,
            threads,
            memory,
            disk_size,
            description,
            use_cases,
            recommended_os,
            from_file,
        } => {
            handlers::content_library::profile_create(
                name,
                cpus,
                sockets,
                threads,
                memory,
                disk_size,
                description,
                use_cases,
                recommended_os,
                from_file,
                &cli.namespace,
            )
            .await?;
        }

        Commands::ProfileEdit {
            name,
            cpus,
            sockets,
            threads,
            memory,
            disk_size,
            description,
            use_cases,
            recommended_os,
        } => {
            handlers::content_library::profile_edit(
                name,
                cpus,
                sockets,
                threads,
                memory,
                disk_size,
                description,
                use_cases,
                recommended_os,
                &cli.namespace,
            )
            .await?;
        }

        Commands::ProfileDelete { name, yes } => {
            handlers::content_library::profile_delete(name, yes, &cli.namespace).await?;
        }

        Commands::Blueprints { tag, details } => {
            handlers::content_library::blueprints(tag, details, &cli.namespace).await?;
        }

        Commands::Blueprint { name, output } => {
            handlers::content_library::blueprint_show(name, output, &cli.namespace).await?;
        }

        Commands::Deploy {
            blueprint,
            prefix,
            start,
            dry_run: _,
            apply,
            plan_hash,
            confirm,
            vm_namespace,
        } => {
            handlers::content_library::deploy(
                blueprint,
                prefix,
                start,
                apply,
                plan_hash,
                confirm,
                &cli.namespace,
                &vm_namespace,
            )
            .await?;
        }

        Commands::BlueprintCreate {
            name,
            from_file,
            description,
        } => {
            handlers::content_library::blueprint_create(
                name,
                from_file,
                description,
                &cli.namespace,
            )
            .await?;
        }

        Commands::BlueprintEdit {
            name,
            description,
            from_file,
        } => {
            handlers::content_library::blueprint_edit(name, description, from_file, &cli.namespace)
                .await?;
        }

        Commands::BlueprintDelete { name, yes } => {
            handlers::content_library::blueprint_delete(name, yes, &cli.namespace).await?;
        }

        Commands::BlueprintValidate { file, detailed } => {
            handlers::content_library::blueprint_validate(file, detailed, &cli.namespace).await?;
        }

        Commands::Health {
            target,
            detailed,
            output,
        } => {
            handlers::profiles::handle_health(target, detailed, cli.namespace.clone(), output)
                .await?;
        }

        Commands::Recommend {
            workload,
            alternatives,
        } => {
            handlers::profiles::handle_recommend(workload, alternatives)?;
        }

        // ========== VM SNAPSHOTS & BACKUP ==========
        Commands::SnapshotCreate {
            vm,
            name,
            description,
        } => handlers::infra::handle_snapshot_create(vm, name, description, &cli.namespace).await?,

        Commands::SnapshotList {
            vm,
            all_namespaces,
            output,
        } => {
            handlers::infra::handle_snapshot_list(vm, all_namespaces, output, &cli.namespace)
                .await?
        }

        Commands::SnapshotGet { name, output } => {
            handlers::infra::handle_snapshot_get(name, output, &cli.namespace).await?
        }

        Commands::SnapshotDelete { name, yes } => {
            handlers::infra::handle_snapshot_delete(name, yes, &cli.namespace).await?
        }

        Commands::SnapshotRestore {
            snapshot,
            target,
            in_place,
            start,
            yes,
            dry_run,
        } => {
            handlers::infra::handle_snapshot_restore(
                snapshot,
                target,
                in_place,
                start,
                yes,
                dry_run,
                &cli.namespace,
            )
            .await?
        }

        // ========== PERFORMANCE MONITORING ==========
        Commands::MonitorLive { vm, interval } => {
            handlers::infra::handle_monitor_live(vm, interval, &cli.namespace).await?
        }

        Commands::MonitorStats { vm, output } => {
            handlers::infra::handle_monitor_stats(vm, output, &cli.namespace).await?
        }

        Commands::MonitorCompare { vms, output } => {
            handlers::infra::handle_monitor_compare(vms, output, &cli.namespace).await?
        }

        Commands::MonitorTop {
            all_namespaces,
            sort_by,
            limit,
            output,
        } => {
            handlers::infra::handle_monitor_top(
                all_namespaces,
                sort_by,
                limit,
                output,
                &cli.namespace,
            )
            .await?
        }

        // ========== DISK MANAGEMENT ==========
        Commands::DiskExpand {
            vm,
            disk,
            size,
            pvc,
            dry_run,
            yes,
        } => {
            handlers::infra::handle_disk_expand(vm, disk, size, pvc, dry_run, yes, &cli.namespace)
                .await?
        }

        Commands::DiskHealth {
            vm,
            detailed,
            output,
        } => handlers::infra::handle_disk_health(vm, detailed, output, &cli.namespace).await?,

        Commands::DiskScript {
            filesystem,
            device,
            vg,
            lv,
            partition,
            output,
            dry_run,
        } => handlers::infra::handle_disk_script(
            filesystem, device, vg, lv, partition, output, dry_run,
        )?,

        Commands::DiskUsage {
            vm,
            sort_by,
            output,
        } => handlers::infra::handle_disk_usage(vm, sort_by, output, &cli.namespace).await?,

        // ========== NETWORK MANAGEMENT ==========
        Commands::NetworkList { vm, output } => {
            handlers::infra::handle_network_list(vm, output, &cli.namespace).await?
        }

        Commands::NetworkGet {
            vm,
            interface,
            output,
        } => handlers::infra::handle_network_get(vm, interface, output, &cli.namespace).await?,

        Commands::NetworkBandwidth { vm } => {
            handlers::infra::handle_network_bandwidth(vm, &cli.namespace).await?
        }

        Commands::NetworkTraffic { vm } => {
            handlers::infra::handle_network_traffic(vm, &cli.namespace).await?
        }

        Commands::NetworkPolicies {
            all_namespaces,
            output,
        } => {
            handlers::infra::handle_network_policies(all_namespaces, output, &cli.namespace).await?
        }

        Commands::NetworkPolicy { name } => handlers::infra::handle_network_policy(name)?,

        Commands::Migrate {
            vm,
            target_node,
            migration_type,
            plan,
            yes,
        } => {
            handlers::backup::handle_migrate(
                vm,
                target_node,
                migration_type,
                plan,
                yes,
                &cli.namespace,
            )
            .await?;
        }

        Commands::MigrationStatus {
            vm,
            watch,
            interval,
        } => {
            handlers::backup::handle_migration_status(vm, watch, interval, &cli.namespace).await?;
        }

        Commands::MigrationList {
            all_namespaces,
            state,
            output,
        } => {
            handlers::backup::handle_migration_list(all_namespaces, state, output, &cli.namespace)
                .await?;
        }

        Commands::MachinesetList {
            all_namespaces,
            output,
        } => {
            handlers::machine_sets::handle_machineset_list(all_namespaces, output, &cli.namespace)
                .await?;
        }

        Commands::MachinesetGet { name, output } => {
            handlers::machine_sets::handle_machineset_get(name, output, &cli.namespace).await?;
        }

        Commands::MachinesetScale {
            name,
            replicas,
            yes,
            dry_run,
            output,
        } => {
            handlers::machine_sets::handle_machineset_scale(
                name,
                replicas,
                yes,
                dry_run,
                output,
                &cli.namespace,
            )
            .await?;
        }

        Commands::EvacuateNode {
            node,
            reason,
            max_parallel,
            timeout,
            force,
            plan,
            yes,
        } => {
            handlers::backup::handle_evacuate_node(
                node,
                reason,
                max_parallel,
                timeout,
                force,
                plan,
                yes,
            )
            .await?;
        }

        Commands::EvacuationStatus { node, watch } => {
            handlers::backup::handle_evacuation_status(node, watch).await?;
        }

        Commands::BackupCreate { vm, name } => {
            handlers::backup::handle_backup_create(vm, name, &cli.namespace).await?;
        }

        Commands::BackupList { vm, output } => {
            handlers::backup::handle_backup_list(vm, output, &cli.namespace).await?;
        }

        Commands::BackupGet { name, output } => {
            handlers::backup::handle_backup_get(name, output, &cli.namespace).await?;
        }

        Commands::BackupDelete { name, yes } => {
            handlers::backup::handle_backup_delete(name, yes, &cli.namespace).await?;
        }

        Commands::BackupRestore {
            backup,
            target,
            start,
            yes,
            dry_run,
        } => {
            handlers::backup::handle_backup_restore(
                backup,
                target,
                start,
                yes,
                dry_run,
                &cli.namespace,
            )
            .await?;
        }

        Commands::BackupVerify { name } => {
            handlers::backup::handle_backup_verify(name, &cli.namespace).await?;
        }

        Commands::BackupSchedules { output } => {
            handlers::backup::handle_backup_schedules(output, &cli.namespace).await?;
        }

        Commands::BackupScheduleCreate {
            name,
            schedule,
            vm,
            full_every,
            keep_hourly,
            keep_daily,
            keep_monthly,
            s3_endpoint,
            s3_bucket,
            s3_region,
            s3_prefix,
            credentials_secret,
            encryption_key_secret,
        } => {
            handlers::backup::handle_backup_schedule_create(
                handlers::backup::ScheduleArgs {
                    name,
                    schedule,
                    vm,
                    full_every,
                    keep_hourly,
                    keep_daily,
                    keep_monthly,
                    s3_endpoint,
                    s3_bucket,
                    s3_region,
                    s3_prefix,
                    credentials_secret,
                    encryption_key_secret,
                },
                &cli.namespace,
            )
            .await?;
        }

        Commands::RecoveryPlan { name, output } => {
            handlers::backup::handle_recovery_plan(name, output, &cli.namespace).await?;
        }

        Commands::RecoveryExecute { plan, dry_run, yes } => {
            handlers::backup::handle_recovery_execute(plan, dry_run, yes, &cli.namespace).await?;
        }

        // ========== SECURITY & COMPLIANCE ==========
        Commands::SecurityScan {
            vm,
            scan_type,
            containers,
            output,
        } => {
            handlers::security::handle_security_scan(
                vm,
                scan_type,
                containers,
                output,
                &cli.namespace,
            )
            .await?;
        }

        Commands::SecurityAssess { vm, output } => {
            handlers::security::handle_security_assess(vm, output, &cli.namespace).await?;
        }

        Commands::SecurityHarden {
            vm,
            profile,
            output,
        } => {
            handlers::security::handle_security_harden(vm, profile, output, &cli.namespace)?;
        }

        Commands::SecurityProfiles { details, output } => {
            handlers::security::handle_security_profiles(details, output)?;
        }

        Commands::ComplianceCheck {
            vm,
            framework,
            output,
        } => {
            handlers::security::handle_compliance_check(vm, framework, output, &cli.namespace)
                .await?;
        }

        Commands::AuditList {
            vm,
            event_type,
            severity,
            security_only,
            output,
        } => {
            handlers::security::handle_audit_list(
                vm,
                event_type,
                severity,
                security_only,
                output,
                &cli.namespace,
            )?;
        }

        Commands::AuditGet { log_id, output } => {
            handlers::security::handle_audit_get(log_id, output, &cli.namespace)?;
        }

        Commands::AuditStats { vm, period, output } => {
            handlers::security::handle_audit_stats(vm, period, output, &cli.namespace)?;
        }

        // ========== COST MANAGEMENT & OPTIMIZATION ==========
        Commands::CostAnalyze { vm, period, output } => {
            handlers::cost::handle_cost_analyze(vm, period, output, &cli.namespace).await?
        }

        Commands::CostSummary {
            namespace,
            period,
            group_by,
            output,
        } => handlers::cost::handle_cost_summary(namespace, period, group_by, output).await?,

        Commands::CostReport {
            report_type,
            format,
            file,
            output,
        } => {
            let file = match (file, output) {
                (Some(f), _) => Some(f),
                (None, Some(o)) => {
                    eprintln!("note: -o/--output on cost-report is deprecated, use --file");
                    Some(o)
                }
                (None, None) => None,
            };
            handlers::cost::handle_cost_report(report_type, format, file).await?
        }

        Commands::BudgetList { output } => handlers::finops_cli::handle_budget_list(output).await?,

        Commands::BudgetCreate {
            name,
            amount,
            period,
            scope,
            alert_threshold,
        } => {
            handlers::finops_cli::handle_budget_create(name, amount, period, scope, alert_threshold)
                .await?
        }

        Commands::BudgetStatus { name, output } => {
            handlers::finops_cli::handle_budget_status(name, output).await?
        }

        Commands::BudgetDelete { name, yes } => {
            handlers::finops_cli::handle_budget_delete(name, yes).await?
        }

        Commands::BudgetEvaluate { output } => {
            handlers::finops_cli::handle_budget_evaluate(output).await?
        }

        Commands::Chargeback {
            group_by,
            namespace,
            output,
        } => handlers::finops_cli::handle_chargeback(group_by, namespace, output).await?,

        Commands::CostOptimize {
            vm,
            high_priority_only,
            window_hours,
            output,
        } => {
            handlers::finops_cli::handle_cost_optimize(vm, high_priority_only, window_hours, output)
                .await?
        }

        Commands::CostWaste {
            waste_type,
            min_waste,
            window_hours,
            output,
        } => {
            handlers::finops_cli::handle_cost_waste(waste_type, min_waste, window_hours, output)
                .await?
        }

        Commands::CostForecast {
            budget,
            period,
            output,
        } => handlers::cost::handle_cost_forecast(budget, period, output).await?,

        // ========== AUTOMATION & ORCHESTRATION ==========
        Commands::AutomationList {
            enabled_only,
            output,
        } => handlers::state_cli::handle_automation_list(enabled_only, output).await?,
        Commands::AutomationCreate {
            name,
            description,
            trigger,
            cron,
            event_type,
            enable,
        } => {
            handlers::state_cli::handle_automation_create(
                name,
                description,
                trigger,
                cron,
                event_type,
                enable,
            )
            .await?
        }
        Commands::AutomationGet { rule, output } => {
            handlers::state_cli::handle_automation_get(rule, output).await?
        }
        Commands::AutomationRun { rule } => {
            handlers::state_cli::handle_automation_run(rule).await?
        }
        Commands::AutomationDelete { rule, yes } => {
            handlers::state_cli::handle_automation_delete(rule, yes).await?
        }
        Commands::WorkflowList { output } => {
            handlers::state_cli::handle_workflow_list(output).await?
        }
        Commands::WorkflowCreate {
            name,
            description,
            template,
        } => handlers::state_cli::handle_workflow_create(name, description, template).await?,
        Commands::WorkflowGet { workflow, output } => {
            handlers::state_cli::handle_workflow_get(workflow, output).await?
        }
        Commands::WorkflowRun { workflow } => {
            handlers::state_cli::handle_workflow_run(workflow).await?
        }
        Commands::WorkflowDelete { workflow, yes } => {
            handlers::state_cli::handle_workflow_delete(workflow, yes).await?
        }
        Commands::WorkflowExecutions {
            workflow,
            limit,
            output,
        } => handlers::state_cli::handle_workflow_executions(workflow, limit, output)?,
        Commands::ScheduleList {
            enabled_only,
            output,
        } => handlers::state_cli::handle_schedule_list(enabled_only, output)?,
        Commands::ScheduleCreate {
            name,
            rule,
            schedule,
            enable,
        } => handlers::state_cli::handle_schedule_create(name, rule, schedule, enable)?,

        // ========== OBSERVABILITY & ANALYTICS ==========
        Commands::LogsQuery {
            start,
            end,
            level,
            source,
            search,
            limit,
        } => handlers::observability::handle_logs_query(start, end, level, source, search, limit)?,
        Commands::LogsStats { group_by } => handlers::observability::handle_logs_stats(group_by)?,
        Commands::LogsPatterns { min_count } => {
            handlers::observability::handle_logs_patterns(min_count)?
        }
        Commands::MetricsCollect { vm, output } => {
            handlers::observability::handle_metrics_collect(vm, cli.namespace.clone(), output)
                .await?
        }
        Commands::MetricsQuery {
            name,
            start,
            end,
            aggregation,
        } => handlers::observability::handle_metrics_query(name, start, end, aggregation)?,
        Commands::MetricsSnapshot {
            vm,
            cpu_threshold,
            output,
        } => {
            handlers::observability::handle_metrics_snapshot(
                vm,
                cpu_threshold,
                cli.namespace.clone(),
                output,
            )
            .await?
        }
        Commands::AlertsList {
            enabled_only,
            severity,
            output,
        } => {
            handlers::observability::handle_alerts_list(
                enabled_only,
                severity,
                output,
                &cli.namespace,
            )
            .await?
        }
        Commands::AlertsCreate {
            name,
            severity,
            metric,
            operator,
            threshold,
            duration,
        } => {
            handlers::observability::handle_alerts_create(
                name,
                severity,
                metric,
                operator,
                threshold,
                duration,
                &cli.namespace,
            )
            .await?
        }
        Commands::AlertsActive { severity, output } => {
            handlers::observability::handle_alerts_active(severity, output, &cli.namespace).await?
        }
        Commands::AlertsResolve { alert_id } => {
            handlers::observability::handle_alerts_resolve(alert_id, cli.namespace.clone()).await?
        }
        Commands::InsightsGenerate {
            vm,
            insight_type,
            min_severity,
        } => handlers::observability::handle_insights_generate(vm, insight_type, min_severity)?,
        Commands::Recommendations {
            category,
            min_priority,
            with_savings,
            output,
        } => {
            handlers::observability::handle_recommendations(
                category,
                min_priority,
                with_savings,
                output,
                cli.namespace.clone(),
            )
            .await?
        }
        Commands::TrendsAnalyze {
            metric,
            window,
            threshold,
        } => handlers::observability::handle_trends_analyze(metric, window, threshold)?,
        Commands::HealthCheck { component, output } => {
            handlers::observability::handle_health_check(component, output, cli.namespace.clone())
                .await?
        }

        // ========== MULTI-TENANCY & RBAC ==========
        Commands::TenantsList {
            active_only,
            output,
        } => handlers::state_cli::handle_tenants_list(active_only, output).await?,
        Commands::TenantsCreate {
            name,
            owner,
            email,
            description,
            namespace,
            cpu,
            memory,
            max_vms,
            no_namespace,
        } => {
            handlers::state_cli::handle_tenants_create(
                name,
                owner,
                email,
                description,
                namespace,
                cpu,
                memory,
                max_vms,
                no_namespace,
            )
            .await?
        }
        Commands::TenantsShow { tenant, output } => {
            handlers::state_cli::handle_tenants_show(tenant, output).await?
        }
        Commands::TenantsDelete { tenant, yes } => {
            handlers::state_cli::handle_tenants_delete(tenant, yes).await?
        }
        Commands::UsersList {
            active_only,
            group,
            output,
        } => {
            handlers::state_cli::handle_users_list(active_only, group, output, &cli.namespace)
                .await?
        }
        Commands::UsersCreate {
            username,
            email,
            role,
            group,
        } => {
            handlers::state_cli::handle_users_create(username, email, role, group, &cli.namespace)
                .await?
        }
        Commands::UsersAssignRole { user, role, scope } => {
            handlers::state_cli::handle_users_assign_role(user, role, scope, &cli.namespace).await?
        }
        Commands::UsersDelete { user, yes } => {
            handlers::state_cli::handle_users_delete(user, yes, &cli.namespace).await?
        }
        Commands::RolesList {
            builtin,
            custom,
            output,
        } => handlers::state_cli::handle_roles_list(builtin, custom, output).await?,
        Commands::RolesShow { role, output } => {
            handlers::state_cli::handle_roles_show(role, output).await?
        }
        Commands::RolesCreate {
            name,
            description,
            permissions,
        } => handlers::state_cli::handle_roles_create(name, description, permissions).await?,
        Commands::QuotasList {
            namespace,
            exceeded,
            output,
        } => handlers::multitenancy::handle_quotas_list(namespace, exceeded, output).await?,
        Commands::QuotasCreate {
            name,
            namespace,
            preset,
        } => handlers::multitenancy::handle_quotas_create(name, namespace, preset).await?,
        Commands::QuotasShow {
            quota,
            utilization,
            output,
        } => {
            handlers::multitenancy::handle_quotas_show(quota, utilization, output, &cli.namespace)
                .await?
        }
        Commands::QuotasDelete {
            quota,
            namespace,
            yes,
        } => handlers::state_cli::handle_quotas_delete(quota, namespace, yes).await?,
        Commands::GroupsList { output } => handlers::state_cli::handle_groups_list(output).await?,
        Commands::GroupsCreate {
            name,
            description,
            role,
        } => handlers::state_cli::handle_groups_create(name, description, role).await?,
        Commands::GroupsAddUser { group, user } => {
            handlers::state_cli::handle_groups_add_user(group, user, &cli.namespace).await?
        }
        Commands::GroupsRemoveUser { group, user } => {
            handlers::state_cli::handle_groups_remove_user(group, user).await?
        }
        Commands::GroupsDelete { group, yes } => {
            handlers::state_cli::handle_groups_delete(group, yes).await?
        }
        Commands::MigrateLocalState { dry_run } => {
            handlers::local_state::handle_migrate_local_state(dry_run, &cli.namespace).await?
        }

        #[cfg(feature = "web")]
        Commands::Mcp {
            url,
            api_key,
            insecure,
        } => mcp::bridge::run_stdio(&url, api_key.as_deref(), insecure).await?,
        #[cfg(not(feature = "web"))]
        Commands::Mcp { .. } => anyhow::bail!("`veyron mcp` needs a build with the web feature"),

        // ========== DEVELOPER EXPERIENCE & TOOLING ==========
        Commands::Preflight {
            output,
            strict,
            tls_cert,
            tls_key,
            rate_limit,
        } => {
            let tls_cert = tls_cert.or(app_config.api.tls_cert.clone());
            let tls_key = tls_key.or(app_config.api.tls_key.clone());
            let rate_limit = rate_limit.unwrap_or(app_config.api.rate_limit);
            let mut report = preflight::run(&preflight::Inputs::from_process(
                tls_cert,
                tls_key,
                Some(rate_limit),
            ));
            if let Some(ref e) = config_error {
                report.findings.insert(
                    0,
                    preflight::Finding {
                        id: "config",
                        status: preflight::Status::Fail,
                        message: e.clone(),
                        fix: Some("fix or remove the config file".into()),
                    },
                );
            }
            match output.as_str() {
                "json" => println!("{}", serde_json::to_string_pretty(&report)?),
                _ => print!("{}", report.to_text()),
            }
            let code = report.exit_code(strict);
            if code != 0 {
                std::process::exit(code);
            }
        }
        Commands::Completions {
            shell,
            output,
            install,
        } => handlers::devexp::handle_completions(shell, output, install)?,

        Commands::ConfigSave {
            name,
            file,
            description,
            category,
            tags,
        } => handlers::devexp::handle_config_save(name, file, description, category, tags)?,

        Commands::ConfigLoad {
            name,
            output,
            format,
        } => handlers::devexp::handle_config_load(name, output, format)?,

        Commands::ConfigList {
            category,
            tag,
            sort_by,
            output,
        } => handlers::devexp::handle_config_list(category, tag, sort_by, output)?,

        Commands::ConfigDelete { name, yes } => handlers::devexp::handle_config_delete(name, yes)?,

        Commands::Diff {
            source,
            target,
            show_unchanged,
            output,
            exit_code,
        } => {
            let differs = handlers::devexp::handle_diff(source, target, show_unchanged, output)?;
            if differs && exit_code {
                std::process::exit(1);
            }
        }

        Commands::Init {
            name,
            project_type,
            directory,
            namespace,
            no_examples,
            ci,
            no_git,
            force,
        } => handlers::devexp::handle_init(
            name,
            project_type,
            directory,
            namespace,
            no_examples,
            ci,
            no_git,
            force,
        )?,

        Commands::Version => println!("veyron {}", env!("CARGO_PKG_VERSION")),
        Commands::Info {
            detailed,
            diagnostics,
            output,
        } => handlers::devexp::handle_info(detailed, diagnostics, output, &cli.namespace)?,
        // ========== API & REST INTERFACE ==========
        Commands::ApiServe {
            port,
            host,
            tls,
            tls_cert,
            tls_key,
            auth,
            rate_limit,
        } => {
            let port = port.unwrap_or(app_config.api.port);
            let host = host.unwrap_or_else(|| app_config.api.host.clone());
            let tls = tls || app_config.api.tls;
            let tls_cert = tls_cert.or(app_config.api.tls_cert.clone());
            let tls_key = tls_key.or(app_config.api.tls_key.clone());
            let rate_limit = rate_limit.unwrap_or(app_config.api.rate_limit);
            handlers::api::handle_api_serve(
                port,
                host,
                cli.namespace.clone(),
                tls,
                tls_cert,
                tls_key,
                auth,
                rate_limit,
            )
            .await?;
        }
        Commands::ApiStatus { output } => {
            handlers::api::handle_api_status(
                output,
                &app_config.api.host,
                app_config.api.port,
                app_config.api.tls,
            )
            .await?
        }
        Commands::ApiRoutes { method, output } => handlers::api::handle_api_routes(method, output)?,
        Commands::ApiSpec {
            format,
            output,
            force,
        } => handlers::api::handle_api_spec(format, output, force)?,
        Commands::ApiKeyList {
            active_only,
            output,
        } => handlers::api::handle_api_key_list_all(active_only, output, &cli.namespace).await?,
        Commands::ApiKeyCreate {
            name,
            permissions,
            rate_limit,
            expires_in_days,
            scopes,
            route_groups,
        } => {
            handlers::api::handle_api_key_create(
                name,
                permissions,
                rate_limit,
                expires_in_days,
                scopes,
                route_groups,
                &cli.namespace,
            )
            .await?
        }
        Commands::Sessions { output } => {
            handlers::identity::handle_sessions(output, &cli.namespace).await?
        }
        Commands::SessionRevoke {
            id,
            user,
            all,
            confirm,
        } => {
            handlers::identity::handle_session_revoke(id, user, all, confirm, &cli.namespace)
                .await?
        }
        Commands::ScimToken { action, yes } => {
            handlers::identity::handle_scim_token(&action, yes, &cli.namespace).await?
        }
        Commands::AuditVerify { output } => {
            handlers::audit_verify::handle_audit_verify(output, &cli.namespace).await?
        }
        Commands::ApiKeyDelete { key, yes } => {
            handlers::api::handle_api_key_delete(key, yes, &cli.namespace).await?
        }
        #[cfg(feature = "web")]
        Commands::Discovery(cmd) => handlers::discovery::run(cmd, &cli.namespace).await?,
        #[cfg(feature = "web")]
        Commands::Notify(cmd) => handlers::notify::run(cmd, &cli.namespace).await?,
        #[cfg(feature = "web")]
        #[cfg(feature = "web")]
        Commands::Lease(cmd) => handlers::lease::run(cmd, &cli.namespace).await?,
        Commands::Failover(cmd) => handlers::failover::run(cmd, &cli.namespace).await?,
        #[cfg(feature = "web")]
        Commands::Timeline(cmd) => handlers::timeline::run(cmd, &cli.namespace).await?,
        #[cfg(feature = "web")]
        Commands::Balancer(cmd) => handlers::balancer::run(cmd, &cli.namespace).await?,
        Commands::Autoscale(cmd) => handlers::autoscale::run(cmd, &cli.namespace).await?,
        Commands::Mgroup(cmd) => handlers::mgroup::run(cmd, &cli.namespace).await?,
        Commands::Dr(cmd) => handlers::dr::run(cmd, &cli.namespace).await?,
        Commands::Patch(cmd) => handlers::patch::run(cmd, &cli.namespace).await?,
        Commands::Content(cmd) => handlers::content_library::run(cmd, &cli.namespace).await?,
        Commands::ComplianceFw(cmd) => handlers::compliance_fw::run(cmd, &cli.namespace).await?,
        Commands::Sla(cmd) => handlers::sla::run(cmd, &cli.namespace).await?,
        Commands::MigrateBatch(cmd) => handlers::migrate_batch::run(cmd, &cli.namespace).await?,
        Commands::StateBackup(cmd) => handlers::state_backup::run(cmd).await?,
        Commands::Change(cmd) => handlers::change::run(cmd, &cli.namespace).await?,
        Commands::Fencing(cmd) => handlers::fencing::run(cmd, &cli.namespace).await?,
        Commands::Remediation(cmd) => handlers::remediation::run(cmd, &cli.namespace).await?,
        Commands::RestoreGuide(cmd) => handlers::restore_guide::run(cmd, &cli.namespace).await?,
        Commands::MfaStatus => handlers::mfa_cli::status(&cli.namespace).await?,
        Commands::MfaReset {
            user,
            apply,
            confirm,
        } => handlers::mfa_cli::reset(&user, apply, confirm, &cli.namespace).await?,
        Commands::WebhookList {
            active_only,
            output,
        } => handlers::api::handle_webhook_list(active_only, output, &cli.namespace).await?,
        Commands::WebhookCreate {
            name,
            url,
            events,
            secret,
        } => {
            handlers::api::handle_webhook_create(name, url, events, secret, &cli.namespace).await?
        }
        Commands::WebhookDelete { webhook, yes } => {
            handlers::api::handle_webhook_delete(webhook, yes, &cli.namespace).await?
        }
        Commands::EventList { vm, limit, output } => {
            handlers::api::handle_event_list(cli.namespace.clone(), vm, limit, output).await?
        }
        Commands::EventRecent { limit, output } => {
            handlers::api::handle_event_recent(cli.namespace.clone(), limit, output).await?
        }
        Commands::Tui {
            no_splash,
            theme,
            basic,
        } => handlers::api::handle_tui(cli.namespace.clone(), theme, basic, no_splash).await?,

        // ========== CONFIGURATION ==========
        Commands::ConfigShow { path } => {
            let user_path = AppConfig::user_path()?;
            let system_path = AppConfig::system_path();
            if path {
                println!("{}", user_path.display());
            } else {
                use tui::colors::cli as color;
                println!("{}", color::header("Veyron Configuration"));
                println!();
                println!(
                    "  System config: {}  {}",
                    system_path.display(),
                    if system_path.exists() {
                        color::success("(loaded)")
                    } else {
                        color::muted("(not found)")
                    }
                );
                println!(
                    "  User config:   {}  {}",
                    user_path.display(),
                    if user_path.exists() {
                        color::success("(loaded)")
                    } else {
                        color::muted("(not found)")
                    }
                );
                println!();
                println!("  Priority: CLI args > user config > system config > defaults");
                println!();

                let content = toml::to_string_pretty(&app_config)?;
                println!("{}", content);
            }
        }

        Commands::ConfigInit { force } => {
            use tui::colors::cli as color;
            let config_path = AppConfig::default_path()?;

            if config_path.exists() && !force {
                anyhow::bail!(
                    "Config file already exists: {} (use --force to overwrite)",
                    config_path.display()
                );
            }

            AppConfig::default().save()?;
            println!(
                "{}",
                color::success(&format!("Config file created: {}", config_path.display()))
            );
            println!();
            println!("Edit it to customize defaults:");
            println!("  namespace, API port/host, logging level, output format, etc.");
        }

        Commands::CommandList => {
            use clap::CommandFactory;
            handlers::devexp::handle_commands(&Cli::command());
        }

        Commands::Doctor { output } => {
            handlers::vm::handle_doctor(&cli.namespace, output, config_error.as_deref()).await?;
        }

        Commands::AuthUser { command } => {
            handlers::users::handle_auth_user(command, &cli.namespace).await?;
        }

        Commands::Ai { action, query } => {
            use cli::AiCommands;
            match action {
                Some(AiCommands::Doctor { name }) => {
                    handlers::copilot::handle_ai_doctor(&name, &cli.namespace, "text").await?;
                }
                Some(AiCommands::Scheduling { name }) => {
                    handlers::copilot::handle_ai_scheduling(&name, &cli.namespace, "text").await?;
                }
                Some(AiCommands::Explain { message }) => {
                    handlers::copilot::handle_ai_explain(&message, &cli.namespace).await?;
                }
                Some(AiCommands::Yaml {
                    name,
                    template,
                    cpus,
                    memory,
                    disk,
                    output,
                }) => {
                    handlers::copilot::handle_ai_yaml(
                        &cli.namespace,
                        name.as_deref(),
                        template.as_deref(),
                        cpus,
                        memory.as_deref(),
                        disk.as_deref(),
                        &output,
                    )
                    .await?;
                }
                Some(AiCommands::Recommend { description }) => {
                    handlers::copilot::handle_ai_recommend(&description).await?;
                }
                Some(AiCommands::Backup) => {
                    handlers::copilot::handle_ai_backup(&cli.namespace).await?;
                }
                Some(AiCommands::Cost { name, output }) => {
                    handlers::copilot::handle_ai_cost(&cli.namespace, name.as_deref(), &output)
                        .await?;
                }
                Some(AiCommands::Network { name }) => {
                    handlers::copilot::handle_ai_network(&name, &cli.namespace).await?;
                }
                Some(AiCommands::Guest { name }) => {
                    handlers::copilot::handle_ai_guest(&name, &cli.namespace, "text").await?;
                }
                Some(AiCommands::Filesystem { name, output }) => {
                    handlers::copilot::handle_ai_filesystem(&name, &cli.namespace, &output).await?;
                }
                Some(AiCommands::Storage) => {
                    handlers::copilot::handle_ai_storage(&cli.namespace, "text").await?;
                }
                Some(AiCommands::Security { name }) => {
                    handlers::copilot::handle_ai_security(&cli.namespace, name.as_deref(), "text")
                        .await?;
                }
                Some(AiCommands::Performance { output }) => {
                    handlers::copilot::handle_ai_performance(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Gitops { output }) => {
                    handlers::copilot::handle_ai_gitops(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Forecast { output }) => {
                    handlers::copilot::handle_ai_forecast(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Integrations { output }) => {
                    handlers::copilot::handle_ai_integrations(&output).await?;
                }
                Some(AiCommands::Pending { output }) => {
                    handlers::copilot::handle_ai_pending(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Compliance { output }) => {
                    handlers::copilot::handle_ai_compliance(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Observability { output }) => {
                    handlers::copilot::handle_ai_observability(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Cilium { output }) => {
                    handlers::copilot::handle_ai_cilium(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Nodes { output }) => {
                    handlers::copilot::handle_ai_nodes(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Drift { output }) => {
                    handlers::copilot::handle_ai_drift(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Alerts { output }) => {
                    handlers::copilot::handle_ai_alerts(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Slo { output }) => {
                    handlers::copilot::handle_ai_slo(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Migrations { output }) => {
                    handlers::copilot::handle_ai_migrations(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Quotas { output }) => {
                    handlers::copilot::handle_ai_quotas(&cli.namespace, &output).await?;
                }
                Some(AiCommands::Catalog { output }) => {
                    handlers::copilot::handle_ai_catalog(&cli.namespace, &output).await?;
                }
                Some(AiCommands::VeleroDr { output }) => {
                    handlers::copilot::handle_ai_velero_dr(&cli.namespace, &output).await?;
                }
                None => {
                    let q = query.join(" ");
                    if q.trim().is_empty() {
                        println!("Usage: veyron ai \"<question>\"  or  veyron ai doctor <name>");
                    } else {
                        handlers::copilot::handle_ai_ask(&q, &cli.namespace, None).await?;
                    }
                }
            }
        }

        // ========== GITOPS ==========
        Commands::GitopsExport { directory } => {
            handlers::gitops::handle_gitops_export(directory, &cli.namespace).await?;
        }

        Commands::GitopsDiff {
            directory,
            exit_code,
        } => {
            handlers::gitops::handle_gitops_diff(directory, &cli.namespace, exit_code).await?;
        }

        Commands::GitopsStatus => {
            handlers::gitops::handle_gitops_status(&cli.namespace).await?;
        }

        // ========== MULTI-CLUSTER ==========
        Commands::ClustersList { output } => {
            handlers::vm::handle_clusters_list(output).await?;
        }

        Commands::ClustersDiscover => {
            handlers::vm::handle_clusters_discover().await?;
        }

        // ========== IMPORT ==========
        // ========== EVENTS, NODES, PODS (TOP-LEVEL) ==========
        Commands::EventsList { limit, output } => {
            handlers::vm::handle_events_list(limit, output, &cli.namespace).await?;
        }

        Commands::NodesList { output } => {
            handlers::vm::handle_nodes_list(output, &cli.namespace).await?;
        }

        Commands::PodsList { output } => {
            handlers::vm::handle_pods_list(output, &cli.namespace).await?;
        }

        // ========== SEARCH & TROUBLESHOOT ==========
        Commands::Search {
            query,
            all_namespaces,
            output,
        } => {
            handlers::vm::handle_search(query, all_namespaces, output, &cli.namespace).await?;
        }

        Commands::Troubleshoot { name } => {
            handlers::vm::handle_troubleshoot(name, &cli.namespace).await?;
        }

        // ========== CAPACITY & PLACEMENT ==========
        Commands::Capacity { detailed, output } => {
            handlers::vm::handle_capacity(detailed, output, &cli.namespace).await?;
        }

        Commands::Placement { name, strategy } => {
            handlers::vm::handle_placement(name, strategy, &cli.namespace).await?;
        }

        Commands::ListJson => {
            handlers::vm::handle_list_json(&cli.namespace).await?;
        }

        // ========== OPERATOR CRD MANAGEMENT ==========
        Commands::VrvmList { output } => {
            handlers::crds::handle_vrvm_list(&cli.namespace, &output).await?;
        }
        Commands::VrvmGet { name, output } => {
            handlers::crds::handle_vrvm_get(&cli.namespace, &name, &output).await?;
        }
        Commands::VrvmCreate {
            name,
            template,
            cpus,
            memory,
            disk,
            cdrom,
            network,
            cloud_init,
            firmware,
            secure_boot,
            tpm,
            no_rng,
            no_internet,
            gpu,
            machine_type,
            eviction_strategy,
            label,
            from_file,
            dry_run,
            start,
        } => {
            handlers::crds::handle_vrvm_create(
                &cli.namespace,
                &name,
                handlers::crds::VrvmCreateArgs {
                    template,
                    cpus,
                    memory,
                    disks: disk,
                    cdrom,
                    networks: network,
                    cloud_init,
                    firmware,
                    secure_boot,
                    tpm,
                    no_rng,
                    no_internet,
                    gpu,
                    machine_type,
                    eviction_strategy,
                    labels: label,
                    from_file,
                    dry_run,
                    start,
                },
            )
            .await?;
        }
        Commands::VrvmApply { file, dry_run } => {
            handlers::crds::handle_vrvm_apply(&cli.namespace, &file, dry_run).await?;
        }
        Commands::VrvmDelete { name, yes } => {
            if !yes {
                use dialoguer::Confirm;
                let confirmed = Confirm::new()
                    .with_prompt(format!("Delete VeyronVM '{}'?", name))
                    .default(false)
                    .interact()?;
                if !confirmed {
                    return Ok(());
                }
            }
            handlers::crds::handle_vrvm_delete(&cli.namespace, &name).await?;
        }
        Commands::VrbpList { output } => {
            handlers::crds::handle_vrbp_list(&cli.namespace, &output).await?;
        }
        Commands::VrbpGet { name, output } => {
            handlers::crds::handle_vrbp_get(&cli.namespace, &name, &output).await?;
        }
        Commands::VrbpDelete { name, yes, dry_run } => {
            handlers::crds::handle_vrbp_delete(&cli.namespace, &name, yes, dry_run).await?;
        }
        Commands::VrpolList { output } => {
            handlers::crds::handle_vrpol_list(&cli.namespace, &output).await?;
        }
        Commands::VrpolGet { name, output } => {
            handlers::crds::handle_vrpol_get(&cli.namespace, &name, &output).await?;
        }
        Commands::VrpolDelete { name, yes, dry_run } => {
            handlers::crds::handle_vrpol_delete(&cli.namespace, &name, yes, dry_run).await?;
        }
        Commands::VrinList { output } => {
            handlers::crds::handle_vrin_list(&cli.namespace, &output).await?;
        }
        Commands::VractList { output } => {
            handlers::crds::handle_vract_list(&cli.namespace, &output).await?;
        }
        Commands::VractApprove { name } => {
            handlers::crds::handle_vract_approve(&cli.namespace, &name).await?;
        }
    }

    Ok(())
}

/// kube-client logs `Unsuccessful data error parse: 404 page not found` at WARN whenever the API server
/// answers a request with a plain-text (non-`Status`) error body. That is what an apiserver sends for a
/// path it does not serve, such as an optional CRD that is not installed (Argo CD, Flux, Velero, Cilium,
/// Gateway API) or `metrics.k8s.io` without a metrics server. Veyron treats those calls as "feature not
/// available" and carries on, so the line is noise on a plain cluster. It is hidden at WARN unless the
/// operator names `kube_client` in `RUST_LOG`, which keeps the full detail one setting away.
fn quiet_kube_client_warnings(rust_log: Option<&str>) -> bool {
    !rust_log.is_some_and(|v| v.contains("kube_client") || v.contains("kube="))
}

#[cfg(test)]
mod log_noise_tests {
    use super::quiet_kube_client_warnings;

    #[test]
    fn hidden_by_default_and_overridable_through_rust_log() {
        assert!(quiet_kube_client_warnings(None));
        assert!(quiet_kube_client_warnings(Some("info")));
        assert!(quiet_kube_client_warnings(Some("veyron=debug")));
        assert!(!quiet_kube_client_warnings(Some("info,kube_client=debug")));
        assert!(!quiet_kube_client_warnings(Some(
            "kube_client::client=warn"
        )));
    }
}
