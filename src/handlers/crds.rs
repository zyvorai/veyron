// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use anyhow::Result;
use kube::{
    Api,
    api::{DeleteParams, ListParams},
};

use crate::operator_crds::*;

pub async fn handle_vrvm_list(namespace: &str, output: &str) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronVM> = Api::namespaced(client, namespace);
    let list = api.list(&ListParams::default()).await?;
    if format::is_structured(fmt) {
        let mut items = list.items;
        for vm in &mut items {
            vm.metadata.managed_fields = None;
        }
        if items.is_empty() {
            eprintln!("No VeyronVM resources found in namespace '{}'", namespace);
        }
        return format::print(&items, fmt);
    }

    if list.items.is_empty() {
        println!("No VeyronVM resources found in namespace '{}'", namespace);
        return Ok(());
    }

    println!(
        "{:<25} {:<12} {:<20} {:<15} {:<15}",
        "NAME", "PHASE", "VM", "NODE", "IP"
    );
    for vm in &list.items {
        let name = vm.metadata.name.as_deref().unwrap_or("");
        let phase = vm
            .status
            .as_ref()
            .and_then(|s| s.phase.as_deref())
            .unwrap_or("-");
        let kv_vm = vm
            .status
            .as_ref()
            .and_then(|s| s.kubevirt_vm_name.as_deref())
            .unwrap_or("-");
        let node = vm
            .status
            .as_ref()
            .and_then(|s| s.node_name.as_deref())
            .unwrap_or("-");
        let ip = vm
            .status
            .as_ref()
            .and_then(|s| s.ip_address.as_deref())
            .unwrap_or("-");
        println!(
            "{:<25} {:<12} {:<20} {:<15} {:<15}",
            name, phase, kv_vm, node, ip
        );
    }

    Ok(())
}

pub async fn handle_vrvm_get(namespace: &str, name: &str, output: &str) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronVM> = Api::namespaced(client, namespace);
    let mut vm = api.get(name).await?;

    if format::is_structured(fmt) {
        vm.metadata.managed_fields = None;
        return format::print(&vm, fmt);
    }

    println!("Name:       {}", vm.metadata.name.as_deref().unwrap_or(""));
    println!(
        "Namespace:  {}",
        vm.metadata.namespace.as_deref().unwrap_or("")
    );
    println!("Template:   {}", vm.spec.template.as_deref().unwrap_or("-"));
    println!("CPU:        {} cores", vm.spec.cpu.cores);
    println!("Memory:     {}", vm.spec.memory.size);
    println!("TPM:        {}", vm.spec.enable_tpm);
    println!("RNG:        {}", vm.spec.enable_rng);

    if let Some(status) = &vm.status {
        println!("\nStatus:");
        println!("  Phase:    {}", status.phase.as_deref().unwrap_or("-"));
        println!(
            "  VM:       {}",
            status.kubevirt_vm_name.as_deref().unwrap_or("-")
        );
        println!("  Node:     {}", status.node_name.as_deref().unwrap_or("-"));
        println!(
            "  IP:       {}",
            status.ip_address.as_deref().unwrap_or("-")
        );
    }

    Ok(())
}

/// Arguments for vrvm-create with full hardware configuration.
pub struct VrvmCreateArgs {
    pub template: Option<String>,
    pub cpus: u32,
    pub memory: String,
    pub disks: Vec<String>,
    pub cdrom: Option<String>,
    pub networks: Vec<String>,
    pub cloud_init: Option<String>,
    pub firmware: Option<String>,
    pub secure_boot: bool,
    pub tpm: bool,
    pub no_rng: bool,
    /// GPU spec: count, resource name, or "RESOURCE:COUNT" (see `parse_gpu_spec`).
    pub gpu: Option<String>,
    pub machine_type: Option<String>,
    pub eviction_strategy: Option<String>,
    pub labels: Vec<String>,
    pub from_file: Option<String>,
    pub dry_run: bool,
    pub start: bool,
    pub no_internet: bool,
}

