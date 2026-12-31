// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::output::{OutputFormat, format_output};
use crate::tui::colors::cli as color;
use anyhow::{Result, anyhow};

/// Derive a VM name from a snapshot name by stripping a trailing "-snapshot" or "-snapshot-TIMESTAMP" suffix.
pub(crate) fn derive_vm_name_from_snapshot(snapshot: &str) -> String {
    // Strip trailing -snapshot-TIMESTAMP or -snapshot suffix
    if let Some(pos) = snapshot.rfind("-snapshot") {
        snapshot[..pos].to_string()
    } else {
        snapshot.to_string()
    }
}

/// Generate a default restore target name from a snapshot name.
pub(crate) fn default_restore_target_name(snapshot: &str) -> String {
    format!("{}-restored", snapshot)
}

// ========== SNAPSHOT HANDLERS ==========

pub async fn handle_snapshot_create(
    vm: String,
    name: Option<String>,
    description: Option<String>,
    namespace: &str,
) -> Result<()> {
    use crate::snapshots::{SnapshotConfig, SnapshotManager};
    use chrono::Utc;

    let manager = SnapshotManager::new(namespace).await?;

    // Auto-generate snapshot name if not provided
    let snapshot_name =
        name.unwrap_or_else(|| format!("{}-snapshot-{}", vm, Utc::now().format("%Y%m%d-%H%M%S")));

    let mut config = SnapshotConfig::new(&vm, &snapshot_name);
    if let Some(desc) = description {
        config = config.with_description(desc);
    }

    println!(
        "{}",
        color::header(&format!("Creating snapshot for VM: {}", vm))
    );
    println!("  Snapshot name: {}", color::value(&snapshot_name));
    if let Some(desc) = &config.description {
        println!("  Description:   {}", color::muted(desc));
    }
    println!();

    match manager.create_snapshot(&config).await {
        Ok(_snapshot) => {
            println!("{} Snapshot creation started", color::ok_mark());
            println!("  Status:    {}", color::vm_status("InProgress"));
            println!();
            println!("{}", color::info("Check snapshot status with:"));
            println!(
                "  {}",
                color::command(&format!("veyron snapshot-get {}", snapshot_name))
            );
        }
        // main prints the error once; printing it here as well showed it twice
        Err(e) => return Err(e.context("Failed to create snapshot")),
    }
    Ok(())
}

pub async fn handle_snapshot_list(
    vm: Option<String>,
    _all_namespaces: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::snapshots::{self, SnapshotManager};

    let manager = SnapshotManager::new(namespace).await?;

    let snapshots = if let Some(vm_name) = vm {
        println!(
            "{}",
            color::header(&format!("Snapshots for VM: {}", vm_name))
        );
        manager.list_snapshots_for_vm(&vm_name).await?
    } else {
        println!(
            "{}",
            color::header(&format!(
                "All Snapshots in namespace: {}",
                color::namespace(namespace)
            ))
        );
        manager.list_all_snapshots().await?
    };

    if snapshots.is_empty() {
        println!("{}", color::muted("No snapshots found"));
        return Ok(());
    }

    if output == "table" {
        println!();
        println!(
            "{:<30} {:<20} {:<12} {:<10} {:<10}",
            color::label("NAME"),
            color::label("VM"),
            color::label("STATUS"),
            color::label("SIZE"),
            color::label("AGE")
        );
        println!("{}", "-".repeat(82));

        for snapshot in &snapshots {
            let status_str = match snapshot.status {
                snapshots::SnapshotStatus::Succeeded => color::vm_status("Succeeded"),
                snapshots::SnapshotStatus::InProgress => color::vm_status("InProgress"),
                snapshots::SnapshotStatus::Failed => color::vm_status("Failed"),
                snapshots::SnapshotStatus::Unknown => color::vm_status("Unknown"),
            };

            println!(
                "{:<30} {:<20} {:<12} {:<10} {:<10}",
                snapshot.name,
                snapshot.vm_name,
                status_str,
                snapshot.size.as_deref().unwrap_or("-"),
                snapshot.age()
            );
        }
    } else {
        let output_format = if output == "json" {
            OutputFormat::Json
        } else {
            OutputFormat::Yaml
        };
        let formatted = format_output(&snapshots, output_format)?;
        println!("{}", formatted);
    }
    Ok(())
}

pub async fn handle_snapshot_get(name: String, output: String, namespace: &str) -> Result<()> {
    use crate::snapshots::{self, SnapshotManager};

    let manager = SnapshotManager::new(namespace).await?;
    let snapshot = manager.get_snapshot(&name).await?;

    if output == "yaml" || output == "json" {
        let output_format = if output == "json" {
            OutputFormat::Json
        } else {
            OutputFormat::Yaml
        };
        let formatted = format_output(&snapshot, output_format)?;
        println!("{}", formatted);
    } else {
        println!("{}", color::header(&format!("Snapshot: {}", name)));
        println!();
        println!("  VM:          {}", color::value(&snapshot.vm_name));
        println!("  Namespace:   {}", color::namespace(&snapshot.namespace));

        let status_str = match snapshot.status {
            snapshots::SnapshotStatus::Succeeded => color::success("READY"),
            snapshots::SnapshotStatus::InProgress => color::warning("◐ IN PROGRESS"),
            snapshots::SnapshotStatus::Failed => color::error("FAILED"),
            snapshots::SnapshotStatus::Unknown => color::muted("? UNKNOWN"),
        };
        println!("  Status:      {}", status_str);

        if let Some(desc) = &snapshot.description {
            println!("  Description: {}", color::muted(desc));
        }
        if let Some(size) = &snapshot.size {
            println!("  Size:        {}", color::resource(size, "storage"));
        }
        println!("  Age:         {}", snapshot.age());

        if let Some(duration) = snapshot.duration() {
            println!("  Duration:    {}", duration);
        }

        println!(
            "  Ready:       {}",
            if snapshot.ready_to_use {
                color::success("Yes")
            } else {
                color::muted("No")
            }
        );

        if let Some(error) = &snapshot.error {
            println!("  Error:       {}", color::error(error));
        }
    }
    Ok(())
}

pub async fn handle_snapshot_delete(name: String, yes: bool, namespace: &str) -> Result<()> {
    use crate::snapshots::SnapshotManager;

    if !yes {
        let confirmed = super::confirm(&format!("Delete snapshot '{}'?", name))?;
        if !confirmed {
            println!("{}", color::muted("Cancelled"));
            return Ok(());
        }
    }

    let manager = SnapshotManager::new(namespace).await?;

    println!("{}", color::header(&format!("Deleting snapshot: {}", name)));
    match manager.delete_snapshot(&name).await {
        Ok(_) => {
            println!("{} Snapshot deleted successfully", color::ok_mark());
        }
        Err(e) => {
            println!("{} Failed to delete snapshot: {}", color::err_mark(), e);
            return Err(e);
        }
    }
    Ok(())
}

/// Print the restore's real phase; a failed restore is an error, not a success line.
fn report_restore(restore: &crate::snapshots::RestoreInfo) -> Result<()> {
    use crate::snapshots::RestoreStatus;
    let phase = restore.status.to_string();
    match restore.status {
        RestoreStatus::Failed => {
            return Err(anyhow!(
                "Restore of snapshot '{}' failed: {}",
                restore.snapshot_name,
                restore.error.as_deref().unwrap_or("no reason reported")
            ));
        }
        RestoreStatus::Succeeded => println!("{} Restore complete", color::ok_mark()),
        RestoreStatus::InProgress => {
            println!("{} Restore started, not finished yet", color::ok_mark())
        }
        RestoreStatus::Unknown => println!(
            "{}",
            color::warning("Restore requested, its outcome is not confirmed")
        ),
    }
    println!("  Restore name: {}", restore.name);
    println!("  Target VM:    {}", restore.target_vm_name);
    println!("  Status:       {}", color::vm_status(&phase));
    if let Some(note) = &restore.error {
        println!("  Note:         {note}");
    }
    Ok(())
}

