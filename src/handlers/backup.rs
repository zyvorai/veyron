// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Backups, recovery, migration and node evacuation.
//!
//! A "backup" here is a Kairon snapshot (`MachineSnapshot` or FluxVM checkpoint). Every command either does
//! the work or fails with a non-zero exit; nothing prints a success line before it is true, and nothing prints
//! a number the cluster did not report.

use crate::kairon::MachineMigration;
use crate::tui::colors::cli as color;
use anyhow::{Result, anyhow, bail};
use serde::Serialize;

// ========== shared helpers ==========

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fmt {
    Table,
    Json,
    Yaml,
}

fn parse_fmt(s: &str) -> Result<Fmt> {
    match s {
        "table" => Ok(Fmt::Table),
        "json" => Ok(Fmt::Json),
        "yaml" => Ok(Fmt::Yaml),
        other => bail!("unsupported output format '{other}' (use table, json or yaml)"),
    }
}

/// Like [`parse_fmt`] for commands that have no table view.
fn parse_doc_fmt(s: &str) -> Result<Fmt> {
    match parse_fmt(s)? {
        Fmt::Table => bail!("unsupported output format 'table' (use yaml or json)"),
        f => Ok(f),
    }
}

fn print_structured<T: Serialize + ?Sized>(fmt: Fmt, v: &T) -> Result<()> {
    match fmt {
        Fmt::Json => println!("{}", serde_json::to_string_pretty(v)?),
        Fmt::Yaml => print!("{}", serde_yml::to_string(v)?),
        Fmt::Table => bail!("internal error: a table is not structured output"),
    }
    Ok(())
}

fn dash(v: Option<&str>) -> String {
    v.filter(|s| !s.is_empty()).unwrap_or("-").to_string()
}

// ========== backups ==========

fn default_backup_name(vm: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    format!("{}-backup-{}", vm, now.format("%Y%m%d-%H%M%S"))
}

pub async fn handle_backup_create(vm: String, name: Option<String>, namespace: &str) -> Result<()> {
    let backup_name = name.unwrap_or_else(|| default_backup_name(&vm, chrono::Utc::now()));

    // A backup is a Kairon snapshot taken through the SnapshotManager.
    let manager = crate::snapshots::SnapshotManager::new(namespace)
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;
    let snapshot_config = crate::snapshots::SnapshotConfig::new(&vm, &backup_name);
    let info = manager
        .create_snapshot(&snapshot_config)
        .await
        .map_err(|e| e.context("Failed to create backup snapshot"))?;

    println!("Backup:     {}", color::value(&info.name));
    println!("VM:         {}", info.vm_name);
    println!("State:      {}", info.status);
    println!(
        "Ready:      {}",
        if info.ready_to_use { "yes" } else { "no" }
    );
    println!();
    println!(
        "{}",
        color::info(&format!(
            "Use 'veyron backup-get {}' to view details",
            info.name
        ))
    );
    Ok(())
}

fn backup_table(records: &[crate::api::kairon_ops::SnapshotRecord]) -> String {
    let mut out = format!(
        "{:<36} {:<20} {:<14} {:<24} {:<10} {}\n",
        "BACKUP", "VM", "STATE", "TYPE", "SIZE", "AGE"
    );
    for r in records {
        out.push_str(&format!(
            "{:<36} {:<20} {:<14} {:<24} {:<10} {}\n",
            r.name,
            r.vm_name,
            r.status,
            r.type_label,
            dash(r.size.as_deref()),
            r.age
        ));
    }
    out
}

/// What `backup-list` and `backup-get` show: snapshots (MachineSnapshot and FluxVM
/// checkpoints) and MachineBackups.
async fn backup_records(
    kube: &crate::kube::KubeClient,
    namespace: &str,
    vm: Option<&str>,
) -> Result<Vec<crate::api::kairon_ops::SnapshotRecord>> {
    let mut records = crate::api::kairon_ops::list_snapshots(kube, namespace, vm)
        .await
        .map_err(|e| anyhow!("Failed to list snapshots: {}", e))?;
    records.extend(crate::api::kairon_ops::list_backup_records(kube, namespace, vm).await?);
    Ok(records)
}

pub async fn handle_backup_list(vm: Option<String>, output: String, namespace: &str) -> Result<()> {
    let fmt = parse_fmt(&output)?;

    let kube = crate::kube::KubeClient::new().await?;
    let records = backup_records(&kube, namespace, vm.as_deref()).await?;

    if fmt != Fmt::Table {
        return print_structured(fmt, &records);
    }
    if records.is_empty() {
        println!("{}", color::muted("No backups or snapshots found"));
        eprintln!(
            "{}",
            color::info("Create a backup with 'veyron backup-create <vm>'")
        );
        return Ok(());
    }
    print!("{}", backup_table(&records));
    Ok(())
}

/// Picks the snapshot called `name` out of a listing. Backups are snapshots, so this is the lookup
/// `backup-get` runs; a name that is not in the listing is an error, never an invented record.
pub(crate) fn find_backup<'a>(
    records: &'a [crate::api::kairon_ops::SnapshotRecord],
    name: &str,
) -> Result<&'a crate::api::kairon_ops::SnapshotRecord> {
    records
        .iter()
        .find(|r| r.name == name)
        .ok_or_else(|| anyhow!("backup '{}' not found", name))
}

pub async fn handle_backup_get(name: String, output: String, namespace: &str) -> Result<()> {
    let fmt = parse_doc_fmt(&output)?;
    let kube = crate::kube::KubeClient::new().await?;
    let records = backup_records(&kube, namespace, None).await?;
    print_structured(fmt, find_backup(&records, &name)?)
}

/// The MachineBackup `name` refers to, if it names one and no snapshot: `backup-list` shows both, and
/// snapshots (what `backup-create` makes) come first.
fn machine_backup<'a>(
    records: &'a [crate::api::kairon_ops::SnapshotRecord],
    name: &str,
) -> Option<&'a crate::api::kairon_ops::SnapshotRecord> {
    find_backup(records, name)
        .ok()
        .filter(|r| r.kind == crate::api::kairon_ops::KIND_BACKUP)
}

pub async fn handle_backup_delete(name: String, yes: bool, namespace: &str) -> Result<()> {
    log::debug!("Using namespace: {}", namespace);

    if !yes {
        let confirmed = super::confirm(&format!("Delete backup '{}'?", name))?;
        if !confirmed {
            println!("{}", color::muted("Cancelled"));
            return Ok(());
        }
    }

    println!("{}", color::header(&format!("Deleting Backup: {}", name)));
    println!();

    let kube = crate::kube::KubeClient::new().await?;
    let records = backup_records(&kube, namespace, None).await?;
    if machine_backup(&records, &name).is_some() {
        crate::api::kairon_ops::delete_backup(&kube, namespace, &name)
            .await
            .map_err(|e| anyhow!("Failed to delete backup: {}", e))?;
        println!("{}", color::success("Backup deleted successfully"));
        return Ok(());
    }

    // Delete actual VirtualMachineSnapshot via SnapshotManager
    let manager = crate::snapshots::SnapshotManager::new(namespace)
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;

    manager
        .delete_snapshot(&name)
        .await
        .map_err(|e| anyhow!("Failed to delete backup: {}", e))?;

    println!("{}", color::success("Backup deleted successfully"));
    Ok(())
}

/// Name of the machine a restore creates when `--target` is not given. Kubernetes names stop at 63 characters,
/// so a long VM name is cut to leave room for the suffix.
fn default_restore_target(vm: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let suffix = format!("-restored-{}", now.format("%Y%m%d-%H%M%S"));
    let stem: String = vm.chars().take(63 - suffix.len()).collect();
    format!("{}{}", stem.trim_end_matches(['-', '.']), suffix)
}