pub async fn handle_vrvm_create(namespace: &str, name: &str, args: VrvmCreateArgs) -> Result<()> {
    // If --from-file is specified, load spec from YAML
    let spec = if let Some(ref path) = args.from_file {
        let content = std::fs::read_to_string(path)?;
        serde_yml::from_str::<VeyronVMSpec>(&content)?
    } else {
        build_spec_from_args(name, &args)?
    };

    if args.dry_run {
        let vm = VeyronVM::new(name, spec);
        println!("{}", serde_yml::to_string(&vm)?);
        return Ok(());
    }

    anyhow::bail!(
        "{} Only --dry-run works: it renders the manifest. (nothing was created in namespace {namespace})",
        crate::operator_crds::NO_CONTROLLER
    )
}

fn build_spec_from_args(name: &str, args: &VrvmCreateArgs) -> Result<VeyronVMSpec> {
    if args.cpus == 0 {
        anyhow::bail!("--cpus must be at least 1");
    }
    if let Some(ref f) = args.firmware {
        if f != "bios" && f != "efi" {
            anyhow::bail!("unknown --firmware '{f}' (use bios or efi)");
        }
        if args.secure_boot && f != "efi" {
            anyhow::bail!("--secure-boot requires --firmware efi (or no --firmware)");
        }
    }
    if let Some(ref e) = args.eviction_strategy {
        if !["LiveMigrate", "LiveMigrateIfPossible", "External", "None"].contains(&e.as_str()) {
            anyhow::bail!(
                "unknown --eviction-strategy '{e}' (use LiveMigrate, LiveMigrateIfPossible, External or None)"
            );
        }
    }
    if let Some(ref t) = args.template {
        if crate::templates::TEMPLATES.get(t).is_none() {
            anyhow::bail!("unknown --template '{t}'");
        }
    }
    // Parse disks
    let mut disks: Vec<CRDDiskSpec> = args
        .disks
        .iter()
        .map(|s| parse_disk_spec(s))
        .collect::<Result<Vec<_>>>()?;

    // Add CDROM if specified
    if let Some(ref image) = args.cdrom {
        disks.push(CRDDiskSpec {
            name: "cdrom".to_string(),
            size: "0".to_string(),
            storage_class: None,
            boot_order: 2,
            source: CRDDiskSource {
                source_type: "containerDisk".to_string(),
                name: None,
                image: Some(image.clone()),
                namespace: None,
                from_pvc: false,
            },
            device_type: "cdrom".to_string(),
            bus: Some("sata".to_string()),
            cache: None,
            io: None,
        });
    }

    // If template is specified and no disks provided, auto-populate from template
    if disks.is_empty() {
        if let Some(ref tmpl_name) = args.template {
            if let Some(tmpl_config) = crate::templates::TEMPLATES.get(tmpl_name) {
                disks = tmpl_config
                    .disks
                    .iter()
                    .map(|d| {
                        let (source_type, src_name, image, src_ns, src_from_pvc) = match &d.source {
                            crate::config::DiskSource::Blank => {
                                ("blank".to_string(), None, None, None, false)
                            }
                            crate::config::DiskSource::PVC { name } => {
                                ("pvc".to_string(), Some(name.clone()), None, None, false)
                            }
                            crate::config::DiskSource::ContainerDisk { image } => (
                                "containerDisk".to_string(),
                                None,
                                Some(image.clone()),
                                None,
                                false,
                            ),
                            crate::config::DiskSource::DataVolume { name } => (
                                "dataVolume".to_string(),
                                Some(name.clone()),
                                None,
                                None,
                                false,
                            ),
                            crate::config::DiskSource::GoldenImage {
                                name,
                                namespace,
                                from_pvc,
                                ..
                            } => (
                                "dataSource".to_string(),
                                Some(name.clone()),
                                None,
                                Some(namespace.clone()),
                                *from_pvc,
                            ),
                        };
                        let dt = match d.device_type {
                            crate::config::DiskDeviceType::Disk => "disk",
                            crate::config::DiskDeviceType::CDROM => "cdrom",
                            crate::config::DiskDeviceType::LUN => "lun",
                        };
                        CRDDiskSpec {
                            name: d.name.clone(),
                            size: d.size.clone(),
                            storage_class: d.storage_class.clone(),
                            boot_order: d.boot_order,
                            source: CRDDiskSource {
                                source_type,
                                name: src_name,
                                image,
                                namespace: src_ns,
                                from_pvc: src_from_pvc,
                            },
                            device_type: dt.to_string(),
                            bus: d.bus.clone(),
                            cache: d.cache.clone(),
                            io: d.io.clone(),
                        }
                    })
                    .collect();
            }
        }
    }

    // Parse networks (default to pod if none specified)
    let interfaces: Vec<CRDInterfaceSpec> = if args.networks.is_empty() {
        vec![CRDInterfaceSpec {
            name: "default".to_string(),
            network: "default".to_string(),
            model: "virtio".to_string(),
            network_type: CRDNetworkType {
                net_type: "pod".to_string(),
                name: None,
            },
            mac_address: None,
        }]
    } else {
        args.networks
            .iter()
            .enumerate()
            .map(|(i, s)| parse_network_spec(s, i))
            .collect::<Result<Vec<_>>>()?
    };

    // Read cloud-init from file
    let cloud_init = if let Some(ref path) = args.cloud_init {
        let data = std::fs::read_to_string(path)?;
        Some(CRDCloudInitSpec {
            user_data: data,
            user_data_secret_ref: None,
            network_data: None,
            delivery: None,
        })
    } else if args.template.is_some() {
        // Auto-generate basic cloud-init with hostname
        Some(CRDCloudInitSpec {
            user_data: format!("#cloud-config\nhostname: {}\n", name),
            user_data_secret_ref: None,
            network_data: None,
            delivery: None,
        })
    } else {
        None
    };

    // Firmware
    let firmware = if args.secure_boot {
        Some(CRDFirmwareSpec {
            bootloader: "efi".to_string(),
            secure_boot: true,
            persistent: true,
        })
    } else {
        args.firmware.as_ref().map(|f| CRDFirmwareSpec {
            bootloader: f.clone(),
            secure_boot: false,
            persistent: f == "efi",
        })
    };

    // Labels
    let mut labels = std::collections::HashMap::new();
    for l in &args.labels {
        match l.split_once('=') {
            Some((k, v)) if !k.is_empty() => {
                labels.insert(k.to_string(), v.to_string());
            }
            _ => anyhow::bail!("invalid --label '{l}' (expected key=value)"),
        }
    }

    Ok(VeyronVMSpec {
        template: args.template.clone(),
        profile: None,
        cpu: CRDCPUSpec {
            cores: args.cpus,
            sockets: 1,
            threads: 1,
            model: None,
            dedicated_cpu_placement: None,
            isolate_emulator_thread: None,
        },
        memory: CRDMemorySpec {
            size: args.memory.clone(),
            hugepages_page_size: None,
            max_guest: None,
        },
        disks,
        interfaces,
        cloud_init,
        features: Some(CRDFeaturesSpec {
            acpi: true,
            apic: false,
            hyperv: None,
            kvm_hidden: None,
            smm: if args.secure_boot { Some(true) } else { None },
        }),
        firmware,
        clock: None,
        eviction_strategy: args.eviction_strategy.clone(),
        termination_grace_period: None,
        enable_tpm: args.tpm,
        enable_rng: !args.no_rng,
        machine_type: args.machine_type.clone(),
        running: Some(args.start),
        labels,
        annotations: std::collections::HashMap::new(),
        allow_internet: !args.no_internet,
        windows: None,
        gpus: match args.gpu {
            Some(ref spec) => {
                let (resource, count) = crate::handlers::vm::parse_gpu_spec(spec)?;
                (0..count)
                    .map(|i| crate::operator_crds::CRDGpuSpec {
                        name: format!("gpu{i}"),
                        device_name: resource.clone(),
                        virtual_gpu_options: None,
                    })
                    .collect()
            }
            None => Vec::new(),
        },
        host_devices: Vec::new(),
    })
}