pub async fn handle_snapshot_restore(
    snapshot: String,
    target: Option<String>,
    in_place: bool,
    start: bool,
    yes: bool,
    dry_run: bool,
    namespace: &str,
) -> Result<()> {
    use crate::snapshots::{RestoreManager, RestoreStatus};

    if in_place {
        let default_vm = derive_vm_name_from_snapshot(&snapshot);
        let vm_name = target.as_deref().unwrap_or(&default_vm);
        if super::dry_run_notice(
            dry_run,
            &format!(
                "would restore snapshot '{snapshot}' over VM '{vm_name}' in place, overwriting its current state"
            ),
        ) {
            return Ok(());
        }
        if !super::proceed(
            yes,
            &format!(
                "Overwrite VM '{vm_name}' with snapshot '{snapshot}'? Its current state is lost"
            ),
        )? {
            return Ok(());
        }
    } else {
        let default_target = default_restore_target_name(&snapshot);
        let target_vm = target.as_deref().unwrap_or(&default_target);
        if super::dry_run_notice(
            dry_run,
            &format!(
                "would restore snapshot '{snapshot}' into new VM '{target_vm}' (refused if the snapshot holds running state: that needs --in-place)"
            ),
        ) {
            return Ok(());
        }
    }

    let manager = RestoreManager::new(namespace).await?;

    if in_place {
        // Restore in-place (overwrite existing VM)
        let default_vm = derive_vm_name_from_snapshot(&snapshot);
        let vm_name = target.as_deref().unwrap_or(&default_vm);

        println!(
            "{}",
            color::header(&format!("Requesting in-place restore of {}", snapshot))
        );
        println!(
            "{}",
            color::warning("An in-place restore overwrites the VM's current state")
        );
        println!();

        // A named target is passed on, so a checkpoint of another VM is refused instead of ignoring the name.
        let outcome = match target.as_deref() {
            Some(t) => manager.restore_to_new_vm(&snapshot, t, start).await,
            None => manager.restore_in_place(vm_name, &snapshot, start).await,
        };
        match outcome {
            Ok(restore) => report_restore(&restore)?,
            Err(e) => return Err(e.context("Failed to restore")),
        }
    } else {
        // Restore to new VM
        let default_target = default_restore_target_name(&snapshot);
        let target_vm = target.as_deref().unwrap_or(&default_target);

        println!(
            "{}",
            color::header(&format!("Requesting restore of {}", snapshot))
        );
        println!("  Snapshot:  {}", color::value(&snapshot));
        println!("  Requested: a new VM, {}", color::value(target_vm));
        if start {
            println!("  Start:     {}", color::success("Yes"));
        }
        println!();

        match manager.restore_to_new_vm(&snapshot, target_vm, start).await {
            Ok(restore) => {
                report_restore(&restore)?;
                if start && restore.status != RestoreStatus::Failed {
                    println!();
                    println!(
                        "{}",
                        color::info("VM will be started after restore completes")
                    );
                }
            }
            Err(e) => return Err(e.context("Failed to restore")),
        }
    }
    Ok(())
}

// ========== SHARED HELPERS FOR THE DISK, MONITOR AND NETWORK COMMANDS ==========

/// Accept `value` only when it is one of `allowed` (case-insensitive); never fall back to a default.
fn one_of(flag: &str, value: &str, allowed: &[&str]) -> Result<String> {
    let v = value.to_lowercase();
    if allowed.contains(&v.as_str()) {
        Ok(v)
    } else {
        Err(anyhow!(
            "unknown {} '{}'; use one of: {}",
            flag,
            value,
            allowed.join(", ")
        ))
    }
}

fn is_structured(output: &str) -> bool {
    output == "json" || output == "yaml"
}

/// Print a banner on stdout for table output, on stderr when stdout carries json or yaml.
fn banner(output: &str, text: &str) {
    if is_structured(output) {
        eprintln!("{}", text);
    } else {
        println!("{}", text);
    }
}

/// Print `value` as json or yaml on stdout.
fn print_structured<T: serde::Serialize>(value: &T, output: &str) -> Result<()> {
    if output == "json" {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        println!("{}", serde_yml::to_string(value)?);
    }
    Ok(())
}

/// Bytes in a Kubernetes quantity such as `10Gi`, `500M` or `1.5Ti`; None when it does not parse.
fn quantity_bytes(q: &str) -> Option<u64> {
    let q = q.trim();
    let split = q.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let (num, suffix) = if split == 0 {
        return None;
    } else {
        q.split_at(split)
    };
    let mult: f64 = match suffix {
        "Ki" => 1024.0,
        "Mi" => 1024f64.powi(2),
        "Gi" => 1024f64.powi(3),
        "Ti" => 1024f64.powi(4),
        "Pi" => 1024f64.powi(5),
        "Ei" => 1024f64.powi(6),
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        "E" => 1e18,
        _ => return None,
    };
    let n: f64 = num.parse().ok()?;
    Some((n * mult) as u64)
}

// ========== MONITORING HANDLERS ==========

/// Sort keys for `monitor-top`.
const TOP_SORT_KEYS: [&str; 4] = ["cpu", "memory", "disk", "score"];

pub async fn handle_monitor_live(vm: String, interval: u64, namespace: &str) -> Result<()> {
    use crate::monitoring::{MetricsCollector, MonitoringReporter};

    if interval == 0 {
        anyhow::bail!("--interval must be at least 1 second");
    }

    let collector = MetricsCollector::new(namespace);
    let reporter = MonitoringReporter::new();

    println!(
        "{}",
        color::header(&format!("Live Monitoring: {} (Press Ctrl+C to stop)", vm))
    );
    println!(
        "{}",
        color::muted(&format!("Update interval: {} seconds", interval))
    );
    println!();

    // Monitor until interrupted (Ctrl+C); a failed read ends the command with an error.
    let mut first = true;
    loop {
        if !first {
            println!("\n{}", "═".repeat(80));
        }
        first = false;

        let metrics = collector
            .collect(&vm)
            .await
            .map_err(|e| e.context("live monitoring stopped: failed to collect metrics"))?;
        println!("{}", reporter.format_live_metrics(&vm, &metrics));

        // Wait for interval or Ctrl+C
        tokio::select! {
            _ = tokio::time::sleep(tokio::time::Duration::from_secs(interval)) => {}
            _ = tokio::signal::ctrl_c() => {
                break;
            }
        }
    }

    println!();
    println!("{}", color::info("Live monitoring stopped"));
    Ok(())
}

pub async fn handle_monitor_stats(vm: String, output: String, namespace: &str) -> Result<()> {
    use crate::monitoring::{
        MetricsCollector, MonitoringReporter, PerformanceAnalyzer, ReportFormat,
    };

    let output = one_of(
        "output format",
        &output,
        &["table", "json", "yaml", "summary"],
    )?;
    let format = match output.as_str() {
        "json" => ReportFormat::Json,
        "yaml" => ReportFormat::Yaml,
        "summary" => ReportFormat::Summary,
        _ => ReportFormat::Table,
    };

    let collector = MetricsCollector::new(namespace);
    let analyzer = PerformanceAnalyzer::with_default_thresholds();
    let reporter = MonitoringReporter::new();

    let metrics = collector.collect(&vm).await?;

    banner(
        &output,
        &color::header(&format!("Performance Statistics: {}", vm)),
    );
    banner(
        &output,
        "  Current sample only: Veyron keeps no usage history",
    );
    banner(&output, "");

    let report = analyzer.analyze(&vm, &metrics);
    let formatted = reporter.format_performance_report(&report, &format)?;
    println!("{}", formatted);
    Ok(())
}