pub async fn handle_backup_restore(
    backup: String,
    target: Option<String>,
    start: bool,
    yes: bool,
    dry_run: bool,
    namespace: &str,
) -> Result<()> {
    // A dry run needs no cluster, so it cannot look up the backup's VM; it says how the name will be chosen.
    let planned_target = match &target {
        Some(t) => format!("VM '{t}'"),
        None => "a new VM named <the backup's VM>-restored-<timestamp>".to_string(),
    };
    if super::dry_run_notice(
        dry_run,
        &format!(
            "would restore backup '{backup}' into {planned_target} (start after restore: {start}); \
             a row of type Backup is restored in place into its own VM instead"
        ),
    ) {
        return Ok(());
    }
    // A script without --yes fails before the cluster is touched.
    if !yes && !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        super::proceed(
            yes,
            &format!("Restore backup '{backup}' into {planned_target}?"),
        )?;
    }
    let kube = crate::kube::KubeClient::new().await?;
    let records = backup_records(&kube, namespace, None).await?;
    let record = find_backup(&records, &backup)?;
    if record.kind == crate::api::kairon_ops::KIND_BACKUP {
        return restore_machine_backup(&kube, namespace, record, target, start, yes).await;
    }
    if !super::proceed(
        yes,
        &format!("Restore backup '{backup}' into {planned_target}?"),
    )? {
        return Ok(());
    }
    let target_vm =
        target.unwrap_or_else(|| default_restore_target(&record.vm_name, chrono::Utc::now()));

    // Restore via RestoreManager (creates VirtualMachineRestore CRD)
    let restore_manager = crate::snapshots::RestoreManager::new(namespace)
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;

    let restore_info = restore_manager
        .restore_to_new_vm(&backup, &target_vm, start)
        .await
        .map_err(|e| anyhow!("Failed to initiate restore: {}", e))?;

    println!("Restore:    {}", color::value(&restore_info.name));
    println!("Backup:     {}", backup);
    println!("Target VM:  {}", restore_info.target_vm_name);
    println!("Start:      {}", if start { "yes" } else { "no" });
    println!();
    println!(
        "{}",
        color::info(&format!(
            "Restore requested; it has not finished. Check the machine with 'veyron get {}'",
            restore_info.target_vm_name
        ))
    );
    Ok(())
}

/// Kairon restores a MachineBackup into the machine it was taken from, which must be Halted, so
/// `--target` and `--start` cannot apply and the question says what is overwritten.
async fn restore_machine_backup(
    kube: &crate::kube::KubeClient,
    namespace: &str,
    record: &crate::api::kairon_ops::SnapshotRecord,
    target: Option<String>,
    start: bool,
    yes: bool,
) -> Result<()> {
    let (backup, vm) = (&record.name, &record.vm_name);
    in_place_only(backup, vm, target.as_deref(), start)?;
    if !super::proceed(
        yes,
        &format!("Restore backup '{backup}' in place, overwriting the disks of VM '{vm}'?"),
    )? {
        return Ok(());
    }
    let restore = crate::api::kairon_ops::restore_backup(kube, namespace, backup)
        .await
        .map_err(|e| anyhow!("Failed to initiate restore: {}", e))?;
    println!("Restore:    {}", color::value(&restore));
    println!("Backup:     {backup}");
    println!("Target VM:  {vm} (in place)");
    println!();
    println!(
        "{}",
        color::info(&format!(
            "Restore requested; it has not finished. Start the machine with 'veyron start {vm}' once it has"
        ))
    );
    Ok(())
}

fn in_place_only(backup: &str, vm: &str, target: Option<&str>, start: bool) -> Result<()> {
    if let Some(t) = target.filter(|t| *t != vm) {
        bail!(
            "'{backup}' is a MachineBackup, which restores only into its own VM '{vm}', not '{t}'; leave out --target"
        );
    }
    if start {
        bail!(
            "'{backup}' is a MachineBackup, which restores while the VM is halted; leave out --start and run `veyron start {vm}` when the restore has finished"
        );
    }
    Ok(())
}

/// A backup check that finds a Failed verdict is a failed command, so scripts can rely on the exit code.
fn verification_verdict(
    report: &crate::backup::verify::VerificationReport,
    name: &str,
) -> Result<()> {
    if report.status == crate::backup::verify::VerificationStatus::Failed {
        bail!(
            "verification of backup '{}' failed ({} failed check(s))",
            name,
            report.error_count
        );
    }
    Ok(())
}

pub async fn handle_backup_verify(name: String, namespace: &str) -> Result<()> {
    use crate::backup::verify::{VerificationRunner, VerificationStatus, VerificationType};

    println!("{}", color::header(&format!("Verifying Backup: {}", name)));
    println!();

    // The checks read the snapshot object (exists, ready, not failed); they never read disk contents.
    let report = VerificationRunner::verify(&name, namespace, VerificationType::Standard).await;

    println!(
        "  Status:       {}",
        match report.status {
            VerificationStatus::Passed => color::success("Passed"),
            VerificationStatus::Failed => color::error("Failed"),
            VerificationStatus::Warning => color::warning("Warning"),
            _ => report.status.to_string(),
        }
    );
    for check in &report.checks {
        if check.message.is_empty() {
            println!("  - {}: {}", check.check_name, check.description);
        } else {
            println!(
                "  - {}: {} ({})",
                check.check_name, check.description, check.message
            );
        }
    }
    println!("  Checks run:   {}", report.checks.len());
    println!("  Warnings:     {}", report.warning_count);
    println!("  Errors:       {}", report.error_count);
    println!();
    println!(
        "{}",
        color::muted(
            "These checks look at the snapshot's recorded state; disk contents are not read."
        )
    );
    verification_verdict(&report, &name)
}

// ========== backup schedules ==========

/// The schedules out of `kairon_backup_schedules::list`'s reply.
fn schedule_rows(reply: &serde_json::Value) -> Vec<serde_json::Value> {
    reply
        .get("schedules")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// What the cluster says stops schedules from working (CRD missing, no capable node).
fn schedule_prerequisites_missing(reply: &serde_json::Value) -> Vec<String> {
    reply
        .pointer("/prerequisites/missing")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|m| m.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn schedule_table(rows: &[serde_json::Value]) -> String {
    let text = |r: &serde_json::Value, k: &str| match r.get(k) {
        Some(serde_json::Value::String(s)) => dash(Some(s)),
        Some(serde_json::Value::Null) | None => "-".to_string(),
        Some(v) => v.to_string(),
    };
    let mut out = format!(
        "{:<28} {:<20} {:<8} {:<10} {:<16} {:<9} {:<22} {}\n",
        "NAME", "MACHINES", "EVERY", "FULL", "BUCKET", "SUSPENDED", "LAST BACKUP", "NEXT RUN"
    );
    for r in rows {
        let machines = r
            .get("machines")
            .and_then(|m| m.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|m| m.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "{:<28} {:<20} {:<8} {:<10} {:<16} {:<9} {:<22} {}\n",
            text(r, "name"),
            machines,
            text(r, "every"),
            text(r, "full_every"),
            text(r, "bucket"),
            if r.get("suspended").and_then(|v| v.as_bool()) == Some(true) {
                "yes"
            } else {
                "no"
            },
            text(r, "last_backup"),
            text(r, "next_run"),
        ));
        for p in r
            .get("problems")
            .and_then(|p| p.as_array())
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str())
        {
            out.push_str(&format!("    problem: {p}\n"));
        }
    }
    out
}

pub async fn handle_backup_schedules(output: String, namespace: &str) -> Result<()> {
    let fmt = parse_fmt(&output)?;
    // The cluster's MachineBackupPolicy objects, the same list `GET /backup-schedules` serves.
    let kube = crate::kube::KubeClient::new().await?;
    let reply = crate::api::kairon_backup_schedules::list(&kube, namespace)
        .await
        .map_err(|e| anyhow!("Failed to list backup schedules: {}", e))?;
    let rows = schedule_rows(&reply);
    for missing in schedule_prerequisites_missing(&reply) {
        eprintln!("warning: {missing}");
    }

    if fmt != Fmt::Table {
        return print_structured(fmt, &rows);
    }
    if rows.is_empty() {
        println!("{}", color::muted("No backup schedules found"));
        eprintln!(
            "{}",
            color::info("Create one with 'veyron backup-schedule-create'")
        );
        return Ok(());
    }
    print!("{}", schedule_table(&rows));
    Ok(())
}

/// What `backup-schedule-create` was given.
#[derive(Debug, Clone, Default)]
pub struct ScheduleArgs {
    pub name: String,
    pub schedule: String,
    pub vm: Option<String>,
    pub full_every: Option<String>,
    pub keep_hourly: u32,
    pub keep_daily: u32,
    pub keep_monthly: u32,
    pub s3_endpoint: Option<String>,
    pub s3_bucket: Option<String>,
    pub s3_region: Option<String>,
    pub s3_prefix: Option<String>,
    pub credentials_secret: Option<String>,
    pub encryption_key_secret: Option<String>,
}

/// `hourly`, `daily`, `weekly` and `monthly` stand for the interval they say; anything else is passed on as an
/// interval (`30m`, `6h`, `1d`) for the validator to accept or refuse.
fn schedule_interval(word: &str) -> String {
    match word {
        "hourly" => "1h",
        "daily" => "1d",
        "weekly" => "7d",
        "monthly" => "30d",
        other => other,
    }
    .to_string()
}

