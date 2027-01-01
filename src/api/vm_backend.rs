// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! VM lifecycle behind `/api/v1/vms`: Kairon `Machine`s (`kairon.zyvor.dev`) on the FluxVM
//! runtime. Kairon is the only VM engine Veyron supports.

use crate::config::VMConfig;
use crate::kube::KubeClient;
use crate::tui::state::{RuntimeControl, VmInfo};
use anyhow::Result;

/// The VM engine name, reported as `backend` in API responses.
pub const BACKEND: &str = "kairon";

/// Log the engine at startup and warn when the Machine CRD is missing.
pub async fn resolve(client: &kube::Client) {
    use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition;
    let crd = "machines.kairon.zyvor.dev";
    let crds = kube::Api::<CustomResourceDefinition>::all(client.clone());
    match crds.get_opt(crd).await {
        Ok(Some(_)) => log::info!("VM backend: kairon"),
        Ok(None) => log::warn!("CRD {crd} is not installed; VM routes will fail until it is"),
        Err(e) => log::warn!("could not check CRD {crd}: {e}"),
    }
}

/// VM lifecycle operations on Kairon Machines.
pub struct VmBackend(KubeClient);

/// Security posture of a Kairon Machine, in the shape of `/vms/:ns/:name/security`.
pub async fn machine_security(
    client: &KubeClient,
    ns: &str,
    name: &str,
) -> Result<serde_json::Value> {
    kairon::security(client, ns, name).await
}

/// VMs as read-only `VirtualMachine` projections of Machines (SLO, forecasting, namespaces...).
pub async fn list_vm_objects(
    client: &KubeClient,
    scope_ns: &str,
) -> Result<Vec<crate::kube::types::VirtualMachine>> {
    Ok(client.list_vms_for_scope(scope_ns).await)
}

/// Machines in `scope` (a namespace or `"all"`). Unlike [`list_vm_objects`], a failed list is
/// returned as an error instead of looking like an empty cluster.
pub async fn list_machines(
    client: &KubeClient,
    scope: &str,
) -> Result<Vec<crate::kairon::Machine>> {
    let api: kube::Api<crate::kairon::Machine> = if scope == "all" {
        kube::Api::all(client.client())
    } else {
        kube::Api::namespaced(client.client(), scope)
    };
    Ok(api.list(&Default::default()).await?.items)
}

impl VmBackend {
    pub fn for_client(client: &KubeClient) -> Self {
        VmBackend(client.clone())
    }

    pub async fn list(&self, scope_ns: &str) -> Result<Vec<VmInfo>> {
        kairon::list(&self.0, scope_ns).await
    }

    /// Full `Machine` object as JSON.
    pub async fn get(&self, ns: &str, name: &str) -> Result<serde_json::Value> {
        kairon::get(&self.0, ns, name).await
    }

    pub async fn create(&self, config: &VMConfig) -> Result<()> {
        crate::api::tenant_admission::reserve(&self.0, config).await?;
        kairon::create(&self.0, config).await
    }

    pub async fn delete(&self, ns: &str, name: &str) -> Result<()> {
        kairon::delete(&self.0, ns, name).await
    }

    pub async fn start(&self, ns: &str, name: &str) -> Result<()> {
        crate::api::power::start(&self.0, ns, name)
            .await
            .map(|_| ())
    }

    pub async fn stop(&self, ns: &str, name: &str) -> Result<()> {
        crate::api::power::stop(&self.0, ns, name).await
    }

    /// Power off and on again, waiting for the result. The sequence runs in its own task:
    /// dropping this future does not leave the machine off.
    pub async fn restart(&self, ns: &str, name: &str) -> Result<()> {
        use crate::api::power::{Work, begin};
        let running = begin(&self.0, ns, name, Work::Restart).await?;
        running.wait().await.map_err(anyhow::Error::msg)
    }

    pub async fn pause(&self, ns: &str, name: &str) -> Result<()> {
        kairon::pause(&self.0, ns, name, true).await
    }

    pub async fn unpause(&self, ns: &str, name: &str) -> Result<()> {
        kairon::pause(&self.0, ns, name, false).await
    }

    /// `start: None` leaves the clone with the source's power state.
    pub async fn clone_vm(
        &self,
        ns: &str,
        name: &str,
        new_name: &str,
        start: Option<bool>,
    ) -> Result<()> {
        kairon::clone(&self.0, ns, name, new_name, start).await
    }

    /// Run strategy (`Always|Manual|Halted|RerunOnFailure`) mapped onto `spec.powerState`.
    pub async fn set_run_strategy(&self, ns: &str, name: &str, strategy: &str) -> Result<()> {
        match crate::kairon::power_state_for_run_strategy(strategy) {
            Some(crate::kairon::POWER_STOPPED) => self.stop(ns, name).await,
            Some(crate::kairon::POWER_RUNNING) => self.start(ns, name).await,
            Some(state) => crate::api::power::set_power(&self.0, ns, name, state).await,
            None => anyhow::bail!("unknown run strategy '{strategy}'"),
        }
    }

    pub async fn hotplug(
        &self,
        ns: &str,
        name: &str,
        cpus: Option<u32>,
        memory: Option<&str>,
    ) -> Result<()> {
        kairon::hotplug(&self.0, ns, name, cpus, memory).await
    }

    /// Volumes of a Machine in the shape the volumes tab renders.
    pub async fn volume_status(&self, ns: &str, name: &str) -> Result<serde_json::Value> {
        kairon::volume_status(&self.0, ns, name).await
    }