pub async fn handle_monitor_compare(
    vms: Vec<String>,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::monitoring::{MetricsCollector, MonitoringReporter, PerformanceAnalyzer};

    if vms.len() < 2 {
        anyhow::bail!("at least 2 machines are required for comparison");
    }
    let output = one_of("output format", &output, &["table", "json", "yaml"])?;

    let collector = MetricsCollector::new(namespace);
    let analyzer = PerformanceAnalyzer::with_default_thresholds();
    let reporter = MonitoringReporter::new();

    let mut reports = Vec::new();
    let mut failed: Vec<String> = Vec::new();

    for vm_name in &vms {
        match collector.collect(vm_name).await {
            Ok(metrics) => reports.push(analyzer.analyze(vm_name, &metrics)),
            Err(e) => failed.push(format!("{}: {}", vm_name, e)),
        }
    }

    if !failed.is_empty() {
        anyhow::bail!(
            "failed to collect metrics for {} of {} machines: {}",
            failed.len(),
            vms.len(),
            failed.join("; ")
        );
    }

    banner(
        &output,
        &color::header(&format!("Comparing {} machines", vms.len())),
    );
    banner(&output, "");

    if is_structured(&output) {
        print_structured(&reports, &output)?;
    } else {
        let comparison = analyzer.compare(reports);
        println!("{}", reporter.format_comparison(&comparison));
    }
    Ok(())
}