/// Parse a disk spec string like "name=root,size=20Gi,source=containerDisk,image=quay.io/...,boot=1".
/// Unknown keys, unknown source/type values and missing required parts are errors;
/// a size is never guessed.
fn parse_disk_spec(spec: &str) -> Result<CRDDiskSpec> {
    let mut name = String::new();
    let mut size: Option<String> = None;
    let mut source_type: Option<String> = None;
    let mut image = None;
    let mut pvc_name = None;
    let mut boot_order: u32 = 0;
    let mut bus = None;
    let mut device_type = "disk".to_string();

    for part in spec.split(',') {
        let Some((k, v)) = part.split_once('=') else {
            anyhow::bail!("invalid disk option '{part}' in '{spec}' (expected key=value)");
        };
        match k.trim() {
            "name" => name = v.to_string(),
            "size" => size = Some(v.to_string()),
            "source" => source_type = Some(v.to_string()),
            "image" => image = Some(v.to_string()),
            "pvc" => pvc_name = Some(v.to_string()),
            "boot" => {
                boot_order = v
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid disk boot order '{v}' in '{spec}'"))?
            }
            "bus" => bus = Some(v.to_string()),
            "type" => device_type = v.to_string(),
            other => anyhow::bail!(
                "unknown disk option '{other}' in '{spec}' (use name, size, source, image, pvc, boot, bus, type)"
            ),
        }
    }

    if name.is_empty() {
        anyhow::bail!("Disk spec missing 'name': {}", spec);
    }
    if !["disk", "cdrom", "lun"].contains(&device_type.as_str()) {
        anyhow::bail!("unknown disk type '{device_type}' in '{spec}' (use disk, cdrom or lun)");
    }
    let source_type = match (source_type, &pvc_name) {
        (Some(s), Some(_)) if s != "pvc" => {
            anyhow::bail!("disk '{name}': pvc= requires source=pvc (got source={s})")
        }
        (Some(s), _) => s,
        (None, Some(_)) => "pvc".to_string(),
        (None, None) => "blank".to_string(),
    };
    match source_type.as_str() {
        "blank" | "dataVolume" => {
            if size.is_none() {
                anyhow::bail!("disk '{name}': size=... is required for source={source_type}");
            }
        }
        "containerDisk" => {
            if image.is_none() {
                anyhow::bail!("disk '{name}': image=... is required for source=containerDisk");
            }
        }
        "pvc" => {
            if pvc_name.is_none() {
                anyhow::bail!("disk '{name}': pvc=... is required for source=pvc");
            }
        }
        other => anyhow::bail!(
            "unknown disk source '{other}' in '{spec}' (use blank, containerDisk, pvc or dataVolume)"
        ),
    }
    if image.is_some() && source_type != "containerDisk" {
        anyhow::bail!("disk '{name}': image=... only applies to source=containerDisk");
    }

    Ok(CRDDiskSpec {
        name,
        // "0" marks "size not applicable" (existing disk/image), as for --cdrom.
        size: size.unwrap_or_else(|| "0".to_string()),
        storage_class: None,
        boot_order,
        source: CRDDiskSource {
            source_type,
            name: pvc_name,
            image,
            namespace: None,
            from_pvc: false,
        },
        device_type,
        bus,
        cache: None,
        io: None,
    })
}

