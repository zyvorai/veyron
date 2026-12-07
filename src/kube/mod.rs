// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

pub mod api_key_store;
pub mod converter;
pub mod gpu_inventory;
pub mod guest_filesystem;
pub mod guest_os;
#[cfg(feature = "web")]
pub mod guest_prometheus;
pub mod guest_runtime;
pub mod guestkit_client;
#[cfg(not(feature = "web"))]
pub mod guest_prometheus {
    use super::guest_filesystem::GuestFilesystemMount;
    use super::types::VirtualMachine;
    use kube::Client;

    pub async fn prometheus_storage_mounts_for_vm(
        _client: &Client,
        _prom_base: &str,
        _namespace: &str,
        _vm_name: &str,
        _vm: &VirtualMachine,
    ) -> (Vec<GuestFilesystemMount>, Vec<String>) {
        (Vec::new(), Vec::new())
    }
}
pub mod kubevirt_subresources;
pub mod migration_guard;
pub mod session_key;
pub mod status;
pub mod storage_caps;
pub mod types;
pub mod user_store;
pub mod vm_data_disk;
pub mod vm_internet;
pub mod vm_multus;
pub mod vm_rdp;
pub mod vm_ssh;
pub mod windows_rdp;

use crate::config::{CloudInitDelivery, VMConfig, VmExposeConfig};
use crate::utils::VeyronError;
use anyhow::{Context, Result};
use k8s_openapi::api::core::v1::PersistentVolumeClaim;
use k8s_openapi::api::core::v1::{Secret, Service, ServicePort, ServiceSpec};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use kube::{
    Client, Config,
    api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams},
};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub use converter::vm_config_to_kubevirt;
pub use status::{ResourceSummary, VMStatus};
pub use types::*;

/// Label KubeVirt stamps on virt-launcher pods with the owning VM's name.
/// KubeVirt 1.8 launchers no longer carry the older `kubevirt.io/domain`
/// label — selectors must use this one (verified empirically on v1.8.4).
pub const VM_NAME_LABEL: &str = "vm.kubevirt.io/name";

/// Legacy virt-launcher VM-name label; only useful as a read fallback when
/// mapping pods back to VMs on pre-1.8 clusters. Never use it in selectors.
pub const VM_NAME_LABEL_LEGACY: &str = "kubevirt.io/domain";

const POD_LIST_PAGE_SIZE: u32 = 500;

fn strip_managed_fields(
    mut pod: k8s_openapi::api::core::v1::Pod,
) -> k8s_openapi::api::core::v1::Pod {
    pod.metadata.managed_fields = None;
    pod
}

/// Dashboard: KubeVirt + CDI readiness from the cluster API.
#[derive(Debug, Clone, Serialize)]
pub struct PlatformReadiness {
    pub kubevirt_api_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kubevirt_api_message: Option<String>,
    pub kubevirt_control_plane_ok: bool,
    pub kubevirt_detail: String,
    pub cdi_operator_ok: bool,
    pub cdi_detail: String,
    pub forge_vm_ready: bool,
    pub virtctl_note: &'static str,
}

pub(crate) static KUBECONFIG_PATH: OnceLock<String> = OnceLock::new();
static CACHED_CONFIG: tokio::sync::OnceCell<Config> = tokio::sync::OnceCell::const_new();
static ACTIVE_KUBECONFIG_CONTEXT: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// Override kube client context for the API process (multi-cluster kubeconfig).
pub fn set_active_kube_context(ctx: Option<String>) {
    if let Ok(mut guard) = ACTIVE_KUBECONFIG_CONTEXT.write() {
        *guard = ctx;
    }
}

/// Active kubeconfig context override, if any.
pub fn active_kube_context() -> Option<String> {
    ACTIVE_KUBECONFIG_CONTEXT
        .read()
        .ok()
        .and_then(|g| g.clone())
}

fn kubeconfig_path_string() -> Option<String> {
    if let Some(path) = KUBECONFIG_PATH.get() {
        return Some(path.clone());
    }
    std::env::var("KUBECONFIG")
        .ok()
        .filter(|p| !p.is_empty())
        .or_else(|| dirs::home_dir().map(|h| h.join(".kube/config").to_string_lossy().into_owned()))
}

/// Set the global kubeconfig path (called once at startup)
pub fn set_kubeconfig_path(path: String) {
    let _ = KUBECONFIG_PATH.set(path);
}

/// Resolve the kube `Config`, caching it for subsequent calls.
///
/// The config is pure data (no runtime handles), so it is safe to cache
/// across await points and even across tokio runtimes in tests.
async fn resolve_config_for_context(ctx: &str) -> Result<Config> {
    let path = kubeconfig_path_string()
        .filter(|p| std::path::Path::new(p).exists())
        .context("kubeconfig file required for context switch (set KUBECONFIG or --kubeconfig)")?;
    let kubeconfig = kube::config::Kubeconfig::read_from(&path).map_err(|e| anyhow::anyhow!(e))?;
    let opts = kube::config::KubeConfigOptions {
        context: Some(ctx.to_string()),
        ..Default::default()
    };
    Config::from_custom_kubeconfig(kubeconfig, &opts)
        .await
        .map_err(|e| anyhow::anyhow!(e))
}

async fn resolve_config() -> Result<Config> {
    if let Some(ctx) = active_kube_context() {
        return resolve_config_for_context(&ctx).await;
    }
    let config = CACHED_CONFIG
        .get_or_try_init(|| async {
            let cfg = if let Some(path) =
                kubeconfig_path_string().filter(|p| std::path::Path::new(p).exists())
            {
                let kubeconfig =
                    kube::config::Kubeconfig::read_from(&path).map_err(|e| anyhow::anyhow!(e))?;
                Config::from_custom_kubeconfig(
                    kubeconfig,
                    &kube::config::KubeConfigOptions::default(),
                )
                .await
                .map_err(|e| anyhow::anyhow!(e))?
            } else {
                Config::infer().await.map_err(|e| anyhow::anyhow!(e))?
            };
            Ok::<Config, anyhow::Error>(cfg)
        })
        .await?;
    Ok(config.clone())
}

/// Get a raw `kube::Client` that respects the global kubeconfig path.
///
/// The kubeconfig is parsed once and cached. A fresh `Client` is created
/// per call so it binds to the current tokio runtime (important for tests).
/// `Client::try_from` is cheap — it only allocates a connection pool.
pub async fn get_client() -> Result<Client> {
    let config = resolve_config().await.map_err(|e| {
        let hint = if KUBECONFIG_PATH.get().is_some() {
            "Check that the --kubeconfig path is correct and the file is readable."
        } else {
            "Set KUBECONFIG, pass --kubeconfig, or run inside a Kubernetes pod.\n  \
             Verify with: kubectl cluster-info"
        };
        anyhow::anyhow!("Failed to connect to Kubernetes: {}\n  Hint: {}", e, hint)
    })?;
    Ok(Client::try_from(config)?)
}