/// Order reports for `monitor-top`. `cpu` is the lifetime CPU average, `memory` the bytes the host
/// holds for the machine, `disk` the bytes read and written since start (filesystem fill is not
/// measured), `score` the performance score. Unmeasured values sort last.
pub(crate) fn sort_reports(reports: &mut [crate::monitoring::PerformanceReport], sort_by: &str) {
    use std::cmp::Ordering;
    reports.sort_by(|a, b| match sort_by {
        "cpu" => {
            let (x, y) = (
                a.current_metrics.cpu.usage_percent,
                b.current_metrics.cpu.usage_percent,
            );
            match (x, y) {
                (Some(x), Some(y)) => y.partial_cmp(&x).unwrap_or(Ordering::Equal),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
        }
        "memory" => b
            .current_metrics
            .memory
            .host_bytes
            .cmp(&a.current_metrics.memory.host_bytes),
        "disk" => {
            let moved = |r: &crate::monitoring::PerformanceReport| {
                let d = &r.current_metrics.disk;
                d.read_bytes_total
                    .zip(d.write_bytes_total)
                    .map(|(r, w)| r.saturating_add(w))
            };
            moved(b).cmp(&moved(a))
        }
        _ => b.performance_score.cmp(&a.performance_score),
    });
}

pub async fn handle_monitor_top(
    all_namespaces: bool,
    sort_by: String,
    limit: usize,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::kube::KubeClient;
    use crate::monitoring::{MetricsCollector, MonitoringReporter, PerformanceAnalyzer};

    let sort_by = one_of("--sort-by", &sort_by, &TOP_SORT_KEYS)?;
    let output = one_of("output format", &output, &["table", "json", "yaml"])?;

    let client = KubeClient::new()
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;
    let vms = if all_namespaces {
        client.list_all_vms().await
    } else {
        client.list_vms(namespace).await
    }
    .map_err(|e| anyhow!("Failed to list machines: {}", e))?;

    // (namespace, name) so that -A reads each machine from its own namespace.
    let targets: Vec<(String, String)> = vms
        .iter()
        .filter_map(|vm| {
            let name = vm.metadata.name.clone()?;
            let ns = vm
                .metadata
                .namespace
                .clone()
                .unwrap_or_else(|| namespace.to_string());
            Some((ns, name))
        })
        .collect();

    let analyzer = PerformanceAnalyzer::with_default_thresholds();
    let reporter = MonitoringReporter::new();

    let mut reports = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for (ns, vm_name) in &targets {
        match MetricsCollector::new(ns.as_str()).collect(vm_name).await {
            Ok(metrics) => reports.push(analyzer.analyze(vm_name, &metrics)),
            Err(e) => failed.push(format!("{}/{}: {}", ns, vm_name, e)),
        }
    }
    if !failed.is_empty() {
        anyhow::bail!(
            "failed to collect metrics for {} of {} machines: {}",
            failed.len(),
            targets.len(),
            failed.join("; ")
        );
    }

    sort_reports(&mut reports, &sort_by);
    reports.truncate(limit);

    if is_structured(&output) {
        return print_structured(&reports, &output);
    }
    if reports.is_empty() {
        println!("{}", color::muted("No machines found"));
        return Ok(());
    }
    println!(
        "{}",
        color::header(&format!("Top {} machines by {}", reports.len(), sort_by))
    );
    println!();
    println!("{}", reporter.format_comparison(&reports));
    println!();
    println!("{}", color::info(&format!("Sorted by: {}", sort_by)));
    Ok(())
}

// ========== DISK HANDLERS ==========

/// PVC an `disk-expand` is allowed to touch: it must back one of the machine's own volumes.
/// `pvc` names it explicitly; otherwise the volume called `disk` decides.
pub(crate) fn resolve_pvc_claim(
    vm: &str,
    volumes: &[crate::kube::types::Volume],
    disk: &str,
    pvc: Option<&str>,
) -> Result<String> {
    // (volume name, claim name) for every volume backed by a PVC or DataVolume
    let claims: Vec<(&str, &str)> = volumes
        .iter()
        .filter_map(|v| {
            v.persistent_volume_claim
                .as_ref()
                .map(|p| (v.name.as_str(), p.claim_name.as_str()))
                .or_else(|| {
                    v.data_volume
                        .as_ref()
                        .map(|d| (v.name.as_str(), d.name.as_str()))
                })
        })
        .collect();
    let listing = || {
        if claims.is_empty() {
            "none".to_string()
        } else {
            claims
                .iter()
                .map(|(v, c)| format!("{} (PVC {})", v, c))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    if let Some(p) = pvc {
        if claims.iter().any(|(_, c)| *c == p) {
            return Ok(p.to_string());
        }
        anyhow::bail!(
            "PVC '{}' does not belong to machine '{}'; its disks: {}",
            p,
            vm,
            listing()
        );
    }
    if let Some((_, c)) = claims.iter().find(|(v, _)| *v == disk) {
        return Ok((*c).to_string());
    }
    if let Some((_, c)) = claims.iter().find(|(_, c)| *c == disk) {
        return Ok((*c).to_string());
    }
    anyhow::bail!(
        "machine '{}' has no PVC-backed disk '{}'; its disks: {}",
        vm,
        disk,
        listing()
    )
}

/// Bytes the PVC grows by; refuses a size that is not larger than the current one.
pub(crate) fn expansion_increase(current: &str, target: &str) -> Result<u64> {
    let cur = quantity_bytes(current)
        .ok_or_else(|| anyhow!("cannot read the PVC's current size '{}'", current))?;
    let new = quantity_bytes(target)
        .ok_or_else(|| anyhow!("invalid size '{}': use a quantity such as 100Gi", target))?;
    if new < cur {
        anyhow::bail!(
            "refusing to shrink: the PVC is {} and {} is smaller; volumes can only be expanded",
            current,
            target
        );
    }
    if new == cur {
        anyhow::bail!("the PVC is already {}; nothing to expand", current);
    }
    Ok(new - cur)
}

pub async fn handle_disk_expand(
    vm: String,
    disk: String,
    size: String,
    pvc: Option<String>,
    dry_run: bool,
    yes: bool,
    namespace: &str,
) -> Result<()> {
    use crate::disk::{DiskConfig, DiskExpansion};
    use crate::kube::KubeClient;

    let client = KubeClient::new()
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;
    let vm_obj = client
        .get_vm(namespace, &vm)
        .await
        .map_err(|e| anyhow!("Failed to get machine '{}': {}", vm, e))?;
    let volumes = vm_obj
        .spec
        .template
        .spec
        .volumes
        .clone()
        .unwrap_or_default();
    let pvc_name = resolve_pvc_claim(&vm, &volumes, &disk, pvc.as_deref())?;

    let pvc_api: kube::api::Api<k8s_openapi::api::core::v1::PersistentVolumeClaim> =
        kube::api::Api::namespaced(client.client(), namespace);
    let pvc_obj = pvc_api
        .get(&pvc_name)
        .await
        .map_err(|e| anyhow!("Failed to read PVC '{}': {}", pvc_name, e))?;
    let info = pvc_info(&pvc_obj);
    let current = info
        .requested
        .clone()
        .ok_or_else(|| anyhow!("PVC '{}' has no storage request to compare with", pvc_name))?;
    let increase = expansion_increase(&current, &size)?;

    let expansion = DiskExpansion::new(namespace);
    let config = DiskConfig::new(&disk, &pvc_name).with_sizes(&current, &size);
    let expansion_plan = expansion.create_plan(&vm, &config)?;
    let increase_gi = increase.div_ceil(1024 * 1024 * 1024);

    if dry_run {
        println!("{}", color::header(&format!("Disk Expansion Plan: {}", vm)));
        println!("  Disk:         {}", color::value(&disk));
        println!("  PVC:          {}", color::value(&pvc_name));
        println!("  Current size: {}", color::value(&current));
        println!("  Target size:  {}", color::value(&size));
        println!();

        println!("{}", color::header("Expansion Steps:"));
        for step in &expansion_plan.steps {
            println!(
                "  {} Step {}: {}",
                color::muted("○"),
                step.step_number,
                step.description
            );
            println!("     {}", color::muted(&format!("$ {}", step.command)));
        }

        println!();
        println!(
            "{}",
            color::info(&format!(
                "Estimated time: {}",
                expansion.estimate_duration(increase_gi)
            ))
        );
        println!("{}", color::muted("Dry run: nothing was changed"));
        return Ok(());
    }

    if !super::proceed(
        yes,
        &format!(
            "Expand PVC '{}' of machine '{}' from {} to {}? A PVC cannot be shrunk afterwards.",
            pvc_name, vm, current, size
        ),
    )? {
        return Ok(());
    }

    expansion.resize_pvc(&pvc_name, &size).await?;
    println!(
        "{} PVC '{}' now requests {} (was {}); the storage backend completes the resize",
        color::ok_mark(),
        pvc_name,
        size,
        current
    );
    println!();
    println!("{}", color::warning("Next steps (run inside the machine):"));
    println!("  1. Rescan the disk (replace <device> with the guest disk, e.g. vda):");
    println!(
        "     {}",
        color::command("echo 1 | sudo tee /sys/class/block/<device>/device/rescan")
    );
    println!("  2. Expand the filesystem (see: veyron disk-script)");
    Ok(())
}

/// What the cluster says about one PVC.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PvcInfo {
    pub requested: Option<String>,
    pub capacity: Option<String>,
    pub phase: Option<String>,
}

pub(crate) fn pvc_info(pvc: &k8s_openapi::api::core::v1::PersistentVolumeClaim) -> PvcInfo {
    PvcInfo {
        requested: pvc
            .spec
            .as_ref()
            .and_then(|s| s.resources.as_ref())
            .and_then(|r| r.requests.as_ref())
            .and_then(|r| r.get("storage"))
            .map(|q| q.0.clone()),
        capacity: pvc
            .status
            .as_ref()
            .and_then(|s| s.capacity.as_ref())
            .and_then(|c| c.get("storage"))
            .map(|q| q.0.clone()),
        phase: pvc.status.as_ref().and_then(|s| s.phase.clone()),
    }
}

/// One disk of a machine as the cluster knows it. Guest filesystem usage is not measured, so
/// `usage_percent` is always null.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct DiskRow {
    pub vm: String,
    pub disk: String,
    pub source: &'static str,
    pub pvc: Option<String>,
    pub size: Option<String>,
    pub capacity: Option<String>,
    pub phase: Option<String>,
    pub usage_percent: Option<f64>,
}

pub(crate) fn disk_rows(
    vm: &str,
    volumes: &[crate::kube::types::Volume],
    pvcs: &std::collections::HashMap<String, PvcInfo>,
) -> Vec<DiskRow> {
    let mut rows = Vec::new();
    for vol in volumes {
        let (source, claim) = if let Some(p) = &vol.persistent_volume_claim {
            ("pvc", Some(p.claim_name.clone()))
        } else if let Some(d) = &vol.data_volume {
            ("dataVolume", Some(d.name.clone()))
        } else if vol.empty_disk.is_some() {
            ("emptyDisk", None)
        } else {
            continue; // container disks and cloud-init drives are not data disks
        };
        let info = claim.as_ref().and_then(|c| pvcs.get(c));
        let size = match (&vol.empty_disk, info) {
            (Some(e), _) => Some(e.capacity.clone()),
            (None, Some(i)) => i.requested.clone(),
            _ => None,
        };
        rows.push(DiskRow {
            vm: vm.to_string(),
            disk: vol.name.clone(),
            source,
            pvc: claim,
            size,
            capacity: info.and_then(|i| i.capacity.clone()),
            phase: info.and_then(|i| i.phase.clone()),
            usage_percent: None,
        });
    }
    rows
}

/// The root disk made from `spec.image` (it has no claim), then the disks of the Machine's volumes.
fn machine_disk_rows(
    m: &crate::kairon::Machine,
    pvcs: &std::collections::HashMap<String, PvcInfo>,
) -> Vec<DiskRow> {
    let mut rows = Vec::new();
    if let Some(root) = crate::kairon::compat::image_root_disk(m) {
        rows.push(DiskRow {
            vm: m.name().to_string(),
            disk: "root".to_string(),
            source: "image",
            pvc: None,
            size: root.size,
            capacity: None,
            phase: None,
            usage_percent: None,
        });
    }
    let volumes = crate::kairon::compat::machine_as_vm(m)
        .and_then(|vm| vm.spec.template.spec.volumes)
        .unwrap_or_default();
    rows.extend(disk_rows(m.name(), &volumes, pvcs));
    rows
}

async fn pvc_infos(
    client: &crate::kube::KubeClient,
    namespace: &str,
) -> Result<std::collections::HashMap<String, PvcInfo>> {
    let api: kube::api::Api<k8s_openapi::api::core::v1::PersistentVolumeClaim> =
        kube::api::Api::namespaced(client.client(), namespace);
    let list = api
        .list(&kube::api::ListParams::default())
        .await
        .map_err(|e| anyhow!("Failed to list PVCs: {}", e))?;
    Ok(list
        .items
        .iter()
        .filter_map(|p| Some((p.metadata.name.clone()?, pvc_info(p))))
        .collect())
}

#[derive(serde::Serialize)]
struct DiskHealthReport<'a> {
    vm: &'a str,
    /// Always "Unknown": guest filesystem usage is not measured.
    status: &'static str,
    usage_measured: bool,
    disks: &'a [DiskRow],
}