/// Parse a network spec string like "type=pod" or "type=multus,name=br-net".
fn parse_network_spec(spec: &str, index: usize) -> Result<CRDInterfaceSpec> {
    let mut net_type = "pod".to_string();
    let mut net_name = None;

    for part in spec.split(',') {
        let Some((k, v)) = part.split_once('=') else {
            anyhow::bail!("invalid network option '{part}' in '{spec}' (expected key=value)");
        };
        match k.trim() {
            "type" => net_type = v.to_string(),
            "name" => net_name = Some(v.to_string()),
            other => anyhow::bail!("unknown network option '{other}' in '{spec}' (use type, name)"),
        }
    }
    if !["pod", "multus", "bridge", "sriov"].contains(&net_type.as_str()) {
        anyhow::bail!(
            "unknown network type '{net_type}' in '{spec}' (use pod, multus, bridge or sriov)"
        );
    }
    if net_type != "pod" && net_name.is_none() {
        anyhow::bail!("network type={net_type} requires name=... in '{spec}'");
    }

    let iface_name = if index == 0 {
        "default".to_string()
    } else {
        format!("net{}", index)
    };
    let network_name = if index == 0 {
        "default".to_string()
    } else {
        net_name.clone().unwrap_or_else(|| format!("net{}", index))
    };

    Ok(CRDInterfaceSpec {
        name: iface_name,
        network: network_name,
        model: "virtio".to_string(),
        network_type: CRDNetworkType {
            net_type,
            name: net_name,
        },
        mac_address: None,
    })
}

