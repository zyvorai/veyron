// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::config::{InterfaceConfig, NetworkType, VMConfig, VMConfigBuilder, validate_vm_config};
use crate::kube::types::VirtualMachine;
use crate::output::{OutputFormat, format_output};
use crate::templates::TEMPLATES;
use crate::tui::colors::cli as color;
use anyhow::{Context, Result, anyhow};

/// Convert a KubeVirt `VirtualMachine` into a [`VMConfig`].
///
/// **Limits:** userdata stored only in a referenced **Secret** (config-drive delivery) cannot be
/// reconstructed from the VM spec; round-trips for that path require reading the Secret separately.
fn vm_to_config(vm: &VirtualMachine, namespace: &str) -> VMConfig {
    let name = vm.metadata.name.clone().unwrap_or_default();
    let spec = &vm.spec.template.spec;
    let domain = &spec.domain;

    let cpu_cores = domain.cpu.as_ref().and_then(|c| c.cores).unwrap_or(1);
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
        .unwrap_or("2Gi")
        .to_string();

    let mut builder = VMConfigBuilder::new(&name)
        .namespace(namespace)
        .cpu(cpu_cores, cpu_sockets, cpu_threads)
        .memory(&memory);

    // Extract CPU model and advanced settings
    if let Some(ref cpu) = domain.cpu {
        if let Some(ref model) = cpu.model {
            builder = builder.cpu_model(model);
        }
        if let Some(true) = cpu.dedicated_cpu_placement {
            builder = builder.dedicated_cpu_placement(true);
        }
        if let Some(true) = cpu.isolate_emulator_thread {
            builder = builder.isolate_emulator_thread(true);
        }
    }

    // Extract memory hugepages and max_guest
    if let Some(ref mem) = domain.memory {
        if let Some(ref hp) = mem.hugepages {
            if let Some(ref ps) = hp.page_size {
                builder = builder.hugepages(ps);
            }
        }
        if let Some(ref mg) = mem.max_guest {
            builder = builder.max_guest_memory(mg);
        }
    }

    // Extract TPM and RNG from devices
    if let Some(ref devices) = domain.devices {
        if devices.tpm.is_some() {
            builder = builder.enable_tpm();
        }
        if devices.rng.is_some() {
            builder = builder.enable_rng();
        }
    }

    // Extract eviction strategy
    if let Some(ref eviction) = spec.eviction_strategy {
        builder = builder.eviction_strategy(eviction);
    }

    // Extract termination grace period
    if let Some(tgp) = spec.termination_grace_period_seconds {
        builder = builder.termination_grace_period(tgp);
    }

    // Extract machine type
    if let Some(ref machine) = domain.machine {
        if let Some(ref mt) = machine.machine_type {
            builder = builder.machine_type(mt);
        }
    }

    // Extract features (preserve HyperV enlightenments, ACPI, etc.)
    if let Some(ref features) = domain.features {
        let acpi = features
            .acpi
            .as_ref()
            .and_then(|a| a.enabled)
            .unwrap_or(true);
        let apic = features
            .apic
            .as_ref()
            .and_then(|a| a.enabled)
            .unwrap_or(false);

        let hyperv = features.hyperv.as_ref().map(|hv| {
            let enabled = |fs: &Option<crate::kube::types::FeatureState>| -> bool {
                fs.as_ref().and_then(|f| f.enabled).unwrap_or(false)
            };
            crate::config::HyperVConfig {
                relaxed: enabled(&hv.relaxed),
                vapic: enabled(&hv.vapic),
                spinlocks: hv.spinlocks.as_ref().and_then(|s| s.spinlocks),
                vpindex: enabled(&hv.vpindex),
                runtime: enabled(&hv.runtime),
                synic: enabled(&hv.synic),
                stimer: hv.stimer.as_ref().and_then(|s| s.enabled).unwrap_or(false),
                reset: enabled(&hv.reset),
                frequencies: enabled(&hv.frequencies),
                reenlightenment: enabled(&hv.reenlightenment),
                tlbflush: enabled(&hv.tlbflush),
                ipi: enabled(&hv.ipi),
            }
        });

        let kvm_hidden = features.kvm.as_ref().and_then(|k| k.hidden);
        let smm = features.smm.as_ref().and_then(|s| s.enabled);

        builder = builder.features(crate::config::FeaturesConfig {
            acpi,
            apic,
            hyperv,
            kvm_hidden,
            smm,
        });
    }

    // Extract firmware configuration
    if let Some(ref firmware) = domain.firmware {
        if let Some(ref bootloader) = firmware.bootloader {
            let fw = if let Some(ref efi) = bootloader.efi {
                crate::config::FirmwareConfig {
                    bootloader: crate::config::BootloaderType::EFI {
                        secure_boot: efi.secure_boot.unwrap_or(false),
                        persistent: efi.persistent.unwrap_or(true),
                    },
                }
            } else {
                crate::config::FirmwareConfig {
                    bootloader: crate::config::BootloaderType::BIOS,
                }
            };
            builder = builder.firmware(fw);
        }
    }

    // Extract clock configuration
    if let Some(ref clock) = domain.clock {
        let utc = clock.utc.is_some();
        let timezone = clock.timezone.clone();
        let timers = clock.timer.as_ref().map(|t| crate::config::TimersConfig {
            hpet_present: t.hpet.as_ref().and_then(|h| h.present),
            pit_tick_policy: t.pit.as_ref().and_then(|p| p.tick_policy.clone()),
            rtc_tick_policy: t.rtc.as_ref().and_then(|r| r.tick_policy.clone()),
            hyperv_present: t.hyperv.as_ref().and_then(|h| h.present),
        });
        builder = builder.clock(crate::config::ClockConfig {
            utc,
            timezone,
            timers,
        });
    }

    // Extract disks from volumes
    if let Some(ref volumes) = spec.volumes {
        for (i, vol) in volumes.iter().enumerate() {
            let skip_virtiofs = domain
                .filesystems
                .as_ref()
                .map(|fss| {
                    fss.iter()
                        .any(|f| f.name == vol.name && f.virtiofs.is_some())
                })
                .unwrap_or(false);
            if skip_virtiofs {
                continue;
            }
            if let Some(ref container_disk) = vol.container_disk {
                builder = builder.add_container_disk(
                    &vol.name,
                    &container_disk.image,
                    (i as u32).saturating_add(1),
                );
            } else if let Some(ref pvc) = vol.persistent_volume_claim {
                builder = builder.add_disk(crate::config::DiskConfig {
                    name: vol.name.clone(),
                    size: "0".to_string(),
                    storage_class: None,
                    boot_order: (i as u32).saturating_add(1),
                    source: crate::config::DiskSource::PVC {
                        name: pvc.claim_name.clone(),
                    },
                    device_type: crate::config::DiskDeviceType::default(),
                    bus: None,
                    cache: None,
                    io: None,
                });
            } else if let Some(ref empty) = vol.empty_disk {
                builder = builder.add_blank_disk(
                    &vol.name,
                    &empty.capacity,
                    (i as u32).saturating_add(1),
                );
            } else if let Some(ref cloud_init) = vol.cloud_init_no_cloud {
                if let Some(ref user_data) = cloud_init.user_data {
                    builder = builder.cloud_init(user_data);
                }
            }
        }
    }

    // Extract network interfaces
    if let Some(ref devices) = domain.devices {
        if let Some(ref ifaces) = devices.interfaces {
            for iface in ifaces {
                let is_sriov = iface.sriov.is_some();
                let network_type = if let Some(ref networks) = spec.networks {
                    networks
                        .iter()
                        .find(|n| n.name == iface.name)
                        .map(|n| {
                            if is_sriov {
                                if let Some(ref multus) = n.multus {
                                    NetworkType::SRIOV {
                                        name: multus.network_name.clone(),
                                    }
                                } else {
                                    NetworkType::SRIOV {
                                        name: iface.name.clone(),
                                    }
                                }
                            } else if let Some(ref multus) = n.multus {
                                NetworkType::Multus {
                                    name: multus.network_name.clone(),
                                }
                            } else if n.pod.is_some() {
                                NetworkType::Pod
                            } else {
                                NetworkType::Bridge
                            }
                        })
                        .unwrap_or(NetworkType::Pod)
                } else {
                    NetworkType::Pod
                };

                builder = builder.add_interface(InterfaceConfig {
                    name: iface.name.clone(),
                    network: iface.name.clone(),
                    model: iface.model.clone().unwrap_or_else(|| "virtio".to_string()),
                    network_type,
                    mac_address: iface.mac_address.clone(),
                });
            }
        }
    }

    // Extract labels
    if let Some(ref labels) = vm.metadata.labels {
        for (k, v) in labels {
            builder = builder.label(k, v);
        }
    }

    let mut config = builder.build();
    config.run_strategy = vm.spec.run_strategy.clone();
    config.instancetype = vm
        .spec
        .instancetype
        .as_ref()
        .map(|m| crate::config::VmMatcherRef {
            name: m.name.clone(),
            kind: m.kind.clone(),
            infer_from_volume: m.infer_from_volume.clone(),
        });
    config.preference = vm
        .spec
        .preference
        .as_ref()
        .map(|m| crate::config::VmMatcherRef {
            name: m.name.clone(),
            kind: m.kind.clone(),
            infer_from_volume: m.infer_from_volume.clone(),
        });
    if spec.node_selector.is_some()
        || spec.affinity.is_some()
        || spec.tolerations.is_some()
        || spec.topology_spread_constraints.is_some()
        || spec.priority_class_name.is_some()
        || spec.scheduler_name.is_some()
    {
        config.scheduling = Some(crate::config::VmScheduling {
            node_selector: spec
                .node_selector
                .as_ref()
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
            affinity: spec.affinity.clone(),
            tolerations: spec.tolerations.clone(),
            topology_spread_constraints: spec.topology_spread_constraints.clone(),
            priority_class_name: spec.priority_class_name.clone(),
            scheduler_name: spec.scheduler_name.clone(),
        });
    }
    config.access_credentials = spec.access_credentials.clone().unwrap_or_default();
    if let Some(ref dev) = domain.devices {
        if let Some(ref wd) = dev.watchdog {
            if let (Some(model), Some(action)) = (wd.model.as_ref(), wd.action.as_ref()) {
                config.watchdog = Some(crate::config::VmWatchdogConfig {
                    model: model.clone(),
                    action: action.clone(),
                });
            }
        }
        if let Some(ref hosts) = dev.host_devices {
            config.host_devices = hosts
                .iter()
                .map(|h| crate::config::VmHostDevice {
                    name: h.name.clone(),
                    resource_name: h.resource_name.clone(),
                })
                .collect();
        }
        if let Some(ref gpus) = dev.gpus {
            config.gpus = gpus
                .iter()
                .map(|g| crate::config::VmGpuDevice {
                    name: g.name.clone(),
                    device_name: g.device_name.clone(),
                    virtual_gpu_options: g.virtual_gpu_options.as_ref().map(|o| {
                        crate::config::VmVgpuOptions {
                            display: o.display.as_ref().and_then(|d| d.enabled),
                            ram_fb: o
                                .display
                                .as_ref()
                                .and_then(|d| d.ram_fb.as_ref())
                                .and_then(|r| r.enabled),
                        }
                    }),
                })
                .collect();
        }
        if let Some(ref video) = dev.video {
            let first = video.as_array().and_then(|a| a.first()).unwrap_or(video);
            if let Some(t) = first.get("type").and_then(|v| v.as_str()) {
                config.kubevirt_video_type = Some(t.to_string());
            } else if let Some(m) = first.get("model").and_then(|v| v.as_str()) {
                config.kubevirt_video_type = Some(m.to_string());
            }
        }
    }
    if let Some(ref fss) = domain.filesystems {
        for fs in fss {
            if fs.virtiofs.is_some() {
                if let Some(ref vols) = spec.volumes {
                    if let Some(vol) = vols.iter().find(|v| v.name == fs.name) {
                        if let Some(ref pvc) = vol.persistent_volume_claim {
                            config.virtio_fs.push(crate::config::VmVirtioFs {
                                name: fs.name.clone(),
                                pvc_name: pvc.claim_name.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    config
}

/// CLI overrides that can be applied on top of a loaded VMConfig.
#[derive(Default)]
pub struct CliOverrides {
    pub cpus: Option<u32>,
    pub memory: Option<String>,
    pub disk_size: Option<String>,
    pub storage_class: Option<String>,
    pub container_disk: Option<String>,
    pub cloud_init: Option<String>,
}

/// Apply CLI overrides on top of a loaded VMConfig.
fn apply_cli_overrides(config: &mut VMConfig, overrides: CliOverrides) -> Result<()> {
    let CliOverrides {
        cpus,
        memory,
        disk_size,
        storage_class,
        container_disk,
        cloud_init,
    } = overrides;
    if let Some(cpus) = cpus {
        config.cpu.cores = cpus;
    }
    if let Some(memory) = memory {
        config.memory.size = memory;
    }
    if let Some(disk_size) = disk_size {
        if let Some(disk) = config.disks.first_mut() {
            disk.size = disk_size;
        } else {
            log::warn!("--disk-size specified but no disks configured; adding a blank disk");
            config.disks.push(crate::config::DiskConfig {
                name: "rootdisk".to_string(),
                size: disk_size,
                storage_class: None,
                boot_order: 1,
                source: crate::config::DiskSource::Blank,
                device_type: crate::config::DiskDeviceType::default(),
                bus: None,
                cache: None,
                io: None,
            });
        }
    }
    if let Some(ref sc) = storage_class {
        for disk in &mut config.disks {
            disk.storage_class = Some(sc.clone());
        }
    }
    if let Some(ref image) = container_disk {
        let disk = crate::config::DiskConfig {
            name: "containerdisk".to_string(),
            size: "0".to_string(),
            storage_class: None,
            boot_order: 1,
            source: crate::config::DiskSource::ContainerDisk {
                image: image.clone(),
            },
            device_type: crate::config::DiskDeviceType::default(),
            bus: None,
            cache: None,
            io: None,
        };
        if config.disks.is_empty() {
            config.disks.push(disk);
        } else {
            config.disks.insert(0, disk);
            for disk in config.disks.iter_mut().skip(1) {
                disk.boot_order = disk.boot_order.saturating_add(1);
            }
        }
    }
    if let Some(cloud_init_file) = cloud_init {
        let user_data = std::fs::read_to_string(&cloud_init_file)?;
        config.cloud_init = Some(crate::config::CloudInitConfig {
            user_data,
            network_data: None,
            delivery: crate::config::CloudInitDelivery::NoCloud,
        });
    }
    Ok(())
}

fn load_or_create_config(
    name: &str,
    namespace: &str,
    template: Option<String>,
    from_file: Option<String>,
) -> Result<VMConfig> {
    load_or_create_config_with_sizing(name, namespace, template, from_file).map(|(c, _)| c)
}

/// [`load_or_create_config`], also returning the profile that sized a template-based config so the
/// caller can say so once the CLI overrides are applied.
fn load_or_create_config_with_sizing(
    name: &str,
    namespace: &str,
    template: Option<String>,
    from_file: Option<String>,
) -> Result<(VMConfig, Option<String>)> {
    use std::fs;

    if let Some(file) = from_file {
        let content = fs::read_to_string(&file)
            .with_context(|| format!("cannot read the VM config file '{file}'"))?;
        let mut config = parse_vm_config(&content, file.ends_with(".json"))?;
        config.name = name.to_string();
        config.namespace = namespace.to_string();
        Ok((config, None))
    } else if let Some(template_name) = template {
        let mut config = TEMPLATES.get(&template_name).ok_or_else(|| {
            let available = TEMPLATES.list();
            let mut msg = format!("Template not found: '{}'", template_name);
            // Suggest similar template names
            let suggestions: Vec<_> = available
                .iter()
                .filter(|t| {
                    t.contains(&template_name)
                        || template_name.contains(t.as_str())
                        || t.starts_with(template_name.split('-').next().unwrap_or(""))
                })
                .take(5)
                .collect();
            if !suggestions.is_empty() {
                msg.push_str("\n  Did you mean: ");
                msg.push_str(
                    &suggestions
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
            msg.push_str("\n  Run 'veyron templates' to see all available templates.");
            anyhow!(msg)
        })?;
        config.name = name.to_string();
        config.namespace = namespace.to_string();
        // The API backend picks the guest's default network policy from the template; without
        // this a CLI-created guest reached nothing, so its agent could never install.
        config.annotations.insert(
            crate::kairon::egress::ANN_TEMPLATE.to_string(),
            template_name.clone(),
        );
        let profile =
            crate::profiles::ProfileManager::apply_suggested_profile(&mut config, &template_name)
                .map(|(profile, _)| profile);
        Ok((config, profile))
    } else {
        // Create a basic default VM
        Ok((
            VMConfigBuilder::new(name)
                .namespace(namespace)
                .cpu(2, 1, 1)
                .memory("4Gi")
                .add_blank_disk("rootdisk", "20Gi", 1)
                .add_pod_network("default")
                .build(),
            None,
        ))
    }
}

/// The one-line note about profile sizing, limited to what the user did not override (the final
/// `config` is what will be used). `None` when every dimension was overridden.
fn profile_sizing_notice(
    profile: &str,
    template: &str,
    config: &VMConfig,
    cpus: bool,
    memory: bool,
    disk: bool,
) -> Option<String> {
    let mut parts = Vec::new();
    let mut flags = Vec::new();
    if !cpus {
        let n = config.cpu.cores * config.cpu.sockets.max(1) * config.cpu.threads.max(1);
        parts.push(format!("{n} CPU"));
        flags.push("--cpus");
    }
    if !memory {
        parts.push(format!("{} memory", config.memory.size));
        flags.push("--memory");
    }
    if !disk {
        if let Some(d) = config.disks.first() {
            parts.push(format!("{} disk", d.size));
            flags.push("--disk-size");
        }
    }
    if parts.is_empty() {
        return None;
    }
    let flags = match flags.as_slice() {
        [a] => (*a).to_string(),
        [a, b] => format!("{a} or {b}"),
        [a, b, c] => format!("{a}, {b} or {c}"),
        _ => String::new(),
    };
    Some(format!(
        "Sized by the '{profile}' profile suggested for '{template}': {}. Override with {flags}.",
        parts.join(", ")
    ))
}

/// Parse the CLI `--gpu` spec: `"2"` (count of nvidia.com/gpu),
/// `"nvidia.com/gpu"` (one of that resource), or `"RESOURCE:COUNT"`.
pub(crate) fn parse_gpu_spec(spec: &str) -> Result<(String, u32)> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(anyhow!("--gpu spec cannot be empty"));
    }
    if let Ok(count) = spec.parse::<u32>() {
        if count == 0 {
            return Err(anyhow!("--gpu count must be at least 1"));
        }
        return Ok(("nvidia.com/gpu".to_string(), count));
    }
    // RESOURCE:COUNT — split on the LAST ':' so resource names keep theirs.
    if let Some((resource, count_str)) = spec.rsplit_once(':') {
        if let Ok(count) = count_str.parse::<u32>() {
            if count == 0 {
                return Err(anyhow!("--gpu count must be at least 1"));
            }
            return Ok((resource.to_string(), count));
        }
    }
    Ok((spec.to_string(), 1))
}

/// Guests download the agent from the Veyron API. Inside the API pod the node address comes from the
/// environment; from the CLI, ask the cluster so the guest's URL list includes the NodePort it can
/// reach, and the cluster DNS address the guest's resolv.conf needs. Best effort: any failure leaves
/// them as they were.
pub(crate) async fn learn_api_endpoint() {
    let Ok(client) = crate::kube::KubeClient::new().await else {
        return;
    };
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        crate::kairon::egress::discover_cluster_dns(&client.client()),
    )
    .await;
    if std::env::var("VEYRON_API_NODE_HOST").is_ok_and(|v| !v.is_empty()) {
        return;
    }
    let found = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.discover_api_node_endpoint(),
    )
    .await;
    if let Ok(Some((host, port))) = found {
        crate::templates::set_api_endpoint_hint(&host, port);
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_create(
    name: String,
    template: Option<String>,
    from_file: Option<String>,
    cpus: Option<u32>,
    memory: Option<String>,
    disk_size: Option<String>,
    storage_class: Option<String>,
    container_disk: Option<String>,
    cloud_init: Option<String>,
    no_internet: bool,
    gpu: Option<String>,
    runtime: Option<crate::config::RuntimeConfig>,
    dry_run: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::kube;

    learn_api_endpoint().await;
    let template_name = template.clone();
    let (mut config, profile) =
        load_or_create_config_with_sizing(&name, namespace, template, from_file)?;
    let (set_cpus, set_memory, set_disk) = (cpus.is_some(), memory.is_some(), disk_size.is_some());
    apply_cli_overrides(
        &mut config,
        CliOverrides {
            cpus,
            memory,
            disk_size,
            storage_class,
            container_disk,
            cloud_init,
        },
    )?;
    if let (Some(profile), Some(template)) = (profile, template_name) {
        // stderr, so `-o json|yaml` and `--dry-run` output stay clean to pipe.
        if let Some(note) =
            profile_sizing_notice(&profile, &template, &config, set_cpus, set_memory, set_disk)
        {
            eprintln!("{note}");
        }
    }
    if no_internet {
        config.allow_internet = false;
    }
    if let Some(flags) = runtime {
        merge_runtime(&mut config, flags);
    }
    if let Some(ref spec) = gpu {
        let (resource, count) = parse_gpu_spec(spec)?;
        for i in 0..count {
            config.gpus.push(crate::config::VmGpuDevice {
                name: format!("gpu{i}"),
                device_name: resource.clone(),
                virtual_gpu_options: None,
            });
        }
    }
    validate_vm_config(&config)?;

    let format = OutputFormat::parse_format(&output)
        .ok_or_else(|| anyhow!("Invalid output format: {}", output))?;

    if dry_run {
        println!("# Dry run - VM manifest:");
        let machine = crate::kairon::machine_from_config(&config)?;
        let output = format_output(&machine, format)?;
        println!("{}", output);
    } else {
        log::debug!("Creating VM: {}", name);

        // Create the VM via Kubernetes API
        let sp = crate::output::spinner::spinner(&format!("Creating VM '{}'...", name));
        match kube::KubeClient::new().await {
            Ok(client) => match client.create_vm(&config).await {
                Ok(_vm) => {
                    sp.finish_and_clear();
                    println!(
                        "{}",
                        color::success(&format!("VM '{}' created successfully", name))
                    );
                    println!("  Namespace: {}", color::namespace(&config.namespace));
                    let state = crate::kairon::initial_power_state(&config);
                    if state == crate::kairon::POWER_RUNNING {
                        println!("  Power: {}", color::vm_status(state));
                    } else {
                        println!(
                            "  Power: {} (use '{}' to start)",
                            color::vm_status(state),
                            color::command(&format!("veyron start {}", name))
                        );
                    }
                }
                Err(e) => {
                    sp.finish_and_clear();
                    return Err(e.context("Failed to create VM"));
                }
            },
            Err(e) => {
                sp.finish_and_clear();
                return Err(anyhow!("Failed to connect to Kubernetes: {}", e));
            }
        }
    }
    Ok(())
}

/// Command-line backend/network flags win over the `runtime:` block of a `--from-file` config.
pub(crate) fn merge_runtime(config: &mut VMConfig, flags: crate::config::RuntimeConfig) {
    let rt = config.runtime.get_or_insert_with(Default::default);
    rt.backend = flags.backend.or(rt.backend.take());
    rt.network = flags.network.or(rt.network.take());
    rt.netns |= flags.netns;
    rt.image_path = flags.image_path.or(rt.image_path.take());
}

/// Parses a VM config file. A top-level `backend:`, `network:`, `netns:` or `image_path:` is refused: it
/// is not a config key, so it used to be accepted and silently ignored. The keys live under `runtime:`.
pub(crate) fn parse_vm_config(content: &str, json: bool) -> Result<VMConfig> {
    let top: serde_json::Value = if json {
        serde_json::from_str(content)?
    } else {
        serde_yml::from_str(content)?
    };
    if let Some(obj) = top.as_object() {
        for key in ["backend", "network", "netns", "image_path"] {
            if obj.contains_key(key) {
                anyhow::bail!(
                    "'{key}:' is not a VM config key and would be ignored. Put it under `runtime:` \
                     (runtime.backend, runtime.network, runtime.netns, runtime.image_path), \
                     or pass --{} to `veyron create`",
                    key.replace('_', "-")
                );
            }
        }
    }
    // Parse the text again so a type error keeps its line and column.
    Ok(if json {
        serde_json::from_str(content)?
    } else {
        serde_yml::from_str(content)?
    })
}

/// False only when the cluster answers that the namespace is not there; a cluster that cannot say
/// (no permission to read Namespaces, network error) is treated as "exists" so the plain empty message stays.
async fn namespace_exists(client: &crate::kube::KubeClient, namespace: &str) -> bool {
    let api: ::kube::Api<k8s_openapi::api::core::v1::Namespace> = ::kube::Api::all(client.client());
    !matches!(api.get_opt(namespace).await, Ok(None))
}

pub async fn handle_list(all_namespaces: bool, output: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output;

    let client = kube::KubeClient::new().await?;

    let vms = if all_namespaces {
        client.list_all_vms().await?
    } else {
        client.list_vms(namespace).await?
    };

    if vms.is_empty() {
        use crate::tui::colors::cli as color;
        if all_namespaces {
            println!("{}", color::muted("No VMs found in any namespace."));
        } else {
            if !namespace_exists(&client, namespace).await {
                anyhow::bail!(
                    "namespace '{namespace}' does not exist in this cluster. `kubectl get namespaces` lists them; use --namespace to pick one, or --all-namespaces to search everywhere"
                );
            }
            println!(
                "{}",
                color::muted(&format!("No VMs found in namespace '{}'.", namespace))
            );
            println!(
                "  {}",
                color::muted(
                    "Use --all-namespaces to search everywhere, or --namespace to change."
                )
            );
        }
        return Ok(());
    }

    match output.as_str() {
        "yaml" => {
            let yaml = output::to_yaml(&vms)?;
            println!("{}", yaml);
        }
        "json" => {
            let json = output::to_json(&vms)?;
            println!("{}", json);
        }
        _ => {
            use crate::output::table::CliTable;
            use crate::tui::colors::vm_status_symbol;

            let mut table = CliTable::new(vec!["NAME", "NAMESPACE", "STATUS", "RUNNING"]);
            for vm in &vms {
                let name = vm.metadata.name.as_deref().unwrap_or("N/A");
                let ns = vm.metadata.namespace.as_deref().unwrap_or("N/A");
                let status = vm
                    .status
                    .as_ref()
                    .and_then(|s| s.printable_status.as_deref())
                    .unwrap_or("Unknown");
                // "Running" is what the VM is doing now (status.ready), not what was requested:
                // a VM whose start failed must not show "Yes" next to "Error".
                let running = if vm.status.as_ref().and_then(|s| s.ready).unwrap_or(false) {
                    color::success("Yes")
                } else {
                    color::muted("No")
                };
                table.add_row(vec![
                    color::vm_name(name),
                    color::namespace(ns),
                    format!("{} {}", vm_status_symbol(status), color::vm_status(status)),
                    running,
                ]);
            }
            table.print();
        }
    }
    Ok(())
}

pub async fn handle_get(name: String, output: String, namespace: &str) -> Result<()> {
    use crate::kube;

    let client = kube::KubeClient::new().await?;
    let vm = client.get_vm(namespace, &name).await?;

    let format = OutputFormat::parse_format(&output)
        .ok_or_else(|| anyhow!("Invalid output format: {}", output))?;

    let formatted = format_output(&vm, format)?;
    println!("{}", formatted);
    Ok(())
}

pub async fn handle_delete(name: String, yes: bool, namespace: &str) -> Result<()> {
    use crate::kube;

    let client = kube::KubeClient::new().await?;

    if !yes {
        let confirmed = super::confirm(&format!("Delete VM '{}'?", name))?;
        if !confirmed {
            println!("{}", color::muted("Cancelled"));
            return Ok(());
        }
    }

    let sp = crate::output::spinner::spinner(&format!("Deleting VM '{}'...", name));
    client.delete_vm(namespace, &name).await?;
    sp.finish_and_clear();
    println!(
        "{}",
        color::success(&format!("VM '{}' deleted successfully", name))
    );
    Ok(())
}

pub async fn handle_start(name: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output::spinner::spinner;

    let client = kube::KubeClient::new().await?;
    if client.get_machine(namespace, &name).await?.is_running() {
        println!(
            "{}",
            color::success(&format!("VM '{}' is already running", name))
        );
        return Ok(());
    }
    let sp = spinner(&format!("Starting VM '{}'...", name));
    client.start_vm(namespace, &name).await?;
    sp.set_message(format!("Waiting for VM '{}' to become running...", name));

    // Poll until actually running (up to 2 minutes)
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(120);
    loop {
        tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
        match client.is_running(namespace, &name).await {
            Ok(true) => {
                sp.finish_and_clear();
                println!(
                    "{}",
                    color::success(&format!("VM '{}' is now running", name))
                );
                return Ok(());
            }
            Ok(false) if tokio::time::Instant::now() >= deadline => {
                sp.finish_and_clear();
                println!(
                    "{}",
                    color::warning(&format!(
                        "VM '{}' was asked to start and is still coming up; check with `veyron status {}`",
                        name, name
                    ))
                );
                return Ok(());
            }
            Ok(false) => continue,
            Err(_) if tokio::time::Instant::now() >= deadline => {
                sp.finish_and_clear();
                println!(
                    "{}",
                    color::warning(&format!(
                        "VM '{}' was asked to start but its state could not be read; check with `veyron status {}`",
                        name, name
                    ))
                );
                return Ok(());
            }
            Err(_) => continue,
        }
    }
}

pub async fn handle_stop(name: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output::spinner::spinner;

    let client = kube::KubeClient::new().await?;
    if client.get_machine(namespace, &name).await?.is_stopped() {
        println!(
            "{}",
            color::success(&format!("VM '{}' is already stopped", name))
        );
        return Ok(());
    }
    let sp = spinner(&format!("Stopping VM '{}'...", name));
    client.stop_vm(namespace, &name).await?;
    sp.set_message(format!("Waiting for VM '{}' to stop...", name));

    // Poll until actually stopped (up to 2 minutes; a guest may take that long to shut down)
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(120);
    loop {
        tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
        match client.is_running(namespace, &name).await {
            Ok(false) => {
                sp.finish_and_clear();
                println!(
                    "{}",
                    color::success(&format!("VM '{}' is now stopped", name))
                );
                return Ok(());
            }
            Ok(true) if tokio::time::Instant::now() >= deadline => {
                sp.finish_and_clear();
                println!(
                    "{}",
                    color::warning(&format!(
                        "VM '{}' was asked to stop and is still shutting down; check with `veyron status {}`",
                        name, name
                    ))
                );
                return Ok(());
            }
            Ok(true) => continue,
            Err(_) if tokio::time::Instant::now() >= deadline => {
                sp.finish_and_clear();
                println!(
                    "{}",
                    color::warning(&format!(
                        "VM '{}' was asked to stop but its state could not be read; check with `veyron status {}`",
                        name, name
                    ))
                );
                return Ok(());
            }
            Err(_) => continue,
        }
    }
}

pub async fn handle_restart(name: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output::spinner::spinner;

    let sp = spinner(&format!(
        "Restarting VM '{}' (waits for the guest to shut down, up to 5 minutes; keep this running)...",
        name
    ));
    let client = kube::KubeClient::new().await?;
    // The power-off/on sequence runs inside this process. If it is interrupted the machine can be
    // left off, so say so and how to recover rather than exiting silently.
    let outcome = tokio::select! {
        r = client.restart_vm(namespace, &name) => r,
        _ = tokio::signal::ctrl_c() => {
            sp.finish_and_clear();
            println!(
                "{}",
                color::warning(&format!(
                    "Interrupted: VM '{name}' may be powered off. The Veyron API finishes an interrupted \
                     restart within a few minutes; if it stays off, run `veyron start {name}`."
                ))
            );
            return Ok(());
        }
    };
    outcome?;
    sp.finish_and_clear();
    println!(
        "{}",
        color::success(&format!("VM '{}' restarted successfully", name))
    );
    Ok(())
}

/// A pause/unpause refused because of the machine's power state: say what to run instead.
fn with_power_hint(err: anyhow::Error, name: &str, needs: &str) -> anyhow::Error {
    let msg = err.to_string();
    if !msg.contains("(conflict)") {
        return err;
    }
    if msg.contains("(phase ") {
        return anyhow!("{msg}. Check it with `veyron status {name}`");
    }
    match needs {
        "start" => anyhow!("{msg}. Start it first: `veyron start {name}`"),
        _ => anyhow!("{msg}. Nothing to unpause; check with `veyron status {name}`"),
    }
}

pub async fn handle_pause(name: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output::spinner::spinner;

    let sp = spinner(&format!("Pausing VM '{}'...", name));
    let client = kube::KubeClient::new().await?;
    client
        .pause_vm(namespace, &name)
        .await
        .map_err(|e| with_power_hint(e, &name, "start"))?;
    sp.finish_and_clear();
    println!("{}", color::success(&format!("VM '{}' paused", name)));
    Ok(())
}

pub async fn handle_unpause(name: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output::spinner::spinner;

    let sp = spinner(&format!("Unpausing VM '{}'...", name));
    let client = kube::KubeClient::new().await?;
    client
        .unpause_vm(namespace, &name)
        .await
        .map_err(|e| with_power_hint(e, &name, "pause"))?;
    sp.finish_and_clear();
    println!("{}", color::success(&format!("VM '{}' unpaused", name)));
    Ok(())
}

pub async fn handle_volume_add(
    name: String,
    volume_name: String,
    pvc: String,
    dry_run: bool,
    namespace: &str,
) -> Result<()> {
    if super::dry_run_notice(
        dry_run,
        &format!("would attach PVC '{pvc}' to VM '{name}' as volume '{volume_name}'"),
    ) {
        return Ok(());
    }
    let client = crate::kube::KubeClient::new().await?;
    crate::api::vm_backend::VmBackend::for_client(&client)
        .attach_disk(namespace, &name, &volume_name, &pvc)
        .await?;
    println!(
        "{}",
        color::success(&format!(
            "Hotplug volume '{}' (PVC {}) added to VM '{}'",
            volume_name, pvc, name
        ))
    );
    Ok(())
}

pub async fn handle_volume_remove(
    name: String,
    volume_name: String,
    yes: bool,
    dry_run: bool,
    namespace: &str,
) -> Result<()> {
    if super::dry_run_notice(
        dry_run,
        &format!("would detach volume '{volume_name}' from VM '{name}'"),
    ) {
        return Ok(());
    }
    if !super::proceed(
        yes,
        &format!("Remove volume '{volume_name}' from VM '{name}'?"),
    )? {
        return Ok(());
    }
    let client = crate::kube::KubeClient::new().await?;
    crate::api::vm_backend::VmBackend::for_client(&client)
        .detach_disk(namespace, &name, &volume_name)
        .await?;
    println!(
        "{}",
        color::success(&format!(
            "Hotplug volume '{}' removed from VM '{}'",
            volume_name, name
        ))
    );
    Ok(())
}

/// Cordon / uncordon a node (Day-2 maintenance).
pub async fn handle_cordon(node: String, schedulable: bool) -> Result<()> {
    let client = crate::kube::KubeClient::new().await?;
    client.set_node_schedulable(&node, schedulable).await?;
    println!(
        "Node '{}' {}",
        node,
        if schedulable {
            "uncordoned (schedulable)"
        } else {
            "cordoned (unschedulable)"
        }
    );
    Ok(())
}

/// "cpus=4, memory=8Gi" for the dry-run preview.
fn describe_change(cpu_label: &str, cpus: Option<u32>, memory: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(c) = cpus {
        parts.push(format!("{cpu_label}={c}"));
    }
    if let Some(m) = memory {
        parts.push(format!("memory={m}"));
    }
    parts.join(", ")
}

/// Grow a VM's CPU count and/or memory (`spec.resources`). The count is the VM's total vCPUs, as
/// in `resize --cpus`; Kairon has no separate socket setting.
pub async fn handle_hotplug(
    name: String,
    cpus: Option<u32>,
    memory: Option<String>,
    dry_run: bool,
    namespace: &str,
) -> Result<()> {
    if cpus.is_none() && memory.is_none() {
        anyhow::bail!("At least one of --cpus or --memory must be specified");
    }
    crate::handlers::machine_view::validate_resize_args(cpus, memory.as_deref())?;
    if super::dry_run_notice(
        dry_run,
        &format!(
            "would hotplug VM '{name}': {}",
            describe_change("cpus", cpus, memory.as_deref())
        ),
    ) {
        return Ok(());
    }
    let client = crate::kube::KubeClient::new().await?;
    client
        .hotplug_vm_resources(namespace, &name, cpus, memory.as_deref())
        .await?;
    println!(
        "{}",
        crate::handlers::machine_view::resize_requested_message(&name, cpus, memory.as_deref())
    );
    Ok(())
}

/// Wait until the Machine reports `want_running`, up to two minutes. `Ok(false)` means it was
/// still changing state at the deadline; an unreadable state until then is an error.
async fn wait_for_power(
    client: &crate::kube::KubeClient,
    namespace: &str,
    name: &str,
    want_running: bool,
) -> Result<bool> {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(120);
    loop {
        tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
        match client.is_running(namespace, name).await {
            Ok(r) if r == want_running => return Ok(true),
            Ok(_) if tokio::time::Instant::now() >= deadline => return Ok(false),
            Ok(_) => {}
            Err(e) if tokio::time::Instant::now() >= deadline => {
                return Err(e.context(format!("could not read the state of VM '{name}'")));
            }
            Err(_) => {}
        }
    }
}

/// Set a VM's run strategy. Halted and Manual power the VM off; Always and RerunOnFailure power
/// it on. Waits for the power state to settle, like `start` and `stop`.
pub async fn handle_run_strategy(
    name: String,
    strategy: crate::cli::RunStrategyArg,
    dry_run: bool,
    namespace: &str,
) -> Result<()> {
    use crate::output::spinner::spinner;
    let strategy = strategy.as_str();
    let powers_off = matches!(strategy, "Halted" | "Manual");
    if super::dry_run_notice(
        dry_run,
        &format!(
            "would set run strategy of VM '{name}' to {strategy}{}",
            if powers_off {
                " (the VM will stop)"
            } else {
                ""
            }
        ),
    ) {
        return Ok(());
    }
    if powers_off {
        eprintln!("Warning: run strategy {strategy} powers VM '{name}' off: the VM will stop.");
    }
    let client = crate::kube::KubeClient::new().await?;
    client.set_run_strategy(namespace, &name, strategy).await?;
    let sp = spinner(&format!(
        "Run strategy {strategy} set; waiting for VM '{name}' to {}...",
        if powers_off { "stop" } else { "start" }
    ));
    let settled = wait_for_power(&client, namespace, &name, !powers_off).await;
    sp.finish_and_clear();
    match settled? {
        true => println!(
            "VM '{name}' run strategy set to {strategy}; VM is now {}",
            if powers_off { "stopped" } else { "running" }
        ),
        false => println!(
            "VM '{name}' run strategy set to {strategy}; the VM is still {}, check `veyron status {name}`",
            if powers_off {
                "shutting down"
            } else {
                "starting"
            }
        ),
    }
    Ok(())
}

pub async fn handle_resize(
    name: String,
    cpus: Option<u32>,
    memory: Option<String>,
    dry_run: bool,
    namespace: &str,
) -> Result<()> {
    use crate::kube;
    use crate::output::spinner::spinner;

    if cpus.is_none() && memory.is_none() {
        anyhow::bail!("At least one of --cpus or --memory must be specified");
    }

    crate::handlers::machine_view::validate_resize_args(cpus, memory.as_deref())?;

    if super::dry_run_notice(
        dry_run,
        &format!(
            "would resize VM '{name}': {} (takes effect after restart)",
            describe_change("cpus", cpus, memory.as_deref())
        ),
    ) {
        return Ok(());
    }

    let sp = spinner(&format!("Resizing VM '{}'...", name));
    let client = kube::KubeClient::new().await?;
    client
        .hotplug_vm_resources(namespace, &name, cpus, memory.as_deref())
        .await?;
    sp.finish_and_clear();

    println!(
        "{}",
        color::info(&crate::handlers::machine_view::resize_requested_message(
            &name,
            cpus,
            memory.as_deref()
        ))
    );
    Ok(())
}

/// A link-local (169.254.x.x) guest address belongs to flux-vm/Firecracker tap+netns networking: only the
/// node that runs the VM can reach it. `ssh` from elsewhere would hang until it times out.
pub(crate) fn link_local_ssh_note(
    name: &str,
    ip: &str,
    node: Option<&str>,
    user: &str,
) -> Option<String> {
    let addr: std::net::Ipv4Addr = ip.parse().ok()?;
    if !addr.is_link_local() {
        return None;
    }
    let on = node.map_or("the node that runs it".to_string(), |n| {
        format!("node '{n}'")
    });
    Some(format!(
        "VM '{name}' has the link-local address {ip}, which only {on} can reach; ssh from this machine would hang. \
         Log in to that node and run `ssh {user}@{ip}`, open the VM from the console's Terminal, or publish port 22 with `kaironctl expose {name}`."
    ))
}

pub async fn handle_ssh(name: String, user: String, namespace: &str) -> Result<()> {
    use crate::kube::KubeClient;

    // First try to get the VM's IP address
    match KubeClient::new().await {
        Ok(client) => match client.get_vm_ip_and_node(namespace, &name).await? {
            (Some(ip), node) => {
                if let Some(msg) = link_local_ssh_note(&name, &ip, node.as_deref(), &user) {
                    return Err(anyhow!(msg));
                }
                println!("Connecting to VM '{}' at {}...", name, ip);
                let status = std::process::Command::new("ssh")
                    .args([&format!("{}@{}", user, ip)])
                    .status();
                match status {
                    Ok(exit) if exit.success() => Ok(()),
                    Ok(exit) => Err(anyhow::anyhow!(
                        "SSH session ended with exit code: {}",
                        exit.code().unwrap_or(-1)
                    )),
                    Err(e) => Err(anyhow::anyhow!("Failed to launch ssh: {}", e)),
                }
            }
            (None, _) => {
                let phase = client
                    .get_vm(namespace, &name)
                    .await
                    .ok()
                    .and_then(|vm| vm.status.and_then(|s| s.printable_status))
                    .unwrap_or_else(|| "unknown".to_string());
                if phase == "Running" {
                    Err(anyhow::anyhow!(
                        "VM '{name}' is Running but has no address this machine can reach \
                         (its network is user-mode NAT). Open it from the console's Terminal, \
                         or publish port 22 with `kaironctl expose {name}`."
                    ))
                } else {
                    Err(anyhow::anyhow!(
                        "VM '{name}' is {phase}, so it has no guest IP yet. \
                         Start it with `veyron start {name}` and retry once it is Running."
                    ))
                }
            }
        },
        Err(e) => Err(anyhow::anyhow!(
            "Failed to connect to Kubernetes cluster: {}",
            e
        )),
    }
}

pub async fn handle_logs(name: String, follow: bool, tail: u32, namespace: &str) -> Result<()> {
    use crate::kube::KubeClient;

    println!("Fetching logs for VM '{}'...", name);
    println!();

    // Runtime log of the Machine's FluxVM instance, read through the node relay.
    let client = KubeClient::new().await?;
    let machine = client.get_machine(namespace, &name).await?;
    if !matches!(machine.phase(), "Running" | "Paused") {
        anyhow::bail!(
            "VM '{name}' is {} and has no runtime log to read. Start it with `veyron start {name}` and retry; if it is in Error, `veyron status {name}` shows why.",
            machine.printable_status()
        );
    }
    if follow {
        eprintln!("--follow is not supported on Kairon; printing the current log.");
    }
    let logs = crate::api::kairon_ops::runtime_logs(&client, namespace, &name, tail).await?;
    println!("{logs}");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn handle_generate(
    name: String,
    template: Option<String>,
    from_file: Option<String>,
    cpus: Option<u32>,
    memory: Option<String>,
    disk_size: Option<String>,
    output: Option<String>,
    format: String,
    machine: bool,
    namespace: &str,
) -> Result<()> {
    use std::fs;

    let mut config = load_or_create_config(&name, namespace, template, from_file)?;
    apply_cli_overrides(
        &mut config,
        CliOverrides {
            cpus,
            memory,
            disk_size,
            ..CliOverrides::default()
        },
    )?;
    validate_vm_config(&config)?;

    let output_format = OutputFormat::parse_format(&format)
        .ok_or_else(|| anyhow!("Invalid output format: {}", format))?;

    let manifest = if machine {
        // Convert to a Kairon Machine manifest
        let machine = crate::kairon::machine_from_config(&config)?;
        format_output(&machine, output_format)?
    } else {
        // Output VMConfig format
        format_output(&config, output_format)?
    };

    if let Some(output_file) = output {
        fs::write(&output_file, &manifest)?;
        println!("Manifest written to: {}", output_file);
    } else {
        println!("{}", manifest);
    }
    Ok(())
}

/// Where `veyron templates` reads from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TemplateSource {
    Builtin,
    Cluster,
}

/// Valid values for `veyron templates --source`.
pub(crate) const TEMPLATE_SOURCES: &[&str] = &["builtin", "cluster"];

/// Validate `--source`; an unknown value is an error naming the valid ones instead of silently
/// falling back to the built-in list.
pub(crate) fn parse_template_source(source: Option<&str>) -> Result<TemplateSource> {
    match source.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("builtin") => Ok(TemplateSource::Builtin),
        Some("cluster") => Ok(TemplateSource::Cluster),
        Some(other) => Err(anyhow!(
            "unknown template source '{other}'; valid values: {}",
            TEMPLATE_SOURCES.join(", ")
        )),
    }
}

pub async fn handle_templates(by_family: bool, source: Option<&str>, output: String) -> Result<()> {
    use crate::output::format;
    let fmt = format::parse(&output)?;
    let source = parse_template_source(source)?;
    if source == TemplateSource::Cluster {
        let list = crate::catalog::list_cluster_templates().await?;
        if format::is_structured(fmt) {
            let rows: Vec<_> = list
                .into_iter()
                .map(|t| format::TemplateRow {
                    name: t.name,
                    family: t.family,
                    source: "cluster",
                    description: t.description,
                })
                .collect();
            if rows.is_empty() {
                eprintln!("No VMTemplate CRDs in cluster (run: veyron catalog sync)");
            }
            return format::print(&rows, fmt);
        }
        if list.is_empty() {
            println!(
                "{}",
                color::info("No VMTemplate CRDs in cluster (run: veyron catalog sync)")
            );
            return Ok(());
        }
        if by_family {
            println!("{}", color::header("Cluster templates by family:"));
            let mut by_fam: std::collections::BTreeMap<String, Vec<_>> =
                std::collections::BTreeMap::new();
            for t in list {
                by_fam
                    .entry(t.family.clone().unwrap_or_else(|| "other".into()))
                    .or_default()
                    .push(t);
            }
            for (family, items) in by_fam {
                println!("\n  {}", color::label(&family));
                for t in items {
                    println!("    {} {}", color::value("•"), color::value(&t.name));
                }
            }
        } else {
            println!("{}", color::header("Cluster VMTemplate catalog:"));
            for t in list {
                let family = t.family.as_deref().unwrap_or("other");
                println!(
                    "  {} {} {}",
                    color::value("•"),
                    color::label(&t.name),
                    color::info(&format!("({family})"))
                );
            }
        }
        return Ok(());
    }
    if format::is_structured(fmt) {
        let mut rows =
            format::builtin_template_rows(&TEMPLATES.list(), &TEMPLATES.list_by_family());
        // Same as the human view: registry (custom) templates are listed with --by-family.
        if by_family {
            if let Ok(Some(reg)) = crate::templates::registry::TemplateRegistry::load() {
                rows.extend(reg.templates.iter().map(|t| format::TemplateRow {
                    name: t.name.clone(),
                    family: None,
                    source: "registry",
                    description: None,
                }));
            }
        }
        return format::print(&rows, fmt);
    }
    if by_family {
        println!("{}", color::header("Templates by family:"));
        for (family, names) in TEMPLATES.list_by_family() {
            println!("\n  {}", color::label(&family));
            for template in names {
                println!("    {} {}", color::value("•"), color::value(&template));
            }
        }
        if let Ok(Some(reg)) = crate::templates::registry::TemplateRegistry::load() {
            if !reg.templates.is_empty() {
                println!("\n  {}", color::label("Registry (custom)"));
                for t in &reg.templates {
                    println!("    {} {}", color::value("•"), color::value(&t.name));
                }
            }
        }
    } else {
        println!("{}", color::header("Available templates:"));
        for template in TEMPLATES.list() {
            println!("  {} {}", color::value("•"), color::label(&template));
        }
    }
    Ok(())
}

pub fn handle_template(name: String, output: String) -> Result<()> {
    let config = TEMPLATES
        .get(&name)
        .ok_or_else(|| anyhow!("Template not found: {}", name))?;

    let format = OutputFormat::parse_format(&output)
        .ok_or_else(|| anyhow!("Invalid output format: {}", output))?;

    let manifest = format_output(&config, format)?;
    println!("{}", manifest);

    // `create -t NAME` re-sizes the VM from a suggested profile, so the numbers above are not what
    // it will get. Say so (stderr, so the manifest above stays clean to pipe).
    let mut sized = config.clone();
    if let Some((profile, sizing)) =
        crate::profiles::ProfileManager::apply_suggested_profile(&mut sized, &name)
    {
        eprintln!(
            "Note: `veyron create -t {name}` sizes the VM from the '{profile}' profile ({sizing}), not the sizing above. \
Override with --cpus, --memory or --disk-size."
        );
    }
    Ok(())
}

pub fn handle_validate(file: String) -> Result<()> {
    use std::fs;

    let content = fs::read_to_string(&file)
        .with_context(|| format!("cannot read the VM config file '{file}'"))?;
    let config = parse_vm_config(&content, file.ends_with(".json"))?;

    validate_vm_config(&config)?;
    println!("{}", color::success("Configuration is valid"));
    Ok(())
}

pub async fn handle_status(
    name: String,
    watch: bool,
    interval: u64,
    namespace: &str,
    output: String,
) -> Result<()> {
    use crate::handlers::machine_view::OutFmt;
    use crate::kube;
    use std::io::IsTerminal;

    let fmt = OutFmt::parse(&output)?;
    if watch && !fmt.is_table() {
        anyhow::bail!("--watch only supports table output");
    }

    let client = kube::KubeClient::new().await?;

    async fn snapshot(
        client: &kube::KubeClient,
        namespace: &str,
        name: &str,
    ) -> Result<kube::VMStatus> {
        let m = client.get_machine(namespace, name).await?;
        let vm = crate::kairon::compat::machine_as_vm(&m)
            .ok_or_else(|| anyhow!("Machine {namespace}/{name} could not be read"))?;
        Ok(kube::VMStatus::from_vm(&vm)
            .with_machine(&m)
            .with_placement(m.node().map(str::to_string), m.guest_ip()))
    }

    let interval = interval.max(1); // Enforce minimum 1-second interval
    if watch {
        let tty = std::io::stdout().is_terminal();
        loop {
            let status = snapshot(&client, namespace, &name).await?;
            if tty {
                // Clear screen
                print!("\x1B[2J\x1B[1;1H");
            }
            status.display();
            println!();
            println!("Press Ctrl+C to exit watch mode...");
            tokio::select! {
                _ = tokio::time::sleep(tokio::time::Duration::from_secs(interval)) => {}
                _ = tokio::signal::ctrl_c() => {
                    break;
                }
            }
        }
    } else {
        let status = snapshot(&client, namespace, &name).await?;
        if fmt.is_table() {
            status.display();
        } else {
            fmt.print(&status)?;
        }
    }
    Ok(())
}

async fn clone_with(
    client: &crate::kube::KubeClient,
    namespace: &str,
    source: &str,
    target: &str,
    start: bool,
) -> Result<()> {
    crate::api::vm_backend::VmBackend::for_client(client)
        .clone_vm(namespace, source, target, Some(start))
        .await
}

/// The Machine as a manifest that can be applied again: no status or server-assigned metadata.
fn exportable_machine(mut m: crate::kairon::Machine) -> crate::kairon::Machine {
    m.status = None;
    m.metadata.uid = None;
    m.metadata.resource_version = None;
    m.metadata.generation = None;
    m.metadata.creation_timestamp = None;
    m.metadata.managed_fields = None;
    m.metadata.owner_references = None;
    m
}

pub async fn handle_clone(
    source: String,
    target: String,
    start: bool,
    namespace: &str,
) -> Result<()> {
    use crate::kube;

    let sp =
        crate::output::spinner::spinner(&format!("Cloning VM '{}' to '{}'...", source, target));
    let client = kube::KubeClient::new().await?;

    // Same path as the API: refuses Machines with PVCs instead of silently dropping them.
    // Without --start the clone is created stopped, even if the source is running.
    clone_with(&client, namespace, &source, &target, start).await?;
    sp.finish_and_clear();
    println!(
        "{}",
        color::success(&format!("VM '{}' cloned successfully", target))
    );

    if start {
        println!("{}", color::success(&format!("VM '{}' started", target)));
    }
    Ok(())
}

pub async fn handle_resources(
    all_namespaces: bool,
    sort_by: String,
    namespace: &str,
    output: String,
) -> Result<()> {
    use crate::handlers::machine_view::{OutFmt, ResourceSort, resource_rows};
    use crate::kube;

    let sort = ResourceSort::parse(&sort_by)?;
    let fmt = OutFmt::parse(&output)?;

    let client = kube::KubeClient::new().await?;

    let vms = if all_namespaces {
        client.list_all_vms().await?
    } else {
        client.list_vms(namespace).await?
    };

    let summary = kube::ResourceSummary::from_vms(&vms);
    let rows = resource_rows(&vms, sort);

    if !fmt.is_table() {
        #[derive(serde::Serialize)]
        struct Out<'a> {
            summary: &'a kube::ResourceSummary,
            vms: &'a [crate::handlers::machine_view::ResourceRow],
        }
        return fmt.print(&Out {
            summary: &summary,
            vms: &rows,
        });
    }

    summary.display();

    println!();
    println!(
        "{}",
        color::header("╔═══════════════════════════════════════════════════════════════╗")
    );
    println!(
        "{}",
        color::header("║              VM Resource Details (requested sizes)            ║")
    );
    println!(
        "{}",
        color::header("╚═══════════════════════════════════════════════════════════════╝")
    );
    println!();
    println!(
        "{:<30} {:<15} {:<10} {:<10}",
        color::header("NAME"),
        color::header("NAMESPACE"),
        color::header("CPU"),
        color::header("MEMORY")
    );
    println!("{}", color::muted(&"-".repeat(70)));

    for row in &rows {
        println!(
            "{:<30} {:<15} {:<10} {:<10}",
            color::vm_name(&row.name),
            color::namespace(&row.namespace),
            color::resource(&row.cpus.to_string(), "cpu"),
            color::resource(&row.memory, "memory")
        );
    }
    Ok(())
}

/// The boot disk of a Machine as a `VMConfig` disk: the inverse of `converter::apply_disks`, so
/// an exported file validates and recreates the same VM. `None` for images that are neither an
/// OCI image nor a catalog image.
fn root_disk_of(m: &crate::kairon::Machine) -> Option<crate::config::DiskConfig> {
    let image = &m.spec.image;
    let oci = image.source.as_ref().and_then(|s| s.oci.clone());
    let builder = VMConfigBuilder::new("x");
    let mut disk = if let Some(oci) = oci {
        builder.add_container_disk("root", oci, 1)
    } else {
        let size = crate::kairon::converter::DEFAULT_ROOT_DISK_SIZE;
        builder.add_golden_image_disk("root", image.image_ref.clone()?, m.namespace(), size, 1)
    }
    .build()
    .disks
    .pop()?;
    if let Some(size) = image.disk_size.clone() {
        disk.size = size;
    }
    Some(disk)
}

/// Puts a root disk made from `spec.image` ahead of the data disks. Without it the first data
/// disk would be read back as the boot disk, so a root that cannot be written is an error.
fn add_root_disk(config: &mut VMConfig, m: &crate::kairon::Machine) -> Result<()> {
    if !m.spec.volumes.is_empty() {
        return Ok(()); // volumes[0] is the boot disk and is already listed
    }
    match root_disk_of(m) {
        Some(root) => config.disks.insert(0, root),
        None if config.disks.is_empty() => {}
        None => anyhow::bail!(
            "'{}' has data disks and a boot image this format cannot describe; \
             use `veyron export {} --machine`",
            m.name(),
            m.name()
        ),
    }
    for (i, disk) in config.disks.iter_mut().enumerate() {
        disk.boot_order = (i as u32).saturating_add(1);
    }
    Ok(())
}

pub async fn handle_export(
    name: String,
    output: Option<String>,
    machine: bool,
    namespace: &str,
) -> Result<()> {
    if !machine {
        eprintln!(
            "Note: Cross-hypervisor export belongs in Transiva (https://zyvor.dev/zyvor-ai-platform). \
             Exporting Veyron VMConfig YAML for GitOps only."
        );
    }
    use crate::kube;
    use crate::output;
    use std::fs;

    let client = kube::KubeClient::new().await?;

    let manifest = if machine {
        let api: ::kube::Api<crate::kairon::Machine> =
            ::kube::Api::namespaced(client.client(), namespace);
        output::to_yaml(&exportable_machine(api.get(&name).await?))?
    } else {
        // Convert the Machine projection to VMConfig format
        let vm = client.get_vm(namespace, &name).await?;
        let mut config = vm_to_config(&vm, namespace);
        if config.interfaces.is_empty() {
            // Every Machine has the primary pod-network NIC; the converter treats it as implicit.
            config.interfaces = VMConfigBuilder::new("x")
                .add_pod_network("default")
                .build()
                .interfaces;
        }
        let api: ::kube::Api<crate::kairon::Machine> =
            ::kube::Api::namespaced(client.client(), namespace);
        add_root_disk(&mut config, &api.get(&name).await?)?;
        output::to_yaml(&config)?
    };

    if let Some(output_file) = output {
        fs::write(&output_file, &manifest)?;
        println!(
            "{}",
            color::success(&format!("VM exported to: {}", color::path(&output_file)))
        );
    } else {
        println!("{}", manifest);
    }
    Ok(())
}

pub async fn handle_wizard(name: Option<String>, namespace: &str) -> Result<()> {
    use crate::kube;
    use dialoguer::{Input, Select};

    learn_api_endpoint().await;

    println!(
        "{}",
        color::header("╔═══════════════════════════════════════════════════════════════╗")
    );
    println!(
        "{}",
        color::header("║           Interactive VM Creation Wizard                      ║")
    );
    println!(
        "{}",
        color::header("╚═══════════════════════════════════════════════════════════════╝")
    );
    println!();

    // VM Name
    let vm_name: String = if let Some(n) = name {
        n
    } else {
        Input::new().with_prompt("VM Name").interact_text()?
    };

    // Template selection
    let templates = TEMPLATES.list();
    let template_idx = Select::new()
        .with_prompt("Select a template")
        .items(&templates)
        .default(0)
        .interact()?;
    let template_name = &templates[template_idx];

    // CPU Cores
    let cpu_cores: u32 = Input::new()
        .with_prompt("CPU Cores")
        .default(2)
        .interact_text()?;

    // Memory
    let memory: String = Input::new()
        .with_prompt("Memory (e.g., 4Gi, 8Gi)")
        .default("4Gi".to_string())
        .interact_text()?;

    // Disk Size
    let disk_size: String = Input::new()
        .with_prompt("Disk Size (e.g., 20Gi, 40Gi)")
        .default("20Gi".to_string())
        .interact_text()?;

    // Start immediately?
    let start_vm = Select::new()
        .with_prompt("Start VM immediately?")
        .items(&["No", "Yes"])
        .default(0)
        .interact()?
        == 1;

    println!();
    println!(
        "{}",
        color::info("Creating VM with the following configuration:")
    );
    println!("  {:<12} {}", color::label("Name:"), color::value(&vm_name));
    println!(
        "  {:<12} {}",
        color::label("Template:"),
        color::value(template_name)
    );
    println!(
        "  {:<12} {}",
        color::label("CPU:"),
        color::resource(&format!("{} cores", cpu_cores), "cpu")
    );
    println!(
        "  {:<12} {}",
        color::label("Memory:"),
        color::resource(&memory, "memory")
    );
    println!(
        "  {:<12} {}",
        color::label("Disk:"),
        color::resource(&disk_size, "disk")
    );
    println!();

    // Create VM
    let mut config = TEMPLATES
        .get(template_name)
        .ok_or_else(|| anyhow!("Unknown template: {}", template_name))?;
    config.name = vm_name.clone();
    config.namespace = namespace.to_string();
    config.cpu.cores = cpu_cores;
    config.memory.size = memory;
    if let Some(disk) = config.disks.first_mut() {
        disk.size = disk_size;
    }

    config.set_start(start_vm);
    validate_vm_config(&config)?;

    let client = kube::KubeClient::new().await?;
    client.create_vm(&config).await?;
    println!(
        "{}",
        color::success(&format!("VM '{}' created successfully", vm_name))
    );

    if start_vm {
        println!("{}", color::success(&format!("VM '{}' started", vm_name)));
    }
    Ok(())
}

pub async fn handle_batch(
    file: String,
    namespace_override: Option<String>,
    dry_run: bool,
    continue_on_error: bool,
    namespace: &str,
) -> Result<()> {
    use crate::kube;
    use crate::utils;
    use indicatif::{ProgressBar, ProgressStyle};

    println!(
        "{}",
        color::info(&format!(
            "Loading batch configuration from: {}",
            color::path(&file)
        ))
    );
    let mut batch = utils::BatchConfig::from_file(&file)?;

    // --namespace overrides every VM; otherwise a VM's own namespace wins, then the file's,
    // then the global --namespace.
    batch.resolve_namespaces(namespace_override.as_deref(), namespace);

    println!(
        "{}",
        color::info(&format!("Found {} VMs to create", batch.vms.len()))
    );
    println!();

    // Validate every VM before creating any.
    let invalid: Vec<(String, String)> = batch
        .vms
        .iter()
        .filter_map(|vm| {
            validate_vm_config(vm)
                .err()
                .map(|e| (vm.name.clone(), e.to_string()))
        })
        .collect();

    if dry_run {
        println!("{}", color::info("Dry run - VMs that would be created:"));
        for (i, vm) in batch.vms.iter().enumerate() {
            let bad = invalid.iter().find(|(n, _)| *n == vm.name);
            println!(
                "  {}. {} (namespace: {}, {} cores, {}){}",
                color::value(&(i + 1).to_string()),
                color::vm_name(&vm.name),
                color::namespace(&vm.namespace),
                color::resource(&vm.cpu.cores.to_string(), "cpu"),
                color::resource(&vm.memory.size, "memory"),
                bad.map(|(_, e)| format!("  INVALID: {e}"))
                    .unwrap_or_default()
            );
        }
        if !invalid.is_empty() {
            return Err(anyhow!(
                "{} of {} VM(s) in '{}' are invalid; nothing would be created",
                invalid.len(),
                batch.vms.len(),
                file
            ));
        }
        return Ok(());
    }

    if !invalid.is_empty() && !continue_on_error {
        for (n, e) in &invalid {
            eprintln!("✗ Validation failed for '{n}': {e}");
        }
        return Err(anyhow!(
            "{} of {} VM(s) failed validation; nothing was created (use --continue-on-error to create the valid ones)",
            invalid.len(),
            batch.vms.len()
        ));
    }

    let client = kube::KubeClient::new().await?;
    let pb = ProgressBar::new(batch.vms.len() as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("[{elapsed_precise}] {bar:40.cyan/blue} {pos}/{len} {msg}")
            .unwrap_or_else(|_| ProgressStyle::default_bar())
            .progress_chars("=>-"),
    );

    let mut created: Vec<String> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    let mut attempted = 0usize;

    for vm_config in batch.vms.iter() {
        if let Some((_, e)) = invalid.iter().find(|(n, _)| *n == vm_config.name) {
            pb.println(format!("  ✗ {} invalid: {}", vm_config.name, e));
            failed.push((vm_config.name.clone(), format!("validation failed: {e}")));
            attempted += 1;
            pb.inc(1);
            continue;
        }

        pb.set_message(format!("Creating {}", vm_config.name));
        attempted += 1;
        match client.create_vm(vm_config).await {
            Ok(_) => {
                created.push(vm_config.name.clone());
                pb.println(format!("  ✓ {} created successfully", vm_config.name));
            }
            Err(e) => {
                pb.println(format!("  ✗ {} failed: {}", vm_config.name, e));
                failed.push((vm_config.name.clone(), e.to_string()));
                if !continue_on_error {
                    break;
                }
            }
        }

        pb.inc(1);
    }

    if failed.is_empty() {
        pb.finish_with_message("Batch creation complete");
    } else {
        pb.abandon_with_message("Batch creation incomplete");
    }
    let not_attempted = batch.vms.len() - attempted;

    println!();
    println!(
        "{}",
        color::header("╔═══════════════════════════════════════════════════════════════╗")
    );
    println!(
        "{}",
        color::header("║                   Batch Summary                               ║")
    );
    println!(
        "{}",
        color::header("╚═══════════════════════════════════════════════════════════════╝")
    );
    println!(
        "  {:<12} {}",
        color::label("Total VMs:"),
        color::value(&batch.vms.len().to_string())
    );
    println!(
        "  {:<12} {}",
        color::label("Created:"),
        color::success(&format!(
            "{} ✓ {}",
            created.len(),
            if created.is_empty() {
                String::new()
            } else {
                format!("({})", created.join(", "))
            }
        ))
    );
    println!(
        "  {:<12} {}",
        color::label("Failed:"),
        if failed.is_empty() {
            color::muted("0 ✗")
        } else {
            color::error(&format!(
                "{} ✗ ({})",
                failed.len(),
                failed
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    );
    if not_attempted > 0 {
        println!(
            "  {:<12} {}",
            color::label("Not tried:"),
            color::muted(&format!("{} (stopped at the first failure)", not_attempted))
        );
    }

    if !failed.is_empty() {
        return Err(anyhow!(
            "Batch creation failed: {} of {} VM(s) not created",
            failed.len() + not_attempted,
            batch.vms.len()
        ));
    }
    Ok(())
}

/// Diagnose environment: kubeconfig, cluster connectivity, KubeVirt CRDs, namespace.
pub async fn handle_doctor(
    namespace: &str,
    output: String,
    config_error: Option<&str>,
) -> Result<()> {
    use crate::output::format::{self, DoctorCheck, DoctorReport};

    let fmt = format::parse(&output)?;
    // In json/yaml mode stdout carries only the document: the human lines are not printed at all.
    let human = !format::is_structured(fmt);
    macro_rules! hp {
        ($($a:tt)*) => { if human { println!($($a)*); } };
    }
    macro_rules! hpn {
        ($($a:tt)*) => { if human { print!($($a)*); } };
    }
    let mut checks: Vec<DoctorCheck> = Vec::new();
    let mut check = |name: &str, status: &'static str, detail: String| {
        checks.push(DoctorCheck {
            name: name.to_string(),
            status,
            detail,
        });
    };

    hp!("{}", color::header("Veyron Doctor"));
    hp!();

    let mut issues = 0u32;
    let mut notes = 0u32;

    // A config file that did not load may be what names the kubeconfig: unless the flag or
    // $KUBECONFIG outranks it, which cluster is meant is unknown, so none is contacted.
    let unknown_cluster = config_error.is_some()
        && crate::kube::explicit_kubeconfig().is_none()
        && std::env::var_os("KUBECONFIG").is_none_or(|v| v.is_empty());

    // 1. Check kubeconfig
    hpn!("  Kubeconfig ............ ");
    let mut kc = check_kubeconfig(
        crate::kube::explicit_kubeconfig(),
        std::env::var("KUBECONFIG").ok().as_deref(),
        std::env::var_os("HOME").map(std::path::PathBuf::from),
        std::env::var_os("KUBERNETES_SERVICE_HOST").is_some(),
        |p| p.is_file(),
    );
    if let Err(e) = crate::kube::check_explicit_kubeconfig() {
        kc = KubeconfigCheck {
            found: false,
            detail: e.to_string(),
        };
    } else if let Some(p) = crate::kube::explicit_kubeconfig() {
        kc.detail = format!("{p} (from {})", crate::kube::explicit_kubeconfig_source());
    }
    if unknown_cluster {
        kc = KubeconfigCheck {
            found: false,
            detail: "unknown: the config file did not load and may name one".into(),
        };
    }
    if kc.found {
        hp!("{}", color::success(&kc.detail));
        check("Kubeconfig", "ok", kc.detail.clone());
    } else {
        hp!("{}", color::error("NOT FOUND"));
        hp!("    {}", color::muted(&kc.detail));
        check("Kubeconfig", "fail", kc.detail.clone());
        issues += 1;
    }

    // 2. Check cluster connectivity
    hpn!("  Cluster connection .... ");
    let connection = if unknown_cluster {
        Err(anyhow!("not attempted: the config file did not load"))
    } else {
        crate::kube::get_client().await
    };
    let client = match connection {
        Ok(c) => {
            hp!("{}", color::success("ok"));
            check("Cluster connection", "ok", String::new());
            Some(c)
        }
        Err(e) => {
            hp!("{}", color::error("FAILED"));
            hp!("    {}", color::muted(&format!("{}", e)));
            check("Cluster connection", "fail", e.to_string());
            issues += 1;
            None
        }
    };

    // 3. Check Kairon CRDs
    hpn!("  Kairon Machine CRD .... ");
    if let Some(ref client) = client {
        let machines: kube::api::Api<crate::kairon::Machine> =
            kube::api::Api::namespaced(client.clone(), namespace);
        match machines
            .list(&kube::api::ListParams::default().limit(1))
            .await
        {
            Ok(_) => {
                hp!("{}", color::success("installed"));
                check("Kairon Machine CRD", "ok", "installed".into());
            }
            Err(e) => {
                let probe = classify_machine_probe(&e);
                hp!("{}", color::error(probe.label()));
                hp!("    {}", color::muted(&probe.advice()));
                check("Kairon Machine CRD", "fail", probe.advice());
                issues += 1;
            }
        }
    } else {
        hp!("{}", color::muted("skipped (no cluster connection)"));
        check(
            "Kairon Machine CRD",
            "skipped",
            "no cluster connection".into(),
        );
    }

    // 4. Check namespace
    hpn!("  Namespace '{}' .. ", namespace);
    if let Some(ref client) = client {
        let ns_api: kube::api::Api<k8s_openapi::api::core::v1::Namespace> =
            kube::api::Api::all(client.clone());
        match ns_api.get(namespace).await {
            Ok(_) => {
                hp!("{}", color::success("exists"));
                check(&format!("Namespace '{}'", namespace), "ok", "exists".into());
            }
            Err(kube::Error::Api(ae)) if ae.code == 404 => {
                hp!("{}", color::error("NOT FOUND"));
                hp!(
                    "    {}",
                    color::muted(&format!(
                        "Namespace '{}' does not exist. Create it or use --namespace.",
                        namespace
                    ))
                );
                check(
                    &format!("Namespace '{}'", namespace),
                    "fail",
                    format!(
                        "Namespace '{}' does not exist. Create it or use --namespace.",
                        namespace
                    ),
                );
                issues += 1;
            }
            Err(kube::Error::Api(ae)) if ae.code == 401 || ae.code == 403 => {
                let detail = format!(
                    "Not allowed to read namespaces ({}); this credential may still work inside '{}'.",
                    ae.message, namespace
                );
                hp!("{}", color::warning("cannot check"));
                hp!("    {}", color::muted(&detail));
                check(&format!("Namespace '{}'", namespace), "warn", detail);
                notes += 1;
            }
            Err(e) => {
                hp!("{}", color::error("FAILED"));
                hp!("    {}", color::muted(&format!("could not check: {e}")));
                check(
                    &format!("Namespace '{}'", namespace),
                    "fail",
                    format!("could not check: {e}"),
                );
                issues += 1;
            }
        }
    } else {
        hp!("{}", color::muted("skipped (no cluster connection)"));
        check(
            &format!("Namespace '{}'", namespace),
            "skipped",
            "no cluster connection".into(),
        );
    }

    // 5. Check data directory
    hpn!("  Data directory ........ ");
    match crate::utils::data_dir() {
        Ok(dir) => {
            check("Data directory", "ok", dir.display().to_string());
            if dir.exists() {
                hp!("{}", color::success(&format!("ok ({})", dir.display())));
            } else {
                hp!(
                    "{}",
                    color::success(&format!("will be created at {}", dir.display()))
                );
            }
        }
        Err(e) => {
            hp!("{}", color::error("FAILED"));
            hp!("    {}", color::muted(&format!("{}", e)));
            check("Data directory", "fail", e.to_string());
            issues += 1;
        }
    }

    // 5b. The kairon-node relay token: veyron logs, snapshot-* and backup-* go through the relay and fail
    // without it, so a doctor that reports green here sends a newcomer straight into that error.
    hpn!("  Node relay token ...... ");
    if crate::kairon::relay::relay_configured() {
        hp!("{}", color::success("set"));
        check("Node relay token", "ok", "set".into());
    } else {
        hp!("{}", color::warning("not set"));
        hp!(
            "    {}",
            color::muted(
                "veyron logs, snapshot-* and backup-* need it. Export KAIRON_NODE_CONSOLE_TOKEN=$(kubectl -n kairon-system get secret kairon-console-token -o jsonpath='{.data.token}' | base64 -d)"
            )
        );
        check(
            "Node relay token",
            "warn",
            "not set: veyron logs, snapshot-* and backup-* need KAIRON_NODE_CONSOLE_TOKEN".into(),
        );
        notes += 1;
    }

    // 6. Config file
    hpn!("  Config file ........... ");
    match crate::config::AppConfig::user_path() {
        _ if config_error.is_some() => {
            let detail = config_error.unwrap_or_default();
            hp!("{}", color::error("FAILED"));
            hp!("    {}", color::muted(detail));
            check("Config file", "fail", detail.to_string());
            issues += 1;
        }
        Ok(path) => {
            check(
                "Config file",
                if path.exists() { "ok" } else { "warn" },
                path.display().to_string(),
            );
            if path.exists() {
                hp!(
                    "{}",
                    color::success(&format!("loaded ({})", path.display()))
                );
            } else {
                hp!(
                    "{}",
                    color::muted(&format!("not found ({})", path.display()))
                );
                hp!(
                    "    {}",
                    color::muted("Run 'veyron config-init' to create one.")
                );
            }
        }
        Err(_) => {
            hp!("{}", color::muted("could not determine path"));
            check("Config file", "warn", "could not determine path".into());
        }
    }

    if !human {
        format::print(&DoctorReport::new(checks, issues, notes), fmt)?;
        return doctor_outcome(issues);
    }

    // Summary
    hp!();
    if issues == 0 && notes == 0 {
        hp!("{}", color::success("All checks passed"));
    } else if issues == 0 {
        hp!("{}", color::warning(&doctor_notes_summary(notes)));
    } else {
        hp!("{}", color::error(&format!("{} issue(s) found", issues)));
    }

    doctor_outcome(issues)
}

/// Doctor exits non-zero when it found any issue, so scripts and CI can rely on it.
fn doctor_outcome(issues: u32) -> Result<()> {
    if issues == 0 {
        Ok(())
    } else {
        Err(anyhow!("doctor found {issues} issue(s)"))
    }
}

/// What the kubeconfig check found.
#[derive(Debug, PartialEq, Eq)]
struct KubeconfigCheck {
    found: bool,
    detail: String,
}

/// Whether a kubeconfig is actually there: `--kubeconfig`, `$KUBECONFIG` (a `:`-separated list),
/// `~/.kube/config`, or in-cluster credentials. `exists` is injected so the logic is testable.
fn check_kubeconfig(
    explicit: Option<&str>,
    env: Option<&str>,
    home: Option<std::path::PathBuf>,
    in_cluster: bool,
    exists: impl Fn(&std::path::Path) -> bool,
) -> KubeconfigCheck {
    if let Some(p) = explicit {
        return if exists(std::path::Path::new(p)) {
            KubeconfigCheck {
                found: true,
                detail: format!("--kubeconfig {p}"),
            }
        } else {
            KubeconfigCheck {
                found: false,
                detail: format!("--kubeconfig {p}: file does not exist"),
            }
        };
    }
    if let Some(env) = env.filter(|e| !e.is_empty()) {
        let paths: Vec<&str> = env.split(':').filter(|p| !p.is_empty()).collect();
        return if paths.iter().any(|p| exists(std::path::Path::new(p))) {
            KubeconfigCheck {
                found: true,
                detail: format!("$KUBECONFIG={env}"),
            }
        } else {
            KubeconfigCheck {
                found: false,
                detail: format!("$KUBECONFIG={env}: no such file"),
            }
        };
    }
    if let Some(home) = home {
        let default = home.join(".kube").join("config");
        if exists(&default) {
            return KubeconfigCheck {
                found: true,
                detail: format!("{} (default)", default.display()),
            };
        }
    }
    if in_cluster {
        return KubeconfigCheck {
            found: true,
            detail: "in-cluster service account".to_string(),
        };
    }
    KubeconfigCheck {
        found: false,
        detail: "no kubeconfig: ~/.kube/config does not exist and neither --kubeconfig nor $KUBECONFIG is set".to_string(),
    }
}

/// Why listing Machines failed, so "CRD missing" is not confused with "not allowed" or "no route".
#[derive(Debug, PartialEq, Eq)]
enum MachineProbe {
    NotInstalled,
    Forbidden(String),
    Unreachable(String),
}

impl MachineProbe {
    fn label(&self) -> &'static str {
        match self {
            MachineProbe::NotInstalled => "NOT FOUND",
            MachineProbe::Forbidden(_) => "FORBIDDEN",
            MachineProbe::Unreachable(_) => "UNREACHABLE",
        }
    }

    fn advice(&self) -> String {
        match self {
            MachineProbe::NotInstalled => "machines.kairon.zyvor.dev is not available. Install kairon-controller and kairon-node.".to_string(),
            MachineProbe::Forbidden(m) => format!("Not allowed to list Machines ({m}); the CRD may be installed. Check your RBAC."),
            MachineProbe::Unreachable(m) => format!("Could not reach the cluster to check for the CRD: {m}"),
        }
    }
}

fn classify_machine_probe(e: &kube::Error) -> MachineProbe {
    match e {
        kube::Error::Api(ae) if ae.code == 404 => MachineProbe::NotInstalled,
        kube::Error::Api(ae) if ae.code == 401 || ae.code == 403 => {
            MachineProbe::Forbidden(ae.message.clone())
        }
        other => MachineProbe::Unreachable(other.to_string()),
    }
}

/// The doctor summary when nothing is broken but an optional setting is missing.
fn doctor_notes_summary(notes: u32) -> String {
    format!("Core checks passed; {notes} optional setting(s) not set (see above)")
}

#[cfg(test)]
mod doctor_summary_tests {
    use super::*;

    fn api_err(code: u16) -> kube::Error {
        kube::Error::Api(kube::core::ErrorResponse {
            status: "Failure".into(),
            message: "boom".into(),
            reason: "r".into(),
            code,
        })
    }

    #[test]
    fn doctor_exits_non_zero_exactly_when_issues_were_found() {
        assert!(doctor_outcome(0).is_ok());
        let e = doctor_outcome(2).unwrap_err().to_string();
        assert_eq!(e, "doctor found 2 issue(s)");
    }

    #[test]
    fn machine_probe_tells_missing_crd_from_rbac_and_network() {
        assert_eq!(
            classify_machine_probe(&api_err(404)),
            MachineProbe::NotInstalled
        );
        assert!(matches!(
            classify_machine_probe(&api_err(403)),
            MachineProbe::Forbidden(_)
        ));
        assert!(matches!(
            classify_machine_probe(&api_err(401)),
            MachineProbe::Forbidden(_)
        ));
        assert!(matches!(
            classify_machine_probe(&api_err(500)),
            MachineProbe::Unreachable(_)
        ));
        assert!(
            !MachineProbe::Forbidden("x".into())
                .advice()
                .contains("Install kairon")
        );
    }

    #[test]
    fn kubeconfig_check_looks_for_the_file() {
        let none = |_: &std::path::Path| false;
        let all = |_: &std::path::Path| true;
        let home = Some(std::path::PathBuf::from("/home/u"));
        assert!(!check_kubeconfig(Some("/x/kc"), None, home.clone(), false, none).found);
        assert!(check_kubeconfig(Some("/x/kc"), None, home.clone(), false, all).found);
        assert!(!check_kubeconfig(None, Some("/a:/b"), home.clone(), false, none).found);
        let only_b = |p: &std::path::Path| p == std::path::Path::new("/b");
        assert!(check_kubeconfig(None, Some("/a:/b"), home.clone(), false, only_b).found);
        assert!(!check_kubeconfig(None, None, home.clone(), false, none).found);
        assert!(
            check_kubeconfig(None, None, home.clone(), false, all)
                .detail
                .contains(".kube/config")
        );
        assert!(check_kubeconfig(None, None, None, true, none).found);
    }

    #[test]
    fn a_missing_optional_setting_is_not_reported_as_all_checks_passed() {
        let s = doctor_notes_summary(1);
        assert!(!s.contains("All checks passed"), "{s}");
        assert!(s.contains("1 optional"), "{s}");
    }
}

// ========== SEARCH & TROUBLESHOOT ==========

pub async fn handle_search(
    query: Vec<String>,
    all_namespaces: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::handlers::machine_view::{OutFmt, SearchRow, apply_query, query_names_namespace};
    use crate::kube;
    use crate::nlp_search::SearchQuery;
    use crate::output::table::CliTable;

    let fmt = OutFmt::parse(&output)?;
    let query_str = query.join(" ");
    if query_str.trim().is_empty() {
        anyhow::bail!(
            "Give a query, e.g. `veyron search running vms on node worker-1 sort by cpu top 5`"
        );
    }
    if query_str.len() > 1000 {
        anyhow::bail!("Search query too long (max 1000 characters)");
    }

    let parsed = SearchQuery::parse(&query_str);
    if parsed.is_empty() {
        anyhow::bail!(
            "Could not find anything to filter on in '{query_str}'. Understood: status words \
             (running, stopped, failed), 'in <namespace>', 'on node <node>', an OS name, \
             'sort by cpu|memory|name|age', 'top N'"
        );
    }

    // The query text is a status line, not data: keep stdout for the results.
    eprintln!("Search: {}", query_str);

    // A query that names a namespace is not confined to --namespace.
    let scope = if all_namespaces || query_names_namespace(&parsed) {
        "all"
    } else {
        namespace
    };
    let client = kube::KubeClient::new().await?;
    let machines = client.list_machines_strict(scope).await?;
    let rows: Vec<SearchRow> = machines.iter().map(SearchRow::from_machine).collect();
    let filtered = apply_query(rows, &parsed)?;

    if !fmt.is_table() {
        return fmt.print(&filtered);
    }

    if filtered.is_empty() {
        println!("  {}", color::muted("No VMs match the query"));
        return Ok(());
    }

    let mut table = CliTable::new(vec!["Name", "Status", "CPU", "Memory", "Node", "Namespace"]);
    for r in &filtered {
        table.add_row(vec![
            r.name.clone(),
            r.status.clone(),
            r.cpus.to_string(),
            r.memory.clone(),
            r.node.clone().unwrap_or_else(|| "-".into()),
            r.namespace.clone(),
        ]);
    }

    println!(
        "  {} VM(s) found",
        color::value(&filtered.len().to_string())
    );
    println!();
    table.print();
    Ok(())
}

pub async fn handle_troubleshoot(name: String, namespace: &str) -> Result<()> {
    use crate::handlers::machine_view::diagnose;
    use crate::kube;

    println!(
        "{}",
        color::header(&format!("Troubleshooting VM: {}", name))
    );
    println!();

    let client = kube::KubeClient::new().await?;

    let machine = match client.get_machine(namespace, &name).await {
        Ok(m) => m,
        Err(e) => {
            if let Some(::kube::Error::Api(ae)) = e.downcast_ref::<::kube::Error>() {
                if ae.code == 404 {
                    anyhow::bail!("VM '{}' not found in namespace '{}'", name, namespace);
                }
            }
            return Err(e.context(format!("Failed to look up VM '{}'", name)));
        }
    };

    println!("  Phase:       {}", color::vm_status(machine.phase()));
    println!("  Power state: {} (requested)", machine.power_state());
    if let Some(node) = machine.node() {
        println!("  Node:        {}", node);
    }
    for ip in machine.guest_ips() {
        println!("  IP:          {}", ip);
    }
    println!();

    let mut diagnosis = diagnose(&machine);
    // A check that could not run is reported as such, never as "nothing found".
    let mut unchecked: Vec<String> = Vec::new();

    match client.list_events(namespace).await {
        Ok(events) => {
            let warnings: Vec<_> = events
                .iter()
                .filter(|e| {
                    e.involved_object
                        .name
                        .as_deref()
                        .map(|n| n == name || n.starts_with(&format!("virt-launcher-{}", name)))
                        .unwrap_or(false)
                })
                .filter(|e| e.type_.as_deref() == Some("Warning"))
                .collect();
            if !warnings.is_empty() {
                diagnosis
                    .issues
                    .push(("MED", "Warning events detected for this VM".to_string()));
                println!("  {}", color::warning("Recent warnings:"));
                for event in warnings.iter().take(5) {
                    println!(
                        "    {} - {}",
                        event.reason.as_deref().unwrap_or("Unknown"),
                        event.message.as_deref().unwrap_or("")
                    );
                }
                println!();
            }
        }
        Err(e) => unchecked.push(format!("events could not be read: {e}")),
    }

    for note in &diagnosis.notes {
        println!("  Note: {}", note);
    }
    if !diagnosis.notes.is_empty() {
        println!();
    }

    if diagnosis.issues.is_empty() {
        if unchecked.is_empty() {
            println!(
                "  {}",
                color::success("No issues detected by the built-in checks")
            );
        }
    } else {
        println!("  {} issue(s) found:", diagnosis.issues.len());
        for (severity, description) in &diagnosis.issues {
            let sev_color = match *severity {
                "CRIT" => color::error(severity),
                "HIGH" => color::warning(severity),
                _ => color::info(severity),
            };
            println!("    [{}] {}", sev_color, description);
        }
    }

    if !unchecked.is_empty() {
        for u in &unchecked {
            eprintln!("  Unable to check: {u}");
        }
        anyhow::bail!(
            "troubleshoot of '{}' is incomplete: {} check(s) could not run",
            name,
            unchecked.len()
        );
    }
    Ok(())
}

// ========== INFRASTRUCTURE COMMANDS ==========

pub async fn handle_events_list(limit: usize, output: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output::table::CliTable;

    let client = kube::KubeClient::new().await?;
    let events = client.list_events(namespace).await?;

    if output == "json" || output == "yaml" {
        let limited: Vec<_> = events.iter().take(limit).collect();
        let text = if output == "json" {
            serde_json::to_string_pretty(&limited)?
        } else {
            serde_yml::to_string(&limited)?
        };
        println!("{}", text);
        return Ok(());
    }

    let mut table = CliTable::new(vec!["Type", "Reason", "Object", "Message", "Age"]);
    for event in events.iter().take(limit) {
        let event_type = event.type_.as_deref().unwrap_or("Normal");
        let reason = event.reason.as_deref().unwrap_or("");
        let obj = event.involved_object.name.as_deref().unwrap_or("");
        let message = event
            .message
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(60)
            .collect::<String>();
        let age = event
            .last_timestamp
            .as_ref()
            .or(event.metadata.creation_timestamp.as_ref())
            .map(|t| {
                let secs = (chrono::Utc::now() - t.0).num_seconds();
                if secs < 60 {
                    format!("{}s", secs)
                } else if secs < 3600 {
                    format!("{}m", secs / 60)
                } else {
                    format!("{}h", secs / 3600)
                }
            })
            .unwrap_or_default();

        table.add_row(vec![
            event_type.to_string(),
            reason.to_string(),
            obj.to_string(),
            message,
            age,
        ]);
    }
    table.print();
    Ok(())
}

pub async fn handle_nodes_list(output: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output::table::CliTable;

    let _ = namespace;
    let client = kube::KubeClient::new().await?;
    let nodes = client.list_nodes().await?;

    if output == "json" || output == "yaml" {
        let text = if output == "json" {
            serde_json::to_string_pretty(&nodes)?
        } else {
            serde_yml::to_string(&nodes)?
        };
        println!("{}", text);
        return Ok(());
    }

    let mut table = CliTable::new(vec!["Name", "Status", "Roles", "Version", "CPU", "Memory"]);
    for node in &nodes {
        let name = node.metadata.name.as_deref().unwrap_or("");
        let status = node
            .status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .and_then(|c| c.iter().find(|c| c.type_ == "Ready"))
            .map(|c| {
                if c.status == "True" {
                    "Ready"
                } else {
                    "NotReady"
                }
            })
            .unwrap_or("Unknown");
        let roles: Vec<String> = node
            .metadata
            .labels
            .as_ref()
            .map(|l| {
                l.keys()
                    .filter_map(|k| k.strip_prefix("node-role.kubernetes.io/").map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let version = node
            .status
            .as_ref()
            .and_then(|s| s.node_info.as_ref())
            .map(|i| i.kubelet_version.as_str())
            .unwrap_or("");
        let cpu = node
            .status
            .as_ref()
            .and_then(|s| s.capacity.as_ref())
            .and_then(|c| c.get("cpu"))
            .map(|v| v.0.clone())
            .unwrap_or_default();
        let memory = node
            .status
            .as_ref()
            .and_then(|s| s.capacity.as_ref())
            .and_then(|c| c.get("memory"))
            .map(|v| v.0.clone())
            .unwrap_or_default();

        table.add_row(vec![
            name.to_string(),
            status.to_string(),
            if roles.is_empty() {
                "<none>".to_string()
            } else {
                roles.join(",")
            },
            version.to_string(),
            cpu,
            memory,
        ]);
    }
    table.print();
    Ok(())
}

pub async fn handle_pods_list(output: String, namespace: &str) -> Result<()> {
    use crate::kube;
    use crate::output::table::CliTable;

    let client = kube::KubeClient::new().await?;
    let pods = client.list_pods(namespace).await?;

    if output == "json" || output == "yaml" {
        let text = if output == "json" {
            serde_json::to_string_pretty(&pods)?
        } else {
            serde_yml::to_string(&pods)?
        };
        println!("{}", text);
        return Ok(());
    }

    let mut table = CliTable::new(vec!["Name", "Status", "Node", "IP", "Restarts", "Age"]);
    for pod in &pods {
        let name = pod.metadata.name.as_deref().unwrap_or("");
        let phase = pod
            .status
            .as_ref()
            .and_then(|s| s.phase.as_deref())
            .unwrap_or("Unknown");
        let node = pod
            .spec
            .as_ref()
            .and_then(|s| s.node_name.as_deref())
            .unwrap_or("");
        let ip = pod
            .status
            .as_ref()
            .and_then(|s| s.pod_ip.as_deref())
            .unwrap_or("");
        let restarts: i32 = pod
            .status
            .as_ref()
            .and_then(|s| s.container_statuses.as_ref())
            .map(|cs| cs.iter().map(|c| c.restart_count).sum())
            .unwrap_or(0);
        let age = pod
            .metadata
            .creation_timestamp
            .as_ref()
            .map(|t| {
                let secs = (chrono::Utc::now() - t.0).num_seconds();
                if secs < 60 {
                    format!("{}s", secs)
                } else if secs < 3600 {
                    format!("{}m", secs / 60)
                } else if secs < 86400 {
                    format!("{}h", secs / 3600)
                } else {
                    format!("{}d", secs / 86400)
                }
            })
            .unwrap_or_default();

        table.add_row(vec![
            name.to_string(),
            phase.to_string(),
            node.to_string(),
            ip.to_string(),
            restarts.to_string(),
            age,
        ]);
    }
    table.print();
    Ok(())
}

/// Validate a clusters-list `-o` value.
fn parse_clusters_output(output: &str) -> Result<&str> {
    match output {
        "table" | "json" | "yaml" => Ok(output),
        other => anyhow::bail!("unknown output format '{other}' (use table, json or yaml)"),
    }
}

pub async fn handle_clusters_list(output: String) -> Result<()> {
    use crate::output::table::CliTable;

    let output = parse_clusters_output(&output)?;
    let manager = crate::multi_cluster::MultiClusterManager::load_from(
        &crate::multi_cluster::MultiClusterManager::state_path()?,
    )?;

    if output == "json" || output == "yaml" {
        let text = if output == "json" {
            serde_json::to_string_pretty(&manager)?
        } else {
            serde_yml::to_string(&manager)?
        };
        println!("{}", text);
        return Ok(());
    }

    println!("{}", color::header("Kubernetes Clusters"));
    println!();

    if manager.clusters.is_empty() {
        println!(
            "  {}",
            color::muted("No clusters saved. Run 'veyron clusters-discover' to scan kubeconfig.")
        );
        return Ok(());
    }

    let mut table = CliTable::new(vec![
        "Name",
        "Context",
        "Environment",
        "Region",
        "Health",
        "Primary",
    ]);
    for cluster in &manager.clusters {
        table.add_row(vec![
            cluster.name.clone(),
            cluster.context.clone(),
            format!("{:?}", cluster.environment),
            if cluster.region == "unknown" {
                "-".to_string()
            } else {
                cluster.region.clone()
            },
            // Discovery only reads kubeconfig; nothing here probes the cluster.
            format!("{:?}", cluster.health),
            if cluster.is_primary { "✓" } else { "" }.to_string(),
        ]);
    }
    table.print();
    Ok(())
}

/// Error unless a kubeconfig file exists; returns its path.
fn require_kubeconfig() -> Result<String> {
    let path = crate::multi_cluster::MultiClusterManager::kubeconfig_path();
    if path.is_empty() || !std::path::Path::new(&path).exists() {
        anyhow::bail!(
            "kubeconfig not found ({}). Set KUBECONFIG or create ~/.kube/config",
            if path.is_empty() { "no path" } else { &path }
        );
    }
    Ok(path)
}

pub async fn handle_clusters_discover() -> Result<()> {
    use crate::multi_cluster::MultiClusterManager;

    println!("{}", color::header("Cluster Discovery"));
    println!();

    require_kubeconfig()?;
    let state = MultiClusterManager::state_path()?;
    let mut manager = MultiClusterManager::load_from(&state)?;
    let before = manager.clusters.len();
    let added = manager
        .discover_from_kubeconfig()
        .await
        .map_err(|e| anyhow::anyhow!("failed to discover clusters: {e}"))?;
    manager.save_to(&state)?;

    println!(
        "{}",
        color::success(&format!(
            "Discovered {} new cluster(s) ({} known, saved to {}):",
            added,
            manager.clusters.len(),
            state.display()
        ))
    );
    for cluster in manager.clusters.iter().skip(before) {
        println!(
            "  {} ({}) - {:?}",
            color::vm_name(&cluster.name),
            color::muted(&cluster.context),
            cluster.environment,
        );
    }
    Ok(())
}

#[cfg(test)]
mod clusters_tests {
    use super::*;

    #[test]
    fn clusters_output_rejects_unknown() {
        assert_eq!(parse_clusters_output("json").unwrap(), "json");
        assert_eq!(parse_clusters_output("table").unwrap(), "table");
        let e = parse_clusters_output("xml").unwrap_err().to_string();
        assert!(e.contains("unknown output format 'xml'"), "{e}");
    }
}

// ========== CAPACITY & PLACEMENT ==========

pub async fn handle_capacity(detailed: bool, output: String, _namespace: &str) -> Result<()> {
    use crate::handlers::machine_view::{OutFmt, build_capacity};
    use crate::kube;
    use crate::output::table::CliTable;

    let fmt = OutFmt::parse(&output)?;
    let client = kube::KubeClient::new().await?;
    let nodes = client.list_nodes().await?;
    // Nodes are cluster-wide, so the VMs counted against them are too.
    let vms = client.list_all_vms().await?;
    let report = build_capacity(&nodes, &vms, detailed);

    if !fmt.is_table() {
        return fmt.print(&report);
    }

    println!("{}", color::header("Cluster Capacity"));
    println!();
    println!("  Nodes: {}", color::value(&report.nodes.to_string()));
    println!(
        "  VMs:   {} (all namespaces)",
        color::value(&report.vms.to_string())
    );
    println!(
        "  Running: {}",
        color::value(&report.running_vms.to_string())
    );
    println!();
    println!(
        "  CPU:    {}/{} cores allocated to running VMs ({:.0}%)",
        report.cpu_allocated_cores, report.cpu_capacity_cores, report.cpu_allocated_percent
    );
    println!(
        "  Memory: {:.1}/{:.1} GiB allocated to running VMs ({:.0}%)",
        report.memory_allocated_gib, report.memory_capacity_gib, report.memory_allocated_percent
    );
    println!(
        "  {}",
        color::muted("Requested sizes against node capacity, not live usage.")
    );

    if let Some(rows) = &report.node_details {
        println!();
        let mut table = CliTable::new(vec!["Node", "Status", "CPU", "Memory", "Roles"]);
        for n in rows {
            table.add_row(vec![
                n.name.clone(),
                n.status.clone(),
                n.cpu.clone(),
                n.memory.clone(),
                if n.roles.is_empty() {
                    "<none>".to_string()
                } else {
                    n.roles.join(",")
                },
            ]);
        }
        table.print();
    }

    Ok(())
}

pub async fn handle_placement(name: String, strategy: String, namespace: &str) -> Result<()> {
    use crate::handlers::machine_view::{Strategy, node_info, node_loads, rank_nodes};
    use crate::kube;

    let strat = Strategy::parse(&strategy)?;
    let client = kube::KubeClient::new().await?;
    let machine = client.get_machine(namespace, &name).await?;
    let nodes = client.list_nodes().await?;
    let machines = client.list_machines_strict("all").await?;

    if nodes.is_empty() {
        anyhow::bail!("No nodes available for placement");
    }

    let need_cpu = machine.vcpus() as f64;
    let need_mem = machine.memory_bytes() as f64 / 1_073_741_824.0;
    let infos: Vec<_> = nodes.iter().filter_map(node_info).collect();
    let loads = node_loads(&machines, Some((namespace, &name)));
    let (ranked, skipped) = rank_nodes(&infos, &loads, need_cpu, need_mem, strat);

    println!("{}", color::header(&format!("Placement: {}", name)));
    println!("  Strategy: {}", color::value(&strategy.to_lowercase()));
    println!("  Needs:    {:.0} CPU, {:.1} GiB", need_cpu, need_mem);
    println!(
        "  {}",
        color::muted(
            "Static ranking: node allocatable minus the requested size of running VMs; \
             live usage is not considered."
        )
    );
    println!();

    if ranked.is_empty() {
        for (node, why) in &skipped {
            eprintln!("  {node}: {why}");
        }
        anyhow::bail!(
            "No node can take VM '{}' ({:.0} CPU, {:.1} GiB)",
            name,
            need_cpu,
            need_mem
        );
    }

    println!("  Recommended placement (ranked):");
    for (i, r) in ranked.iter().enumerate() {
        let prefix = if i == 0 { "  → " } else { "    " };
        println!(
            "{}{} — {}",
            prefix,
            color::vm_name(&r.node),
            color::muted(&format!(
                "{:.1} CPU and {:.1} GiB free, {} running VM(s)",
                r.free_cpu, r.free_mem_gib, r.vms
            ))
        );
    }
    for (node, why) in &skipped {
        println!("    {} skipped: {}", node, color::muted(why));
    }

    Ok(())
}

pub async fn handle_list_json(namespace: &str) -> Result<()> {
    use crate::kube;

    let client = kube::KubeClient::new().await?;
    let vms = client.list_vms(namespace).await?;

    for vm in &vms {
        let name = vm.metadata.name.as_deref().unwrap_or("");
        let ns = vm.metadata.namespace.as_deref().unwrap_or("");
        let status = vm
            .status
            .as_ref()
            .and_then(|s| s.printable_status.as_deref())
            .unwrap_or("Unknown");
        let running = vm.spec.running.unwrap_or(false);

        let line = serde_json::json!({
            "name": name,
            "namespace": ns,
            "status": status,
            "running": running,
        });
        println!("{}", serde_json::to_string(&line)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn template_source_accepts_known_values() {
        use super::{TemplateSource, parse_template_source};
        assert_eq!(
            parse_template_source(None).unwrap(),
            TemplateSource::Builtin
        );
        assert_eq!(
            parse_template_source(Some("builtin")).unwrap(),
            TemplateSource::Builtin
        );
        assert_eq!(
            parse_template_source(Some("Cluster")).unwrap(),
            TemplateSource::Cluster
        );
    }

    #[test]
    fn template_source_typo_is_rejected_with_valid_values() {
        let e = super::parse_template_source(Some("clustr"))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("clustr") && e.contains("builtin, cluster"),
            "{e}"
        );
    }

    #[test]
    fn validate_names_the_file_it_could_not_read() {
        let err = handle_validate("/definitely/not/here.yaml".to_string()).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("/definitely/not/here.yaml"), "{text}");
        assert!(text.contains("No such file"), "{text}");
    }

    #[test]
    fn export_carries_the_boot_disk_so_it_validates() {
        let m: crate::kairon::Machine = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "default"},
            "spec": {"image": {"source": {"oci": "quay.io/containerdisks/ubuntu:24.04"}, "diskSize": "10Gi"},
                     "resources": {"cpu": "1", "memory": "1Gi"}}
        })).unwrap();
        let disk = root_disk_of(&m).expect("an OCI image gives a boot disk");
        assert_eq!(disk.size, "10Gi");
        let mut cfg = VMConfigBuilder::new("web")
            .namespace("default")
            .cpu(1, 1, 1)
            .memory("1Gi")
            .build();
        cfg.disks.push(disk);
        cfg.interfaces = VMConfigBuilder::new("x")
            .add_pod_network("default")
            .build()
            .interfaces;
        validate_vm_config(&cfg).expect("an exported VM must pass `veyron validate`");
    }

    #[test]
    fn export_puts_the_image_root_ahead_of_data_disks() {
        let machine = |image: serde_json::Value| -> crate::kairon::Machine {
            serde_json::from_value(serde_json::json!({
                "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
                "metadata": {"name": "web", "namespace": "default"},
                "spec": {"image": image, "resources": {"cpu": "1", "memory": "1Gi"},
                         "disks": [{"name": "data", "claimName": "web-data"}]}
            }))
            .unwrap()
        };
        let export = |m: &crate::kairon::Machine| {
            let vm = crate::kairon::compat::machine_as_vm(m).unwrap();
            let mut cfg = vm_to_config(&vm, "default");
            add_root_disk(&mut cfg, m).map(|()| cfg)
        };
        let cfg = export(&machine(serde_json::json!({"imageRef": "ubuntu"}))).unwrap();
        let names: Vec<&str> = cfg.disks.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["root", "data"]);
        assert_eq!(cfg.disks[1].boot_order, 2);
        validate_vm_config(&cfg).expect("an exported VM must pass `veyron validate`");
        let e = export(&machine(serde_json::json!({"path": "/img.qcow2"}))).unwrap_err();
        assert!(e.to_string().contains("--machine"), "{e}");
    }

    #[test]
    fn export_has_no_boot_disk_for_a_machine_without_an_image_source() {
        let m: crate::kairon::Machine = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web"}, "spec": {"image": {}, "resources": {"cpu": "1", "memory": "1Gi"}}
        })).unwrap();
        assert!(root_disk_of(&m).is_none());
    }

    #[test]
    fn pause_on_a_stopped_vm_says_how_to_start_it() {
        let e = with_power_hint(
            anyhow!("Machine 'a' is not running (powerState Halted) (conflict)"),
            "a",
            "start",
        );
        assert!(e.to_string().contains("veyron start a"), "{e}");
        let other = with_power_hint(anyhow!("boom"), "a", "start");
        assert_eq!(other.to_string(), "boom");
    }

    use super::*;
    use crate::config::{DiskSource, NetworkType};
    use crate::kube::types::*;
    use std::collections::BTreeMap;

    fn pvc_machine() -> serde_json::Value {
        serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "db", "namespace": "prod", "uid": "u", "resourceVersion": "7"},
            "spec": {"image": {}, "resources": {"cpu": "2", "memory": "4Gi"},
                     "volumes": [{"name": "root", "claimName": "db-root"}]},
            "status": {"phase": "Running"}
        })
    }

    #[test]
    fn export_writes_a_kairon_machine_without_server_fields() {
        let m = serde_json::from_value(pvc_machine()).unwrap();
        let yaml = crate::output::to_yaml(&exportable_machine(m)).unwrap();
        assert!(yaml.contains("kairon.zyvor.dev/v1beta1") && yaml.contains("kind: Machine"));
        assert!(yaml.contains("db-root"));
        assert!(!yaml.contains("resourceVersion") && !yaml.contains("phase"));
        assert!(!yaml.contains("kubevirt"));
    }

    #[tokio::test]
    async fn clone_refuses_a_machine_with_claims_and_creates_nothing() {
        use axum::http::{Method, Request, Response};
        let svc = tower::service_fn(|req: Request<::kube::client::Body>| async move {
            assert_eq!(req.method(), Method::GET, "clone must not write");
            Ok::<_, std::convert::Infallible>(Response::new(::kube::client::Body::from(
                serde_json::to_vec(&pvc_machine()).unwrap(),
            )))
        });
        let client = crate::kube::KubeClient::from_client(::kube::Client::new(svc, "prod"));
        let err = clone_with(&client, "prod", "db", "db2", false)
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("PersistentVolumeClaims"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn clone_is_created_in_the_requested_power_state() {
        use axum::http::{Method, Request, Response};
        for (start, want) in [(false, "Stopped"), (true, "Running")] {
            let posted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = posted.clone();
            let svc = tower::service_fn(move |req: Request<::kube::client::Body>| {
                let seen = seen.clone();
                async move {
                    let machine = if req.uri().path() == "/api/v1/namespaces/prod" {
                        // Not a tenant, so the clone's quota check ends here.
                        serde_json::to_vec(&serde_json::json!({
                            "apiVersion": "v1", "kind": "Namespace", "metadata": {"name": "prod"}
                        }))
                        .unwrap()
                    } else if req.method() == Method::GET {
                        let mut m = pvc_machine();
                        m["spec"] = serde_json::json!({
                            "image": {}, "resources": {"cpu": "2", "memory": "4Gi"},
                            "powerState": "Running"
                        });
                        serde_json::to_vec(&m).unwrap()
                    } else {
                        assert_eq!(req.method(), Method::POST, "no write after creation");
                        let body = req.into_body().collect_bytes().await.unwrap();
                        seen.lock()
                            .unwrap()
                            .push(serde_json::from_slice::<serde_json::Value>(&body).unwrap());
                        body.to_vec()
                    };
                    Ok::<_, std::convert::Infallible>(Response::new(::kube::client::Body::from(
                        machine,
                    )))
                }
            });
            let client = crate::kube::KubeClient::from_client(::kube::Client::new(svc, "prod"));
            clone_with(&client, "prod", "db", "db2", start)
                .await
                .unwrap();
            let posted = posted.lock().unwrap();
            assert_eq!(posted.len(), 1);
            assert_eq!(posted[0]["spec"]["powerState"], want, "start={start}");
        }
    }

    /// Helper to build a minimal VirtualMachine for testing vm_to_config
    fn build_test_vm(
        name: &str,
        cores: u32,
        sockets: u32,
        threads: u32,
        memory: &str,
    ) -> VirtualMachine {
        VirtualMachine {
            metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
                name: Some(name.to_string()),
                namespace: Some("test-ns".to_string()),
                labels: None,
                annotations: None,
                ..Default::default()
            },
            spec: VirtualMachineSpec {
                running: Some(false),
                run_strategy: None,
                instancetype: None,
                preference: None,
                data_volume_templates: None,
                template: VirtualMachineInstanceTemplateSpec {
                    metadata: None,
                    spec: VirtualMachineInstanceSpec {
                        architecture: None,
                        dns_policy: None,
                        dns_config: None,
                        domain: DomainSpec {
                            resources: ResourceRequirements {
                                requests: Some({
                                    let mut m = BTreeMap::new();
                                    m.insert("memory".to_string(), memory.to_string());
                                    m
                                }),
                                limits: None,
                            },
                            cpu: Some(CPU {
                                cores: Some(cores),
                                sockets: Some(sockets),
                                threads: Some(threads),
                                model: Some("host-passthrough".to_string()),
                                dedicated_cpu_placement: None,
                                isolate_emulator_thread: None,
                                numa: None,
                                realtime: None,
                            }),
                            memory: Some(Memory {
                                guest: Some(memory.to_string()),
                                hugepages: None,
                                max_guest: None,
                            }),
                            devices: None,
                            filesystems: None,
                            features: None,
                            clock: None,
                            firmware: None,
                            machine: None,
                            io_threads_policy: None,
                        },
                        volumes: None,
                        networks: None,
                        termination_grace_period_seconds: None,
                        eviction_strategy: None,
                        node_selector: None,
                        priority_class_name: None,
                        affinity: None,
                        tolerations: None,
                        topology_spread_constraints: None,
                        scheduler_name: None,
                        access_credentials: None,
                    },
                },
            },
            status: None,
        }
    }

    #[test]
    fn test_vm_to_config_basic() {
        let vm = build_test_vm("my-vm", 4, 2, 2, "8Gi");
        let config = vm_to_config(&vm, "production");

        assert_eq!(config.name, "my-vm");
        assert_eq!(config.namespace, "production");
        assert_eq!(config.cpu.cores, 4);
        assert_eq!(config.cpu.sockets, 2);
        assert_eq!(config.cpu.threads, 2);
        assert_eq!(config.memory.size, "8Gi");
    }

    #[test]
    fn test_vm_to_config_cpu_model() {
        let vm = build_test_vm("model-vm", 2, 1, 1, "4Gi");
        let config = vm_to_config(&vm, "default");
        assert_eq!(config.cpu.model, Some("host-passthrough".to_string()));
    }

    #[test]
    fn test_vm_to_config_no_cpu_defaults_to_1() {
        let mut vm = build_test_vm("no-cpu", 1, 1, 1, "2Gi");
        vm.spec.template.spec.domain.cpu = None;
        let config = vm_to_config(&vm, "default");

        assert_eq!(config.cpu.cores, 1);
        assert_eq!(config.cpu.sockets, 1);
        assert_eq!(config.cpu.threads, 1);
    }

    #[test]
    fn test_vm_to_config_memory_from_resources() {
        let mut vm = build_test_vm("mem-vm", 1, 1, 1, "16Gi");
        vm.spec.template.spec.domain.memory = None;
        let config = vm_to_config(&vm, "default");
        assert_eq!(config.memory.size, "16Gi");
    }

    #[test]
    fn test_vm_to_config_with_container_disk() {
        let mut vm = build_test_vm("disk-vm", 2, 1, 1, "4Gi");
        vm.spec.template.spec.volumes = Some(vec![Volume {
            name: "boot".to_string(),
            container_disk: Some(ContainerDiskSource {
                image: "quay.io/kubevirt/fedora:latest".to_string(),
                image_pull_policy: None,
            }),
            persistent_volume_claim: None,
            empty_disk: None,
            cloud_init_no_cloud: None,
            cloud_init_config_drive: None,
            data_volume: None,
            sysprep: None,
        }]);

        let config = vm_to_config(&vm, "default");
        assert_eq!(config.disks.len(), 1);
        assert_eq!(config.disks[0].name, "boot");
        match &config.disks[0].source {
            DiskSource::ContainerDisk { image } => {
                assert_eq!(image, "quay.io/kubevirt/fedora:latest");
            }
            other => panic!("Expected ContainerDisk, got {:?}", other),
        }
    }

    #[test]
    fn test_vm_to_config_with_empty_disk() {
        let mut vm = build_test_vm("empty-vm", 2, 1, 1, "4Gi");
        vm.spec.template.spec.volumes = Some(vec![Volume {
            name: "data".to_string(),
            container_disk: None,
            persistent_volume_claim: None,
            empty_disk: Some(EmptyDiskSource {
                capacity: "50Gi".to_string(),
            }),
            cloud_init_no_cloud: None,
            cloud_init_config_drive: None,
            data_volume: None,
            sysprep: None,
        }]);

        let config = vm_to_config(&vm, "default");
        assert_eq!(config.disks.len(), 1);
        assert_eq!(config.disks[0].name, "data");
        assert_eq!(config.disks[0].source, DiskSource::Blank);
    }

    #[test]
    fn test_vm_to_config_with_pvc() {
        let mut vm = build_test_vm("pvc-vm", 2, 1, 1, "4Gi");
        vm.spec.template.spec.volumes = Some(vec![Volume {
            name: "root".to_string(),
            container_disk: None,
            persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                claim_name: "my-pvc".to_string(),
            }),
            empty_disk: None,
            cloud_init_no_cloud: None,
            cloud_init_config_drive: None,
            data_volume: None,
            sysprep: None,
        }]);

        let config = vm_to_config(&vm, "default");
        assert_eq!(config.disks.len(), 1);
        match &config.disks[0].source {
            DiskSource::PVC { name } => assert_eq!(name, "my-pvc"),
            other => panic!("Expected PVC, got {:?}", other),
        }
    }

    #[test]
    fn test_vm_to_config_with_cloud_init() {
        let mut vm = build_test_vm("cloud-vm", 2, 1, 1, "4Gi");
        vm.spec.template.spec.volumes = Some(vec![Volume {
            name: "cloudinitdisk".to_string(),
            container_disk: None,
            persistent_volume_claim: None,
            empty_disk: None,
            cloud_init_no_cloud: Some(CloudInitNoCloudSource {
                user_data: Some("#cloud-config\npackages:\n  - vim\n".to_string()),
                user_data_secret_ref: None,
                network_data: None,
            }),
            cloud_init_config_drive: None,
            data_volume: None,
            sysprep: None,
        }]);

        let config = vm_to_config(&vm, "default");
        assert!(config.cloud_init.is_some());
        let ci = config.cloud_init.as_ref().unwrap();
        assert!(ci.user_data.contains("vim"));
    }

    #[test]
    fn test_vm_to_config_with_pod_network() {
        let mut vm = build_test_vm("net-vm", 2, 1, 1, "4Gi");
        vm.spec.template.spec.domain.devices = Some(Devices {
            disks: None,
            interfaces: Some(vec![Interface {
                name: "default".to_string(),
                model: Some("virtio".to_string()),
                mac_address: None,
                masquerade: None,
                bridge: None,
                sriov: None,
                ports: None,
                boot_order: None,
            }]),
            tpm: None,
            rng: None,
            inputs: None,
            host_devices: None,
            watchdog: None,
            autoattach_graphics_device: None,
            autoattach_mem_balloon: None,
            network_interface_multiqueue: None,
            video: None,
            ..Default::default()
        });
        vm.spec.template.spec.networks = Some(vec![Network {
            name: "default".to_string(),
            pod: Some(BTreeMap::new()),
            multus: None,
        }]);

        let config = vm_to_config(&vm, "default");
        assert_eq!(config.interfaces.len(), 1);
        assert_eq!(config.interfaces[0].name, "default");
        assert_eq!(config.interfaces[0].model, "virtio");
        assert_eq!(config.interfaces[0].network_type, NetworkType::Pod);
    }

    #[test]
    fn test_vm_to_config_with_multus_network() {
        let mut vm = build_test_vm("multus-vm", 2, 1, 1, "4Gi");
        vm.spec.template.spec.domain.devices = Some(Devices {
            disks: None,
            interfaces: Some(vec![Interface {
                name: "data-net".to_string(),
                model: Some("virtio".to_string()),
                mac_address: None,
                masquerade: None,
                bridge: None,
                sriov: None,
                ports: None,
                boot_order: None,
            }]),
            tpm: None,
            rng: None,
            inputs: None,
            host_devices: None,
            watchdog: None,
            autoattach_graphics_device: None,
            autoattach_mem_balloon: None,
            network_interface_multiqueue: None,
            video: None,
            ..Default::default()
        });
        vm.spec.template.spec.networks = Some(vec![Network {
            name: "data-net".to_string(),
            pod: None,
            multus: Some(MultusNetwork {
                network_name: "nad-data".to_string(),
            }),
        }]);

        let config = vm_to_config(&vm, "default");
        assert_eq!(config.interfaces.len(), 1);
        match &config.interfaces[0].network_type {
            NetworkType::Multus { name } => assert_eq!(name, "nad-data"),
            other => panic!("Expected Multus, got {:?}", other),
        }
    }

    #[test]
    fn test_vm_to_config_with_labels() {
        let mut vm = build_test_vm("labeled-vm", 2, 1, 1, "4Gi");
        let mut labels = std::collections::BTreeMap::new();
        labels.insert("app".to_string(), "database".to_string());
        labels.insert("env".to_string(), "staging".to_string());
        vm.metadata.labels = Some(labels);

        let config = vm_to_config(&vm, "default");
        assert_eq!(config.labels.get("app"), Some(&"database".to_string()));
        assert_eq!(config.labels.get("env"), Some(&"staging".to_string()));
    }

    #[test]
    fn test_vm_to_config_no_name_defaults_empty() {
        let mut vm = build_test_vm("", 1, 1, 1, "2Gi");
        vm.metadata.name = None;
        let config = vm_to_config(&vm, "default");
        assert_eq!(config.name, "");
    }

    #[test]
    fn test_load_or_create_config_default() {
        let config = load_or_create_config("test-vm", "staging", None, None).unwrap();
        assert_eq!(config.name, "test-vm");
        assert_eq!(config.namespace, "staging");
        assert_eq!(config.cpu.cores, 2);
        assert_eq!(config.memory.size, "4Gi");
        assert!(!config.disks.is_empty());
        assert!(!config.interfaces.is_empty());
    }

    #[test]
    fn test_load_or_create_config_from_template() {
        let config =
            load_or_create_config("my-ubuntu", "prod", Some("ubuntu".to_string()), None).unwrap();
        assert_eq!(config.name, "my-ubuntu");
        assert_eq!(config.namespace, "prod");
    }

    #[test]
    fn test_load_or_create_config_unknown_template() {
        let result = load_or_create_config(
            "vm",
            "default",
            Some("nonexistent-template-xyz".to_string()),
            None,
        );
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("Template not found"));
    }

    #[test]
    fn test_parse_gpu_spec() {
        assert_eq!(
            parse_gpu_spec("2").unwrap(),
            ("nvidia.com/gpu".to_string(), 2)
        );
        assert_eq!(
            parse_gpu_spec("nvidia.com/gpu").unwrap(),
            ("nvidia.com/gpu".to_string(), 1)
        );
        assert_eq!(
            parse_gpu_spec("nvidia.com/GRID_T4-2Q:2").unwrap(),
            ("nvidia.com/GRID_T4-2Q".to_string(), 2)
        );
        assert_eq!(
            parse_gpu_spec("amd.com/gpu").unwrap(),
            ("amd.com/gpu".to_string(), 1)
        );
        assert!(parse_gpu_spec("0").is_err());
        assert!(parse_gpu_spec("").is_err());
    }
}