/// Options for [`KubeClient::migrate_vm`].
#[derive(Debug, Clone, Default)]
pub struct MigrateVmOptions {
    pub added_node_selector: Option<BTreeMap<String, String>>,
    pub priority: Option<String>,
}

/// Kubernetes client for managing KubeVirt VMs
#[derive(Clone)]
pub struct KubeClient {
    client: Client,
}

impl KubeClient {
    /// Wrap an explicit client without changing the global kubeconfig/context.
    pub fn from_client(client: Client) -> Self {
        Self { client }
    }

    /// Create a new KubeClient using the global kubeconfig if set, or default discovery
    pub async fn new() -> Result<Self> {
        let client = get_client().await?;
        Ok(Self { client })
    }

    /// Create a client using an explicit kubeconfig context (does not mutate global override).
    pub async fn for_context(context: &str) -> Result<Self> {
        let config = resolve_config_for_context(context).await?;
        Ok(Self {
            client: Client::try_from(config)?,
        })
    }

    /// Create a new KubeClient with custom kubeconfig path
    pub async fn with_kubeconfig(path: &str) -> Result<Self> {
        let kubeconfig = kube::config::Kubeconfig::read_from(path)?;
        let config =
            Config::from_custom_kubeconfig(kubeconfig, &kube::config::KubeConfigOptions::default())
                .await?;
        let client = Client::try_from(config)?;
        Ok(Self { client })
    }

    /// Get a clone of the underlying kube::Client
    pub fn client(&self) -> Client {
        self.client.clone()
    }

    /// Get API handle for VirtualMachines in a namespace
    fn vm_api(&self, namespace: &str) -> Api<VirtualMachine> {
        Api::namespaced(self.client.clone(), namespace)
    }

    /// Get API handle for PVCs in a namespace
    fn pvc_api(&self, namespace: &str) -> Api<PersistentVolumeClaim> {
        Api::namespaced(self.client.clone(), namespace)
    }

    /// List all VMs in a namespace
    pub async fn list_vms(&self, namespace: &str) -> Result<Vec<VirtualMachine>> {
        #[cfg(feature = "kairon")]
        if crate::api::vm_backend::is_kairon() {
            return self.list_machines_as_vms(namespace).await;
        }
        let vms: Api<VirtualMachine> = self.vm_api(namespace);
        let lp = ListParams::default();
        let vm_list = vms.list(&lp).await?;
        Ok(vm_list.items)
    }

    /// List all VMs across all namespaces
    pub async fn list_all_vms(&self) -> Result<Vec<VirtualMachine>> {
        #[cfg(feature = "kairon")]
        if crate::api::vm_backend::is_kairon() {
            return self.list_machines_as_vms("all").await;
        }
        let vms: Api<VirtualMachine> = Api::all(self.client.clone());
        let lp = ListParams::default();
        let vm_list = vms.list(&lp).await?;
        Ok(vm_list.items)
    }

    /// List VMs in one namespace, or cluster-wide when `scope` is `"all"`.
    /// Falls back to per-namespace listing if cluster-scoped `list` is not permitted.
    ///
    /// On the Kairon backend (the default) this returns Machines projected onto the
    /// `VirtualMachine` shape (`kairon::compat::machine_as_vm`), so every advisor, scanner and
    /// dashboard written against KubeVirt objects sees real data. The result is read-only.
    pub async fn list_vms_for_scope(&self, scope: &str) -> Vec<VirtualMachine> {
        #[cfg(feature = "kairon")]
        if crate::api::vm_backend::is_kairon() {
            return self.list_machines_as_vms(scope).await.unwrap_or_default();
        }
        if scope == "all" {
            match self.list_all_vms().await {
                Ok(v) => v,
                Err(_) => {
                    let mut out = Vec::new();
                    if let Ok(namespaces) = self.list_namespaces().await {
                        for ns in namespaces.into_iter().filter_map(|n| n.metadata.name) {
                            if let Ok(mut vms) = self.list_vms(&ns).await {
                                out.append(&mut vms);
                            }
                        }
                    }
                    out
                }
            }
        } else {
            self.list_vms(scope).await.unwrap_or_default()
        }
    }

    /// Machines in `scope` (one namespace or `"all"`) as read-only `VirtualMachine` projections.
    #[cfg(feature = "kairon")]
    async fn list_machines_as_vms(&self, scope: &str) -> Result<Vec<VirtualMachine>> {
        let api: Api<crate::kairon::Machine> = if scope == "all" {
            Api::all(self.client.clone())
        } else {
            Api::namespaced(self.client.clone(), scope)
        };
        let list = api.list(&ListParams::default()).await?;
        Ok(list
            .items
            .iter()
            .filter_map(crate::kairon::compat::machine_as_vm)
            .collect())
    }

    /// Placed Machines as read-only `VirtualMachineInstance` projections.
    #[cfg(feature = "kairon")]
    async fn list_machines_as_vmis(&self, scope: &str) -> Result<Vec<VirtualMachineInstance>> {
        let api: Api<crate::kairon::Machine> = if scope == "all" {
            Api::all(self.client.clone())
        } else {
            Api::namespaced(self.client.clone(), scope)
        };
        let list = api.list(&ListParams::default()).await?;
        Ok(list
            .items
            .iter()
            .filter_map(crate::kairon::compat::machine_as_vmi)
            .collect())
    }

    /// `(namespace, pvc name) -> Machine name` for PVCs referenced by Machines in `scope`.
    pub async fn pvc_machine_index(
        &self,
        scope: &str,
    ) -> std::collections::HashMap<(String, String), String> {
        let api: Api<crate::kairon::Machine> = if scope == "all" {
            Api::all(self.client.clone())
        } else {
            Api::namespaced(self.client.clone(), scope)
        };
        match api.list(&ListParams::default()).await {
            Ok(l) => crate::kairon::compat::claim_owners(&l.items),
            Err(_) => Default::default(),
        }
    }