/// Field-level differences between the live object's spec and the file's spec.
fn spec_diff(live: &VeyronVM, file: &VeyronVM) -> Result<Vec<String>> {
    Ok(crate::handlers::gitops::diff_lines(
        "live",
        &serde_json::to_value(&live.spec)?,
        "file",
        &serde_json::to_value(&file.spec)?,
    ))
}

pub async fn handle_vrvm_apply(namespace: &str, file: &str, dry_run: bool) -> Result<()> {
    let content =
        std::fs::read_to_string(file).map_err(|e| anyhow::anyhow!("cannot read {file}: {e}"))?;
    let vm: VeyronVM = serde_yml::from_str(&content)
        .map_err(|e| anyhow::anyhow!("cannot parse {file} as a VeyronVM: {e}"))?;

    let name = vm
        .metadata
        .name
        .clone()
        .ok_or_else(|| anyhow::anyhow!("{file} has no metadata.name"))?;
    let ns = vm
        .metadata
        .namespace
        .clone()
        .unwrap_or_else(|| namespace.to_string());

    if !dry_run {
        anyhow::bail!(
            "{} Only --dry-run works: it diffs the file against the live object. ({ns}/{name} was not written)",
            crate::operator_crds::NO_CONTROLLER
        );
    }

    let client = crate::kube::get_client().await?;
    let api: Api<VeyronVM> = Api::namespaced(client, &ns);
    match api.get_opt(&name).await? {
        None => println!("VeyronVM {ns}/{name} does not exist; applying would create it."),
        Some(live) => {
            let lines = spec_diff(&live, &vm)?;
            if lines.is_empty() {
                println!("VeyronVM {ns}/{name}: file matches the live spec (no changes).");
            } else {
                println!("VeyronVM {ns}/{name}: {} difference(s):", lines.len());
                for l in lines {
                    println!("  {l}");
                }
            }
        }
    }
    Ok(())
}

pub async fn handle_vrvm_delete(namespace: &str, name: &str) -> Result<()> {
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronVM> = Api::namespaced(client, namespace);
    api.delete(name, &DeleteParams::default()).await?;
    println!("VeyronVM '{}' deleted", name);
    Ok(())
}

pub async fn handle_vrbp_list(namespace: &str, output: &str) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronBlueprint> = Api::namespaced(client, namespace);
    let list = api.list(&ListParams::default()).await?;
    if format::is_structured(fmt) {
        return format::print(&list.items, fmt);
    }

    if list.items.is_empty() {
        println!(
            "No VeyronBlueprint resources found in namespace '{}'",
            namespace
        );
        return Ok(());
    }

    println!(
        "{:<25} {:<12} {:<6} {:<6} {:<30}",
        "NAME", "PHASE", "VMs", "READY", "TAGS"
    );
    for bp in &list.items {
        let name = bp.metadata.name.as_deref().unwrap_or("");
        let phase = bp
            .status
            .as_ref()
            .and_then(|s| s.phase.as_deref())
            .unwrap_or("-");
        let total = bp.spec.vms.len();
        let ready = bp.status.as_ref().and_then(|s| s.ready_vms).unwrap_or(0);
        let tags = bp.spec.tags.join(", ");
        println!(
            "{:<25} {:<12} {:<6} {:<6} {:<30}",
            name, phase, total, ready, tags
        );
    }

    Ok(())
}

pub async fn handle_vrbp_get(namespace: &str, name: &str, output: &str) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronBlueprint> = Api::namespaced(client, namespace);
    let bp = api.get(name).await?;
    if format::is_structured(fmt) {
        return format::print(&bp, fmt);
    }

    println!("Name:        {}", bp.metadata.name.as_deref().unwrap_or(""));
    println!(
        "Description: {}",
        bp.spec.description.as_deref().unwrap_or("-")
    );
    println!("Tags:        {}", bp.spec.tags.join(", "));
    println!("\nVMs:");
    for vm in &bp.spec.vms {
        let deps = if vm.depends_on.is_empty() {
            "-".to_string()
        } else {
            vm.depends_on.join(", ")
        };
        println!("  {} (template: {}, deps: {})", vm.name, vm.template, deps);
    }

    if let Some(status) = &bp.status {
        println!("\nStatus:");
        println!("  Phase: {}", status.phase.as_deref().unwrap_or("-"));
        println!(
            "  Ready: {}/{}",
            status.ready_vms.unwrap_or(0),
            status.total_vms.unwrap_or(0)
        );
    }

    Ok(())
}