#[cfg(test)]
mod sizing_notice_tests {
    use super::{load_or_create_config_with_sizing, profile_sizing_notice};

    fn cfg() -> crate::config::VMConfig {
        let (mut c, _) =
            load_or_create_config_with_sizing("n", "default", Some("ubuntu-24.04".into()), None)
                .unwrap();
        c.memory.size = "1Gi".into();
        c
    }

    #[test]
    fn the_notice_leaves_out_what_the_user_overrode() {
        let c = cfg();
        let n = profile_sizing_notice("dev", "ubuntu-24.04", &c, true, true, false).unwrap();
        assert!(n.contains("disk"), "{n}");
        assert!(!n.contains("memory") && !n.contains("CPU"), "{n}");
        assert!(n.ends_with("Override with --disk-size."), "{n}");
        let n = profile_sizing_notice("dev", "ubuntu-24.04", &c, true, false, false).unwrap();
        assert!(n.contains("1Gi memory") && !n.contains("CPU"), "{n}");
        assert!(n.contains("--memory or --disk-size"), "{n}");
    }

    #[test]
    fn no_notice_when_everything_was_overridden() {
        assert!(profile_sizing_notice("dev", "t", &cfg(), true, true, true).is_none());
    }

    #[test]
    fn a_template_create_defaults_to_the_console_root_disk() {
        let c = cfg();
        assert_eq!(
            c.disks[0].size,
            crate::kairon::converter::DEFAULT_ROOT_DISK_SIZE
        );
    }
}