    /// Lifecycle shims: every VM operation on this client is a Kairon Machine operation.
    pub async fn create_vm(&self, config: &VMConfig) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .create(config)
            .await
    }

    pub async fn start_vm(&self, namespace: &str, name: &str) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .start(namespace, name)
            .await
    }

    pub async fn stop_vm(&self, namespace: &str, name: &str) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .stop(namespace, name)
            .await
    }

    pub async fn restart_vm(&self, namespace: &str, name: &str) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .restart(namespace, name)
            .await
    }

    pub async fn delete_vm(&self, namespace: &str, name: &str) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .delete(namespace, name)
            .await
    }

    pub async fn pause_vm(&self, namespace: &str, name: &str) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .pause(namespace, name)
            .await
    }

    pub async fn unpause_vm(&self, namespace: &str, name: &str) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .unpause(namespace, name)
            .await
    }

    pub async fn set_run_strategy(&self, namespace: &str, name: &str, strategy: &str) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .set_run_strategy(namespace, name, strategy)
            .await
    }

    /// Resize a Machine (`spec.resources`); the controller applies it live when it can.
    pub async fn hotplug_vm_resources(
        &self,
        namespace: &str,
        name: &str,
        cpus: Option<u32>,
        memory: Option<&str>,
    ) -> Result<()> {
        crate::api::vm_backend::VmBackend::for_client(self)
            .hotplug(namespace, name, cpus, memory)
            .await
    }

    /// Set an annotation on a Machine.
    pub async fn annotate_vm(
        &self,
        namespace: &str,
        name: &str,
        key: &str,
        value: &str,
    ) -> Result<()> {
        let api: Api<crate::kairon::Machine> = Api::namespaced(self.client.clone(), namespace);
        let patch = json!({"metadata": {"annotations": {key: value}}});
        api.patch(name, &PatchParams::default(), &Patch::Merge(&patch))
            .await?;
        Ok(())
    }

    /// Get a specific VM
    pub async fn get_vm(&self, namespace: &str, name: &str) -> Result<VirtualMachine> {
        #[cfg(feature = "kairon")]
        if crate::api::vm_backend::is_kairon() {
            let api: Api<crate::kairon::Machine> = Api::namespaced(self.client.clone(), namespace);
            let m = api.get(name).await?;
            return crate::kairon::compat::machine_as_vm(&m)
                .ok_or_else(|| anyhow::anyhow!("Machine {namespace}/{name} could not be read"));
        }
        let vms: Api<VirtualMachine> = self.vm_api(namespace);
        let vm = vms.get(name).await?;
        Ok(vm)
    }

    /// Creates or updates a `Service` whose selector targets the **virt-launcher pod**
    /// (`vm.kubevirt.io/name=<vm>` — KubeVirt 1.8 launchers no longer carry the old
    /// `kubevirt.io/domain` label, which left these Services with zero endpoints).
    /// That forwards to the VM’s network namespace when the guest is running; it does
    /// **not** guarantee the guest OS is listening on the exposed ports.
    pub async fn upsert_vm_expose_service(
        &self,
        namespace: &str,
        vm_name: &str,
        expose: &VmExposeConfig,
    ) -> Result<()> {
        let svc_api: Api<Service> = Api::namespaced(self.client.clone(), namespace);
        let svc_name = vm_expose_service_name(vm_name);

        let mut selector = BTreeMap::new();
        selector.insert(VM_NAME_LABEL.to_string(), vm_name.to_string());

        let type_str = match expose.service_type.to_ascii_lowercase().as_str() {
            "nodeport" => "NodePort",
            "loadbalancer" => "LoadBalancer",
            _ => "ClusterIP",
        };

        let ports_src = if expose.ports.is_empty() {
            vec![crate::config::VmExposePort {
                name: Some("ssh".to_string()),
                port: 22,
                target_port: 22,
                protocol: "TCP".to_string(),
                node_port: None,
            }]
        } else {
            expose.ports.clone()
        };

        let ports: Vec<ServicePort> = ports_src
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut port = ServicePort::default();
                port.name = Some(p.name.clone().unwrap_or_else(|| format!("port{}", i)));
                port.port = p.port;
                port.protocol = Some(p.protocol.clone());
                port.target_port = Some(IntOrString::Int(p.target_port));
                // nodePort only applies to NodePort/LoadBalancer; None lets k8s auto-assign.
                if matches!(type_str, "NodePort" | "LoadBalancer") {
                    port.node_port = p.node_port;
                }
                port
            })
            .collect();

        let svc = Service {
            metadata: ObjectMeta {
                name: Some(svc_name.clone()),
                namespace: Some(namespace.to_string()),
                labels: Some(BTreeMap::from([
                    ("veyron.io/managed-by".to_string(), "veyron".to_string()),
                    ("veyron.io/expose-for-vm".to_string(), vm_name.to_string()),
                ])),
                ..Default::default()
            },
            spec: Some(ServiceSpec {
                selector: Some(selector),
                ports: Some(ports),
                type_: Some(type_str.to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };

        match svc_api.create(&PostParams::default(), &svc).await {
            Ok(_) => Ok(()),
            Err(kube::Error::Api(ae)) if ae.code == 409 => {
                svc_api
                    .replace(&svc_name, &PostParams::default(), &svc)
                    .await?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Returns the Veyron-managed expose `Service` for this VM, if it exists.
    pub async fn get_vm_expose_service(
        &self,
        namespace: &str,
        vm_name: &str,
    ) -> Result<Option<Service>> {
        let svc_name = vm_expose_service_name(vm_name);
        let svc_api: Api<Service> = Api::namespaced(self.client.clone(), namespace);
        match svc_api.get(&svc_name).await {
            Ok(s) => {
                let managed = s
                    .metadata
                    .labels
                    .as_ref()
                    .and_then(|l| l.get("veyron.io/managed-by"))
                    .map(|v| v.as_str())
                    == Some("veyron");
                if !managed {
                    return Ok(None);
                }
                Ok(Some(s))
            }
            Err(kube::Error::Api(ae)) if ae.code == 404 => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Deletes the Veyron-managed expose `Service` for this VM (idempotent).
    pub async fn delete_vm_expose_service(&self, namespace: &str, vm_name: &str) -> Result<()> {
        let svc_name = vm_expose_service_name(vm_name);
        let svc_api: Api<Service> = Api::namespaced(self.client.clone(), namespace);
        match svc_api.get(&svc_name).await {
            Ok(s) => {
                let managed = s
                    .metadata
                    .labels
                    .as_ref()
                    .and_then(|l| l.get("veyron.io/managed-by"))
                    .map(|v| v.as_str())
                    == Some("veyron");
                if !managed {
                    return Err(anyhow::anyhow!(
                        "Service {} exists but is not managed by Veyron",
                        svc_name
                    ));
                }
            }
            Err(kube::Error::Api(ae)) if ae.code == 404 => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        match svc_api.delete(&svc_name, &DeleteParams::default()).await {
            Ok(_) => Ok(()),
            Err(kube::Error::Api(ae)) if ae.code == 404 => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    async fn delete_secret_ignore(&self, namespace: &str, name: &str) {
        let secrets: Api<Secret> = Api::namespaced(self.client.clone(), namespace);
        match secrets.get(name).await {
            Ok(s) => {
                let managed = s
                    .metadata
                    .labels
                    .as_ref()
                    .and_then(|l| l.get("veyron.io/managed-by"))
                    .map(|v| v.as_str())
                    == Some("veyron");
                if !managed {
                    log::debug!(
                        "skip delete Secret {}: not labeled veyron.io/managed-by=veyron",
                        name
                    );
                    return;
                }
            }
            Err(kube::Error::Api(ae)) if ae.code == 404 => return,
            Err(e) => {
                log::debug!("Secret get {} before delete: {}", name, e);
                return;
            }
        }
        match secrets.delete(name, &DeleteParams::default()).await {
            Ok(_) => {}
            Err(kube::Error::Api(ae)) if ae.code == 404 => {}
            Err(e) => log::debug!("Secret delete {}: {}", name, e),
        }
    }

    async fn delete_service_ignore(&self, namespace: &str, name: &str) {
        let svcs: Api<Service> = Api::namespaced(self.client.clone(), namespace);
        match svcs.get(name).await {
            Ok(s) => {
                let managed = s
                    .metadata
                    .labels
                    .as_ref()
                    .and_then(|l| l.get("veyron.io/managed-by"))
                    .map(|v| v.as_str())
                    == Some("veyron");
                if !managed {
                    log::debug!(
                        "skip delete Service {}: not labeled veyron.io/managed-by=veyron",
                        name
                    );
                    return;
                }
            }
            Err(kube::Error::Api(ae)) if ae.code == 404 => return,
            Err(e) => {
                log::debug!("Service get {} before delete: {}", name, e);
                return;
            }
        }
        match svcs.delete(name, &DeleteParams::default()).await {
            Ok(_) => {}
            Err(kube::Error::Api(ae)) if ae.code == 404 => {}
            Err(e) => log::debug!("Service delete {}: {}", name, e),
        }
    }

    /// Check if a VM is running
    pub async fn is_running(&self, namespace: &str, name: &str) -> Result<bool> {
        let vm = self.get_vm(namespace, name).await?;
        Ok(vm.status.as_ref().and_then(|s| s.ready).unwrap_or(false))
    }

    /// Get VM status string
    pub async fn get_status(&self, namespace: &str, name: &str) -> Result<String> {
        let vm = self.get_vm(namespace, name).await?;

        if let Some(status) = &vm.status {
            if let Some(printable) = &status.printable_status {
                return Ok(printable.clone());
            }
            if status.ready.unwrap_or(false) {
                return Ok("Running".to_string());
            }
            if status.created.unwrap_or(false) {
                return Ok("Created".to_string());
            }
        }

        if vm.spec.running.unwrap_or(false) {
            Ok("Starting".to_string())
        } else {
            Ok("Stopped".to_string())
        }
    }

    /// Get the VirtualMachineInstance (running instance) for a VM
    pub async fn get_vmi(&self, namespace: &str, name: &str) -> Result<VirtualMachineInstance> {
        #[cfg(feature = "kairon")]
        if crate::api::vm_backend::is_kairon() {
            let api: Api<crate::kairon::Machine> = Api::namespaced(self.client.clone(), namespace);
            let m = api.get(name).await?;
            return crate::kairon::compat::machine_as_vmi(&m).ok_or_else(|| {
                anyhow::anyhow!("Machine {namespace}/{name} is not running on a node")
            });
        }
        let vmis: Api<VirtualMachineInstance> = Api::namespaced(self.client.clone(), namespace);
        let vmi = vmis.get(name).await?;
        Ok(vmi)
    }

    /// Get the IP address of a running VM via its VMI
    pub async fn get_vm_ip(&self, namespace: &str, name: &str) -> Result<Option<String>> {
        match self.get_vmi(namespace, name).await {
            Ok(vmi) => {
                if let Some(status) = &vmi.status {
                    // Return the first non-empty IP address found
                    for iface in &status.interfaces {
                        if let Some(ip) = &iface.ip_address {
                            if !ip.is_empty() {
                                return Ok(Some(ip.clone()));
                            }
                        }
                    }
                }
                Ok(None)
            }
            Err(e) => {
                // VMI not found means VM is not running — no IP available
                if let Some(kube::Error::Api(ae)) = e.downcast_ref::<kube::Error>() {
                    if ae.code == 404 {
                        return Ok(None);
                    }
                }
                // Propagate real errors (auth, network, etc.)
                Err(e)
            }
        }
    }

    /// Get the node a VM is running on via its VMI
    pub async fn get_vm_node(&self, namespace: &str, name: &str) -> Result<Option<String>> {
        match self.get_vmi(namespace, name).await {
            Ok(vmi) => Ok(vmi.status.and_then(|s| s.node_name)),
            Err(e) => {
                // VMI not found means VM is not running — no node available
                if let Some(kube::Error::Api(ae)) = e.downcast_ref::<kube::Error>() {
                    if ae.code == 404 {
                        return Ok(None);
                    }
                }
                // Propagate real errors
                Err(e)
            }
        }
    }

    /// Get both IP and node from a single VMI fetch (avoids double API call)
    pub async fn get_vm_ip_and_node(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<(Option<String>, Option<String>)> {
        match self.get_vmi(namespace, name).await {
            Ok(vmi) => {
                let ip = vmi.status.as_ref().and_then(|s| {
                    s.interfaces.iter().find_map(|iface| {
                        iface
                            .ip_address
                            .as_ref()
                            .filter(|ip| !ip.is_empty())
                            .cloned()
                    })
                });
                let node = vmi.status.and_then(|s| s.node_name);
                Ok((ip, node))
            }
            Err(e) => {
                if let Some(kube::Error::Api(ae)) = e.downcast_ref::<kube::Error>() {
                    if ae.code == 404 {
                        return Ok((None, None));
                    }
                }
                Err(e)
            }
        }
    }

    /// Create a PVC for a VM disk
    pub async fn create_pvc(
        &self,
        namespace: &str,
        name: &str,
        size: &str,
        storage_class: Option<&str>,
    ) -> Result<PersistentVolumeClaim> {
        use k8s_openapi::api::core::v1::PersistentVolumeClaimSpec;
        use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
        use std::collections::BTreeMap;

        let pvcs: Api<PersistentVolumeClaim> = self.pvc_api(namespace);

        let mut requests = BTreeMap::new();
        requests.insert("storage".to_string(), Quantity(size.to_string()));

        let pvc = PersistentVolumeClaim {
            metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
                name: Some(name.to_string()),
                namespace: Some(namespace.to_string()),
                ..Default::default()
            },
            spec: Some(PersistentVolumeClaimSpec {
                access_modes: Some(vec!["ReadWriteOnce".to_string()]),
                resources: Some(k8s_openapi::api::core::v1::VolumeResourceRequirements {
                    requests: Some(requests),
                    ..Default::default()
                }),
                storage_class_name: storage_class.map(|s| s.to_string()),
                ..Default::default()
            }),
            status: None,
        };

        let pp = PostParams::default();
        let created = pvcs.create(&pp, &pvc).await?;

        Ok(created)
    }

    /// List all nodes in the cluster
    pub async fn list_nodes(&self) -> Result<Vec<k8s_openapi::api::core::v1::Node>> {
        let nodes: Api<k8s_openapi::api::core::v1::Node> = Api::all(self.client.clone());
        let lp = ListParams::default();
        let node_list = nodes.list(&lp).await?;
        Ok(node_list.items)
    }

    /// List pods in a namespace
    pub async fn list_pods(&self, namespace: &str) -> Result<Vec<k8s_openapi::api::core::v1::Pod>> {
        self.map_pods(Some(namespace), |p| Some(strip_managed_fields(p)))
            .await
    }

    /// List pods in all namespaces (for `namespace=all` dashboards).
    pub async fn list_all_pods(&self) -> Result<Vec<k8s_openapi::api::core::v1::Pod>> {
        self.map_pods(None, |p| Some(strip_managed_fields(p))).await
    }

    /// Page through pods (one namespace, or all when `None`) and map each page as it
    /// arrives. Clusters with thousands of dead pods OOM the API if the full list is
    /// deserialized at once, so callers should map down to just the fields they need.
    pub async fn map_pods<T>(
        &self,
        namespace: Option<&str>,
        mut f: impl FnMut(k8s_openapi::api::core::v1::Pod) -> Option<T>,
    ) -> Result<Vec<T>> {
        let pods: Api<k8s_openapi::api::core::v1::Pod> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        let mut lp = ListParams::default().limit(POD_LIST_PAGE_SIZE);
        let mut out = Vec::new();
        loop {
            let page = pods.list(&lp).await?;
            let next = page.metadata.continue_.filter(|c| !c.is_empty());
            out.extend(page.items.into_iter().filter_map(&mut f));
            match next {
                Some(token) => lp = lp.continue_token(&token),
                None => break,
            }
        }
        Ok(out)
    }

    /// List pods in one namespace or cluster-wide (`scope == "all"`), with RBAC-safe fan-out.
    pub async fn list_pods_for_scope(&self, scope: &str) -> Vec<k8s_openapi::api::core::v1::Pod> {
        if scope == "all" {
            match self.list_all_pods().await {
                Ok(pods) => pods,
                Err(_) => {
                    let mut out = Vec::new();
                    if let Ok(namespaces) = self.list_namespaces().await {
                        for ns in namespaces.into_iter().filter_map(|n| n.metadata.name) {
                            if let Ok(mut pods) = self.list_pods(&ns).await {
                                out.append(&mut pods);
                            }
                        }
                    }
                    out
                }
            }
        } else {
            self.list_pods(scope).await.unwrap_or_default()
        }
    }

    /// List events in a namespace
    pub async fn list_events(
        &self,
        namespace: &str,
    ) -> Result<Vec<k8s_openapi::api::core::v1::Event>> {
        let events: Api<k8s_openapi::api::core::v1::Event> =
            Api::namespaced(self.client.clone(), namespace);
        let lp = ListParams::default();
        let event_list = events.list(&lp).await?;
        Ok(event_list.items)
    }

    /// List events across all namespaces
    pub async fn list_all_events(&self) -> Result<Vec<k8s_openapi::api::core::v1::Event>> {
        let events: Api<k8s_openapi::api::core::v1::Event> = Api::all(self.client.clone());
        let lp = ListParams::default();
        let event_list = events.list(&lp).await?;
        Ok(event_list.items)
    }

    /// Events in one namespace or cluster-wide (`scope == "all"`), with fan-out fallback.
    pub async fn list_events_for_scope(
        &self,
        scope: &str,
    ) -> Vec<k8s_openapi::api::core::v1::Event> {
        if scope == "all" {
            match self.list_all_events().await {
                Ok(events) => events,
                Err(_) => {
                    let mut out = Vec::new();
                    if let Ok(namespaces) = self.list_namespaces().await {
                        for ns in namespaces.into_iter().filter_map(|n| n.metadata.name) {
                            if let Ok(mut ev) = self.list_events(&ns).await {
                                out.append(&mut ev);
                            }
                        }
                    }
                    out
                }
            }
        } else {
            self.list_events(scope).await.unwrap_or_default()
        }
    }

    /// List all namespaces
    pub async fn list_namespaces(&self) -> Result<Vec<k8s_openapi::api::core::v1::Namespace>> {
        let ns: Api<k8s_openapi::api::core::v1::Namespace> = Api::all(self.client.clone());
        let lp = ListParams::default();
        let ns_list = ns.list(&lp).await?;
        Ok(ns_list.items)
    }

    /// List all VMIs in a namespace
    pub async fn list_vmis(&self, namespace: &str) -> Result<Vec<VirtualMachineInstance>> {
        #[cfg(feature = "kairon")]
        if crate::api::vm_backend::is_kairon() {
            return self.list_machines_as_vmis(namespace).await;
        }
        let vmis: Api<VirtualMachineInstance> = Api::namespaced(self.client.clone(), namespace);
        let lp = ListParams::default();
        let vmi_list = vmis.list(&lp).await?;
        Ok(vmi_list.items)
    }

    /// List all VMIs cluster-wide (same VM name + namespace keys as namespaced list)
    pub async fn list_all_vmis(&self) -> Result<Vec<VirtualMachineInstance>> {
        #[cfg(feature = "kairon")]
        if crate::api::vm_backend::is_kairon() {
            return self.list_machines_as_vmis("all").await;
        }
        let vmis: Api<VirtualMachineInstance> = Api::all(self.client.clone());
        let lp = ListParams::default();
        let vmi_list = vmis.list(&lp).await?;
        Ok(vmi_list.items)
    }

    /// VMIs in one namespace or cluster-wide (`scope == "all"`), with fan-out fallback.
    pub async fn list_vmis_for_scope(&self, scope: &str) -> Vec<VirtualMachineInstance> {
        if scope == "all" {
            match self.list_all_vmis().await {
                Ok(vmis) => vmis,
                Err(_) => {
                    let mut out = Vec::new();
                    if let Ok(namespaces) = self.list_namespaces().await {
                        for ns in namespaces.into_iter().filter_map(|n| n.metadata.name) {
                            if let Ok(mut vmis) = self.list_vmis(&ns).await {
                                out.append(&mut vmis);
                            }
                        }
                    }
                    out
                }
            }
        } else {
            self.list_vmis(scope).await.unwrap_or_default()
        }
    }

    /// Guest filesystem freeze via `virtctl` (QEMU guest agent).
    pub async fn guest_freeze(&self, namespace: &str, vmi_name: &str) -> Result<()> {
        let output = tokio::process::Command::new("virtctl")
            .args(["freeze", "vmi", vmi_name, "-n", namespace])
            .output()
            .await?;
        if !output.status.success() {
            return Err(anyhow::anyhow!(
                "virtctl freeze failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(())
    }

    /// Unfreeze guest filesystems via `virtctl`.
    pub async fn guest_unfreeze(&self, namespace: &str, vmi_name: &str) -> Result<()> {
        let output = tokio::process::Command::new("virtctl")
            .args(["unfreeze", "vmi", vmi_name, "-n", namespace])
            .output()
            .await?;
        if !output.status.success() {
            return Err(anyhow::anyhow!(
                "virtctl unfreeze failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(())
    }

    /// ACPI soft reboot via guest agent (`virtctl softreboot`).
    pub async fn guest_soft_reboot(&self, namespace: &str, vmi_name: &str) -> Result<()> {
        let output = tokio::process::Command::new("virtctl")
            .args(["softreboot", "vmi", vmi_name, "-n", namespace])
            .output()
            .await?;
        if !output.status.success() {
            return Err(anyhow::anyhow!(
                "virtctl softreboot failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(())
    }

    /// In-guest filesystem usage via QEMU guest-agent (`df` / PowerShell) with optional Prometheus enrichment.
    pub async fn guest_filesystem_metrics(
        &self,
        namespace: &str,
        vm_name: &str,
    ) -> Result<guest_filesystem::GuestFilesystemResponse> {
        let vm = self.get_vm(namespace, vm_name).await?;
        let vmi_name = self
            .resolve_vmi_name_for_console(namespace, vm_name)
            .await
            .unwrap_or_else(|_| vm_name.to_string());
        let vmi_json = self
            .get_vmi(namespace, &vmi_name)
            .await
            .ok()
            .and_then(|v| serde_json::to_value(&v).ok());
        let vm_json = serde_json::to_value(&vm)?;
        let agent_up = vmi_json
            .as_ref()
            .is_some_and(windows_rdp::vmi_guest_agent_connected);

        let mut prom_mounts = Vec::new();
        let mut prom_sources = Vec::new();
        if let Ok(prom_url) = std::env::var("VEYRON_PROMETHEUS_URL") {
            if !prom_url.trim().is_empty() {
                let (m, s) = guest_prometheus::prometheus_storage_mounts_for_vm(
                    &self.client,
                    prom_url.trim(),
                    namespace,
                    vm_name,
                    &vm,
                )
                .await;
                prom_mounts = m;
                prom_sources = s;
            }
        }

        if agent_up {
            let vmi_j = vmi_json.as_ref().unwrap_or(&serde_json::Value::Null);
            let kind = guest_runtime::detect_runtime_kind(
                self.client.clone(),
                namespace,
                &vmi_name,
                Some(&vm_json),
                Some(vmi_j),
            )
            .await;
            let windows = guest_os::detect_guest_os_family(Some(&vm_json), vmi_json.as_ref())
                == guest_os::GuestOsFamily::Windows;
            if kind == guest_runtime::GuestRuntimeKind::GuestKit && !windows {
                if let Ok(mut resp) = guest_filesystem::collect_guest_filesystem_guestkit(
                    self.client.clone(),
                    namespace,
                    vm_name,
                    &vmi_name,
                    &vm_json,
                    vmi_j,
                )
                .await
                {
                    resp.prometheus_mounts = prom_mounts.clone();
                    resp.sources.extend(prom_sources);
                    return Ok(resp);
                }
            }
            let mut resp = guest_filesystem::collect_guest_filesystem(
                self.client.clone(),
                namespace,
                vm_name,
                &vmi_name,
                &vm_json,
                vmi_j,
            )
            .await?;
            resp.guest_runtime = Some(guest_runtime::runtime_kind_label(kind).to_string());
            resp.prometheus_mounts = prom_mounts.clone();
            resp.sources.extend(prom_sources);
            return Ok(resp);
        }

        if !prom_mounts.is_empty() {
            let family = guest_os::detect_guest_os_family(Some(&vm_json), vmi_json.as_ref());
            return Ok(guest_filesystem::GuestFilesystemResponse {
                namespace: namespace.to_string(),
                vm_name: vm_name.to_string(),
                vmi_name,
                guest_agent_connected: false,
                guest_runtime: None,
                os_family: family.as_str().to_string(),
                mounts: prom_mounts.clone(),
                prometheus_mounts: prom_mounts,
                sources: prom_sources,
                message: Some(
                    "Guest agent not connected — showing Prometheus PVC / exporter metrics only."
                        .into(),
                ),
                exit_code: None,
                stderr: None,
            });
        }

        anyhow::bail!(
            "Guest runtime is not connected and no Prometheus storage metrics were found (set VEYRON_PROMETHEUS_URL)"
        );
    }

    async fn build_guest_context(
        &self,
        namespace: &str,
        vm_name: &str,
    ) -> Result<guest_runtime::GuestContext> {
        let vm = self.get_vm(namespace, vm_name).await?;
        let vmi_name = self
            .resolve_vmi_name_for_console(namespace, vm_name)
            .await
            .unwrap_or_else(|_| vm_name.to_string());
        let vmi = self.get_vmi(namespace, &vmi_name).await?;
        let vm_json = serde_json::to_value(&vm)?;
        let vmi_json = serde_json::to_value(&vmi)?;
        let mut ctx = guest_runtime::GuestContext::with_json(
            self.client.clone(),
            namespace,
            vm_name,
            &vmi_name,
            vm_json,
            vmi_json,
        );
        ctx.resolve_runtime_kind().await;
        Ok(ctx)
    }

    /// Guest runtime status (GuestKit or QGA) for a running VM.
    pub async fn guest_runtime_status(
        &self,
        namespace: &str,
        vm_name: &str,
    ) -> Result<guest_runtime::GuestRuntimeStatus> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        let connected = ctx.connected();
        let mut version = None;
        let mut capabilities = None;
        if connected && ctx.runtime_kind == guest_runtime::GuestRuntimeKind::GuestKit {
            if let Ok(v) = guest_runtime::guestkit_version(&ctx).await {
                version = v
                    .get("version")
                    .or_else(|| v.get("agent_version"))
                    .and_then(|x| x.as_str())
                    .map(str::to_string);
            }
            capabilities = guest_runtime::guestkit_capabilities(&ctx).await.ok();
        }
        Ok(guest_runtime::GuestRuntimeStatus {
            connected,
            runtime_kind: guest_runtime::runtime_kind_label(ctx.runtime_kind).to_string(),
            guest_agent_connected: connected,
            version,
            capabilities,
        })
    }

    /// Live GuestKit evidence snapshot (Linux GuestKit VMs).
    pub async fn guest_evidence(
        &self,
        namespace: &str,
        vm_name: &str,
    ) -> Result<guestkit::evidence::EvidenceSnapshot> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("GuestKit evidence requires GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_evidence(&ctx).await
    }

    /// Live GuestKit doctor report.
    pub async fn guest_doctor(
        &self,
        namespace: &str,
        vm_name: &str,
        target: &str,
    ) -> Result<serde_json::Value> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("GuestKit doctor requires GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_doctor(&ctx, target).await
    }

    /// Apply a GuestKit fix plan in the guest.
    pub async fn guest_fix_plan(
        &self,
        namespace: &str,
        vm_name: &str,
        plan: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("GuestKit fix-plan requires GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_fix_plan(&ctx, plan).await
    }

    /// Live GuestKit runtime metrics (CPU, memory, disk, network).
    pub async fn guest_metrics(&self, namespace: &str, vm_name: &str) -> Result<serde_json::Value> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("GuestKit metrics require GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_metrics(&ctx).await
    }

    /// GuestKit P2V / migration readiness score for a VM.
    pub async fn guest_migrate_score(
        &self,
        namespace: &str,
        vm_name: &str,
        target: &str,
    ) -> Result<serde_json::Value> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("GuestKit migrate score requires GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_migrate_score(&ctx, target).await
    }

    /// Run a command in the guest via GuestKit exec (replaces K8s guest-exec when unavailable).
    pub async fn guest_exec_via_guestkit(
        &self,
        namespace: &str,
        vm_name: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("GuestKit exec requires GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_exec(&ctx, params).await
    }

    /// Thin-provisioning reclaim (`fstrim`) via the structured GuestKit RPC.
    pub async fn guest_storage_trim(
        &self,
        namespace: &str,
        vm_name: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("Storage trim requires GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_storage_trim(&ctx, params).await
    }

    /// List available OS package updates via the structured GuestKit RPC.
    pub async fn guest_packages_updates(
        &self,
        namespace: &str,
        vm_name: &str,
    ) -> Result<serde_json::Value> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("Package updates require GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_packages_updates(&ctx).await
    }

    /// Install specific packages by name via the structured GuestKit RPC.
    pub async fn guest_packages_install(
        &self,
        namespace: &str,
        vm_name: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let ctx = self.build_guest_context(namespace, vm_name).await?;
        if !ctx.connected() {
            anyhow::bail!("Guest runtime is not connected (AgentConnected condition is not True)");
        }
        if ctx.runtime_kind != guest_runtime::GuestRuntimeKind::GuestKit {
            anyhow::bail!("Package install requires GuestKit guest runtime (Linux VM)");
        }
        guest_runtime::guestkit_packages_install(&ctx, params).await
    }

    /// Read bundled GuestKit musl binary for cloud-init / platform endpoint.
    pub fn guestkit_binary_bytes() -> Result<Vec<u8>> {
        std::fs::read(guestkit_client::guestkit_binary_path()).with_context(|| {
            format!(
                "read guestkit binary at {}",
                guestkit_client::guestkit_binary_path().display()
            )
        })
    }

    /// Cordon (`schedulable=false`) or uncordon a node by patching
    /// `spec.unschedulable`. Cordon is the first step of node evacuation so new
    /// VMs don't land on a node being drained.
    pub async fn set_node_schedulable(&self, node: &str, schedulable: bool) -> Result<()> {
        let nodes: Api<k8s_openapi::api::core::v1::Node> = Api::all(self.client.clone());
        let patch = json!({ "spec": { "unschedulable": !schedulable } });
        nodes
            .patch(node, &PatchParams::default(), &Patch::Merge(&patch))
            .await?;
        Ok(())
    }

    /// List PVCs in a namespace
    pub async fn list_pvcs(&self, namespace: &str) -> Result<Vec<PersistentVolumeClaim>> {
        let pvcs: Api<PersistentVolumeClaim> = Api::namespaced(self.client.clone(), namespace);
        let lp = ListParams::default();
        let list = pvcs.list(&lp).await?;
        Ok(list.items)
    }

    /// List PVCs cluster-wide (`Api::all`), with per-namespace fan-out if cluster-scoped list is forbidden.
    pub async fn list_all_pvcs(&self) -> Result<Vec<PersistentVolumeClaim>> {
        let lp = ListParams::default();
        let pvcs: Api<PersistentVolumeClaim> = Api::all(self.client.clone());
        match pvcs.list(&lp).await {
            Ok(list) => Ok(list.items),
            Err(_) => {
                use k8s_openapi::api::core::v1::Namespace;
                let ns_api: Api<Namespace> = Api::all(self.client.clone());
                let mut out = Vec::new();
                if let Ok(ns_list) = ns_api.list(&lp).await {
                    for ns in ns_list.items.into_iter().filter_map(|n| n.metadata.name) {
                        let napi: Api<PersistentVolumeClaim> =
                            Api::namespaced(self.client.clone(), &ns);
                        if let Ok(pl) = napi.list(&lp).await {
                            out.extend(pl.items);
                        }
                    }
                }
                Ok(out)
            }
        }
    }

    /// PVCs in one namespace or cluster-wide (`scope == "all"`).
    pub async fn list_pvcs_for_scope(&self, scope: &str) -> Vec<PersistentVolumeClaim> {
        if scope == "all" {
            self.list_all_pvcs().await.unwrap_or_default()
        } else {
            self.list_pvcs(scope).await.unwrap_or_default()
        }
    }

    /// Delete a PersistentVolumeClaim (used by orphan-volume reclaim).
    pub async fn delete_pvc(&self, namespace: &str, name: &str) -> Result<()> {
        let pvcs: Api<PersistentVolumeClaim> = self.pvc_api(namespace);
        pvcs.delete(name, &DeleteParams::default()).await?;
        Ok(())
    }

    /// List storage classes
    pub async fn list_storage_classes(
        &self,
    ) -> Result<Vec<k8s_openapi::api::storage::v1::StorageClass>> {
        let scs: Api<k8s_openapi::api::storage::v1::StorageClass> = Api::all(self.client.clone());
        let lp = ListParams::default();
        let list = scs.list(&lp).await?;
        Ok(list.items)
    }

    /// KubeVirt / CDI signals for Veyron Stack Health.
    pub async fn platform_readiness(&self) -> PlatformReadiness {
        const VIRTCTL: &str = "virtctl runs on your workstation — optional for the dashboard; use for CLI console/VNC.";

        let (kubevirt_api_ok, kubevirt_api_message) = match self.list_all_vms().await {
            Ok(_) => (true, None),
            Err(e) => {
                let mut s = e.to_string();
                if s.len() > 400 {
                    s.truncate(400);
                    s.push('…');
                }
                (false, Some(s))
            }
        };

        let kv_pods = self.list_pods("kubevirt").await.unwrap_or_default();
        let kv_running: Vec<_> = kv_pods.iter().filter(|p| pod_is_running(p)).collect();
        let has_virt_api = kv_running
            .iter()
            .any(|p| pod_name_str(p).contains("virt-api"));
        let has_virt_controller = kv_running
            .iter()
            .any(|p| pod_name_str(p).contains("virt-controller"));
        let kubevirt_control_plane_ok = has_virt_api && has_virt_controller;
        let kubevirt_detail = if kv_pods.is_empty() && kv_running.is_empty() {
            "No pods listed in namespace kubevirt (missing namespace or RBAC).".to_string()
        } else {
            format!(
                "kubevirt: {} Running pods — virt-api {}, virt-controller {}",
                kv_running.len(),
                if has_virt_api { "ok" } else { "missing" },
                if has_virt_controller { "ok" } else { "missing" }
            )
        };

        let cdi_pods = self.list_pods("cdi").await.unwrap_or_default();
        let cdi_running: Vec<_> = cdi_pods.iter().filter(|p| pod_is_running(p)).collect();
        let has_cdi_op = cdi_running
            .iter()
            .any(|p| pod_name_str(p).contains("cdi-operator"));
        let cdi_operator_ok = has_cdi_op;
        let cdi_detail = if cdi_pods.is_empty() {
            "Namespace cdi: no pods (CDI not installed or no RBAC).".to_string()
        } else {
            format!(
                "cdi: {} Running pods — cdi-operator {}",
                cdi_running.len(),
                if has_cdi_op { "ok" } else { "missing" }
            )
        };

        let forge_vm_ready = kubevirt_api_ok && kubevirt_control_plane_ok;

        PlatformReadiness {
            kubevirt_api_ok,
            kubevirt_api_message,
            kubevirt_control_plane_ok,
            kubevirt_detail,
            cdi_operator_ok,
            cdi_detail,
            forge_vm_ready,
            virtctl_note: VIRTCTL,
        }
    }

    // ── Windows VirtIO CD auto-attach (containerDisk) ────────────────────────

    /// Default virtio-win container disk — attached as SATA CD-ROM for Windows VMs.
    /// Override with `VEYRON_VIRTIO_WIN_CONTAINER_DISK`.
    ///
    /// Pinned by digest, not tag: this disk carries the storage/network drivers
    /// every Windows guest binds to, so a floating tag would change the driver set
    /// under running fleets. Digest is the multi-arch OCI index for v1.8.1 and is
    /// kept in sync with `scripts/cluster/versions.env`.
    const VIRTIO_WIN_CONTAINER_DISK: &'static str = "quay.io/kubevirt/virtio-container-disk@sha256:6b823946eb7493347a93d6daa16b4101a68e16a0ee1766e01ac3adf82e4b5838";

    // ── RDP masquerade port auto-patch ────────────────────────────────────────

}

/// Apply `ZEUS_OS_KUBEVIRT_DISK_IMAGE_REGISTRY` to mirror quay.io/* images to a private prefix.
/// E.g. `quay.io/containerdisks/fedora:39` → `myregistry.example.com/containerdisks/fedora:39`.
///
/// Also rewrites known-dead public refs (quay returns 401/404 for some containerdisks
/// repos/tags as of 2026 — alpine and rockylinux went private; almalinux:8 was removed).
pub fn resolve_container_disk_image(image: &str) -> String {
    let image = rewrite_broken_container_disk(image);
    if let Ok(registry) = std::env::var("ZEUS_OS_KUBEVIRT_DISK_IMAGE_REGISTRY") {
        let reg = registry.trim_end_matches('/');
        if let Some(path) = image.strip_prefix("quay.io/") {
            return format!("{}/{}", reg, path);
        }
    }
    image
}

/// Public, pullable substitutes for quay.io/containerdisks images that are no longer public.
fn rewrite_broken_container_disk(image: &str) -> String {
    // Tiny alpine containerdisks repo is auth-gated (401). Cirros is the standard
    // KubeVirt demo disk and is already cached on most lab nodes.
    if image.starts_with("quay.io/containerdisks/alpine:")
        || image == "quay.io/containerdisks/alpine"
    {
        return "quay.io/kubevirt/cirros-container-disk-demo:latest".to_string();
    }
    // rockylinux repo is auth-gated; AlmaLinux is the public RHEL-compatible twin.
    if image.starts_with("quay.io/containerdisks/rockylinux:")
        || image == "quay.io/containerdisks/rockylinux"
    {
        return "quay.io/containerdisks/almalinux:9".to_string();
    }
    // almalinux:8 tag no longer exists (404); pin to the published :9 stream.
    if image == "quay.io/containerdisks/almalinux:8"
        || image.starts_with("quay.io/containerdisks/almalinux:8-")
    {
        return "quay.io/containerdisks/almalinux:9".to_string();
    }
    image.to_string()
}

/// Check whether a virtio-win-cd volume is already in the VM JSON (by disk name).
fn virtio_cd_already_in_vm(vm_json: &serde_json::Value) -> bool {
    vm_json
        .pointer("/spec/template/spec/volumes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .any(|v| v.get("name").and_then(|n| n.as_str()) == Some("virtio-win-cd"))
        })
        .unwrap_or(false)
}

/// Inject a virtio-win SATA CD-ROM backed by a containerDisk into the VM JSON spec.
fn inject_virtio_container_disk(vm_json: &mut serde_json::Value, image: &str) {
    let disk_entry = json!({
        "name": "virtio-win-cd",
        "cdrom": { "bus": "sata", "readonly": true }
    });
    let vol_entry = json!({
        "name": "virtio-win-cd",
        "containerDisk": { "image": image, "imagePullPolicy": "IfNotPresent" }
    });

    if let Some(disks) = vm_json
        .pointer_mut("/spec/template/spec/domain/devices/disks")
        .and_then(|v| v.as_array_mut())
    {
        if !disks
            .iter()
            .any(|d| d.get("name").and_then(|n| n.as_str()) == Some("virtio-win-cd"))
        {
            disks.push(disk_entry);
        }
    }

    if let Some(vols) = vm_json
        .pointer_mut("/spec/template/spec/volumes")
        .and_then(|v| v.as_array_mut())
    {
        if !vols
            .iter()
            .any(|v| v.get("name").and_then(|n| n.as_str()) == Some("virtio-win-cd"))
        {
            vols.push(vol_entry);
        }
    }
}

fn pod_is_running(p: &k8s_openapi::api::core::v1::Pod) -> bool {
    p.status
        .as_ref()
        .and_then(|s| s.phase.as_ref())
        .map(|ph| ph == "Running")
        .unwrap_or(false)
}

fn pod_name_str(p: &k8s_openapi::api::core::v1::Pod) -> &str {
    p.metadata.name.as_deref().unwrap_or("")
}

/// Kubernetes name for the Secret referenced by `cloudInitConfigDrive.userDataSecretRef`.
/// Keep consistent with `operator/internal/controller` helpers.
pub fn cloudinit_configdrive_secret_name(vm_name: &str) -> String {
    truncate_k8s_dns_subdomain(format!("{vm_name}-veyron-cfgdrv"), 253)
}

/// KubeVirt's admission webhook rejects inline `cloudInitNoCloud.userData` over 2048 bytes.
pub const NOCLOUD_INLINE_USERDATA_MAX: usize = 2048;

pub fn nocloud_userdata_needs_secret(user_data: &str) -> bool {
    user_data.len() > NOCLOUD_INLINE_USERDATA_MAX
}

/// Kubernetes Service name for Veyron-created exposed Services.
pub fn vm_expose_service_name(vm_name: &str) -> String {
    truncate_k8s_dns_subdomain(format!("{vm_name}-veyron-xp"), 63)
}

fn truncate_k8s_dns_subdomain(mut s: String, max: usize) -> String {
    while s.len() > max {
        s.pop();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vm_conversion() {
        use crate::config::VMConfigBuilder;
        use crate::kube::converter::vm_config_to_kubevirt;

        let config = VMConfigBuilder::new("test")
            .namespace("default")
            .cpu(2, 1, 1)
            .memory("4Gi")
            .add_blank_disk("rootdisk", "20Gi", 1)
            .add_pod_network("default")
            .build();

        let vm = vm_config_to_kubevirt(&config).unwrap();
        assert_eq!(vm.metadata.name, Some("test".to_string()));
    }

    #[test]
    fn rewrite_broken_quay_containerdisks() {
        assert_eq!(
            resolve_container_disk_image("quay.io/containerdisks/alpine:3.19"),
            "quay.io/kubevirt/cirros-container-disk-demo:latest"
        );
        assert_eq!(
            resolve_container_disk_image("quay.io/containerdisks/rockylinux:8"),
            "quay.io/containerdisks/almalinux:9"
        );
        assert_eq!(
            resolve_container_disk_image("quay.io/containerdisks/almalinux:8"),
            "quay.io/containerdisks/almalinux:9"
        );
        assert_eq!(
            resolve_container_disk_image("quay.io/containerdisks/ubuntu:22.04"),
            "quay.io/containerdisks/ubuntu:22.04"
        );
    }
}