/// The request the cluster's schedule API takes, or the reason it cannot be built. Nothing is created here.
pub(crate) fn build_schedule_request(
    a: ScheduleArgs,
    namespace: &str,
) -> Result<crate::api::kairon_backup_schedules::ScheduleRequest> {
    use crate::api::kairon_backup_schedules::{S3Target, ScheduleRequest};

    let vm =
        a.vm.filter(|v| !v.is_empty() && v != "all")
            .ok_or_else(|| {
                anyhow!("--vm <machine> is required: a backup schedule covers exactly one machine")
            })?;
    let mut missing = Vec::new();
    if a.s3_endpoint.is_none() {
        missing.push("--s3-endpoint");
    }
    if a.s3_bucket.is_none() {
        missing.push("--s3-bucket");
    }
    if a.credentials_secret.is_none() {
        missing.push("--credentials-secret");
    }
    if !missing.is_empty() {
        bail!("backups go to S3 storage; missing {}", missing.join(", "));
    }
    let req = ScheduleRequest {
        namespace: namespace.to_string(),
        vm_name: vm,
        name: Some(a.name).filter(|n| !n.is_empty()),
        every: schedule_interval(&a.schedule),
        full_every: a.full_every,
        keep_hourly: a.keep_hourly,
        keep_daily: a.keep_daily,
        keep_monthly: a.keep_monthly,
        s3: S3Target {
            endpoint: a.s3_endpoint.unwrap_or_default(),
            bucket: a.s3_bucket.unwrap_or_default(),
            region: a.s3_region,
            prefix: a.s3_prefix,
            credentials_secret: a.credentials_secret.unwrap_or_default(),
        },
        encryption_key_secret: a.encryption_key_secret,
    };
    crate::api::kairon_backup_schedules::validate(&req)
        .map_err(|e| anyhow!("{}", format!("{e}").replace(" (invalid)", "")))?;
    Ok(req)
}

pub async fn handle_backup_schedule_create(args: ScheduleArgs, namespace: &str) -> Result<()> {
    let req = build_schedule_request(args, namespace)?;
    let kube = crate::kube::KubeClient::new().await?;
    // The same call `POST /backup-schedules` makes.
    let row = crate::api::kairon_backup_schedules::create(&kube, &req)
        .await
        .map_err(|e| {
            anyhow!(
                "Failed to create backup schedule: {}",
                format!("{e:#}")
                    .replace(" (conflict)", "")
                    .replace(" (invalid)", "")
            )
        })?;
    print!("{}", schedule_table(&[row]));
    Ok(())
}

// ========== recovery ==========

fn recovery_plans_api(client: kube::Client, ns: &str) -> kube::Api<kube::api::DynamicObject> {
    let gvk = kube::api::GroupVersionKind::gvk(
        "fleet.kairon.zyvor.dev",
        "v1alpha1",
        "MachineRecoveryPlan",
    );
    let ar = kube::api::ApiResource::from_gvk_with_plural(&gvk, "machinerecoveryplans");
    kube::Api::namespaced_with(client, ns, &ar)
}

async fn fetch_recovery_plan(
    kube: &crate::kube::KubeClient,
    ns: &str,
    name: &str,
) -> Result<kube::api::DynamicObject> {
    recovery_plans_api(kube.client(), ns)
        .get_opt(name)
        .await
        .map_err(|e| anyhow!("Failed to read recovery plan: {}", e))?
        .ok_or_else(|| {
            anyhow!(
                "recovery plan '{name}' not found in namespace '{ns}' (or Kairon's MachineRecoveryPlan CRD is not installed)"
            )
        })
}

fn recovery_plan_view(p: &kube::api::DynamicObject) -> serde_json::Value {
    serde_json::json!({
        "name": p.metadata.name,
        "namespace": p.metadata.namespace,
        "spec": p.data.get("spec"),
        "status": p.data.get("status"),
    })
}

pub async fn handle_recovery_plan(name: String, output: String, namespace: &str) -> Result<()> {
    let fmt = parse_doc_fmt(&output)?;
    let kube = crate::kube::KubeClient::new().await?;
    let plan = fetch_recovery_plan(&kube, namespace, &name).await?;
    print_structured(fmt, &recovery_plan_view(&plan))
}

/// What `recovery-execute` will do: the newest snapshot of every VM, restored when it is ready.
struct RecoverySteps<'a> {
    restore: Vec<&'a crate::snapshots::SnapshotInfo>,
    /// The newest snapshot of these VMs is not ready, so they will not be recovered.
    not_ready: Vec<&'a crate::snapshots::SnapshotInfo>,
}

/// `snapshots` must be sorted newest first (`SnapshotManager::list_snapshots_sorted`). Dry run and real run
/// both use this, so the preview is what runs.
fn recovery_steps(snapshots: &[crate::snapshots::SnapshotInfo]) -> RecoverySteps<'_> {
    let mut seen = std::collections::HashSet::new();
    let mut steps = RecoverySteps {
        restore: Vec::new(),
        not_ready: Vec::new(),
    };
    for snap in snapshots {
        if !seen.insert(snap.vm_name.clone()) {
            continue;
        }
        if snap.ready_to_use {
            steps.restore.push(snap);
        } else {
            steps.not_ready.push(snap);
        }
    }
    steps
}

fn recovery_incomplete(restored: usize, failed: usize, skipped: usize) -> Result<()> {
    if failed + skipped == 0 {
        return Ok(());
    }
    bail!(
        "recovery incomplete: {restored} restore(s) requested, {failed} failed, {skipped} skipped (newest snapshot not ready)"
    )
}

pub async fn handle_recovery_execute(
    plan: String,
    dry_run: bool,
    yes: bool,
    namespace: &str,
) -> Result<()> {
    let kube = crate::kube::KubeClient::new().await?;
    // The named plan must exist.
    fetch_recovery_plan(&kube, namespace, &plan).await?;

    let manager = crate::snapshots::SnapshotManager::new(namespace)
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;
    let snapshots = manager
        .list_snapshots_sorted(None)
        .await
        .map_err(|e| anyhow!("Failed to list snapshots: {}", e))?;
    if snapshots.is_empty() {
        bail!(
            "No snapshots found in namespace '{}'. Cannot execute recovery without snapshots.",
            namespace
        );
    }
    let steps = recovery_steps(&snapshots);

    println!(
        "{}",
        color::header(&format!(
            "Recovery plan '{}' in namespace '{}'",
            plan, namespace
        ))
    );
    eprintln!(
        "{}",
        color::muted(
            "veyron does not interpret the plan's own steps: it restores the newest ready snapshot of every VM in the namespace."
        )
    );
    println!("Restores (a checkpoint restores in place; a disk snapshot creates a new machine):");
    for (i, snap) in steps.restore.iter().enumerate() {
        println!(
            "  {}. VM '{}' from snapshot '{}'",
            i + 1,
            snap.vm_name,
            snap.name
        );
    }
    for snap in &steps.not_ready {
        println!(
            "  {} VM '{}' will be SKIPPED: newest snapshot '{}' is not ready",
            color::warn_mark(),
            snap.vm_name,
            snap.name
        );
    }
    if steps.restore.is_empty() {
        bail!("nothing to restore: no VM has a ready snapshot");
    }

    if dry_run {
        println!();
        println!("{}", color::info("Dry run: nothing was changed"));
        return Ok(());
    }
    if !super::proceed(
        yes,
        &format!(
            "Restore {} VM(s) from their newest snapshot in namespace '{}'?",
            steps.restore.len(),
            namespace
        ),
    )? {
        return Ok(());
    }

    let restore_manager = crate::snapshots::RestoreManager::new(namespace)
        .await
        .map_err(|e| anyhow!("Failed to connect to Kubernetes: {}", e))?;

    let mut restored = 0usize;
    let mut failed = 0usize;
    for snap in &steps.restore {
        match restore_manager
            .restore_in_place(&snap.vm_name, &snap.name, true)
            .await
        {
            Ok(info) => {
                println!(
                    "  {} Restore '{}' requested for VM '{}'",
                    color::ok_mark(),
                    info.name,
                    snap.vm_name
                );
                restored += 1;
            }
            Err(e) => {
                eprintln!(
                    "  {} Failed to restore VM '{}': {}",
                    color::err_mark(),
                    snap.vm_name,
                    e
                );
                failed += 1;
            }
        }
    }

    println!();
    println!(
        "  Requested: {}  Failed: {}  Skipped (not ready): {}",
        restored,
        failed,
        steps.not_ready.len()
    );
    recovery_incomplete(restored, failed, steps.not_ready.len())?;
    println!();
    println!(
        "{}",
        color::info("Restores were requested; they have not necessarily finished")
    );
    Ok(())
}