#[cfg(test)]
mod cli_template_tests {
    use super::load_or_create_config;
    use crate::kairon::egress::ANN_TEMPLATE;

    #[test]
    fn a_template_create_records_the_template_for_the_default_network_policy() {
        let cfg = load_or_create_config("n", "default", Some("ubuntu-24.04".into()), None).unwrap();
        assert_eq!(
            cfg.annotations.get(ANN_TEMPLATE).map(String::as_str),
            Some("ubuntu-24.04")
        );
        let machine = crate::kairon::machine_from_config(&cfg).unwrap();
        let ann = machine.metadata.annotations.unwrap_or_default();
        assert_eq!(
            ann.get(ANN_TEMPLATE).map(String::as_str),
            Some("ubuntu-24.04")
        );
    }

    #[test]
    fn a_create_without_a_template_records_none() {
        let cfg = load_or_create_config("n", "default", None, None).unwrap();
        assert!(!cfg.annotations.contains_key(ANN_TEMPLATE));
    }

    #[test]
    fn ssh_to_a_link_local_guest_address_is_explained_not_attempted() {
        let note =
            crate::handlers::vm::link_local_ssh_note("fx", "169.254.0.19", Some("node-1"), "root")
                .unwrap();
        assert!(
            note.contains("node 'node-1'") && note.contains("ssh root@169.254.0.19"),
            "{note}"
        );
        assert!(
            crate::handlers::vm::link_local_ssh_note("fx", "10.0.2.15", None, "root").is_none()
        );
        assert!(
            crate::handlers::vm::link_local_ssh_note("fx", "not-an-ip", None, "root").is_none()
        );
    }

    #[test]
    fn vm_config_rejects_top_level_backend_keys_that_used_to_be_ignored() {
        for key in ["backend", "network", "netns", "image_path"] {
            let e =
                crate::handlers::vm::parse_vm_config(&format!("name: x\n{key}: flux-vm\n"), false)
                    .unwrap_err()
                    .to_string();
            assert!(e.contains("runtime"), "{e}");
        }
        let json = crate::handlers::vm::parse_vm_config(r#"{"name":"x","backend":"qemu"}"#, true);
        assert!(json.is_err());
    }

    #[test]
    fn runtime_flags_override_the_file() {
        let mut c = crate::config::VMConfig {
            runtime: Some(crate::config::RuntimeConfig {
                backend: Some("qemu".into()),
                network: Some("tap".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        crate::handlers::vm::merge_runtime(
            &mut c,
            crate::config::RuntimeConfig {
                backend: Some("flux-vm".into()),
                netns: true,
                ..Default::default()
            },
        );
        let rt = c.runtime.unwrap();
        assert_eq!(rt.backend.as_deref(), Some("flux-vm"));
        assert_eq!(rt.network.as_deref(), Some("tap"));
        assert!(rt.netns);
    }
}