    /// Hot-attach a PVC as a SCSI data disk (`spec.disks`).
    pub async fn attach_disk(&self, ns: &str, name: &str, disk: &str, claim: &str) -> Result<()> {
        kairon::attach_disk(&self.0, ns, name, disk, claim).await
    }

    /// Hot-detach a data disk by name.
    pub async fn detach_disk(&self, ns: &str, name: &str, disk: &str) -> Result<()> {
        kairon::detach_disk(&self.0, ns, name, disk).await
    }

    /// Start a `MachineMigration` and return its object name; refuses live-migrating VFIO devices.
    pub async fn migrate(&self, ns: &str, name: &str, req: &MigrateRequest) -> Result<String> {
        kairon::migrate(&self.0, ns, name, req).await
    }

    pub async fn list_migrations(&self, ns: &str, name: &str) -> Result<serde_json::Value> {
        kairon::list_migrations(&self.0, ns, name).await
    }

    /// Sets `spec.cancel` so the controller rolls back cleanly before commit.
    pub async fn cancel_migration(&self, ns: &str, migration: &str) -> Result<()> {
        kairon::cancel_migration(&self.0, ns, migration).await
    }
}

#[derive(Debug, Clone, Default)]
pub struct MigrateRequest {
    pub target_node: Option<String>,
    /// Kairon only: `auto` | `live` | `cold`.
    pub strategy: Option<String>,
    pub force: bool,
    /// Kairon only: tuning copied onto `MachineMigration.spec`.
    pub options: MigrationOptions,
}

/// Kairon `MachineMigration` tuning accepted by `POST /vms/:ns/:name/migrate`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MigrationOptions {
    /// `pre-copy` | `post-copy`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub bandwidth_mbps: Option<u64>,
    #[serde(default)]
    pub max_downtime_ms: Option<u64>,
    #[serde(default)]
    pub multifd_channels: Option<u32>,
    #[serde(default)]
    pub fallback_to_cold: Option<bool>,
    #[serde(default)]
    pub migration_network: Option<String>,
    /// Passed through to `spec.adaptive`.
    #[serde(default)]
    pub adaptive: Option<serde_json::Value>,
}

impl MigrationOptions {
    /// Reject values the CRD would refuse, so callers get a 409/422 not a webhook error.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if let Some(m) = &self.mode
            && m != "pre-copy"
            && m != "post-copy"
        {
            return Err(format!("mode must be pre-copy or post-copy, got '{m}'"));
        }
        if self.multifd_channels == Some(0) {
            return Err("multifd_channels must be at least 1".into());
        }
        if let Some(a) = &self.adaptive
            && !a.is_object()
        {
            return Err("adaptive must be an object".into());
        }
        Ok(())
    }
}

/// Returned when a migration is refused because of the VM's own state.
#[derive(Debug)]
pub struct MigrationBlocked(pub String);

impl std::fmt::Display for MigrationBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MigrationBlocked {}

mod kairon {
    use super::*;
    use crate::kairon::{
        LABEL_MANAGED_BY, Machine, MachineMigration, MachineMigrationSpec, POWER_PAUSED,
        POWER_RUNNING, POWER_STOPPED, machine_from_config,
    };
    use anyhow::Context;
    use chrono::Utc;
    use kube::Api;
    use kube::api::{DeleteParams, ListParams, Patch, PatchParams, PostParams};

    fn api(c: &KubeClient, ns: Option<&str>) -> Api<Machine> {
        let client = c.client();
        match ns {
            Some(ns) => Api::namespaced(client, ns),
            None => Api::all(client),
        }
    }

    fn age(m: &Machine) -> String {
        m.metadata
            .creation_timestamp
            .as_ref()
            .map(|created| {
                let d = Utc::now().signed_duration_since(created.0);
                let (days, hours, minutes) =
                    (d.num_days(), d.num_hours() % 24, d.num_minutes() % 60);
                if days > 0 {
                    format!("{days}d{hours}h")
                } else if hours > 0 {
                    format!("{hours}h{minutes}m")
                } else {
                    format!("{minutes}m")
                }
            })
            .unwrap_or_else(|| "Unknown".to_string())
    }

    /// QEMU's user-mode (SLIRP) guest address. Every such VM has it, so it says nothing about how to reach one.
    const SLIRP_GUEST_IP: &str = "10.0.2.15";

    /// "ubuntu-24.04" -> "Ubuntu 24.04", "centos-stream-10" -> "CentOS Stream 10". Unknown names are title-cased.
    pub(super) fn pretty_os(raw: &str) -> String {
        let name = raw.rsplit('/').next().unwrap_or(raw);
        let name = name.split(['@', '?']).next().unwrap_or(name);
        let name = name
            .strip_suffix(".qcow2")
            .or_else(|| name.strip_suffix(".img"))
            .or_else(|| name.strip_suffix(".raw"))
            .unwrap_or(name);
        // "ubuntu:24.04" (an OCI repository and tag) reads like the template name "ubuntu-24.04".
        let name = name.replacen(':', "-", 1).to_lowercase();
        let (family, version) = match name.find(|c: char| c.is_ascii_digit()) {
            Some(i) => (
                name[..i].trim_end_matches(['-', '_']),
                name[i..].replace('_', "."),
            ),
            None => (name.trim_end_matches(['-', '_']), String::new()),
        };
        let label = match family {
            "ubuntu" => "Ubuntu".to_string(),
            "debian" => "Debian".to_string(),
            "fedora" => "Fedora".to_string(),
            "almalinux" | "alma" => "AlmaLinux".to_string(),
            "rocky" | "rockylinux" => "Rocky Linux".to_string(),
            "centos-stream" | "centos" => "CentOS Stream".to_string(),
            "opensuse" | "opensuse-leap" => "openSUSE".to_string(),
            "windows" | "win" => "Windows".to_string(),
            "" => return raw.to_string(),
            other => other
                .split('-')
                .map(|w| {
                    let mut cs = w.chars();
                    cs.next().map_or(String::new(), |f| {
                        f.to_uppercase().collect::<String>() + cs.as_str()
                    })
                })
                .collect::<Vec<_>>()
                .join(" "),
        };
        if version.is_empty() {
            label
        } else {
            format!("{label} {version}")
        }
    }