// ========== migration ==========

fn parse_migration_type(s: &str) -> Result<crate::migration::MigrationType> {
    use crate::migration::MigrationType;
    match s {
        "live" => Ok(MigrationType::Live),
        "offline" => Ok(MigrationType::Offline),
        "post-copy" => Ok(MigrationType::PostCopy),
        other => bail!("unknown migration type '{other}' (use live, offline or post-copy)"),
    }
}

/// The `MachineMigration` request for a migration type: live and post-copy ask for a live migration (never a
/// silent cold one), offline asks for a cold one.
fn migrate_request(
    t: &crate::migration::MigrationType,
    target: Option<&str>,
    force: bool,
) -> crate::api::vm_backend::MigrateRequest {
    use crate::migration::MigrationType;
    let mut req = crate::api::vm_backend::MigrateRequest {
        target_node: target.filter(|t| !t.is_empty()).map(str::to_string),
        force,
        ..Default::default()
    };
    match t {
        MigrationType::Offline => req.strategy = Some("cold".to_string()),
        MigrationType::PostCopy => {
            req.strategy = Some("live".to_string());
            req.options.mode = Some("post-copy".to_string());
        }
        MigrationType::Live => req.strategy = Some("live".to_string()),
    }
    req
}

fn migration_steps(t: &crate::migration::MigrationType) -> Vec<&'static str> {
    use crate::migration::MigrationType;
    match t {
        MigrationType::Live => vec![
            "Validate the source and target nodes",
            "Copy memory to the target while the VM keeps running",
            "Pause the VM briefly for the final sync",
            "Resume the VM on the target node",
        ],
        MigrationType::PostCopy => vec![
            "Validate the source and target nodes",
            "Start the VM on the target node after a short initial memory copy",
            "Fetch remaining memory pages from the source on demand",
        ],
        MigrationType::Offline => vec![
            "Validate the source and target nodes",
            "Stop the VM",
            "Move its disks to the target node",
            "Start the VM on the target node",
        ],
    }
}

pub async fn handle_migrate(
    vm: String,
    target_node: Option<String>,
    migration_type: String,
    plan: bool,
    yes: bool,
    namespace: &str,
) -> Result<()> {
    let mig_type = parse_migration_type(&migration_type)?;
    let kube = crate::kube::KubeClient::new().await?;
    let source = kube
        .get_vm_node(namespace, &vm)
        .await
        .map_err(|e| anyhow!("Failed to read VM '{}': {}", vm, e))?;
    let source_text = dash(source.as_deref());
    let target_text = target_node
        .clone()
        .unwrap_or_else(|| "(chosen by the scheduler)".to_string());

    if plan {
        println!("{}", color::header("Migration Plan:"));
        println!("  VM:           {}", color::value(&vm));
        println!("  Source:       {}", source_text);
        println!("  Target:       {}", color::value(&target_text));
        println!("  Type:         {}", mig_type.as_str());
        println!();
        println!("{}", color::header("Expected steps:"));
        for (i, step) in migration_steps(&mig_type).iter().enumerate() {
            println!("  {}. {}", i + 1, step);
        }
        println!();
        println!("{}", color::info("Nothing was changed"));
        return Ok(());
    }

    if !super::proceed(
        yes,
        &format!(
            "Migrate VM '{}' from {} to {} ({})?",
            vm,
            source_text,
            target_text,
            mig_type.as_str()
        ),
    )? {
        return Ok(());
    }

    let req = migrate_request(&mig_type, target_node.as_deref(), false);
    let migration_name = crate::api::vm_backend::VmBackend::for_client(&kube)
        .migrate(namespace, &vm, &req)
        .await
        .map_err(|e| anyhow!("Failed to create migration: {}", e))?;

    println!("Migration:  {}", color::value(&migration_name));
    println!("VM:         {}", vm);
    println!("Source:     {}", source_text);
    println!("Target:     {}", target_text);
    println!("Type:       {}", mig_type.as_str());
    println!();
    println!(
        "{}",
        color::info(&format!(
            "Migration created; it has not finished. Follow it with 'veyron migration-status {}'",
            vm
        ))
    );
    Ok(())
}

/// A `MachineMigration` as the cluster reports it; nothing is derived or estimated.
#[derive(Debug, Clone, Serialize, PartialEq)]
struct MigrationRow {
    name: String,
    namespace: String,
    vm: String,
    /// The controller's own `status.phase`, unchanged.
    phase: String,
    source_node: Option<String>,
    target_node: Option<String>,
    strategy: Option<String>,
    ram_transferred: Option<u64>,
    ram_total: Option<u64>,
    total_time_ms: Option<u64>,
    downtime_ms: Option<u64>,
    message: Option<String>,
    created: Option<String>,
}

fn migration_row(m: &MachineMigration) -> MigrationRow {
    let st = m.status.as_ref();
    MigrationRow {
        name: m.metadata.name.clone().unwrap_or_default(),
        namespace: m.metadata.namespace.clone().unwrap_or_default(),
        vm: m.spec.machine_name.clone(),
        phase: st
            .and_then(|s| s.phase.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "Unknown".to_string()),
        source_node: st.and_then(|s| s.source_node.clone()),
        target_node: st.and_then(|s| s.target_node.clone()),
        strategy: st
            .and_then(|s| s.effective_strategy.clone())
            .or_else(|| m.spec.strategy.clone()),
        ram_transferred: st.and_then(|s| s.ram_transferred),
        ram_total: st.and_then(|s| s.ram_total),
        total_time_ms: st.and_then(|s| s.total_time_ms),
        downtime_ms: st.and_then(|s| s.downtime_ms),
        message: st.and_then(|s| s.message.clone()),
        created: m
            .metadata
            .creation_timestamp
            .as_ref()
            .map(|t| t.0.to_rfc3339()),
    }
}

/// RAM copied so far, only when the controller reports both numbers; "-" otherwise (never a guess).
fn migration_progress(r: &MigrationRow) -> String {
    match (r.ram_transferred, r.ram_total) {
        (Some(done), Some(total)) if total > 0 => {
            format!("RAM {}%", (done.min(total) * 100) / total)
        }
        _ => "-".to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhaseClass {
    Succeeded,
    Failed,
    Active,
}

fn phase_class(phase: &str) -> PhaseClass {
    match phase {
        "Succeeded" | "Completed" => PhaseClass::Succeeded,
        "Failed" | "Cancelled" | "Canceled" | "Aborted" => PhaseClass::Failed,
        _ => PhaseClass::Active,
    }
}

/// Phases `--state` accepts (matched whole, ignoring case).
const KNOWN_PHASES: &[&str] = &[
    "pending",
    "running",
    "succeeded",
    "completed",
    "failed",
    "cancelled",
    "aborted",
    "blocked",
    "needsrecovery",
    "cutover",
];

fn parse_state_filter(s: &str) -> Result<String> {
    let lower = s.to_ascii_lowercase();
    if KNOWN_PHASES.contains(&lower.as_str()) {
        Ok(lower)
    } else {
        bail!(
            "unknown migration state '{}' (use one of: {})",
            s,
            KNOWN_PHASES.join(", ")
        )
    }
}

/// The newest migration of exactly this VM (not one whose name merely contains it).
fn latest_migration_of<'a>(
    items: &'a [MachineMigration],
    vm: &str,
) -> Option<&'a MachineMigration> {
    items
        .iter()
        .filter(|m| m.spec.machine_name == vm)
        .max_by_key(|m| m.metadata.creation_timestamp.clone())
}

fn print_migration_detail(r: &MigrationRow) {
    println!("  Migration: {}", r.name);
    println!(
        "  Phase:     {}",
        match phase_class(&r.phase) {
            PhaseClass::Succeeded => color::success(&r.phase),
            PhaseClass::Failed => color::error(&r.phase),
            PhaseClass::Active => color::info(&r.phase),
        }
    );
    println!("  Progress:  {}", migration_progress(r));
    println!("  Source:    {}", dash(r.source_node.as_deref()));
    println!("  Target:    {}", dash(r.target_node.as_deref()));
    println!("  Strategy:  {}", dash(r.strategy.as_deref()));
    if let Some(ms) = r.total_time_ms {
        println!("  Total:     {}ms", ms);
    }
    if let Some(ms) = r.downtime_ms {
        println!("  Downtime:  {}ms", ms);
    }
    println!("  Created:   {}", dash(r.created.as_deref()));
    if let Some(msg) = r.message.as_deref().filter(|m| !m.is_empty()) {
        println!("  Message:   {}", msg);
    }
}