pub async fn handle_disk_health(
    vm: String,
    detailed: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::kube::KubeClient;

    let output = one_of("output format", &output, &["table", "json", "yaml"])?;

    let client = KubeClient::new()
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;
    let machine = client
        .list_machines_strict(namespace)
        .await
        .map_err(|e| anyhow!("Failed to get machine '{}': {}", vm, e))?
        .into_iter()
        .find(|m| m.name() == vm)
        .ok_or_else(|| anyhow!("Failed to get machine '{vm}': not found in '{namespace}'"))?;
    let pvcs = pvc_infos(&client, namespace).await?;
    let rows = machine_disk_rows(&machine, &pvcs);

    if is_structured(&output) {
        return print_structured(
            &DiskHealthReport {
                vm: &vm,
                status: "Unknown",
                usage_measured: false,
                disks: &rows,
            },
            &output,
        );
    }

    println!("{}", color::header(&format!("Disk Health: {}", vm)));
    println!();
    println!(
        "Overall Status: {}",
        color::muted("UNKNOWN (filesystem usage inside the guest is not measured)")
    );
    println!();

    if rows.is_empty() {
        println!("{}", color::muted("No disks found for this machine"));
        return Ok(());
    }

    for row in &rows {
        let phase = row.phase.as_deref().unwrap_or("-");
        if detailed {
            println!("  {}", color::value(&row.disk));
            println!("    Source:     {}", row.source);
            println!("    PVC:        {}", row.pvc.as_deref().unwrap_or("-"));
            println!("    Requested:  {}", row.size.as_deref().unwrap_or("-"));
            println!("    Capacity:   {}", row.capacity.as_deref().unwrap_or("-"));
            println!("    PVC phase:  {}", phase);
            println!("    Used:       {}", color::muted("not measured"));
            println!();
        } else {
            println!(
                "  {:<20} {:<12} PVC phase: {:<10} used: not measured",
                row.disk,
                row.size.as_deref().unwrap_or("-"),
                phase
            );
        }
    }
    Ok(())
}

/// Names that are safe to put in a generated shell script.
pub(crate) fn validate_lvm_name(kind: &str, name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '_' | '.' | '-'));
    if ok {
        Ok(())
    } else {
        Err(anyhow!(
            "invalid {} name '{}': use letters, digits and + _ . -",
            kind,
            name
        ))
    }
}

pub fn handle_disk_script(
    filesystem: String,
    device: String,
    vg: String,
    lv: String,
    partition: u32,
    output: Option<String>,
    dry_run: bool,
) -> Result<()> {
    use crate::disk::{ExpansionScript, FilesystemType, ScriptGenerator};

    let fs_type: FilesystemType = filesystem
        .parse()
        .map_err(|e: String| anyhow!("{}; use one of: ext4, xfs, lvm, lvm-xfs, btrfs", e))?;
    if partition == 0 {
        anyhow::bail!("--partition must be at least 1");
    }
    validate_lvm_name("volume group", &vg)?;
    validate_lvm_name("logical volume", &lv)?;

    let script_config = ExpansionScript::new(fs_type.clone(), &device)
        .with_lvm(&vg, &lv)
        .with_partition(partition)
        .dry_run(dry_run);

    let script = ScriptGenerator::generate(&script_config)
        .map_err(|e| anyhow::anyhow!("Invalid device path: {}", e))?;
    let oneliner = ScriptGenerator::generate_oneliner_for(&script_config)
        .map_err(|e| anyhow::anyhow!("Invalid device path: {}", e))?;

    if matches!(fs_type, FilesystemType::LVM | FilesystemType::LVMXfs) {
        eprintln!(
            "{}",
            color::muted(&format!(
                "Using volume group '{}', logical volume '{}' and partition {}; change them with --vg, --lv and --partition to match the guest",
                vg, lv, partition
            ))
        );
    }

    if let Some(output_file) = output {
        std::fs::write(&output_file, &script)?;
        println!(
            "{} Script written to: {}",
            color::ok_mark(),
            color::path(&output_file)
        );
        println!();
        println!("{}", color::info("To execute:"));
        println!("  {}", color::command(&format!("chmod +x {}", output_file)));
        println!("  {}", color::command(&format!("sudo ./{}", output_file)));
    } else {
        println!("{}", script);
    }

    println!();
    println!("{}", color::header("Quick One-Liner:"));
    println!("{}", color::command(&oneliner));
    Ok(())
}

/// Sort `disk-usage` rows. Usage is not measured, so only name and size can order them.
pub(crate) fn sort_disk_rows(rows: &mut [DiskRow], sort_by: &str) {
    match sort_by {
        "size" => rows.sort_by(|a, b| {
            let bytes = |r: &DiskRow| r.size.as_deref().and_then(quantity_bytes);
            bytes(b).cmp(&bytes(a))
        }),
        _ => rows.sort_by(|a, b| (&a.vm, &a.disk).cmp(&(&b.vm, &b.disk))),
    }
}

pub async fn handle_disk_usage(
    vm: Option<String>,
    sort_by: String,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::kube::KubeClient;

    let output = one_of("output format", &output, &["table", "json", "yaml"])?;
    let sort_by = sort_by.to_lowercase();
    if sort_by == "usage" || sort_by == "available" {
        anyhow::bail!(
            "cannot sort by {}: guest disk usage is not measured; sort by name or size",
            sort_by
        );
    }
    let sort_by = one_of("--sort-by", &sort_by, &["name", "size"])?;

    let client = KubeClient::new()
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;

    let mut machines = client
        .list_machines_strict(namespace)
        .await
        .map_err(|e| anyhow!("Failed to list machines: {}", e))?;
    if let Some(ref vm_name) = vm {
        machines.retain(|m| m.name() == vm_name);
        if machines.is_empty() {
            anyhow::bail!("Failed to get machine '{vm_name}': not found in '{namespace}'");
        }
    }
    let pvcs = pvc_infos(&client, namespace).await?;

    let mut rows: Vec<DiskRow> = Vec::new();
    for m in &machines {
        rows.extend(machine_disk_rows(m, &pvcs));
    }
    sort_disk_rows(&mut rows, &sort_by);

    if is_structured(&output) {
        return print_structured(&rows, &output);
    }

    println!("{}", color::header("Disk Usage"));
    println!();
    if rows.is_empty() {
        println!("{}", color::muted("No disks found"));
        return Ok(());
    }
    println!(
        "{:<20} {:<16} {:<12} {:<12} {}",
        color::label("MACHINE"),
        color::label("DISK"),
        color::label("SIZE"),
        color::label("PVC PHASE"),
        color::label("USED")
    );
    println!("{}", "-".repeat(78));
    for r in &rows {
        println!(
            "{:<20} {:<16} {:<12} {:<12} {}",
            r.vm,
            r.disk,
            r.size.as_deref().unwrap_or("-"),
            r.phase.as_deref().unwrap_or("-"),
            color::muted("not measured")
        );
    }
    println!();
    println!(
        "{}",
        color::info(&format!(
            "Sorted by: {}. Sizes are what the cluster allocates; usage inside the guest is not measured.",
            sort_by
        ))
    );
    Ok(())
}

// ========== NETWORK HANDLERS ==========

/// One network interface as the machine spec and its running instance report it. Link state is
/// not reported, so there is no state field.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct NetRow {
    pub name: String,
    pub network: Option<String>,
    pub interface_type: &'static str,
    pub model: Option<String>,
    pub mac_address: Option<String>,
    pub ip_address: Option<String>,
}

pub(crate) fn net_row(
    iface: &crate::kube::types::Interface,
    networks: &[crate::kube::types::Network],
    live: &[crate::kube::types::VmiInterface],
) -> NetRow {
    let net = networks.iter().find(|n| n.name == iface.name);
    let mut interface_type = if iface.masquerade.is_some() {
        "masquerade"
    } else if iface.bridge.is_some() {
        "bridge"
    } else if iface.sriov.is_some() {
        "sriov"
    } else {
        "unknown"
    };
    let network = net.and_then(|n| {
        if n.pod.is_some() {
            Some("pod-network".to_string())
        } else if let Some(m) = &n.multus {
            if iface.bridge.is_none() {
                interface_type = "multus";
            }
            Some(m.network_name.clone())
        } else {
            None
        }
    });
    let seen = live
        .iter()
        .find(|l| l.name.as_deref() == Some(iface.name.as_str()));
    NetRow {
        name: iface.name.clone(),
        network,
        interface_type,
        model: iface.model.clone(),
        mac_address: iface
            .mac_address
            .clone()
            .or_else(|| seen.and_then(|l| l.mac.clone())),
        ip_address: seen.and_then(|l| {
            l.ip_address
                .clone()
                .or_else(|| l.ip_addresses.first().cloned())
        }),
    }
}