pub async fn handle_vrbp_delete(
    namespace: &str,
    name: &str,
    yes: bool,
    dry_run: bool,
) -> Result<()> {
    if super::dry_run_notice(
        dry_run,
        &format!("would delete VeyronBlueprint '{name}' in namespace '{namespace}'"),
    ) {
        return Ok(());
    }
    if !super::proceed(yes, &format!("Delete VeyronBlueprint '{name}'?"))? {
        return Ok(());
    }
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronBlueprint> = Api::namespaced(client, namespace);
    api.delete(name, &DeleteParams::default()).await?;
    println!("VeyronBlueprint '{}' deleted", name);
    Ok(())
}

pub async fn handle_vrpol_list(namespace: &str, output: &str) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronPolicy> = Api::namespaced(client, namespace);
    let list = api.list(&ListParams::default()).await?;
    if format::is_structured(fmt) {
        return format::print(&list.items, fmt);
    }

    if list.items.is_empty() {
        println!(
            "No VeyronPolicy resources found in namespace '{}'",
            namespace
        );
        return Ok(());
    }

    println!(
        "{:<25} {:<10} {:<10} {:<10} {:<8} {:<10}",
        "NAME", "ACTION", "SEVERITY", "RULES", "ENABLED", "VIOLATIONS"
    );
    for p in &list.items {
        let name = p.metadata.name.as_deref().unwrap_or("");
        let violations = p.status.as_ref().and_then(|s| s.violating_vms).unwrap_or(0);
        println!(
            "{:<25} {:<10} {:<10} {:<10} {:<8} {:<10}",
            name,
            p.spec.enforcement_action,
            p.spec.severity,
            p.spec.rules.len(),
            p.spec.enabled,
            violations
        );
    }

    Ok(())
}

pub async fn handle_vrpol_get(namespace: &str, name: &str, output: &str) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronPolicy> = Api::namespaced(client, namespace);
    let p = api.get(name).await?;
    if format::is_structured(fmt) {
        return format::print(&p, fmt);
    }

    println!("Name:        {}", p.metadata.name.as_deref().unwrap_or(""));
    println!("Enabled:     {}", p.spec.enabled);
    println!("Enforcement: {}", p.spec.enforcement_action);
    println!("Severity:    {}", p.spec.severity);
    println!(
        "Framework:   {}",
        p.spec.framework.as_deref().unwrap_or("-")
    );
    println!("\nRules:");
    for rule in &p.spec.rules {
        println!("  {} — {} ({})", rule.name, rule.message, rule.condition);
    }

    if let Some(status) = &p.status {
        println!("\nStatus:");
        println!("  Matching: {}", status.matching_vms.unwrap_or(0));
        println!("  Compliant: {}", status.compliant_vms.unwrap_or(0));
        println!("  Violating: {}", status.violating_vms.unwrap_or(0));
    }

    Ok(())
}

pub async fn handle_vrpol_delete(
    namespace: &str,
    name: &str,
    yes: bool,
    dry_run: bool,
) -> Result<()> {
    if super::dry_run_notice(
        dry_run,
        &format!("would delete VeyronPolicy '{name}' in namespace '{namespace}'"),
    ) {
        return Ok(());
    }
    if !super::proceed(yes, &format!("Delete VeyronPolicy '{name}'?"))? {
        return Ok(());
    }
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronPolicy> = Api::namespaced(client, namespace);
    api.delete(name, &DeleteParams::default()).await?;
    println!("VeyronPolicy '{}' deleted", name);
    Ok(())
}