pub async fn handle_migration_status(
    vm: String,
    watch: bool,
    interval: u64,
    namespace: &str,
) -> Result<()> {
    let client = crate::kube::get_client().await?;
    let api: kube::api::Api<MachineMigration> = kube::api::Api::namespaced(client, namespace);

    let mut first = true;
    loop {
        if !first {
            println!("\n{}", "═".repeat(60));
        }
        first = false;

        let items = api
            .list(&kube::api::ListParams::default())
            .await
            .map_err(|e| anyhow!("Failed to list migrations: {}", e))?
            .items;
        let Some(m) = latest_migration_of(&items, &vm) else {
            bail!(
                "no migrations found for VM '{}' in namespace '{}'",
                vm,
                namespace
            );
        };
        let row = migration_row(m);

        println!("{}", color::header(&format!("Migration Status: {}", vm)));
        print_migration_detail(&row);

        if !watch {
            return Ok(());
        }
        match phase_class(&row.phase) {
            PhaseClass::Succeeded => {
                println!();
                println!("{}", color::info("Migration reached terminal state"));
                return Ok(());
            }
            PhaseClass::Failed => bail!("migration '{}' ended in phase {}", row.name, row.phase),
            PhaseClass::Active => {}
        }

        tokio::select! {
            _ = tokio::time::sleep(tokio::time::Duration::from_secs(interval)) => {}
            _ = tokio::signal::ctrl_c() => { return Ok(()); }
        }
    }
}

fn migration_table(rows: &[MigrationRow], with_namespace: bool) -> String {
    let mut out = String::new();
    if with_namespace {
        out.push_str(&format!("{:<16} ", "NAMESPACE"));
    }
    out.push_str(&format!(
        "{:<24} {:<14} {:<12} {:<12} {:<18} {:<18} {}\n",
        "VM", "PHASE", "PROGRESS", "STRATEGY", "SOURCE", "TARGET", "MIGRATION"
    ));
    for r in rows {
        if with_namespace {
            out.push_str(&format!("{:<16} ", r.namespace));
        }
        out.push_str(&format!(
            "{:<24} {:<14} {:<12} {:<12} {:<18} {:<18} {}\n",
            r.vm,
            r.phase,
            migration_progress(r),
            dash(r.strategy.as_deref()),
            dash(r.source_node.as_deref()),
            dash(r.target_node.as_deref()),
            r.name
        ));
    }
    out
}

pub async fn handle_migration_list(
    all_namespaces: bool,
    state: Option<String>,
    output: String,
    namespace: &str,
) -> Result<()> {
    let fmt = parse_fmt(&output)?;
    let wanted = state.as_deref().map(parse_state_filter).transpose()?;

    let client = crate::kube::get_client().await?;
    let api: kube::api::Api<MachineMigration> = if all_namespaces {
        kube::api::Api::all(client)
    } else {
        kube::api::Api::namespaced(client, namespace)
    };
    let items = api
        .list(&kube::api::ListParams::default())
        .await
        .map_err(|e| anyhow!("Failed to list migrations: {}", e))?
        .items;

    let rows: Vec<MigrationRow> = items
        .iter()
        .map(migration_row)
        .filter(|r| {
            wanted
                .as_deref()
                .is_none_or(|w| r.phase.eq_ignore_ascii_case(w))
        })
        .collect();

    if fmt != Fmt::Table {
        return print_structured(fmt, &rows);
    }
    if rows.is_empty() {
        println!("{}", color::muted("No migrations found"));
        return Ok(());
    }
    print!("{}", migration_table(&rows, all_namespaces));
    Ok(())
}

// ========== node evacuation ==========

const ANN_EVAC_STARTED: &str = "veyron.io/evacuation-started";
const ANN_EVAC_REASON: &str = "veyron.io/evacuation-reason";

/// A machine placed on the node being evacuated.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NodeVm {
    namespace: String,
    name: String,
    priority: u8,
}

impl NodeVm {
    fn label(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }
}

/// The machines placed on `node`, in every namespace. `evacuate-node` and its plan use only this lookup, so they
/// agree.
fn machines_on_node(machines: &[crate::kairon::Machine], node: &str) -> Vec<NodeVm> {
    machines
        .iter()
        .filter(|m| m.node() == Some(node))
        .map(|m| NodeVm {
            namespace: m.namespace().to_string(),
            name: m.name().to_string(),
            priority: m
                .metadata
                .annotations
                .as_ref()
                .and_then(|a| a.get("veyron.io/priority"))
                .and_then(|p| p.parse::<u8>().ok())
                .unwrap_or(50),
        })
        .collect()
}

/// Highest priority first, `max_parallel` machines per batch.
fn evacuation_batches(mut vms: Vec<NodeVm>, max_parallel: u32) -> Vec<Vec<NodeVm>> {
    vms.sort_by_key(|v| std::cmp::Reverse(v.priority));
    vms.chunks(max_parallel.max(1) as usize)
        .map(<[NodeVm]>::to_vec)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum VmOutcome {
    Succeeded,
    Failed(String),
    TimedOut,
}

/// `Some` when the migration reached an end state.
fn outcome_of(phase: &str, message: Option<&str>) -> Option<VmOutcome> {
    match phase_class(phase) {
        PhaseClass::Succeeded => Some(VmOutcome::Succeeded),
        PhaseClass::Failed => Some(VmOutcome::Failed(match message.filter(|m| !m.is_empty()) {
            Some(m) => format!("{phase}: {m}"),
            None => phase.to_string(),
        })),
        PhaseClass::Active => None,
    }
}

fn evacuation_result(
    node: &str,
    ok: usize,
    failed: usize,
    timed_out: usize,
    not_started: usize,
) -> Result<()> {
    if failed + timed_out + not_started == 0 {
        return Ok(());
    }
    bail!(
        "evacuation of node '{node}' incomplete: {ok} migrated, {failed} failed, {timed_out} still running at the timeout, {not_started} not started"
    )
}

/// Waits until each migration is finished or `deadline` passes.
async fn wait_for_migrations(
    client: &kube::Client,
    pending: Vec<(NodeVm, String)>,
    deadline: tokio::time::Instant,
) -> Vec<(NodeVm, VmOutcome)> {
    let mut done = Vec::new();
    let mut pending = pending;
    loop {
        let mut still = Vec::new();
        for (vm, mig) in pending {
            let api: kube::api::Api<MachineMigration> =
                kube::api::Api::namespaced(client.clone(), &vm.namespace);
            match api.get(&mig).await {
                Ok(m) => {
                    let st = m.status.as_ref();
                    let phase = st.and_then(|s| s.phase.as_deref()).unwrap_or("Unknown");
                    match outcome_of(phase, st.and_then(|s| s.message.as_deref())) {
                        Some(o) => done.push((vm, o)),
                        None => still.push((vm, mig)),
                    }
                }
                // A failed read is not a result; keep waiting until the deadline.
                Err(_) => still.push((vm, mig)),
            }
        }
        pending = still;
        if pending.is_empty() {
            return done;
        }
        if tokio::time::Instant::now() >= deadline {
            done.extend(pending.into_iter().map(|(vm, _)| (vm, VmOutcome::TimedOut)));
            return done;
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
    }
}

pub async fn handle_evacuate_node(
    node: String,
    reason: Option<String>,
    max_parallel: u32,
    timeout: u64,
    force: bool,
    plan: bool,
    yes: bool,
) -> Result<()> {
    if max_parallel == 0 {
        bail!("--max-parallel must be at least 1");
    }
    let kube = crate::kube::KubeClient::new().await?;
    let client = kube.client();
    let nodes: kube::Api<k8s_openapi::api::core::v1::Node> = kube::Api::all(client.clone());
    nodes
        .get_opt(&node)
        .await
        .map_err(|e| anyhow!("Failed to read node '{}': {}", node, e))?
        .ok_or_else(|| anyhow!("node '{}' not found", node))?;

    let machines = kube
        .list_machines_strict("all")
        .await
        .map_err(|e| anyhow!("Failed to list machines: {}", e))?;
    let vms = machines_on_node(&machines, &node);
    let total = vms.len();
    let batches = evacuation_batches(vms, max_parallel);

    println!("{}", color::header(&format!("Node Evacuation: {}", node)));
    println!("  Machines:     {} (all namespaces)", total);
    println!("  Max Parallel: {}", max_parallel);
    println!("  Timeout:      {}s", timeout);
    println!("  Force:        {}", if force { "yes" } else { "no" });
    if let Some(r) = &reason {
        println!("  Reason:       {}", r);
    }
    println!();
    if batches.is_empty() {
        println!("  No machines are placed on this node.");
    }
    for (i, batch) in batches.iter().enumerate() {
        let names: Vec<String> = batch.iter().map(NodeVm::label).collect();
        println!("  Batch {}: {}", i + 1, names.join(", "));
    }
    println!();

    if plan {
        println!(
            "{}",
            color::info("Plan only: the node was not cordoned and nothing was migrated")
        );
        return Ok(());
    }

    if !super::proceed(
        yes,
        &format!(
            "Cordon node '{}' and migrate {} machine(s) off it?",
            node, total
        ),
    )? {
        return Ok(());
    }

    // Cordon, and record when and why so evacuation-status can tell this evacuation from older migrations.
    let started = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut annotations = serde_json::json!({ ANN_EVAC_STARTED: started });
    if let Some(r) = &reason {
        annotations[ANN_EVAC_REASON] = serde_json::json!(r);
    }
    nodes
        .patch(
            &node,
            &kube::api::PatchParams::default(),
            &kube::api::Patch::Merge(&serde_json::json!({
                "metadata": { "annotations": annotations },
                "spec": { "unschedulable": true },
            })),
        )
        .await
        .map_err(|e| anyhow!("Failed to cordon node: {}", e))?;
    println!(
        "  {} Node '{}' cordoned (marked unschedulable)",
        color::ok_mark(),
        node
    );

    let backend = crate::api::vm_backend::VmBackend::for_client(&kube);
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(timeout);
    let req = migrate_request(&crate::migration::MigrationType::Live, None, force);
    let (mut ok, mut failed, mut timed_out, mut not_started) = (0usize, 0usize, 0usize, 0usize);

    for batch in batches {
        if tokio::time::Instant::now() >= deadline {
            not_started += batch.len();
            continue;
        }
        let mut pending = Vec::new();
        for vm in batch {
            match backend.migrate(&vm.namespace, &vm.name, &req).await {
                Ok(mig) => {
                    println!("  Started migration {} for {}", mig, vm.label());
                    pending.push((vm, mig));
                }
                Err(e) => {
                    eprintln!(
                        "  {} Failed to migrate {}: {}",
                        color::err_mark(),
                        vm.label(),
                        e
                    );
                    failed += 1;
                }
            }
        }
        for (vm, outcome) in wait_for_migrations(&client, pending, deadline).await {
            match outcome {
                VmOutcome::Succeeded => {
                    println!("  {} Migrated {}", color::ok_mark(), vm.label());
                    ok += 1;
                }
                VmOutcome::Failed(why) => {
                    eprintln!("  {} {} failed: {}", color::err_mark(), vm.label(), why);
                    failed += 1;
                }
                VmOutcome::TimedOut => {
                    eprintln!(
                        "  {} {} still migrating at the timeout (left running)",
                        color::warn_mark(),
                        vm.label()
                    );
                    timed_out += 1;
                }
            }
        }
    }

    println!();
    println!(
        "  Migrated: {}  Failed: {}  Timed out: {}  Not started: {}",
        ok, failed, timed_out, not_started
    );
    evacuation_result(&node, ok, failed, timed_out, not_started)?;
    println!(
        "{}",
        color::success(&format!(
            "Evacuation of node '{}' finished; the node stays cordoned",
            node
        ))
    );
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EvacState {
    Completed,
    Failed,
    InProgress,
    /// Machines remain, nothing is migrating and nothing failed (yet).
    Stalled,
}

impl std::fmt::Display for EvacState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            EvacState::Completed => "Completed",
            EvacState::Failed => "Failed",
            EvacState::InProgress => "In Progress",
            EvacState::Stalled => "Stalled (no migration is running)",
        })
    }
}