    /// Where to reach a user-mode machine: forwarded host ports on its node, or a note that none are.
    fn access_note(m: &Machine) -> Option<String> {
        let net = m.spec.network.as_ref()?;
        let user_mode = net.mode.as_deref().is_none_or(|mode| mode == "user");
        if !user_mode {
            return None;
        }
        if net.forwards.is_empty() {
            return Some("NAT · no forwarded ports".to_string());
        }
        let node = m.node().filter(|n| !n.is_empty()).unwrap_or("node");
        let ports: Vec<String> = net
            .forwards
            .iter()
            .map(|f| format!(":{}→{}", f.host_port, f.guest_port))
            .collect();
        Some(format!("{node}{}", ports.join(" ")))
    }

    /// kairon-node's `RuntimeControllable=False`, which it keeps only for a live runtime.
    pub(super) fn runtime_control(m: &Machine) -> Option<RuntimeControl> {
        if !matches!(m.phase(), "Running" | "Paused") {
            return None;
        }
        m.condition("RuntimeControllable")
            .filter(|c| c.status == "False")
            .map(|c| RuntimeControl {
                reason: c.reason.clone().unwrap_or_default(),
                message: c.message.clone().unwrap_or_default(),
            })
    }

    /// `status.message`, else why Kairon could not apply the runtime configuration. A lost
    /// FluxVM control socket reaches the Machine only this way.
    pub(super) fn machine_problem(m: &Machine) -> Option<String> {
        m.message().map(str::to_string).or_else(|| {
            m.condition("RuntimeConfigReady")
                .filter(|c| c.status == "False")
                .and_then(|c| c.message.clone())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    runtime_control(m)
                        .map(|c| c.message)
                        .filter(|s| !s.is_empty())
                })
        })
    }

    pub(super) fn machine_info(m: &Machine) -> VmInfo {
        let guest_ip = m.guest_ip().unwrap_or_default();
        // Behind user-mode networking the guest's own address is the same everywhere; show how to reach it instead.
        let behind_nat = guest_ip == SLIRP_GUEST_IP || guest_ip.is_empty();
        let access = if behind_nat { access_note(m) } else { None };
        let os_source = m
            .metadata
            .annotations
            .as_ref()
            .and_then(|a| a.get(crate::kairon::egress::ANN_TEMPLATE))
            .cloned()
            .or_else(|| m.image_ref());
        // A Machine sized by instance type has no resources of its own until the controller
        // applies them; show the size resolved at create instead of 0.
        let resolved = m
            .metadata
            .annotations
            .as_ref()
            .and_then(|a| a.get(crate::kairon::instance_types::ANN_RESOLVED_SIZE))
            .and_then(|a| serde_json::from_str::<crate::kairon::MachineResources>(a).ok());
        let cpu = match m.vcpus() {
            0 => resolved
                .as_ref()
                .map_or(0, |r| crate::kairon::parse_cpu(&r.cpu)),
            n => n,
        };
        let memory = Some(m.memory().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| resolved.map(|r| r.memory).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "N/A".to_string());
        VmInfo {
            name: m.name().to_string(),
            namespace: m.namespace().to_string(),
            status: m.printable_status(),
            cpu: cpu.to_string(),
            memory,
            age: age(m),
            ready: m.is_running(),
            // The root disk size when the Machine records one; the image reference is not a disk.
            disk: m
                .spec
                .image
                .disk_size
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "N/A".to_string()),
            ip: if guest_ip == SLIRP_GUEST_IP {
                String::new()
            } else {
                guest_ip
            },
            node: m.node().unwrap_or_default().to_string(),
            // The Veyron operator and its drift detection are KubeVirt-only.
            veyron_managed: Some(false),
            drift_detected: None,
            drift_message: None,
            guest_agent_connected: None,
            gpu_count: m
                .has_device_claims()
                .then_some(m.spec.device_claims.len() as u32),
            os: os_source.as_deref().map(pretty_os),
            cdroms: m.spec.cdroms.iter().map(|c| c.name.clone()).collect(),
            access,
            backend: m.backend().map(str::to_string),
            can_fork: Some(m.fork_backend_check().is_ok()),
            fork_blocker: m.fork_backend_check().err(),
            message: machine_problem(m),
            control: runtime_control(m),
            power_operation: crate::api::power::view(m),
            lease_expires_at: m
                .metadata
                .annotations
                .as_ref()
                .and_then(|a| a.get("veyron.io/expires-at"))
                .cloned(),
        }
    }

    pub(super) async fn list(c: &KubeClient, scope_ns: &str) -> Result<Vec<VmInfo>> {
        let ns = (scope_ns != "all").then_some(scope_ns);
        let machines = api(c, ns).list(&ListParams::default()).await?;
        Ok(machines.items.iter().map(machine_info).collect())
    }

    pub(super) async fn get(c: &KubeClient, ns: &str, name: &str) -> Result<serde_json::Value> {
        let m = api(c, Some(ns)).get(name).await?;
        let mut v = serde_json::to_value(&m)?;
        v["info"] = serde_json::to_value(machine_info(&m))?;
        Ok(v)
    }

    /// Only what a Machine can express is checked; RNG devices, eviction
    /// strategy and resource limits are KubeVirt settings.
    pub(super) fn security_report(m: &Machine) -> serde_json::Value {
        let spec = m.spec.security.clone().unwrap_or_default();
        let mut score = 100u32;
        let mut checks = Vec::new();
        for (name, pass, on, off, cost) in [
            (
                "Secure Boot",
                spec.secure_boot,
                "UEFI Secure Boot enabled",
                "Secure Boot not configured",
                15,
            ),
            (
                "TPM 2.0",
                spec.tpm,
                "TPM device attached",
                "No TPM device",
                10,
            ),
        ] {
            checks.push(serde_json::json!({
                "name": name,
                "pass": pass,
                "detail": if pass { on } else { off },
            }));
            if !pass {
                score = score.saturating_sub(cost);
            }
        }
        serde_json::json!({ "score": score, "checks": checks })
    }

    pub(super) async fn security(
        c: &KubeClient,
        ns: &str,
        name: &str,
    ) -> Result<serde_json::Value> {
        Ok(security_report(&api(c, Some(ns)).get(name).await?))
    }

    pub(super) async fn create(c: &KubeClient, config: &VMConfig) -> Result<()> {
        let mut machine = machine_from_config(config)?;
        machine.metadata.namespace = Some(config.namespace.clone());
        let unpinned_oci = machine
            .spec
            .image
            .source
            .as_ref()
            .and_then(|s| s.oci.clone())
            .filter(|_| machine.spec.image.digest.is_none());
        if let Some(oci) = unpinned_oci {
            let digest = crate::kairon::oci::resolve_digest(&oci)
                .await
                .with_context(|| format!("pinning {oci} to a digest for Kairon"))?;
            machine.spec.image.digest = Some(digest);
        }
        // Tenant (namespace annotation) defaults; a failed lookup just skips them.
        let ns_annotations = kube::Api::<k8s_openapi::api::core::v1::Namespace>::all(c.client())
            .get_opt(&config.namespace)
            .await
            .ok()
            .flatten()
            .and_then(|n| n.metadata.annotations)
            .unwrap_or_default();
        if machine.spec.lifecycle.is_none() {
            machine.spec.lifecycle =
                crate::kairon::defaults::lifecycle_defaults(&ns_annotations, &|k| {
                    std::env::var(k).ok().filter(|v| !v.is_empty())
                });
        }
        crate::kairon::egress::apply_to_machine(&mut machine, &ns_annotations)
            .context("resolving the VM's network access")?;
        machine
            .metadata
            .labels
            .get_or_insert_with(Default::default)
            .insert(LABEL_MANAGED_BY.to_string(), "veyron".to_string());
        api(c, Some(&config.namespace))
            .create(&PostParams::default(), &machine)
            .await
            .with_context(|| format!("creating Machine {}/{}", config.namespace, config.name))?;
        Ok(())
    }

    pub(super) async fn delete(c: &KubeClient, ns: &str, name: &str) -> Result<()> {
        api(c, Some(ns))
            .delete(name, &DeleteParams::default())
            .await?;
        Ok(())
    }

    pub(super) async fn pause(c: &KubeClient, ns: &str, name: &str, paused: bool) -> Result<()> {
        let m = api(c, Some(ns)).get(name).await?;
        let state = m.power_state();
        if paused && state != POWER_RUNNING {
            anyhow::bail!("Machine '{name}' is not running (powerState {state}) (conflict)");
        }
        if !paused && state != POWER_PAUSED {
            anyhow::bail!("Machine '{name}' is not paused (powerState {state}) (conflict)");
        }
        // powerState is what was asked for; a failed or stopped guest has nothing to pause.
        if paused && !m.is_running() {
            anyhow::bail!(
                "Machine '{name}' is not running (phase {}) (conflict)",
                m.phase()
            );
        }
        let target = if paused { POWER_PAUSED } else { POWER_RUNNING };
        crate::api::power::set_power(c, ns, name, target).await
    }

    /// A clone boots a fresh copy of the source's image and settings. Machines that
    /// boot from or attach PVCs are refused: sharing a volume between two VMs
    /// corrupts it, and copying it needs a snapshot restore into a new claim.
    pub(super) async fn clone(
        c: &KubeClient,
        ns: &str,
        name: &str,
        new_name: &str,
        start: Option<bool>,
    ) -> Result<()> {
        let src = api(c, Some(ns)).get(name).await?;
        let mut m = clone_machine(&src, new_name)?;
        if let Some(start) = start {
            let state = if start { POWER_RUNNING } else { POWER_STOPPED };
            m.spec.power_state = Some(state.to_string());
        }
        // A clone consumes tenant quota like any other create.
        m.metadata.namespace = Some(ns.to_string());
        crate::api::tenant_admission::reserve_machine(c, &m).await?;
        api(c, Some(ns))
            .create(&PostParams::default(), &m)
            .await
            .with_context(|| format!("creating Machine {ns}/{new_name}"))?;
        Ok(())
    }

    pub(super) fn clone_machine(src: &Machine, new_name: &str) -> Result<Machine> {
        if !src.spec.volumes.is_empty() || !src.spec.disks.is_empty() {
            anyhow::bail!(
                "Machine '{}' uses PersistentVolumeClaims; snapshot it and restore into a new claim instead of cloning",
                src.name()
            );
        }
        let mut spec = src.spec.clone();
        spec.node_name = None;
        if let Some(net) = spec.network.as_mut() {
            net.mac = None;
            net.forwards.clear();
        }
        if let Some(ci) = spec.cloud_init.as_mut() {
            ci.hostname = Some(new_name.to_string());
        }
        let mut m = Machine::new(new_name, spec);
        m.metadata.namespace = Some(src.namespace().to_string());
        let labels = m.metadata.labels.get_or_insert_with(Default::default);
        labels.insert(LABEL_MANAGED_BY.to_string(), "veyron".to_string());
        labels.insert("veyron.io/cloned-from".to_string(), src.name().to_string());
        Ok(m)
    }

    /// Hotplug cannot take vCPUs or memory away from a guest.
    pub(super) fn refuse_shrink(
        m: &Machine,
        cpus: Option<u32>,
        memory: Option<&str>,
    ) -> Result<()> {
        if let Some(n) = cpus
            && n < m.vcpus()
        {
            anyhow::bail!(
                "Machine '{}' has {} vCPUs; hotplug can only add, not go down to {n} (conflict)",
                m.name(),
                m.vcpus()
            );
        }
        if let Some(mem) = memory
            && let Some(bytes) = crate::kairon::parse_quantity_bytes(mem)
            && bytes < m.memory_bytes()
        {
            anyhow::bail!(
                "Machine '{}' has {} MiB of memory; hotplug can only add, not go down to {mem} (conflict)",
                m.name(),
                m.memory_bytes() / (1024 * 1024)
            );
        }
        Ok(())
    }

    /// Kairon hotplug is grow-only and bounded by `maxCpu`/`maxMemory` set at creation;
    /// kairon-controller rejects anything else, so its message is passed through.
    pub(super) async fn hotplug(
        c: &KubeClient,
        ns: &str,
        name: &str,
        cpus: Option<u32>,
        memory: Option<&str>,
    ) -> Result<()> {
        let current = api(c, Some(ns)).get(name).await?;
        refuse_shrink(&current, cpus, memory)?;
        let mut target = current.clone();
        target.metadata.namespace = Some(ns.to_string());
        let mut resources = serde_json::Map::new();
        if let Some(n) = cpus {
            resources.insert("cpu".into(), n.to_string().into());
            target.spec.resources.cpu = n.to_string();
        }
        if let Some(mem) = memory {
            resources.insert("memory".into(), mem.into());
            target.spec.resources.memory = mem.to_string();
        }
        // Growing a tenant VM needs budget, like creating one.
        let hold = crate::api::tenant_admission::reserve_resize(c, &current, &target).await?;
        let patch = serde_json::json!({ "spec": { "resources": resources } });
        let patched = api(c, Some(ns))
            .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
            .await;
        if let Some(hold) = hold {
            hold.release().await;
        }
        patched?;
        Ok(())
    }

    /// Boot volume, shares and hot-attached data disks of a Machine.
    pub(super) fn volume_rows(m: &Machine) -> serde_json::Value {
        let mut rows = Vec::new();
        for (i, v) in m.spec.volumes.iter().enumerate() {
            rows.push(serde_json::json!({
                "name": v.name,
                "claimName": v.claim_name,
                "target": if i == 0 { "boot" } else { "share" },
                "hotplugVolume": false,
                "phase": "Attached",
            }));
        }
        for d in &m.spec.disks {
            rows.push(serde_json::json!({
                "name": d.name,
                "claimName": d.claim_name,
                "target": "scsi",
                "hotplugVolume": true,
                "phase": "Attached",
            }));
        }
        serde_json::json!({ "volumes": rows })
    }

    pub(super) async fn volume_status(
        c: &KubeClient,
        ns: &str,
        name: &str,
    ) -> Result<serde_json::Value> {
        let m = api(c, Some(ns)).get(name).await?;
        Ok(volume_rows(&m))
    }

    /// A Machine other than `name` whose boot volume, share or data disk is `claim`.
    pub(super) fn other_user_of<'a>(
        machines: &'a [Machine],
        name: &str,
        claim: &str,
    ) -> Option<&'a str> {
        machines
            .iter()
            .find(|m| m.name() != name && m.claim_names().iter().any(|c| c == claim))
            .map(|m| m.name())
    }

    pub(super) async fn attach_disk(
        c: &KubeClient,
        ns: &str,
        name: &str,
        disk: &str,
        claim: &str,
    ) -> Result<()> {
        use crate::kairon::MachineDisk;
        let api = api(c, Some(ns));
        let m = api.get(name).await?;
        let mut disks = m.spec.disks.clone();
        if disks.iter().any(|d| d.name == disk) {
            anyhow::bail!("disk '{disk}' is already attached");
        }
        if m.claim_names().iter().any(|c| c == claim) {
            anyhow::bail!("Machine '{name}' already uses PVC '{claim}' (conflict)");
        }
        // Two guests writing one disk corrupt its filesystem.
        let others = api.list(&ListParams::default()).await?.items;
        if let Some(owner) = other_user_of(&others, name, claim) {
            anyhow::bail!("PVC '{claim}' is already used by Machine '{owner}' (conflict)");
        }
        let claims: Api<k8s_openapi::api::core::v1::PersistentVolumeClaim> =
            Api::namespaced(c.client(), ns);
        if claims.get_opt(claim).await?.is_none() {
            anyhow::bail!("PVC '{claim}' not found in namespace '{ns}'");
        }
        disks.push(MachineDisk {
            name: disk.to_string(),
            claim_name: claim.to_string(),
            ..Default::default()
        });
        let patch = serde_json::json!({ "spec": { "disks": disks } });
        api.patch(name, &PatchParams::default(), &Patch::Merge(&patch))
            .await?;
        Ok(())
    }

    pub(super) async fn detach_disk(
        c: &KubeClient,
        ns: &str,
        name: &str,
        disk: &str,
    ) -> Result<()> {
        let api = api(c, Some(ns));
        let m = api.get(name).await?;
        let disks: Vec<_> = m
            .spec
            .disks
            .iter()
            .filter(|d| d.name != disk)
            .cloned()
            .collect();
        if disks.len() == m.spec.disks.len() {
            anyhow::bail!("disk '{disk}' is not a hot-attached data disk of this machine");
        }
        let patch = serde_json::json!({ "spec": { "disks": disks } });
        api.patch(name, &PatchParams::default(), &Patch::Merge(&patch))
            .await?;
        Ok(())
    }

    fn migrations(c: &KubeClient, ns: &str) -> Api<MachineMigration> {
        Api::namespaced(c.client(), ns)
    }

    pub(super) fn migration_for(
        m: &Machine,
        req: &MigrateRequest,
    ) -> std::result::Result<MachineMigration, MigrationBlocked> {
        if !m.is_running() {
            return Err(MigrationBlocked(format!(
                "Machine '{}' is not running (phase {})",
                m.name(),
                m.phase()
            )));
        }
        req.options.validate().map_err(MigrationBlocked)?;
        let strategy = req.strategy.as_deref().unwrap_or("auto");
        if m.has_device_claims() && strategy != "cold" && !req.force {
            return Err(MigrationBlocked(format!(
                "Machine '{}' has passthrough devices, which cannot live-migrate; use strategy \"cold\"",
                m.name()
            )));
        }
        let stamp = Utc::now().format("%Y%m%d%H%M%S");
        let mut mig = MachineMigration::new(
            "",
            MachineMigrationSpec {
                machine_name: m.name().to_string(),
                strategy: Some(strategy.to_string()),
                target_node: req.target_node.clone(),
                mode: req.options.mode.clone(),
                bandwidth_mbps: req.options.bandwidth_mbps,
                max_downtime_ms: req.options.max_downtime_ms,
                multifd_channels: req.options.multifd_channels,
                fallback_to_cold: req.options.fallback_to_cold,
                migration_network: req.options.migration_network.clone(),
                adaptive: req.options.adaptive.clone(),
                ..Default::default()
            },
        );
        // The API server adds a random suffix, so two requests in one second do not collide.
        mig.metadata.name = None;
        mig.metadata.generate_name = Some(format!("{}-mig-{stamp}-", m.name()));
        mig.metadata.namespace = Some(m.namespace().to_string());
        mig.metadata
            .labels
            .get_or_insert_with(Default::default)
            .insert(LABEL_MANAGED_BY.to_string(), "veyron".to_string());
        Ok(mig)
    }

    pub(super) async fn migrate(
        c: &KubeClient,
        ns: &str,
        name: &str,
        req: &MigrateRequest,
    ) -> Result<String> {
        let m = api(c, Some(ns)).get(name).await?;
        let mig = migration_for(&m, req)?;
        let created = migrations(c, ns)
            .create(&PostParams::default(), &mig)
            .await
            .with_context(|| format!("creating MachineMigration for {ns}/{name}"))?;
        Ok(created.metadata.name.unwrap_or_default())
    }

    pub(super) async fn list_migrations(
        c: &KubeClient,
        ns: &str,
        name: &str,
    ) -> Result<serde_json::Value> {
        let mut items: Vec<MachineMigration> = migrations(c, ns)
            .list(&ListParams::default())
            .await?
            .items
            .into_iter()
            .filter(|mig| mig.spec.machine_name == name)
            .collect();
        items.sort_by(|a, b| {
            b.metadata
                .creation_timestamp
                .cmp(&a.metadata.creation_timestamp)
        });
        Ok(serde_json::to_value(items)?)
    }

    /// Phases after which Kairon no longer reads `spec.cancel`.
    pub(super) fn migration_finished(phase: &str) -> bool {
        matches!(
            phase,
            "Succeeded" | "Completed" | "Failed" | "Cancelled" | "Canceled" | "Aborted"
        )
    }

    pub(super) async fn cancel_migration(c: &KubeClient, ns: &str, migration: &str) -> Result<()> {
        // Patching a finished migration succeeds and changes nothing: refuse it.
        let current = migrations(c, ns).get(migration).await?;
        if let Some(phase) = current.status.as_ref().and_then(|s| s.phase.as_deref())
            && migration_finished(phase)
        {
            anyhow::bail!(
                "Migration '{migration}' is already {phase}; there is nothing to cancel (conflict)"
            );
        }
        let patch = serde_json::json!({ "spec": { "cancel": true } });
        migrations(c, ns)
            .patch(migration, &PatchParams::default(), &Patch::Merge(&patch))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_finished_migration_refuses_a_cancel() {
        for p in ["Succeeded", "Failed", "Cancelled"] {
            assert!(kairon::migration_finished(p), "{p}");
        }
        for p in ["Pending", "Running", "Blocked", "NeedsRecovery", "Cutover"] {
            assert!(!kairon::migration_finished(p), "{p}");
        }
    }

    #[test]
    fn a_failed_runtime_config_condition_is_the_machine_problem() {
        let m: crate::kairon::Machine = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "a"}, "spec": {},
            "status": {"phase": "Running", "conditions": [
                {"type": "RuntimeConfigReady", "status": "False", "reason": "ReconcileFailed",
                 "message": "QEMU control socket is missing: x"}
            ]}
        }))
        .unwrap();
        assert_eq!(
            kairon::machine_problem(&m).as_deref(),
            Some("QEMU control socket is missing: x")
        );
    }

    #[test]
    fn runtime_controllable_false_is_reported_only_for_a_live_runtime() {
        let machine = |phase: &str, status: &str| -> crate::kairon::Machine {
            serde_json::from_value(serde_json::json!({
                "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
                "metadata": {"name": "a"}, "spec": {},
                "status": {"phase": phase, "message": "another note", "conditions": [
                    {"type": "RuntimeControllable", "status": status,
                     "reason": "ControlSocketMissing",
                     "message": "QEMU control socket is missing: x"}
                ]}
            }))
            .unwrap()
        };
        for phase in ["Running", "Paused"] {
            let info = kairon::machine_info(&machine(phase, "False"));
            let control = info.control.expect(phase);
            assert_eq!(control.reason, "ControlSocketMissing");
            assert!(machine(phase, "False").control_lost());
            assert!(!machine(phase, "True").control_lost());
            assert_eq!(control.message, "QEMU control socket is missing: x");
            // Another status.message does not hide it.
            assert_eq!(info.message.as_deref(), Some("another note"));
        }
        assert!(kairon::runtime_control(&machine("Running", "True")).is_none());
        assert!(kairon::runtime_control(&machine("Stopped", "False")).is_none());
    }

    #[test]
    fn os_names_are_readable() {
        for (raw, want) in [
            ("ubuntu-24.04", "Ubuntu 24.04"),
            ("quay.io/containerdisks/ubuntu:24.04", "Ubuntu 24.04"),
            ("/var/lib/fluxvm/images/ubuntu.qcow2", "Ubuntu"),
            ("centos-stream-10", "CentOS Stream 10"),
            ("almalinux-10", "AlmaLinux 10"),
            ("windows-11", "Windows 11"),
            ("opensuse-16", "openSUSE 16"),
            ("rocky-9", "Rocky Linux 9"),
            ("my-custom-image", "My Custom Image"),
        ] {
            assert_eq!(kairon::pretty_os(raw), want, "{raw}");
        }
    }

    #[test]
    fn instance_type_machine_shows_its_resolved_size_while_pending() {
        use crate::kairon::{
            Machine, MachineSpec, MachineStatus, instance_types::ANN_RESOLVED_SIZE,
        };
        let mut m = Machine::new(
            "it",
            MachineSpec {
                instance_type_name: Some("u1.small".into()),
                ..Default::default()
            },
        );
        assert_eq!(kairon::machine_info(&m).memory, "N/A");
        m.metadata
            .annotations
            .get_or_insert_with(Default::default)
            .insert(
                ANN_RESOLVED_SIZE.into(),
                r#"{"cpu":"2","memory":"4Gi"}"#.into(),
            );
        let info = kairon::machine_info(&m);
        assert_eq!((info.cpu.as_str(), info.memory.as_str()), ("2", "4Gi"));
        // What the controller applied wins once it reports.
        m.status = Some(MachineStatus {
            applied_vcpus: Some(4),
            ..Default::default()
        });
        assert_eq!(kairon::machine_info(&m).cpu, "4");
    }

    #[test]
    fn nat_machines_show_how_to_reach_them() {
        use crate::kairon::{Machine, MachineSpec, NetworkSpec, PortForward};
        let mut m = Machine::new("web", MachineSpec::default());
        m.spec.network = Some(NetworkSpec::default());
        assert_eq!(
            kairon::machine_info(&m).access.as_deref(),
            Some("NAT · no forwarded ports")
        );
        m.spec.network = Some(NetworkSpec {
            forwards: vec![PortForward {
                host_port: 2222,
                guest_port: 22,
                protocol: None,
            }],
            ..Default::default()
        });
        assert!(
            kairon::machine_info(&m)
                .access
                .unwrap()
                .ends_with(":2222→22")
        );
        m.spec.network = Some(NetworkSpec {
            mode: Some("tap".into()),
            ..Default::default()
        });
        assert!(kairon::machine_info(&m).access.is_none());
    }

    #[test]
    fn machine_security_and_management_fields() {
        use crate::kairon::{Machine, MachineSpec, SecuritySpec};
        let mut m = Machine::new("web", MachineSpec::default());
        let bare = kairon::security_report(&m);
        assert_eq!(bare["score"], 75);
        assert_eq!(bare["checks"].as_array().map(Vec::len), Some(2));
        m.spec.security = Some(SecuritySpec {
            secure_boot: true,
            tpm: true,
        });
        assert_eq!(kairon::security_report(&m)["score"], 100);
        assert_eq!(kairon::machine_info(&m).veyron_managed, Some(false));
    }

    fn running(name: &str) -> crate::kairon::Machine {
        use crate::kairon::{Machine, MachineSpec, MachineStatus};
        let mut m = Machine::new(name, MachineSpec::default());
        m.metadata.namespace = Some("prod".into());
        m.status = Some(MachineStatus {
            phase: Some("Running".into()),
            runtime_id: Some("rt-1".into()),
            ..Default::default()
        });
        m
    }

    #[test]
    fn stop_halts_realized_machines_to_keep_their_disk() {
        let mut m = running("web");
        assert_eq!(
            crate::api::power::stop_state(&m),
            crate::kairon::POWER_HALTED
        );
        m.status = None;
        assert_eq!(
            crate::api::power::stop_state(&m),
            crate::kairon::POWER_STOPPED
        );
    }

    #[tokio::test]
    async fn pause_needs_a_running_guest() {
        let machine = serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"image": {}, "resources": {"cpu": "2", "memory": "2Gi"}},
            "status": {"phase": "Failed"}
        });
        let svc = tower::service_fn(move |req: http::Request<kube::client::Body>| {
            assert_eq!(req.method(), http::Method::GET, "nothing may be written");
            let body = serde_json::to_vec(&machine).unwrap();
            async move {
                Ok::<_, std::convert::Infallible>(http::Response::new(kube::client::Body::from(
                    body,
                )))
            }
        });
        let c = crate::kube::KubeClient::from_client(kube::Client::new(svc, "prod"));
        let e = kairon::pause(&c, "prod", "web", true).await.unwrap_err();
        assert!(e.to_string().contains("phase Failed"), "{e}");
    }

    #[test]
    fn hotplug_refuses_to_shrink() {
        let mut m = running("web");
        m.spec.resources.cpu = "4".into();
        m.spec.resources.memory = "4Gi".into();
        assert!(kairon::refuse_shrink(&m, Some(2), None).is_err());
        assert!(kairon::refuse_shrink(&m, None, Some("2Gi")).is_err());
        assert!(kairon::refuse_shrink(&m, Some(4), Some("8Gi")).is_ok());
    }

    #[test]
    fn clone_refuses_pvc_machines_and_resets_identity() {
        let mut m = running("web");
        m.spec.node_name = Some("n1".into());
        let c = kairon::clone_machine(&m, "web-2").unwrap();
        assert_eq!(c.name(), "web-2");
        assert_eq!(c.namespace(), "prod");
        assert!(c.spec.node_name.is_none() && c.status.is_none());
        m.spec.volumes.push(crate::kairon::MachineVolume {
            name: "root".into(),
            claim_name: "web-root".into(),
            ..Default::default()
        });
        assert!(kairon::clone_machine(&m, "web-3").is_err());
    }

    #[test]
    fn a_claim_used_by_another_machine_is_found() {
        let mut db = running("db");
        db.spec.disks.push(crate::kairon::MachineDisk {
            name: "data".into(),
            claim_name: "db-data".into(),
            ..Default::default()
        });
        let all = [running("web"), db];
        assert_eq!(kairon::other_user_of(&all, "web", "db-data"), Some("db"));
        assert_eq!(kairon::other_user_of(&all, "db", "db-data"), None);
        assert_eq!(kairon::other_user_of(&all, "web", "free"), None);
    }

    #[test]
    fn migration_blocks_stopped_and_passthrough_machines() {
        let m = running("gpu");
        let req = MigrateRequest {
            target_node: Some("n2".into()),
            ..Default::default()
        };
        let mig = kairon::migration_for(&m, &req).unwrap();
        assert_eq!(mig.spec.machine_name, "gpu");
        assert_eq!(mig.spec.target_node.as_deref(), Some("n2"));
        assert_eq!(mig.spec.strategy.as_deref(), Some("auto"));
        // The server picks the final name, so repeating a request cannot hit AlreadyExists.
        assert!(mig.metadata.name.is_none());
        assert!(
            mig.metadata
                .generate_name
                .as_deref()
                .unwrap()
                .starts_with("gpu-mig-")
        );

        let mut gpu = running("gpu");
        gpu.spec
            .device_claims
            .push(crate::kairon::DeviceClaimReference {
                name: "a100".into(),
            });
        assert!(kairon::migration_for(&gpu, &req).is_err());
        let cold = MigrateRequest {
            strategy: Some("cold".into()),
            ..Default::default()
        };
        assert!(kairon::migration_for(&gpu, &cold).is_ok());

        let mut off = running("off");
        off.status.as_mut().unwrap().phase = Some("Halted".into());
        assert!(kairon::migration_for(&off, &MigrateRequest::default()).is_err());
    }

    #[test]
    fn machine_maps_to_vm_info() {
        use crate::kairon::{Machine, MachineSpec, MachineStatus};
        let mut m = Machine::new("web", MachineSpec::default());
        m.metadata.namespace = Some("prod".into());
        m.spec.resources.cpu = "2".into();
        m.spec.resources.memory = "4Gi".into();
        m.status = Some(MachineStatus {
            phase: Some("Running".into()),
            guest_ip: Some("10.0.0.5".into()),
            ..Default::default()
        });
        let info = kairon::machine_info(&m);
        assert_eq!(info.namespace, "prod");
        assert_eq!(info.status, "Running");
        assert_eq!(info.cpu, "2");
        assert_eq!(info.memory, "4Gi");
        assert_eq!(info.ip, "10.0.0.5");
        assert!(info.ready);
    }
}

#[cfg(test)]
mod volume_tests {
    use super::kairon::volume_rows;
    use crate::kairon::Machine;

    #[test]
    fn volumes_list_boot_shares_and_data_disks() {
        let m: Machine = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"image": {}, "resources": {"cpu": "1", "memory": "1Gi"},
                "volumes": [{"name": "root", "claimName": "web-root"}],
                "disks": [{"name": "data", "claimName": "web-data"}]}
        }))
        .unwrap();
        let rows = volume_rows(&m);
        let v = rows["volumes"].as_array().unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0]["target"], "boot");
        assert_eq!(v[1]["hotplugVolume"], true);
        assert_eq!(v[1]["claimName"], "web-data");
    }
}