async fn net_rows(vm: &str, namespace: &str) -> Result<Vec<NetRow>> {
    use crate::kube::KubeClient;

    let client = KubeClient::new()
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;
    let vm_obj = client
        .get_vm(namespace, vm)
        .await
        .map_err(|e| anyhow!("Failed to get machine '{}': {}", vm, e))?;
    // A machine that is not running has no instance; addresses are then simply unknown.
    let live = client
        .get_vmi(namespace, vm)
        .await
        .ok()
        .and_then(|v| v.status)
        .map(|s| s.interfaces)
        .unwrap_or_default();
    let spec = &vm_obj.spec.template.spec;
    let networks = spec.networks.clone().unwrap_or_default();
    let ifaces = spec
        .domain
        .devices
        .as_ref()
        .and_then(|d| d.interfaces.clone())
        .unwrap_or_default();
    Ok(ifaces
        .iter()
        .map(|i| net_row(i, &networks, &live))
        .collect())
}

pub async fn handle_network_list(vm: String, output: String, namespace: &str) -> Result<()> {
    let output = one_of("output format", &output, &["table", "json", "yaml"])?;
    let interfaces = net_rows(&vm, namespace).await?;

    if is_structured(&output) {
        return print_structured(&interfaces, &output);
    }

    println!("{}", color::header(&format!("Network Interfaces: {}", vm)));
    println!();
    if interfaces.is_empty() {
        println!(
            "{}",
            color::muted("No network interfaces found for this machine")
        );
        return Ok(());
    }
    println!(
        "{:<12} {:<15} {:<20} {:<18} {:<12} {}",
        color::label("NAME"),
        color::label("NETWORK"),
        color::label("MAC ADDRESS"),
        color::label("IP ADDRESS"),
        color::label("TYPE"),
        color::label("MODEL")
    );
    println!("{}", "-".repeat(95));
    for iface in &interfaces {
        println!(
            "{:<12} {:<15} {:<20} {:<18} {:<12} {}",
            iface.name,
            iface.network.as_deref().unwrap_or("-"),
            iface.mac_address.as_deref().unwrap_or("-"),
            iface.ip_address.as_deref().unwrap_or("-"),
            iface.interface_type,
            iface.model.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

/// Pick `interface` out of `rows`, or say which ones exist.
pub(crate) fn find_interface(rows: &[NetRow], vm: &str, interface: &str) -> Result<NetRow> {
    rows.iter()
        .find(|r| r.name == interface)
        .cloned()
        .ok_or_else(|| {
            let available = if rows.is_empty() {
                "none".to_string()
            } else {
                rows.iter()
                    .map(|r| r.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            anyhow!(
                "interface {} not found on machine '{}'; available: {}",
                interface,
                vm,
                available
            )
        })
}

pub async fn handle_network_get(
    vm: String,
    interface: String,
    output: String,
    namespace: &str,
) -> Result<()> {
    let output = one_of("output format", &output, &["yaml", "json"])?;
    let rows = net_rows(&vm, namespace).await?;
    let row = find_interface(&rows, &vm, &interface)?;
    print_structured(&row, &output)
}

/// Kairon reports no per-machine network counters, so bandwidth and traffic cannot be shown.
/// The machine is still looked up so a wrong name is reported as such.
async fn network_metrics_unavailable(vm: &str, what: &str, namespace: &str) -> Result<()> {
    crate::kube::KubeClient::new()
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?
        .get_vm(namespace, vm)
        .await
        .map_err(|e| anyhow!("Failed to get machine '{}': {}", vm, e))?;
    anyhow::bail!(
        "network {} is not available: Kairon reports no network usage per machine",
        what
    )
}

pub async fn handle_network_bandwidth(vm: String, namespace: &str) -> Result<()> {
    network_metrics_unavailable(&vm, "bandwidth", namespace).await
}

pub async fn handle_network_traffic(vm: String, namespace: &str) -> Result<()> {
    network_metrics_unavailable(&vm, "traffic", namespace).await
}

/// A Kubernetes NetworkPolicy with the counts the API actually reports.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct PolicyRow {
    pub name: String,
    pub namespace: Option<String>,
    pub ingress_rules: usize,
    pub egress_rules: usize,
    pub selector: std::collections::BTreeMap<String, String>,
}

pub(crate) fn policy_row(p: &k8s_openapi::api::networking::v1::NetworkPolicy) -> PolicyRow {
    let spec = p.spec.as_ref();
    PolicyRow {
        name: p.metadata.name.clone().unwrap_or_default(),
        namespace: p.metadata.namespace.clone(),
        ingress_rules: spec.and_then(|s| s.ingress.as_ref()).map_or(0, |i| i.len()),
        egress_rules: spec.and_then(|s| s.egress.as_ref()).map_or(0, |e| e.len()),
        selector: spec
            .and_then(|s| s.pod_selector.match_labels.clone())
            .unwrap_or_default(),
    }
}

pub async fn handle_network_policies(
    all_namespaces: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    let output = one_of("output format", &output, &["table", "json", "yaml"])?;

    let client = crate::kube::get_client().await?;
    let api: kube::api::Api<k8s_openapi::api::networking::v1::NetworkPolicy> = if all_namespaces {
        kube::api::Api::all(client)
    } else {
        kube::api::Api::namespaced(client, namespace)
    };
    let list = api
        .list(&kube::api::ListParams::default())
        .await
        .map_err(|e| anyhow!("Failed to list network policies: {}", e))?;
    let policies: Vec<PolicyRow> = list.items.iter().map(policy_row).collect();

    if is_structured(&output) {
        return print_structured(&policies, &output);
    }

    println!("{}", color::header("Network Policies"));
    if all_namespaces {
        println!("  Namespace: {}", color::value("All"));
    }
    println!();
    if policies.is_empty() {
        println!("{}", color::muted("No network policies found"));
        return Ok(());
    }
    println!(
        "{:<25} {:<18} {:<9} {:<9} {}",
        color::label("NAME"),
        color::label("NAMESPACE"),
        color::label("INGRESS"),
        color::label("EGRESS"),
        color::label("SELECTOR")
    );
    println!("{}", "-".repeat(80));
    for p in &policies {
        let selector = p
            .selector
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "{:<25} {:<18} {:<9} {:<9} {}",
            p.name,
            p.namespace.as_deref().unwrap_or("-"),
            p.ingress_rules,
            p.egress_rules,
            selector
        );
    }
    Ok(())
}

pub fn handle_network_policy(name: String) -> Result<()> {
    anyhow::bail!(
        "cannot show network policy '{}': policies are not read from the cluster by this command. Use 'kubectl get networkpolicy {}' or the console.",
        name,
        name
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn network_policy_does_not_show_simulated_data() {
        let err = handle_network_policy("p".to_string()).unwrap_err();
        assert!(err.to_string().contains("cannot show network policy"));
    }

    use super::*;

    // ===== derive_vm_name_from_snapshot tests =====

    #[test]
    fn test_derive_vm_name_standard() {
        // Strips from the last "-snapshot" onward, leaving just the VM name
        assert_eq!(
            derive_vm_name_from_snapshot("myvm-snapshot-20240101"),
            "myvm"
        );
    }

    #[test]
    fn test_derive_vm_name_simple() {
        assert_eq!(derive_vm_name_from_snapshot("web-snapshot"), "web");
    }

    #[test]
    fn test_derive_vm_name_no_snapshot_suffix() {
        assert_eq!(
            derive_vm_name_from_snapshot("myvm-backup-123"),
            "myvm-backup-123"
        );
    }

    #[test]
    fn test_derive_vm_name_multiple_snapshot() {
        // Strips from the last "-snapshot" onward
        assert_eq!(
            derive_vm_name_from_snapshot("snapshot-vm-snapshot"),
            "snapshot-vm"
        );
    }

    #[test]
    fn test_derive_vm_name_empty() {
        assert_eq!(derive_vm_name_from_snapshot(""), "");
    }

    // ===== default_restore_target_name tests =====

    #[test]
    fn test_default_restore_target_name_standard() {
        assert_eq!(
            default_restore_target_name("myvm-snap-001"),
            "myvm-snap-001-restored"
        );
    }

    #[test]
    fn test_default_restore_target_name_simple() {
        assert_eq!(default_restore_target_name("backup"), "backup-restored");
    }

    #[test]
    fn test_default_restore_target_name_empty() {
        assert_eq!(default_restore_target_name(""), "-restored");
    }

    #[test]
    fn test_default_restore_target_name_with_hyphens() {
        assert_eq!(default_restore_target_name("a-b-c"), "a-b-c-restored");
    }

    #[test]
    fn test_default_restore_target_name_already_restored() {
        assert_eq!(
            default_restore_target_name("snap-restored"),
            "snap-restored-restored"
        );
    }

    // ===== output / enum validation =====

    #[test]
    fn one_of_rejects_unknown_values() {
        assert_eq!(
            one_of("output format", "JSON", &["table", "json"]).unwrap(),
            "json"
        );
        let e = one_of("output format", "xml", &["table", "json"])
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown output format 'xml'"), "{e}");
        assert!(e.contains("table, json"), "{e}");
    }

    #[test]
    fn quantity_bytes_reads_kubernetes_quantities() {
        assert_eq!(quantity_bytes("10Gi"), Some(10 * 1024 * 1024 * 1024));
        assert_eq!(quantity_bytes("500M"), Some(500_000_000));
        assert_eq!(quantity_bytes("1.5Ti"), Some(1_649_267_441_664));
        assert_eq!(quantity_bytes("Gi"), None);
        assert_eq!(quantity_bytes("10"), None);
        assert_eq!(quantity_bytes("ten"), None);
    }

    // ===== monitor-top sorting =====

    fn report(
        name: &str,
        cpu: Option<f64>,
        host: Option<u64>,
        rw: Option<(u64, u64)>,
    ) -> crate::monitoring::PerformanceReport {
        let mut m = crate::monitoring::VMMetrics::new();
        m.cpu.usage_percent = cpu;
        m.memory.host_bytes = host;
        m.disk.read_bytes_total = rw.map(|x| x.0);
        m.disk.write_bytes_total = rw.map(|x| x.1);
        crate::monitoring::PerformanceAnalyzer::with_default_thresholds().analyze(name, &m)
    }

    fn names(r: &[crate::monitoring::PerformanceReport]) -> Vec<&str> {
        r.iter().map(|x| x.vm_name.as_str()).collect()
    }

    #[test]
    fn monitor_top_sorts_by_each_key_and_puts_unmeasured_last() {
        let mut r = vec![
            report("none", None, None, None),
            report("low", Some(10.0), Some(1), Some((1, 1))),
            report("high", Some(90.0), Some(9), Some((50, 50))),
        ];
        sort_reports(&mut r, "cpu");
        assert_eq!(names(&r), ["high", "low", "none"]);
        sort_reports(&mut r, "memory");
        assert_eq!(names(&r), ["high", "low", "none"]);
        sort_reports(&mut r, "disk");
        assert_eq!(names(&r), ["high", "low", "none"]);
    }

    #[test]
    fn monitor_top_rejects_an_unknown_sort_key() {
        assert!(one_of("--sort-by", "ram", &TOP_SORT_KEYS).is_err());
        assert!(one_of("--sort-by", "score", &TOP_SORT_KEYS).is_ok());
    }

    #[tokio::test]
    async fn monitor_live_refuses_a_zero_interval() {
        let e = handle_monitor_live("vm".into(), 0, "ns").await.unwrap_err();
        assert!(e.to_string().contains("--interval"), "{e}");
    }

    #[tokio::test]
    async fn monitor_compare_needs_two_machines_and_a_known_format() {
        let e = handle_monitor_compare(vec!["a".into()], "table".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("at least 2"), "{e}");
        let e = handle_monitor_compare(vec!["a".into(), "b".into()], "xml".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"), "{e}");
    }

    #[tokio::test]
    async fn monitor_stats_and_top_reject_unknown_values_before_any_cluster_call() {
        let e = handle_monitor_stats("a".into(), "xml".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"), "{e}");
        let e = handle_monitor_top(false, "ram".into(), 5, "table".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown --sort-by"), "{e}");
        let e = handle_monitor_top(false, "cpu".into(), 5, "xml".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"), "{e}");
    }

    // ===== disk-expand =====

    fn pvc_vol(name: &str, claim: &str) -> crate::kube::types::Volume {
        crate::kube::types::Volume {
            name: name.into(),
            persistent_volume_claim: Some(crate::kube::types::PersistentVolumeClaimVolumeSource {
                claim_name: claim.into(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn disk_expand_only_touches_pvcs_that_belong_to_the_machine() {
        let vols = vec![pvc_vol("root", "web-root"), pvc_vol("data", "web-data")];
        assert_eq!(
            resolve_pvc_claim("web", &vols, "data", None).unwrap(),
            "web-data"
        );
        assert_eq!(
            resolve_pvc_claim("web", &vols, "web-root", None).unwrap(),
            "web-root"
        );
        assert_eq!(
            resolve_pvc_claim("web", &vols, "x", Some("web-data")).unwrap(),
            "web-data"
        );
        let e = resolve_pvc_claim("web", &vols, "data", Some("db-data"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("does not belong to machine 'web'"), "{e}");
        assert!(e.contains("web-root"), "{e}");
        let e = resolve_pvc_claim("web", &vols, "nope", None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("no PVC-backed disk 'nope'"), "{e}");
        let e = resolve_pvc_claim("web", &[], "nope", None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("none"), "{e}");
    }

    #[test]
    fn disk_expand_refuses_shrink_and_same_size() {
        assert_eq!(
            expansion_increase("10Gi", "30Gi").unwrap(),
            20 * 1024 * 1024 * 1024
        );
        let e = expansion_increase("50Gi", "20Gi").unwrap_err().to_string();
        assert!(e.contains("refusing to shrink"), "{e}");
        let e = expansion_increase("20Gi", "20Gi").unwrap_err().to_string();
        assert!(e.contains("nothing to expand"), "{e}");
        assert!(expansion_increase("unknown", "20Gi").is_err());
        assert!(expansion_increase("10Gi", "lots").is_err());
    }

    // ===== disk-health / disk-usage =====

    #[test]
    fn disk_rows_never_invent_usage_and_list_each_disk_once() {
        let mut pvcs = std::collections::HashMap::new();
        pvcs.insert(
            "web-data".to_string(),
            PvcInfo {
                requested: Some("20Gi".into()),
                capacity: Some("10Gi".into()),
                phase: Some("Bound".into()),
            },
        );
        let vols = vec![
            pvc_vol("data", "web-data"),
            pvc_vol("scratch", "gone"),
            crate::kube::types::Volume {
                name: "tmp".into(),
                empty_disk: Some(crate::kube::types::EmptyDiskSource {
                    capacity: "1Gi".into(),
                }),
                ..Default::default()
            },
            crate::kube::types::Volume {
                name: "ci".into(),
                ..Default::default()
            },
        ];
        let rows = disk_rows("web", &vols, &pvcs);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.usage_percent.is_none()));
        assert_eq!(rows[0].size.as_deref(), Some("20Gi"));
        assert_eq!(rows[0].capacity.as_deref(), Some("10Gi"));
        assert_eq!(rows[0].phase.as_deref(), Some("Bound"));
        // PVC missing from the namespace: nothing is made up
        assert_eq!(rows[1].size, None);
        assert_eq!(rows[1].phase, None);
        assert_eq!(rows[2].source, "emptyDisk");
        assert_eq!(rows[2].size.as_deref(), Some("1Gi"));
        let json = serde_json::to_value(&rows[0]).unwrap();
        assert!(json["usage_percent"].is_null());
    }

    #[test]
    fn disk_usage_lists_the_root_disk_made_from_the_image() {
        let m: crate::kairon::Machine = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"image": {"imageRef": "ubuntu", "diskSize": "40Gi"},
                     "disks": [{"name": "data", "claimName": "web-data"}]}
        }))
        .unwrap();
        let rows = machine_disk_rows(&m, &Default::default());
        let got: Vec<_> = rows
            .iter()
            .map(|r| (r.disk.as_str(), r.size.as_deref()))
            .collect();
        assert_eq!(got, [("root", Some("40Gi")), ("data", None)]);
    }

    #[test]
    fn disk_usage_sorts_by_name_or_size_only() {
        let mk = |vm: &str, disk: &str, size: &str| DiskRow {
            vm: vm.into(),
            disk: disk.into(),
            source: "pvc",
            pvc: None,
            size: Some(size.into()),
            capacity: None,
            phase: None,
            usage_percent: None,
        };
        let mut rows = vec![
            mk("b", "d", "5Gi"),
            mk("a", "z", "50Gi"),
            mk("a", "y", "1Gi"),
        ];
        sort_disk_rows(&mut rows, "name");
        assert_eq!((rows[0].vm.as_str(), rows[0].disk.as_str()), ("a", "y"));
        sort_disk_rows(&mut rows, "size");
        assert_eq!(rows[0].size.as_deref(), Some("50Gi"));
    }

    #[tokio::test]
    async fn disk_usage_refuses_to_sort_by_unmeasured_columns() {
        for key in ["usage", "available"] {
            let e = handle_disk_usage(None, key.into(), "table".into(), "ns")
                .await
                .unwrap_err();
            assert!(e.to_string().contains("not measured"), "{e}");
        }
        let e = handle_disk_usage(None, "colour".into(), "table".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown --sort-by"), "{e}");
        let e = handle_disk_usage(None, "name".into(), "csv".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"), "{e}");
    }

    #[tokio::test]
    async fn disk_health_rejects_unknown_output() {
        let e = handle_disk_health("vm".into(), false, "csv".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"), "{e}");
    }

    // ===== disk-script =====

    fn script(fs: &str, vg: &str, lv: &str, part: u32) -> Result<()> {
        handle_disk_script(
            fs.into(),
            "/dev/vda".into(),
            vg.into(),
            lv.into(),
            part,
            None,
            true,
        )
    }

    #[test]
    fn disk_script_rejects_unknown_filesystem_and_unsafe_names() {
        let e = script("zfs", "vg", "lv", 3).unwrap_err().to_string();
        assert!(e.contains("Unknown filesystem type: zfs"), "{e}");
        assert!(script("lvm", "vg; rm -rf /", "lv", 3).is_err());
        assert!(script("lvm", "vg", "", 3).is_err());
        assert!(script("lvm", "vg", "lv", 0).is_err());
        assert!(script("lvm", "data-vg", "data_lv", 2).is_ok());
    }

    #[test]
    fn lvm_names_are_validated() {
        assert!(validate_lvm_name("vg", "ubuntu-vg").is_ok());
        assert!(validate_lvm_name("vg", "-bad").is_err());
        assert!(validate_lvm_name("vg", "a b").is_err());
        assert!(validate_lvm_name("vg", "$(x)").is_err());
    }

    // ===== network =====

    fn iface(name: &str, bridge: bool, mac: Option<&str>) -> crate::kube::types::Interface {
        crate::kube::types::Interface {
            name: name.into(),
            model: Some("virtio".into()),
            mac_address: mac.map(String::from),
            masquerade: if bridge {
                None
            } else {
                Some(Default::default())
            },
            bridge: if bridge {
                Some(Default::default())
            } else {
                None
            },
            sriov: None,
            ports: None,
            boot_order: None,
        }
    }

    fn live(name: &str, ip: &str, mac: &str) -> crate::kube::types::VmiInterface {
        crate::kube::types::VmiInterface {
            name: Some(name.into()),
            ip_address: Some(ip.into()),
            ip_addresses: vec![],
            mac: Some(mac.into()),
            interface_name: None,
        }
    }

    #[test]
    fn net_row_reports_only_what_the_spec_and_instance_say() {
        let nets = vec![crate::kube::types::Network {
            name: "default".into(),
            pod: Some(Default::default()),
            multus: None,
        }];
        // stopped machine: no MAC (not in spec), no IP
        let r = net_row(&iface("default", false, None), &nets, &[]);
        assert_eq!(r.mac_address, None);
        assert_eq!(r.ip_address, None);
        assert_eq!(r.interface_type, "masquerade");
        assert_eq!(r.network.as_deref(), Some("pod-network"));
        // running machine: address and MAC come from the instance
        let r = net_row(
            &iface("default", false, None),
            &nets,
            &[live("default", "10.0.0.5", "aa:bb")],
        );
        assert_eq!(r.ip_address.as_deref(), Some("10.0.0.5"));
        assert_eq!(r.mac_address.as_deref(), Some("aa:bb"));
        // spec MAC wins; interface with no binding is "unknown", not bridge
        let mut i = iface("x", true, Some("02:00"));
        i.bridge = None;
        let r = net_row(&i, &[], &[]);
        assert_eq!(r.mac_address.as_deref(), Some("02:00"));
        assert_eq!(r.interface_type, "unknown");
        assert_eq!(r.network, None);
    }

    #[test]
    fn network_get_names_the_available_interfaces_when_missing() {
        let rows = vec![
            net_row(&iface("eth1", true, None), &[], &[]),
            net_row(&iface("eth2", true, None), &[], &[]),
        ];
        assert_eq!(find_interface(&rows, "vm", "eth2").unwrap().name, "eth2");
        let e = find_interface(&rows, "vm", "eth9").unwrap_err().to_string();
        assert_eq!(
            e,
            "interface eth9 not found on machine 'vm'; available: eth1, eth2"
        );
        let e = find_interface(&[], "vm", "eth0").unwrap_err().to_string();
        assert!(e.ends_with("available: none"), "{e}");
    }

    #[tokio::test]
    async fn network_list_and_get_reject_unknown_output() {
        let e = handle_network_list("vm".into(), "csv".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"), "{e}");
        let e = handle_network_get("vm".into(), "eth0".into(), "table".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"), "{e}");
        let e = handle_network_policies(false, "csv".into(), "ns")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"), "{e}");
    }

    #[test]
    fn policy_row_counts_real_rules() {
        use k8s_openapi::api::networking::v1::{
            NetworkPolicy, NetworkPolicyEgressRule, NetworkPolicyIngressRule, NetworkPolicySpec,
        };
        let p = NetworkPolicy {
            metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
                name: Some("p".into()),
                namespace: Some("ns".into()),
                ..Default::default()
            },
            spec: Some(NetworkPolicySpec {
                ingress: Some(vec![
                    NetworkPolicyIngressRule::default(),
                    NetworkPolicyIngressRule::default(),
                ]),
                egress: Some(vec![NetworkPolicyEgressRule::default()]),
                ..Default::default()
            }),
        };
        let r = policy_row(&p);
        assert_eq!((r.ingress_rules, r.egress_rules), (2, 1));
        let none = policy_row(&NetworkPolicy::default());
        assert_eq!((none.ingress_rules, none.egress_rules), (0, 0));
    }
}
