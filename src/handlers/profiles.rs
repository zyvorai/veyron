// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::tui::colors::cli as color;
use anyhow::{Result, anyhow};

pub fn handle_profiles(details: bool, output: String) -> Result<()> {
    use crate::output::format;
    use crate::profiles::PROFILES;

    let fmt = format::parse(&output)?;
    let manager = PROFILES
        .read()
        .map_err(|e| anyhow::anyhow!("Failed to lock profiles: {}", e))?;

    if format::is_structured(fmt) {
        // Always the full record: --details only trims the human view.
        let profiles = manager.list();
        let rows: Vec<_> = profiles
            .iter()
            .map(|p| format::ProfileRow {
                profile: p,
                builtin: manager.is_builtin(&p.name),
            })
            .collect();
        return format::print(&rows, fmt);
    }

    println!("{}", color::header("═══ VM Resource Profiles ═══"));
    println!();

    for profile in manager.list() {
        let prefix = if manager.is_builtin(&profile.name) {
            color::value("•")
        } else {
            color::success("★") // Custom profiles with star
        };

        println!("{} {}", prefix, color::header(&profile.name));
        println!("  {}", color::muted(&profile.description));

        if details {
            println!(
                "  CPU:    {} cores ({} sockets, {} threads)",
                color::resource(&profile.cpu_cores.to_string(), "cpu"),
                profile.cpu_sockets,
                profile.cpu_threads
            );
            println!("  Memory: {}", color::resource(&profile.memory, "memory"));
            println!("  Disk:   {}", color::resource(&profile.disk_size, "disk"));
            println!("  Use cases: {}", profile.use_cases.join(", "));
            println!("  Recommended OS: {}", profile.recommended_os.join(", "));
            println!(
                "  Type: {}",
                if manager.is_builtin(&profile.name) {
                    color::muted("builtin")
                } else {
                    color::success("custom")
                }
            );
        }
        println!();
    }

    println!(
        "{}",
        color::muted("★ = custom profile, • = builtin profile")
    );
    println!(
        "{}",
        color::muted("Use 'veyron profile <name>' for details")
    );
    println!(
        "{}",
        color::muted(
            "Create custom: veyron profile-create <name> --cpus <n> --memory <size> --disk-size <size>"
        )
    );
    Ok(())
}

pub fn handle_profile(name: String, output: String) -> Result<()> {
    use crate::profiles::PROFILES;

    let manager = PROFILES
        .read()
        .map_err(|e| anyhow::anyhow!("Failed to lock profiles: {}", e))?;
    let profile = manager
        .get(&name)
        .ok_or_else(|| anyhow!("Profile not found: {}", name))?;

    match output.as_str() {
        "json" => {
            let json = serde_json::to_string_pretty(&profile)?;
            println!("{}", json);
        }
        _ => {
            let yaml = serde_yml::to_string(&profile)?;
            println!("{}", yaml);
        }
    }
    Ok(())
}

/// Read and parse a profile YAML file for `profile-create --from-file`. The profile's own
/// `name` must match the NAME argument so the file cannot silently create a different profile.
/// Field values are validated by `create_custom` afterwards.
fn load_profile_file(path: &str, expected_name: &str) -> Result<crate::profiles::Profile> {
    use anyhow::Context;

    let content = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the profile file '{path}'"))?;
    if content.trim().is_empty() {
        anyhow::bail!("the profile file '{path}' is empty");
    }
    let profile: crate::profiles::Profile = serde_yml::from_str(&content).with_context(|| {
        format!(
            "the profile file '{path}' is not a valid profile (expected YAML with name, description, \
cpu_cores, cpu_sockets, cpu_threads, memory, disk_size, use_cases, recommended_os)"
        )
    })?;
    if profile.name != expected_name {
        anyhow::bail!(
            "the profile file '{path}' defines profile '{}' but NAME is '{expected_name}'; make them match",
            profile.name
        );
    }
    Ok(profile)
}