fn evacuation_state(active: usize, failed: usize, remaining_on_node: usize) -> EvacState {
    if remaining_on_node == 0 && active == 0 {
        EvacState::Completed
    } else if active > 0 {
        EvacState::InProgress
    } else if failed > 0 {
        EvacState::Failed
    } else {
        EvacState::Stalled
    }
}

/// When `evacuate-node` cordoned the node, from the annotation it leaves.
fn evacuation_started(
    node: &k8s_openapi::api::core::v1::Node,
) -> Option<chrono::DateTime<chrono::Utc>> {
    node.metadata
        .annotations
        .as_ref()?
        .get(ANN_EVAC_STARTED)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&chrono::Utc))
}

pub async fn handle_evacuation_status(node: String, watch: bool) -> Result<()> {
    let kube = crate::kube::KubeClient::new().await?;
    let client = kube.client();
    let nodes: kube::Api<k8s_openapi::api::core::v1::Node> = kube::Api::all(client.clone());
    let node_obj = nodes
        .get_opt(&node)
        .await
        .map_err(|e| anyhow!("Failed to read node '{}': {}", node, e))?
        .ok_or_else(|| anyhow!("node '{}' not found", node))?;
    let Some(started) = evacuation_started(&node_obj) else {
        bail!(
            "no evacuation found for node '{}' (it carries no {} annotation; run 'veyron evacuate-node {}')",
            node,
            ANN_EVAC_STARTED,
            node
        );
    };
    let reason = node_obj
        .metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(ANN_EVAC_REASON).cloned());

    let migrations: kube::Api<MachineMigration> = kube::Api::all(client.clone());
    let mut first = true;
    loop {
        if !first {
            println!("\n{}", "═".repeat(60));
        }
        first = false;

        let items = migrations
            .list(&kube::api::ListParams::default())
            .await
            .map_err(|e| anyhow!("Failed to list migrations: {}", e))?
            .items;
        // Only this evacuation's migrations: from this node, created after it was cordoned.
        let rows: Vec<MigrationRow> = items
            .iter()
            .filter(|m| {
                m.status.as_ref().and_then(|s| s.source_node.as_deref()) == Some(node.as_str())
                    && m.metadata
                        .creation_timestamp
                        .as_ref()
                        .is_some_and(|t| t.0 >= started)
            })
            .map(migration_row)
            .collect();
        let count = |c: PhaseClass| rows.iter().filter(|r| phase_class(&r.phase) == c).count();
        let (migrated, failed, active) = (
            count(PhaseClass::Succeeded),
            count(PhaseClass::Failed),
            count(PhaseClass::Active),
        );
        let remaining = machines_on_node(&kube.list_machines_strict("all").await?, &node).len();
        let state = evacuation_state(active, failed, remaining);

        println!("{}", color::header(&format!("Evacuation Status: {}", node)));
        println!(
            "  State:          {}",
            match state {
                EvacState::Completed => color::success(&state.to_string()),
                EvacState::Failed => color::error(&state.to_string()),
                _ => color::info(&state.to_string()),
            }
        );
        println!("  Cordoned at:    {}", started.to_rfc3339());
        if let Some(r) = &reason {
            println!("  Reason:         {}", r);
        }
        println!("  Migrations:     {}", rows.len());
        println!("  Succeeded:      {}", migrated);
        println!("  In progress:    {}", active);
        println!("  Failed:         {}", failed);
        println!("  Still on node:  {}", remaining);

        if !watch {
            return Ok(());
        }
        match state {
            EvacState::Completed => {
                println!();
                println!("{}", color::info("Evacuation reached terminal state"));
                return Ok(());
            }
            EvacState::Failed => bail!("evacuation of node '{}' failed", node),
            _ => {}
        }
        tokio::select! {
            _ = tokio::time::sleep(tokio::time::Duration::from_secs(5)) => {}
            _ = tokio::signal::ctrl_c() => { return Ok(()); }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_machine_backup_is_restored_only_in_place() {
        assert!(super::in_place_only("b", "web", None, false).is_ok());
        assert!(super::in_place_only("b", "web", Some("web"), false).is_ok());
        let e = super::in_place_only("b", "web", Some("copy"), false).unwrap_err();
        assert!(e.to_string().contains("--target"), "{e}");
        let e = super::in_place_only("b", "web", None, true).unwrap_err();
        assert!(e.to_string().contains("--start"), "{e}");
    }

    use super::*;
    use crate::api::kairon_ops::SnapshotRecord;
    use crate::kairon::{
        Machine, MachineMigration, MachineMigrationSpec, MachineMigrationStatus, MachineSpec,
    };
    use crate::migration::MigrationType;
    use crate::snapshots::SnapshotInfo;
    use chrono::TimeZone;
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;

    fn snap(name: &str) -> SnapshotRecord {
        SnapshotRecord {
            name: name.to_string(),
            vm_name: "vm1".to_string(),
            namespace: "default".to_string(),
            status: "Ready".to_string(),
            ready: true,
            reason: None,
            age: "1m".to_string(),
            kind: "disk",
            type_label: "Disk (CSI)",
            size: None,
            created: None,
            consistency: None,
            require_quiesce: None,
        }
    }

    fn at(secs: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc.timestamp_opt(secs, 0).unwrap()
    }

    #[test]
    fn find_backup_returns_the_named_snapshot() {
        let recs = vec![snap("a"), snap("b")];
        assert_eq!(find_backup(&recs, "b").unwrap().name, "b");
    }

    #[test]
    fn find_backup_errors_for_unknown_name() {
        let recs = vec![snap("a")];
        let err = find_backup(&recs, "nonexist-zzz").unwrap_err().to_string();
        assert!(err.contains("not found"), "{err}");
        assert!(find_backup(&[], "x").is_err());
    }

    #[test]
    fn output_formats_are_validated_not_defaulted() {
        assert_eq!(parse_fmt("json").unwrap(), Fmt::Json);
        assert!(parse_fmt("xml").unwrap_err().to_string().contains("xml"));
        // backup-get has no table view: it must say so instead of printing YAML.
        assert!(parse_doc_fmt("table").is_err());
        assert_eq!(parse_doc_fmt("yaml").unwrap(), Fmt::Yaml);
    }

    #[test]
    fn empty_structured_output_is_an_empty_list() {
        let none: Vec<SnapshotRecord> = vec![];
        assert_eq!(serde_json::to_string_pretty(&none).unwrap(), "[]");
        assert_eq!(serde_yml::to_string(&none).unwrap().trim(), "[]");
    }

    #[test]
    fn backup_table_shows_the_real_state_and_dashes_for_unknown_size() {
        let mut r = snap("b1");
        r.status = "Failed".into();
        let t = backup_table(&[r]);
        assert!(t.lines().next().unwrap().contains("STATE"));
        let row = t.lines().nth(1).unwrap();
        assert!(
            row.contains("b1") && row.contains("Failed") && row.contains(" - "),
            "{row}"
        );
        assert!(!t.contains("GB") && !t.contains('%'), "{t}");
    }

    #[test]
    fn default_names_are_derived_from_the_vm() {
        let now = at(1_700_000_000);
        assert_eq!(
            default_backup_name("web", now),
            "web-backup-20231114-221320"
        );
        let t = default_restore_target("web", now);
        assert_eq!(t, "web-restored-20231114-221320");
        // A custom backup name must not leak into the machine name.
        assert!(!t.contains("backup"));
        let long = default_restore_target(&"v".repeat(80), now);
        assert!(
            long.len() <= 63 && long.ends_with("-restored-20231114-221320"),
            "{long}"
        );
    }

    #[test]
    fn a_failed_verdict_is_an_error_and_warnings_are_not() {
        use crate::backup::verify::{VerificationCheck, VerificationReport, VerificationType};
        let mut ok = VerificationReport::new("b", VerificationType::Standard);
        ok.add_check(VerificationCheck::new("c", "d").passed());
        ok.finalize();
        assert!(verification_verdict(&ok, "b").is_ok());

        let mut warn = VerificationReport::new("b", VerificationType::Standard);
        warn.add_check(VerificationCheck::new("c", "d").warning("in progress"));
        warn.finalize();
        assert!(verification_verdict(&warn, "b").is_ok());

        let mut bad = VerificationReport::new("b", VerificationType::Standard);
        bad.add_check(VerificationCheck::new("c", "d").failed("missing"));
        bad.finalize();
        let e = verification_verdict(&bad, "b").unwrap_err().to_string();
        assert!(e.contains("failed") && e.contains("'b'"), "{e}");
    }

    #[tokio::test]
    async fn verification_without_a_cluster_fails_the_command() {
        use crate::backup::verify::{VerificationRunner, VerificationType};
        let report =
            VerificationRunner::verify("test-backup", "default", VerificationType::Standard).await;
        assert!(verification_verdict(&report, "test-backup").is_err());
    }

    fn schedule_args() -> ScheduleArgs {
        ScheduleArgs {
            name: "nightly".into(),
            schedule: "6h".into(),
            vm: Some("web".into()),
            s3_endpoint: Some("http://minio:9000".into()),
            s3_bucket: Some("vm-backups".into()),
            credentials_secret: Some("s3-backup".into()),
            ..Default::default()
        }
    }

    #[test]
    fn schedule_request_is_built_from_the_flags() {
        let r = build_schedule_request(schedule_args(), "prod").unwrap();
        assert_eq!(r.namespace, "prod");
        assert_eq!(r.vm_name, "web");
        assert_eq!(r.every, "6h");
        assert_eq!(r.schedule_name(), "nightly");
        assert_eq!(r.s3.bucket, "vm-backups");
    }

    #[test]
    fn schedule_words_map_to_intervals() {
        for (w, i) in [
            ("hourly", "1h"),
            ("daily", "1d"),
            ("weekly", "7d"),
            ("monthly", "30d"),
            ("90m", "90m"),
        ] {
            assert_eq!(schedule_interval(w), i);
        }
    }

    #[test]
    fn schedule_create_refuses_what_it_cannot_do() {
        let mut a = schedule_args();
        a.vm = None;
        assert!(
            build_schedule_request(a.clone(), "d")
                .unwrap_err()
                .to_string()
                .contains("--vm")
        );
        a.vm = Some("all".into());
        assert!(build_schedule_request(a, "d").is_err());

        let mut a = schedule_args();
        a.s3_bucket = None;
        a.credentials_secret = None;
        let e = build_schedule_request(a, "d").unwrap_err().to_string();
        assert!(
            e.contains("--s3-bucket") && e.contains("--credentials-secret"),
            "{e}"
        );

        let mut a = schedule_args();
        a.schedule = "whenever".into();
        let e = build_schedule_request(a, "d").unwrap_err().to_string();
        assert!(e.contains("every"), "{e}");
        let mut a = schedule_args();
        a.schedule = "1m".into();
        assert!(
            build_schedule_request(a, "d")
                .unwrap_err()
                .to_string()
                .contains("5m")
        );
    }

    #[test]
    fn schedules_are_read_from_the_api_reply() {
        let reply = serde_json::json!({
            "schedules": [{
                "name": "web-backup", "machines": ["web"], "every": "1h", "full_every": "168h",
                "bucket": "b", "suspended": true, "last_backup": null, "next_run": "2026-01-01T00:00:00Z",
                "problems": ["web: no node"]
            }],
            "prerequisites": { "missing": ["CRD not installed"] }
        });
        let rows = schedule_rows(&reply);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            schedule_prerequisites_missing(&reply),
            vec!["CRD not installed"]
        );
        let t = schedule_table(&rows);
        assert!(
            t.contains("web-backup") && t.contains("yes") && t.contains("problem: web: no node"),
            "{t}"
        );
        assert!(schedule_rows(&serde_json::json!({})).is_empty());
    }

    fn info(vm: &str, name: &str, ready: bool, secs: i64) -> SnapshotInfo {
        let mut i = SnapshotInfo::new(name, vm, "ns");
        i.ready_to_use = ready;
        i.created_at = Some(at(secs));
        i
    }

    #[test]
    fn recovery_steps_pick_the_newest_snapshot_per_vm_and_count_the_unready() {
        // newest first, as list_snapshots_sorted returns them
        let snaps = vec![
            info("a", "a-3", true, 30),
            info("b", "b-2", false, 20),
            info("a", "a-1", true, 10),
            info("b", "b-0", true, 5),
            info("c", "c-1", true, 4),
        ];
        let s = recovery_steps(&snaps);
        let restore: Vec<&str> = s.restore.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(restore, vec!["a-3", "c-1"]);
        // b's newest is not ready: it is reported, and not silently replaced by the older one.
        let skipped: Vec<&str> = s.not_ready.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(skipped, vec!["b-2"]);
    }

    #[test]
    fn recovery_with_failures_or_skips_exits_non_zero() {
        assert!(recovery_incomplete(3, 0, 0).is_ok());
        let e = recovery_incomplete(2, 1, 0).unwrap_err().to_string();
        assert!(e.contains("1 failed"), "{e}");
        let e = recovery_incomplete(2, 0, 1).unwrap_err().to_string();
        assert!(e.contains("1 skipped"), "{e}");
    }

    #[test]
    fn recovery_plan_view_carries_the_objects_spec() {
        let mut o = kube::api::DynamicObject::new(
            "dr",
            &kube::api::ApiResource::from_gvk_with_plural(
                &kube::api::GroupVersionKind::gvk(
                    "fleet.kairon.zyvor.dev",
                    "v1alpha1",
                    "MachineRecoveryPlan",
                ),
                "machinerecoveryplans",
            ),
        )
        .within("ns");
        o.data = serde_json::json!({ "spec": { "x": 1 } });
        let v = recovery_plan_view(&o);
        assert_eq!(v["name"], "dr");
        assert_eq!(v["namespace"], "ns");
        assert_eq!(v["spec"]["x"], 1);
    }

    #[test]
    fn unknown_migration_types_are_rejected() {
        assert_eq!(parse_migration_type("live").unwrap(), MigrationType::Live);
        assert_eq!(
            parse_migration_type("offline").unwrap(),
            MigrationType::Offline
        );
        assert_eq!(
            parse_migration_type("post-copy").unwrap(),
            MigrationType::PostCopy
        );
        let e = parse_migration_type("lvie").unwrap_err().to_string();
        assert!(e.contains("lvie") && e.contains("post-copy"), "{e}");
    }

    #[test]
    fn migrate_request_matches_the_type() {
        let live = migrate_request(&MigrationType::Live, Some("n2"), false);
        assert_eq!(live.strategy.as_deref(), Some("live"));
        assert_eq!(live.target_node.as_deref(), Some("n2"));
        let cold = migrate_request(&MigrationType::Offline, None, false);
        assert_eq!(cold.strategy.as_deref(), Some("cold"));
        assert!(cold.target_node.is_none());
        let pc = migrate_request(&MigrationType::PostCopy, Some(""), true);
        assert_eq!(pc.options.mode.as_deref(), Some("post-copy"));
        assert!(pc.force && pc.target_node.is_none());
    }

    #[test]
    fn plan_steps_differ_by_type_and_cold_has_no_memory_transfer() {
        let cold = migration_steps(&MigrationType::Offline).join(" ");
        assert!(
            cold.contains("Stop the VM") && !cold.to_lowercase().contains("memory"),
            "{cold}"
        );
        assert!(
            migration_steps(&MigrationType::Live)
                .join(" ")
                .contains("memory")
        );
    }

    fn mig(name: &str, vm: &str, phase: &str, secs: i64) -> MachineMigration {
        let mut m = MachineMigration::new(
            name,
            MachineMigrationSpec {
                machine_name: vm.to_string(),
                ..Default::default()
            },
        );
        m.metadata.namespace = Some("default".into());
        m.metadata.creation_timestamp = Some(Time(at(secs)));
        m.status = Some(MachineMigrationStatus {
            phase: Some(phase.to_string()),
            source_node: Some("n1".into()),
            ..Default::default()
        });
        m
    }

    #[test]
    fn migration_lookup_is_an_exact_machine_match_and_picks_the_newest() {
        let items = vec![
            mig("web-mig-1", "web", "Failed", 10),
            mig("web2-mig-1", "web2", "Running", 50),
            mig("web-mig-2", "web", "Succeeded", 20),
        ];
        let m = latest_migration_of(&items, "web").unwrap();
        assert_eq!(m.metadata.name.as_deref(), Some("web-mig-2"));
        assert!(latest_migration_of(&items, "we").is_none());
        assert!(latest_migration_of(&items, "mig").is_none());
    }

    #[test]
    fn the_raw_phase_is_shown_and_progress_is_never_invented() {
        let row = migration_row(&mig("m", "web", "Cutover", 1));
        assert_eq!(row.phase, "Cutover");
        assert_eq!(migration_progress(&row), "-");
        let mut running = mig("m", "web", "Running", 1);
        running.status.as_mut().unwrap().ram_transferred = Some(25);
        running.status.as_mut().unwrap().ram_total = Some(100);
        assert_eq!(migration_progress(&migration_row(&running)), "RAM 25%");
        let mut none = mig("m", "web", "Running", 1);
        none.status = None;
        let r = migration_row(&none);
        assert_eq!(r.phase, "Unknown");
        assert_eq!(migration_progress(&r), "-");
    }

    #[test]
    fn state_filter_is_validated_and_matches_whole_phases() {
        assert_eq!(parse_state_filter("Running").unwrap(), "running");
        let e = parse_state_filter("runn").unwrap_err().to_string();
        assert!(e.contains("runn") && e.contains("succeeded"), "{e}");
        let r = migration_row(&mig("m", "web", "Running", 1));
        assert!(r.phase.eq_ignore_ascii_case("running"));
        assert!(!r.phase.eq_ignore_ascii_case("run"));
    }

    #[test]
    fn migration_table_has_no_percent_for_unknown_progress() {
        let t = migration_table(&[migration_row(&mig("m1", "web", "Pending", 1))], false);
        assert!(
            t.contains("web") && t.contains("Pending") && !t.contains('%'),
            "{t}"
        );
        assert!(migration_table(&[], true).contains("NAMESPACE"));
    }

    fn machine(ns: &str, name: &str, node: Option<&str>, prio: Option<&str>) -> Machine {
        let mut m = Machine::new(
            name,
            MachineSpec {
                node_name: node.map(str::to_string),
                ..Default::default()
            },
        );
        m.metadata.namespace = Some(ns.into());
        if let Some(p) = prio {
            m.metadata.annotations =
                Some([("veyron.io/priority".to_string(), p.to_string())].into());
        }
        m
    }

    #[test]
    fn node_lookup_is_by_placement_in_every_namespace() {
        let ms = vec![
            machine("a", "x", Some("n1"), None),
            machine("b", "x", Some("n1"), Some("90")),
            machine("a", "y", Some("n2"), None),
            machine("a", "z", None, None),
        ];
        let vms = machines_on_node(&ms, "n1");
        assert_eq!(vms.len(), 2);
        assert_eq!(vms[1].priority, 90);
        assert_eq!(vms[0].label(), "a/x");
        assert!(machines_on_node(&ms, "n1-extra").is_empty());
    }

    #[test]
    fn batches_honour_max_parallel_and_priority() {
        let vm = |n: &str, p: u8| NodeVm {
            namespace: "d".into(),
            name: n.into(),
            priority: p,
        };
        let b = evacuation_batches(vec![vm("a", 10), vm("b", 90), vm("c", 50)], 2);
        let names: Vec<Vec<&str>> = b
            .iter()
            .map(|b| b.iter().map(|v| v.name.as_str()).collect())
            .collect();
        assert_eq!(names, vec![vec!["b", "c"], vec!["a"]]);
        assert!(evacuation_batches(vec![], 2).is_empty());
    }

    #[test]
    fn evacuation_is_incomplete_when_anything_failed_timed_out_or_never_started() {
        assert!(evacuation_result("n", 3, 0, 0, 0).is_ok());
        for (f, t, s) in [(1, 0, 0), (0, 1, 0), (0, 0, 1)] {
            let e = evacuation_result("n", 2, f, t, s).unwrap_err().to_string();
            assert!(e.contains("incomplete") && e.contains("'n'"), "{e}");
        }
    }

    #[test]
    fn migration_outcomes_follow_the_phase() {
        assert_eq!(outcome_of("Succeeded", None), Some(VmOutcome::Succeeded));
        assert_eq!(outcome_of("Running", None), None);
        assert_eq!(
            outcome_of("Failed", Some("no capacity")),
            Some(VmOutcome::Failed("Failed: no capacity".into()))
        );
        assert!(matches!(
            outcome_of("Cancelled", None),
            Some(VmOutcome::Failed(_))
        ));
    }

    #[test]
    fn evacuation_state_reports_the_node_not_history() {
        assert_eq!(evacuation_state(0, 0, 0), EvacState::Completed);
        // an old failure does not matter once the node is empty
        assert_eq!(evacuation_state(0, 2, 0), EvacState::Completed);
        assert_eq!(evacuation_state(1, 0, 3), EvacState::InProgress);
        assert_eq!(evacuation_state(0, 1, 2), EvacState::Failed);
        assert_eq!(evacuation_state(0, 0, 2), EvacState::Stalled);
    }

    #[test]
    fn evacuation_start_is_read_from_the_node_annotation() {
        let mut n = k8s_openapi::api::core::v1::Node::default();
        assert!(evacuation_started(&n).is_none());
        n.metadata.annotations = Some(
            [(
                ANN_EVAC_STARTED.to_string(),
                "2026-01-02T03:04:05Z".to_string(),
            )]
            .into(),
        );
        assert_eq!(
            evacuation_started(&n).unwrap().to_rfc3339(),
            "2026-01-02T03:04:05+00:00"
        );
        n.metadata.annotations =
            Some([(ANN_EVAC_STARTED.to_string(), "garbage".to_string())].into());
        assert!(evacuation_started(&n).is_none());
    }
}