pub async fn handle_vrin_list(namespace: &str, output: &str) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronInsight> = Api::namespaced(client, namespace);
    let list = api.list(&ListParams::default()).await?;
    if format::is_structured(fmt) {
        return format::print(&list.items, fmt);
    }

    if list.items.is_empty() {
        println!(
            "No VeyronInsight resources found in namespace '{}'",
            namespace
        );
        return Ok(());
    }

    println!(
        "{:<25} {:<12} {:<10} {:<20} {:<10} {:<30}",
        "NAME", "TYPE", "SEVERITY", "VM", "STATE", "TITLE"
    );
    for i in &list.items {
        let name = i.metadata.name.as_deref().unwrap_or("");
        let state = i
            .status
            .as_ref()
            .and_then(|s| s.state.as_deref())
            .unwrap_or("-");
        let vm = i.spec.vm_ref.as_deref().unwrap_or("-");
        println!(
            "{:<25} {:<12} {:<10} {:<20} {:<10} {:<30}",
            name, i.spec.insight_type, i.spec.severity, vm, state, i.spec.title
        );
    }

    Ok(())
}

pub async fn handle_vract_list(namespace: &str, output: &str) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<VeyronAction> = Api::namespaced(client, namespace);
    let list = api.list(&ListParams::default()).await?;
    if format::is_structured(fmt) {
        return format::print(&list.items, fmt);
    }

    if list.items.is_empty() {
        println!(
            "No VeyronAction resources found in namespace '{}'",
            namespace
        );
        return Ok(());
    }

    println!(
        "{:<25} {:<15} {:<20} {:<10} {:<10}",
        "NAME", "ACTION", "VM", "APPROVED", "PHASE"
    );
    for a in &list.items {
        let name = a.metadata.name.as_deref().unwrap_or("");
        let vm = a.spec.vm_ref.as_deref().unwrap_or("-");
        let phase = a
            .status
            .as_ref()
            .and_then(|s| s.phase.as_deref())
            .unwrap_or("-");
        println!(
            "{:<25} {:<15} {:<20} {:<10} {:<10}",
            name, a.spec.action_type, vm, a.spec.approved, phase
        );
    }

    Ok(())
}