#[allow(clippy::too_many_arguments)]
pub fn handle_profile_create(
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
) -> Result<()> {
    use crate::profiles::{PROFILES, Profile};

    let profile = if let Some(file_path) = from_file {
        load_profile_file(&file_path, &name)?
    } else {
        let cpus = cpus.ok_or_else(|| anyhow!("--cpus is required unless --from-file is given"))?;
        let memory =
            memory.ok_or_else(|| anyhow!("--memory is required unless --from-file is given"))?;
        let disk_size = disk_size
            .ok_or_else(|| anyhow!("--disk-size is required unless --from-file is given"))?;
        // Build from arguments
        Profile {
            name: name.clone(),
            description: description
                .clone()
                .unwrap_or_else(|| format!("Custom profile: {}", name)),
            cpu_cores: cpus,
            cpu_sockets: sockets,
            cpu_threads: threads,
            memory,
            disk_size,
            use_cases: use_cases
                .as_ref()
                .map(|s| s.split(',').map(|s| s.trim().to_string()).collect())
                .unwrap_or_default(),
            recommended_os: recommended_os
                .as_ref()
                .map(|s| s.split(',').map(|s| s.trim().to_string()).collect())
                .unwrap_or_default(),
        }
    };

    // Create the profile
    let mut manager = PROFILES
        .write()
        .map_err(|e| anyhow::anyhow!("Failed to lock profiles: {}", e))?;
    manager.create_custom(profile)?;

    println!(
        "{}",
        color::success(&format!("Custom profile '{}' created successfully", name))
    );
    println!(
        "{}",
        color::muted(&format!(
            "  Location: ~/.config/veyron/profiles/{}.yaml",
            name
        ))
    );
    println!(
        "{}",
        color::muted(&format!(
            "  Use with: veyron create <vm-name> --template <os> --profile {}",
            name
        ))
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn handle_profile_edit(
    name: String,
    cpus: Option<u32>,
    sockets: Option<u32>,
    threads: Option<u32>,
    memory: Option<String>,
    disk_size: Option<String>,
    description: Option<String>,
    use_cases: Option<String>,
    recommended_os: Option<String>,
) -> Result<()> {
    use crate::profiles::PROFILES;

    let mut manager = PROFILES
        .write()
        .map_err(|e| anyhow::anyhow!("Failed to lock profiles: {}", e))?;

    // Load existing profile
    let mut profile = manager
        .get(&name)
        .ok_or_else(|| anyhow!("Profile '{}' not found", name))?;

    // Check if builtin
    if manager.is_builtin(&name) {
        anyhow::bail!(
            "Cannot edit builtin profile '{}'. Create a custom profile instead.",
            name
        );
    }

    // Apply updates
    if let Some(c) = cpus {
        profile.cpu_cores = c;
    }
    if let Some(s) = sockets {
        profile.cpu_sockets = s;
    }
    if let Some(t) = threads {
        profile.cpu_threads = t;
    }
    if let Some(m) = memory {
        profile.memory = m.clone();
    }
    if let Some(d) = disk_size {
        profile.disk_size = d.clone();
    }
    if let Some(desc) = description {
        profile.description = desc.clone();
    }
    if let Some(uc) = use_cases {
        profile.use_cases = uc.split(',').map(|s| s.trim().to_string()).collect();
    }
    if let Some(ros) = recommended_os {
        profile.recommended_os = ros.split(',').map(|s| s.trim().to_string()).collect();
    }

    // Update the profile
    manager.update_custom(profile)?;

    println!(
        "{}",
        color::success(&format!("Profile '{}' updated successfully", name))
    );
    Ok(())
}

pub fn handle_profile_delete(name: String, yes: bool) -> Result<()> {
    use crate::profiles::PROFILES;

    let mut manager = PROFILES
        .write()
        .map_err(|e| anyhow::anyhow!("Failed to lock profiles: {}", e))?;

    // Check if builtin
    if manager.is_builtin(&name) {
        anyhow::bail!("Cannot delete builtin profile '{}'", name);
    }

    // Check if exists
    if !manager.exists(&name) {
        anyhow::bail!("Profile '{}' not found", name);
    }

    // Confirm deletion unless --yes flag
    if !yes {
        let confirmed = super::confirm(&format!("Delete custom profile '{}'?", name))?;

        if !confirmed {
            println!("{}", color::muted("Deletion cancelled"));
            return Ok(());
        }
    }

    // Delete the profile
    manager.delete_custom(&name)?;

    println!("{}", color::success(&format!("Profile '{}' deleted", name)));
    Ok(())
}

pub fn handle_blueprints(tag: Option<String>, details: bool) -> Result<()> {
    use crate::blueprints::BLUEPRINTS;
    use crate::tui::colors::cli;

    let manager = BLUEPRINTS
        .read()
        .map_err(|e| anyhow::anyhow!("Failed to lock blueprints: {}", e))?;

    println!("{}", color::header("═══ Multi-VM Blueprints ═══"));
    println!();

    let blueprints = if let Some(tag_filter) = tag {
        manager.search_by_tag(&tag_filter)
    } else {
        manager.list()
    };

    for blueprint in blueprints {
        let prefix = if manager.is_builtin(&blueprint.name) {
            color::value("•")
        } else {
            color::success("★") // Custom blueprints with star
        };

        println!("{} {}", prefix, color::header(&blueprint.name));
        println!("  {}", color::muted(&blueprint.description));
        println!("  VMs: {}", color::value(&blueprint.vms.len().to_string()));
        if details {
            for vm in &blueprint.vms {
                println!(
                    "    {} {} (template: {})",
                    color::value("-"),
                    cli::vm_name(&vm.name),
                    vm.template
                );
            }
            println!("  Tags: {}", blueprint.tags.join(", "));
            println!(
                "  Type: {}",
                if manager.is_builtin(&blueprint.name) {
                    color::muted("builtin")
                } else {
                    color::success("custom")
                }
            );
        }
        println!();
    }

    println!(
        "{}",
        color::muted("★ = custom blueprint, • = builtin blueprint")
    );
    println!(
        "{}",
        color::muted("Use 'veyron blueprint <name>' for details")
    );
    println!(
        "{}",
        color::muted("Create custom: veyron blueprint-create <name> --from-file <file>")
    );
    Ok(())
}

pub fn handle_blueprint(name: String, output: String) -> Result<()> {
    use crate::blueprints::BLUEPRINTS;

    let manager = BLUEPRINTS
        .read()
        .map_err(|e| anyhow::anyhow!("Failed to lock blueprints: {}", e))?;
    let blueprint = manager
        .get(&name)
        .ok_or_else(|| anyhow!("Blueprint not found: {}", name))?;

    match output.as_str() {
        "json" => {
            let json = serde_json::to_string_pretty(&blueprint)?;
            println!("{}", json);
        }
        _ => {
            let yaml = serde_yml::to_string(&blueprint)?;
            println!("{}", yaml);
        }
    }
    Ok(())
}

pub async fn handle_deploy(
    blueprint: String,
    prefix: Option<String>,
    start: bool,
    dry_run: bool,
    namespace: String,
) -> Result<()> {
    use crate::blueprints::BLUEPRINTS;
    use crate::kube;
    use crate::profiles::PROFILES;
    use crate::templates::TEMPLATES;
    use crate::tui::colors::cli;

    // Clone blueprint data and drop lock before any await points
    let bp = {
        let manager = BLUEPRINTS
            .read()
            .map_err(|e| anyhow::anyhow!("Failed to lock blueprints: {}", e))?;
        manager
            .get(&blueprint)
            .ok_or_else(|| anyhow!("Blueprint not found: {}", blueprint))?
            .clone()
    };

    let vm_prefix = prefix.unwrap_or_else(|| blueprint.clone());

    println!(
        "{}",
        color::info(&format!("Deploying blueprint: {}", blueprint))
    );
    println!("  Description: {}", bp.description);
    println!("  VMs to create: {}", bp.vms.len());
    println!();

    // Templates bake the cluster DNS into guest cloud-init, so ask for it before building them.
    if !dry_run {
        crate::handlers::vm::learn_api_endpoint().await;
    }

    // Resolve every VM (template, profile, overrides) and order them by depends_on before
    // anything is created, so a bad template or profile name fails the run with nothing
    // half-deployed. This also applies to --dry-run.
    let plan = {
        let profiles = PROFILES
            .read()
            .map_err(|e| anyhow::anyhow!("Failed to lock profiles: {}", e))?;
        build_deploy_plan(
            &bp,
            &vm_prefix,
            &namespace,
            start,
            |t| TEMPLATES.get(t),
            |p| profiles.get(p),
        )?
    };

    if dry_run {
        println!("{}", color::info("Dry run - VMs that would be created:"));
        for (i, step) in plan.iter().enumerate() {
            println!("  {}. {}", i + 1, cli::vm_name(&step.config.name));
            println!("     Template: {}", step.spec.template);
            if let Some(profile_name) = &step.spec.profile {
                println!(
                    "     Profile: {} ({}, {})",
                    profile_name,
                    color::resource(&step.config.cpu.cores.to_string(), "cpu"),
                    color::resource(&step.config.memory.size, "memory")
                );
            }
            if !step.spec.depends_on.is_empty() {
                println!("     Depends on: {}", step.spec.depends_on.join(", "));
            }
            println!();
        }
        return Ok(());
    }

    let client = kube::KubeClient::new().await?;

    let mut created: Vec<String> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    let mut failed_specs: std::collections::HashSet<String> = std::collections::HashSet::new();

    for step in &plan {
        let vm_name = step.config.name.clone();

        // A VM whose dependency was not created is not created either.
        if let Some(dep) = step
            .spec
            .depends_on
            .iter()
            .find(|d| failed_specs.contains(*d))
        {
            println!(
                "{}",
                cli::error(&format!(
                    "Skipping VM '{}': dependency '{}' was not created",
                    vm_name, dep
                ))
            );
            failed_specs.insert(step.spec.name.clone());
            failed.push((vm_name, format!("dependency '{}' was not created", dep)));
            continue;
        }

        println!("{}", color::info(&format!("Creating VM: {}", vm_name)));
        match client.create_vm(&step.config).await {
            Ok(_) => {
                if start {
                    println!(
                        "{}",
                        cli::success(&format!(
                            "VM '{}' created, start requested (check `veyron status {}`)",
                            vm_name, vm_name
                        ))
                    );
                } else {
                    println!(
                        "{}",
                        cli::success(&format!("VM '{}' created (stopped)", vm_name))
                    );
                }
                created.push(vm_name);
            }
            Err(e) => {
                println!(
                    "{}",
                    cli::error(&format!("Failed to create VM '{}': {}", vm_name, e))
                );
                failed_specs.insert(step.spec.name.clone());
                failed.push((vm_name, e.to_string()));
            }
        }
        println!();
    }

    if !failed.is_empty() {
        eprintln!(
            "Created {} of {} VM(s): {}",
            created.len(),
            plan.len(),
            if created.is_empty() {
                "none".to_string()
            } else {
                created.join(", ")
            }
        );
        for (n, why) in &failed {
            eprintln!("  failed: {n}: {why}");
        }
        return Err(anyhow!(
            "Blueprint '{}' deployment incomplete: {} of {} VM(s) not created",
            blueprint,
            failed.len(),
            plan.len()
        ));
    }

    println!(
        "{}",
        cli::success(&format!(
            "Blueprint deployment complete: {} VM(s) created",
            created.len()
        ))
    );
    Ok(())
}

/// One resolved VM of a blueprint deployment.
pub(crate) struct DeployStep {
    pub spec: crate::blueprints::VMSpec,
    pub config: crate::config::VMConfig,
}

/// Resolve every VM of `bp` into a creatable config and order the result so a VM comes after
/// everything it `depends_on`. Collects every unknown template/profile and any dependency
/// problem and fails with all of them, so nothing is created from a blueprint that cannot be
/// deployed in full.
pub(crate) fn build_deploy_plan(
    bp: &crate::blueprints::Blueprint,
    prefix: &str,
    namespace: &str,
    start: bool,
    template: impl Fn(&str) -> Option<crate::config::VMConfig>,
    profile: impl Fn(&str) -> Option<crate::profiles::Profile>,
) -> Result<Vec<DeployStep>> {
    if bp.vms.is_empty() {
        anyhow::bail!(
            "Blueprint '{}' defines no VMs, so there is nothing to deploy",
            bp.name
        );
    }
    let mut problems: Vec<String> = Vec::new();
    let mut steps: Vec<DeployStep> = Vec::new();

    for vm_spec in &bp.vms {
        let vm_name = format!("{}-{}", prefix, vm_spec.name);
        let Some(mut config) = template(&vm_spec.template) else {
            problems.push(format!(
                "VM '{}': template not found: {}",
                vm_spec.name, vm_spec.template
            ));
            continue;
        };
        config.name = vm_name;
        config.namespace = namespace.to_string();

        if let Some(profile_name) = &vm_spec.profile {
            match profile(profile_name) {
                Some(p) => {
                    config.cpu.cores = p.cpu_cores;
                    config.cpu.sockets = p.cpu_sockets;
                    config.cpu.threads = p.cpu_threads;
                    config.memory.size = p.memory.clone();
                }
                None => {
                    problems.push(format!(
                        "VM '{}': profile not found: {}",
                        vm_spec.name, profile_name
                    ));
                    continue;
                }
            }
        }
        if let Some(cpu) = vm_spec.cpu {
            config.cpu.cores = cpu;
        }
        if let Some(ref memory) = vm_spec.memory {
            config.memory.size = memory.clone();
        }
        if let Some(ref disk_size) = vm_spec.disk_size {
            if let Some(disk) = config.disks.first_mut() {
                disk.size = disk_size.clone();
            }
        }
        for (k, v) in &vm_spec.labels {
            config.labels.insert(k.clone(), v.clone());
        }
        config.set_start(start);
        steps.push(DeployStep {
            spec: vm_spec.clone(),
            config,
        });
    }

    // Order by depends_on (stable: declared order is kept among independent VMs).
    let names: std::collections::HashSet<&str> = bp.vms.iter().map(|v| v.name.as_str()).collect();
    for vm in &bp.vms {
        for dep in &vm.depends_on {
            if !names.contains(dep.as_str()) {
                problems.push(format!(
                    "VM '{}' depends on '{}' which is not in the blueprint",
                    vm.name, dep
                ));
            }
        }
    }
    if !problems.is_empty() {
        anyhow::bail!(
            "Blueprint '{}' cannot be deployed:\n  {}",
            bp.name,
            problems.join("\n  ")
        );
    }

    let mut ordered: Vec<DeployStep> = Vec::with_capacity(steps.len());
    let mut placed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut remaining = steps;
    while !remaining.is_empty() {
        let before = remaining.len();
        let mut next = Vec::new();
        for step in remaining {
            if step.spec.depends_on.iter().all(|d| placed.contains(d)) {
                placed.insert(step.spec.name.clone());
                ordered.push(step);
            } else {
                next.push(step);
            }
        }
        remaining = next;
        if remaining.len() == before {
            anyhow::bail!(
                "Blueprint '{}' has a circular dependency involving: {}",
                bp.name,
                remaining
                    .iter()
                    .map(|s| s.spec.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    Ok(ordered)
}

pub fn handle_blueprint_create(
    name: String,
    from_file: String,
    description: Option<String>,
) -> Result<()> {
    use crate::blueprints::{BLUEPRINTS, Blueprint};
    use anyhow::Context;

    // Load blueprint from file
    let content = std::fs::read_to_string(from_file).context("Failed to read blueprint file")?;
    let mut blueprint: Blueprint =
        serde_yml::from_str(&content).context("Failed to parse blueprint YAML")?;

    // Override name if provided
    blueprint.name = name.clone();

    // Override description if provided
    if let Some(desc) = description {
        blueprint.description = desc.clone();
    }

    // Create the blueprint
    let mut manager = BLUEPRINTS
        .write()
        .map_err(|e| anyhow::anyhow!("Failed to lock blueprints: {}", e))?;
    manager.create_custom(blueprint)?;

    println!(
        "{}",
        color::success(&format!("Custom blueprint '{}' created successfully", name))
    );
    println!(
        "{}",
        color::muted(&format!(
            "  Location: ~/.config/veyron/blueprints/{}.yaml",
            name
        ))
    );
    println!(
        "{}",
        color::muted(&format!("  Deploy with: veyron deploy {}", name))
    );
    Ok(())
}

pub fn handle_blueprint_edit(name: String, description: Option<String>) -> Result<()> {
    use crate::blueprints::BLUEPRINTS;

    let mut manager = BLUEPRINTS
        .write()
        .map_err(|e| anyhow::anyhow!("Failed to lock blueprints: {}", e))?;

    // Load existing blueprint
    let mut blueprint = manager
        .get(&name)
        .ok_or_else(|| anyhow!("Blueprint '{}' not found", name))?;

    // Check if builtin
    if manager.is_builtin(&name) {
        anyhow::bail!(
            "Cannot edit builtin blueprint '{}'. Create a custom blueprint instead.",
            name
        );
    }

    // Apply updates
    if let Some(desc) = description {
        blueprint.description = desc.clone();
    }

    // Update the blueprint
    manager.update_custom(blueprint)?;

    println!(
        "{}",
        color::success(&format!("Blueprint '{}' updated successfully", name))
    );
    Ok(())
}

pub fn handle_blueprint_delete(name: String, yes: bool) -> Result<()> {
    use crate::blueprints::BLUEPRINTS;

    let mut manager = BLUEPRINTS
        .write()
        .map_err(|e| anyhow::anyhow!("Failed to lock blueprints: {}", e))?;

    // Check if builtin
    if manager.is_builtin(&name) {
        anyhow::bail!("Cannot delete builtin blueprint '{}'", name);
    }

    // Check if exists
    if !manager.exists(&name) {
        anyhow::bail!("Blueprint '{}' not found", name);
    }

    // Confirm deletion unless --yes flag
    if !yes {
        use dialoguer::Confirm;

        let confirmed = Confirm::new()
            .with_prompt(format!("Delete custom blueprint '{}'?", name))
            .default(false)
            .interact()?;

        if !confirmed {
            println!("{}", color::muted("Deletion cancelled"));
            return Ok(());
        }
    }

    // Delete the blueprint
    manager.delete_custom(&name)?;

    println!(
        "{}",
        color::success(&format!("Blueprint '{}' deleted", name))
    );
    Ok(())
}

pub fn handle_blueprint_validate(file: String, detailed: bool) -> Result<()> {
    use crate::blueprints::{Blueprint, validator};
    use anyhow::Context;

    // Load blueprint from file
    let content = std::fs::read_to_string(&file).context("Failed to read blueprint file")?;
    let blueprint: Blueprint =
        serde_yml::from_str(&content).context("Failed to parse blueprint YAML")?;

    println!(
        "{}",
        color::header(&format!("═══ Validating Blueprint: {} ═══", blueprint.name))
    );
    println!();

    // Validate the blueprint
    match validator::validate_blueprint(&blueprint) {
        Ok(_) => {
            println!("{}", color::success("Blueprint validation passed"));
            println!();
            println!("  Name: {}", color::value(&blueprint.name));
            println!("  Description: {}", blueprint.description);
            println!("  VMs: {}", blueprint.vms.len());

            if detailed {
                println!();
                println!("{}", color::header("VM Specifications:"));
                for vm in &blueprint.vms {
                    println!("  • {}", color::value(&vm.name));
                    println!("    Template: {}", vm.template);
                    if let Some(profile) = &vm.profile {
                        println!("    Profile: {}", profile);
                    }
                    if !vm.depends_on.is_empty() {
                        println!("    Depends on: {}", vm.depends_on.join(", "));
                    }
                }

                println!();
                println!("{}", color::header("Deployment Order:"));
                match validator::resolve_deployment_order(&blueprint.vms) {
                    Ok(order) => {
                        for (i, vm_name) in order.iter().enumerate() {
                            println!("  {}. {}", i + 1, color::value(vm_name));
                        }
                    }
                    Err(e) => {
                        println!("  {}", color::error(&format!("Error: {}", e)));
                    }
                }
            }
        }
        Err(e) => {
            return Err(anyhow!("Blueprint validation failed: {}", e));
        }
    }
    Ok(())
}

pub async fn handle_health(
    target: String,
    detailed: bool,
    namespace: String,
    output: String,
) -> Result<()> {
    use crate::config::VMConfigBuilder;
    use crate::health::VMHealthReport;
    use crate::kube;
    use crate::tui::colors::cli;
    use std::fs;

    let fmt = crate::output::format::parse(&output)?;
    let structured = crate::output::format::is_structured(fmt);

    if !structured {
        println!(
            "{}",
            color::header(&format!("═══ Health Check: {} ═══", target))
        );
        println!();
    }

    // Try to load as config file first
    let config = if std::path::Path::new(&target).exists() {
        let content = fs::read_to_string(&target)?;
        if target.ends_with(".json") {
            serde_json::from_str(&content)?
        } else {
            serde_yml::from_str(&content)?
        }
    } else {
        // Try to get running VM
        let client = kube::KubeClient::new().await?;
        let vm = client.get_vm(&namespace, &target).await?;

        // Convert running VM to VMConfig
        let spec = &vm.spec.template.spec;
        let domain = &spec.domain;

        let cpu_cores = domain.cpu.as_ref().and_then(|c| c.cores).unwrap_or(2);
        let cpu_sockets = domain.cpu.as_ref().and_then(|c| c.sockets).unwrap_or(1);
        let cpu_threads = domain.cpu.as_ref().and_then(|c| c.threads).unwrap_or(1);
        let memory = domain
            .memory
            .as_ref()
            .and_then(|m| m.guest.as_deref())
            .or_else(|| {
                domain
                    .resources
                    .requests
                    .as_ref()
                    .and_then(|r| r.get("memory"))
                    .map(|s| s.as_str())
            })
            .unwrap_or("4Gi")
            .to_string();

        let mut builder = VMConfigBuilder::new(&target)
            .namespace(&namespace)
            .cpu(cpu_cores, cpu_sockets, cpu_threads)
            .memory(&memory);

        // Extract disks from volumes
        if let Some(ref volumes) = spec.volumes {
            for (i, vol) in volumes.iter().enumerate() {
                if let Some(ref empty) = vol.empty_disk {
                    builder = builder.add_blank_disk(
                        &vol.name,
                        &empty.capacity,
                        (i as u32).saturating_add(1),
                    );
                } else if let Some(ref container_disk) = vol.container_disk {
                    builder = builder.add_container_disk(
                        &vol.name,
                        &container_disk.image,
                        (i as u32).saturating_add(1),
                    );
                }
            }
        }

        builder.build()
    };

    let mut report = VMHealthReport::new(config.name.clone());

    // Run resource checks
    for check in VMHealthReport::check_resources(
        config.cpu.cores,
        &config.memory.size,
        config
            .disks
            .first()
            .map(|d| d.size.as_str())
            .unwrap_or("20Gi"),
    ) {
        report.add_check(check);
    }

    if structured {
        // The report is the document; the "sizing only" caveat is for people, so it goes to stderr.
        eprintln!(
            "(sizing only: CPU, memory and disk allocated; for the running state use `veyron status`)"
        );
        return crate::output::format::print(&report, fmt);
    }

    // Display report
    let status_color = match report.overall_status {
        crate::health::HealthStatus::Healthy => cli::success("HEALTHY"),
        crate::health::HealthStatus::Warning => color::warning("WARNING"),
        crate::health::HealthStatus::Critical => cli::error("CRITICAL"),
        _ => color::muted("? UNKNOWN"),
    };

    println!("Overall Status: {}", status_color);
    println!("Health Score:   {}/100", report.score);
    println!(
        "{}",
        color::muted(
            "(sizing only: CPU, memory and disk allocated; for the running state use `veyron status`)"
        )
    );
    println!();

    if detailed || !report.checks.is_empty() {
        println!("{}", color::header("Checks:"));
        for check in &report.checks {
            let status_icon = match check.status {
                crate::health::HealthStatus::Healthy => color::ok_mark(),
                crate::health::HealthStatus::Warning => color::warn_mark(),
                crate::health::HealthStatus::Critical => color::err_mark(),
                _ => color::muted("?"),
            };
            println!(
                "  {} {} - {}",
                status_icon,
                color::label(&check.name),
                check.message
            );
            if let Some(ref rec) = check.recommendation {
                println!("      {}", color::muted(&format!("→ {}", rec)));
            }
        }
        println!();
    }

    if !report.recommendations.is_empty() {
        println!("{}", color::header("Recommendations:"));
        for (i, rec) in report.recommendations.iter().enumerate() {
            println!("  {}. {}", i + 1, color::value(rec));
        }
    }
    Ok(())
}

pub fn handle_recommend(workload: String, alternatives: bool) -> Result<()> {
    use crate::profiles::PROFILES;
    use crate::tui::colors::cli;

    println!(
        "{}",
        color::header(&format!(
            "═══ Resource Recommendations for: {} ═══",
            workload
        ))
    );
    println!();

    let manager = PROFILES
        .read()
        .map_err(|e| anyhow::anyhow!("Failed to lock profiles: {}", e))?;
    let recommendations = manager.recommend(&workload);

    if recommendations.is_empty() {
        println!(
            "{}",
            color::warning("No specific recommendations found for this workload")
        );
        println!("{}", color::muted("Showing general-purpose profiles:"));
        println!();

        for profile in ["dev", "test", "prod"] {
            if let Some(p) = manager.get(profile) {
                println!("{} {}", color::value("•"), color::header(&p.name));
                println!("  {}", color::muted(&p.description));
                println!(
                    "  CPU: {} cores, Memory: {}, Disk: {}",
                    color::resource(&p.cpu_cores.to_string(), "cpu"),
                    color::resource(&p.memory, "memory"),
                    color::resource(&p.disk_size, "disk")
                );
                println!();
            }
        }
    } else {
        println!(
            "{}",
            cli::success(&format!(
                "Found {} matching profile(s):",
                recommendations.len()
            ))
        );
        println!();

        for (i, profile) in recommendations.iter().enumerate() {
            let marker = if i == 0 {
                cli::success("★")
            } else {
                color::value("•")
            };
            let label = if i == 0 {
                format!("{} (Recommended)", profile.name)
            } else {
                profile.name.clone()
            };

            println!("{} {}", marker, color::header(&label));
            println!("  {}", color::muted(&profile.description));
            println!("  Resources:");
            println!(
                "    CPU:    {} cores ({} sockets × {} threads)",
                color::resource(&profile.cpu_cores.to_string(), "cpu"),
                profile.cpu_sockets,
                profile.cpu_threads
            );
            println!("    Memory: {}", color::resource(&profile.memory, "memory"));
            println!(
                "    Disk:   {}",
                color::resource(&profile.disk_size, "disk")
            );
            println!("  Best for: {}", profile.use_cases.join(", "));
            println!("  Recommended OS: {}", profile.recommended_os.join(", "));
            println!();

            if i == 0 {
                println!("  {}", color::info("Quick create command:"));
                println!(
                    "    {}",
                    color::command(&format!(
                        "veyron create my-vm --template {} --profile {}",
                        profile
                            .recommended_os
                            .first()
                            .unwrap_or(&"ubuntu".to_string()),
                        profile.name
                    ))
                );
                println!();
            }
        }
    }

    if alternatives {
        println!("{}", color::header("All Available Profiles:"));
        let manager = PROFILES
            .read()
            .map_err(|e| anyhow::anyhow!("Failed to lock profiles: {}", e))?;
        for profile in manager.list() {
            println!("  {} {}", color::value("•"), color::label(&profile.name));
        }
        println!();
        println!(
            "{}",
            color::muted("Use 'veyron profiles' to see all profiles")
        );
    }
    Ok(())
}

#[cfg(test)]
mod deploy_tests {
    use super::*;
    use crate::blueprints::{Blueprint, VMSpec};
    use crate::config::VMConfigBuilder;
    use std::collections::HashMap;

    fn spec(name: &str, template: &str, deps: &[&str]) -> VMSpec {
        VMSpec {
            name: name.into(),
            template: template.into(),
            profile: None,
            cpu: None,
            memory: None,
            disk_size: None,
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            labels: HashMap::new(),
        }
    }

    fn bp(vms: Vec<VMSpec>) -> Blueprint {
        Blueprint {
            name: "bp".into(),
            description: String::new(),
            vms,
            tags: vec![],
        }
    }

    fn tmpl(name: &str) -> Option<crate::config::VMConfig> {
        (name != "missing").then(|| VMConfigBuilder::new("t").memory("1Gi").build())
    }

    fn no_profile(_: &str) -> Option<crate::profiles::Profile> {
        None
    }

    #[test]
    fn empty_blueprint_is_an_error_not_a_successful_noop() {
        let err = build_deploy_plan(&bp(vec![]), "p", "ns", false, tmpl, no_profile)
            .err()
            .expect("an empty blueprint must not produce a plan")
            .to_string();
        assert!(err.contains("defines no VMs"), "{err}");
    }

    #[test]
    fn plan_orders_by_depends_on() {
        let b = bp(vec![
            spec("web", "ubuntu", &["db"]),
            spec("db", "ubuntu", &[]),
            spec("cache", "ubuntu", &[]),
        ]);
        let plan = build_deploy_plan(&b, "p", "ns", false, tmpl, no_profile).unwrap();
        let names: Vec<_> = plan.iter().map(|s| s.config.name.as_str()).collect();
        assert_eq!(names, ["p-db", "p-cache", "p-web"]);
        assert!(plan.iter().all(|s| s.config.namespace == "ns"));
    }

    #[test]
    fn plan_reports_every_missing_template_before_creating_anything() {
        let b = bp(vec![
            spec("a", "ubuntu", &[]),
            spec("b", "missing", &[]),
            spec("c", "missing", &[]),
        ]);
        let err = build_deploy_plan(&b, "p", "ns", false, tmpl, no_profile)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("VM 'b'") && err.contains("VM 'c'"), "{err}");
    }

    #[test]
    fn plan_rejects_unknown_profile() {
        let mut s = spec("a", "ubuntu", &[]);
        s.profile = Some("nope".into());
        let err = build_deploy_plan(&bp(vec![s]), "p", "ns", false, tmpl, no_profile)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("profile not found: nope"), "{err}");
    }

    #[test]
    fn plan_rejects_cycles_and_unknown_dependencies() {
        let cyc = bp(vec![spec("a", "u", &["b"]), spec("b", "u", &["a"])]);
        let err = build_deploy_plan(&cyc, "p", "ns", false, tmpl, no_profile)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("circular"), "{err}");
        let unk = bp(vec![spec("a", "u", &["zzz"])]);
        let err = build_deploy_plan(&unk, "p", "ns", false, tmpl, no_profile)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("'zzz'"), "{err}");
    }

    #[test]
    fn plan_applies_overrides() {
        let mut s = spec("a", "u", &[]);
        s.cpu = Some(6);
        s.memory = Some("9Gi".into());
        let plan = build_deploy_plan(&bp(vec![s]), "p", "ns", true, tmpl, no_profile).unwrap();
        assert_eq!(plan[0].config.cpu.cores, 6);
        assert_eq!(plan[0].config.memory.size, "9Gi");
    }
}

#[cfg(test)]
mod from_file_tests {
    use super::load_profile_file;

    const GOOD: &str = "name: my-prof\ndescription: d\ncpu_cores: 2\ncpu_sockets: 1\ncpu_threads: 1\nmemory: 4Gi\ndisk_size: 20Gi\nuse_cases: [a]\nrecommended_os: [ubuntu]\n";

    fn write(content: &str) -> (tempfile::TempDir, String) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("p.yaml");
        std::fs::write(&p, content).unwrap();
        let s = p.to_string_lossy().into_owned();
        (d, s)
    }

    #[test]
    fn reads_a_valid_file() {
        let (_d, p) = write(GOOD);
        let prof = load_profile_file(&p, "my-prof").unwrap();
        assert_eq!((prof.cpu_cores, prof.memory.as_str()), (2, "4Gi"));
    }

    #[test]
    fn missing_file_names_the_path() {
        let e = format!(
            "{:#}",
            load_profile_file("/nonexistent/p.yaml", "x").unwrap_err()
        );
        assert!(
            e.contains("cannot read the profile file") && e.contains("/nonexistent/p.yaml"),
            "{e}"
        );
    }

    #[test]
    fn malformed_and_empty_files_are_rejected() {
        let (_d, p) = write("name: [oops");
        let e = format!("{:#}", load_profile_file(&p, "x").unwrap_err());
        assert!(e.contains("not a valid profile"), "{e}");
        let (_d2, p2) = write("name: my-prof\n");
        assert!(load_profile_file(&p2, "my-prof").is_err());
        let (_d3, p3) = write("  \n");
        assert!(
            load_profile_file(&p3, "x")
                .unwrap_err()
                .to_string()
                .contains("empty")
        );
    }

    #[test]
    fn name_mismatch_is_rejected() {
        let (_d, p) = write(GOOD);
        let e = load_profile_file(&p, "other").unwrap_err().to_string();
        assert!(e.contains("my-prof") && e.contains("other"), "{e}");
    }
}