pub async fn handle_vract_approve(namespace: &str, name: &str) -> Result<()> {
    anyhow::bail!(
        "{} ({namespace}/{name} was not approved)",
        crate::operator_crds::NO_CONTROLLER
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> VrvmCreateArgs {
        VrvmCreateArgs {
            template: None,
            cpus: 2,
            memory: "4Gi".into(),
            disks: vec![],
            cdrom: None,
            networks: vec![],
            cloud_init: None,
            firmware: None,
            secure_boot: false,
            tpm: false,
            no_rng: false,
            gpu: None,
            machine_type: None,
            eviction_strategy: None,
            labels: vec![],
            from_file: None,
            dry_run: true,
            start: false,
            no_internet: false,
        }
    }

    fn err(r: Result<impl std::fmt::Debug>) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn disk_spec_valid_forms() {
        let d = parse_disk_spec("name=data,size=50Gi,source=blank").unwrap();
        assert_eq!(
            (d.size.as_str(), d.source.source_type.as_str()),
            ("50Gi", "blank")
        );
        let d = parse_disk_spec("name=r,source=containerDisk,image=quay.io/x:1,boot=1,bus=virtio")
            .unwrap();
        assert_eq!(d.boot_order, 1);
        assert_eq!(d.size, "0");
        let d = parse_disk_spec("name=e,pvc=my-pvc").unwrap();
        assert_eq!(d.source.source_type, "pvc");
        assert_eq!(d.source.name.as_deref(), Some("my-pvc"));
    }

    #[test]
    fn disk_spec_rejects_bad_input() {
        assert!(
            err(parse_disk_spec("name=a,size=1Gi,sizee=2")).contains("unknown disk option 'sizee'")
        );
        assert!(err(parse_disk_spec("name=a,size")).contains("expected key=value"));
        assert!(err(parse_disk_spec("name=a")).contains("size=... is required"));
        assert!(
            err(parse_disk_spec("name=a,size=1Gi,source=nfs"))
                .contains("unknown disk source 'nfs'")
        );
        assert!(err(parse_disk_spec("name=a,size=1Gi,boot=x")).contains("invalid disk boot order"));
        assert!(err(parse_disk_spec("name=a,size=1Gi,type=floppy")).contains("unknown disk type"));
        assert!(
            err(parse_disk_spec("name=a,source=containerDisk")).contains("image=... is required")
        );
        assert!(err(parse_disk_spec("name=a,source=pvc")).contains("pvc=... is required"));
        assert!(err(parse_disk_spec("size=1Gi")).contains("missing 'name'"));
        assert!(
            err(parse_disk_spec("name=a,size=1Gi,image=x"))
                .contains("only applies to source=containerDisk")
        );
        assert!(err(parse_disk_spec("name=a,source=blank,pvc=p")).contains("requires source=pvc"));
    }

    #[test]
    fn network_spec_validation() {
        assert_eq!(
            parse_network_spec("type=pod", 0)
                .unwrap()
                .network_type
                .net_type,
            "pod"
        );
        let n = parse_network_spec("type=multus,name=br", 1).unwrap();
        assert_eq!(n.network, "br");
        assert!(
            err(parse_network_spec("type=pod,vlan=3", 0)).contains("unknown network option 'vlan'")
        );
        assert!(err(parse_network_spec("type=wifi", 0)).contains("unknown network type 'wifi'"));
        assert!(err(parse_network_spec("type=multus", 1)).contains("requires name"));
        assert!(err(parse_network_spec("pod", 0)).contains("expected key=value"));
    }

    #[test]
    fn build_spec_rejects_bad_flags() {
        let mut a = args();
        a.firmware = Some("uefi".into());
        assert!(err(build_spec_from_args("v", &a)).contains("unknown --firmware"));
        let mut a = args();
        a.firmware = Some("bios".into());
        a.secure_boot = true;
        assert!(err(build_spec_from_args("v", &a)).contains("--secure-boot requires"));
        let mut a = args();
        a.eviction_strategy = Some("Maybe".into());
        assert!(err(build_spec_from_args("v", &a)).contains("unknown --eviction-strategy"));
        let mut a = args();
        a.labels = vec!["novalue".into()];
        assert!(err(build_spec_from_args("v", &a)).contains("invalid --label"));
        let mut a = args();
        a.cpus = 0;
        assert!(err(build_spec_from_args("v", &a)).contains("--cpus"));
        let mut a = args();
        a.template = Some("no-such-template".into());
        assert!(err(build_spec_from_args("v", &a)).contains("unknown --template"));
    }

    #[test]
    fn build_spec_honours_flags() {
        let mut a = args();
        a.start = true;
        a.no_internet = true;
        a.labels = vec!["env=dev".into()];
        let spec = build_spec_from_args("v", &a).unwrap();
        assert_eq!(spec.running, Some(true));
        assert!(!spec.allow_internet);
        assert_eq!(spec.labels.get("env").map(String::as_str), Some("dev"));
    }

    #[tokio::test]
    async fn create_without_dry_run_fails() {
        let mut a = args();
        a.dry_run = false;
        let e = handle_vrvm_create("ns", "v", a)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("Only --dry-run works"), "{e}");
    }

    #[tokio::test]
    async fn approve_fails() {
        let e = handle_vract_approve("ns", "a")
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("was not approved"), "{e}");
    }

    #[test]
    fn spec_diff_reports_field_changes() {
        let live = VeyronVM::new("v", build_spec_from_args("v", &args()).unwrap());
        let mut a = args();
        a.cpus = 4;
        let file = VeyronVM::new("v", build_spec_from_args("v", &a).unwrap());
        let d = spec_diff(&live, &file).unwrap();
        assert_eq!(d, vec!["cpu.cores: live=2 file=4".to_string()]);
        assert!(spec_diff(&live, &live).unwrap().is_empty());
    }

    #[tokio::test]
    async fn apply_errors_before_touching_cluster() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("nope.yaml");
        let e = handle_vrvm_apply("ns", missing.to_str().unwrap(), true)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("cannot read"), "{e}");

        let vm = VeyronVM::new("v", build_spec_from_args("v", &args()).unwrap());
        let f = tmp.path().join("vm.yaml");
        std::fs::write(&f, serde_yml::to_string(&vm).unwrap()).unwrap();
        let e = handle_vrvm_apply("ns", f.to_str().unwrap(), false)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("Only --dry-run works"), "{e}");

        let nameless = tmp.path().join("n.yaml");
        let mut v: serde_json::Value = serde_json::to_value(&vm).unwrap();
        v["metadata"] = serde_json::json!({});
        std::fs::write(&nameless, serde_yml::to_string(&v).unwrap()).unwrap();
        let e = handle_vrvm_apply("ns", nameless.to_str().unwrap(), true)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("no metadata.name"), "{e}");
    }
}
