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
        return self.list_machines_as_vms(namespace).await;
    }

    /// List all VMs across all namespaces
    pub async fn list_all_vms(&self) -> Result<Vec<VirtualMachine>> {
        return self.list_machines_as_vms("all").await;
    }

    /// List VMs in one namespace, or cluster-wide when `scope` is `"all"`.
    /// Falls back to per-namespace listing if cluster-scoped `list` is not permitted.
    ///
    /// On the Kairon backend (the default) this returns Machines projected onto the
    /// `VirtualMachine` shape (`kairon::compat::machine_as_vm`), so every advisor, scanner and
    /// dashboard written against KubeVirt objects sees real data. The result is read-only.
    pub async fn list_vms_for_scope(&self, scope: &str) -> Vec<VirtualMachine> {
        return self.list_machines_as_vms(scope).await.unwrap_or_default();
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

    async fn machine(&self, namespace: &str, name: &str) -> Result<crate::kairon::Machine> {
        Ok(Api::<crate::kairon::Machine>::namespaced(self.client.clone(), namespace)
            .get(name)
            .await?)
    }

    /// Whether the Machine is running.
    pub async fn is_running(&self, namespace: &str, name: &str) -> Result<bool> {
        Ok(self.machine(namespace, name).await?.is_running())
    }

    /// First guest IP of a running Machine.
    pub async fn get_vm_ip(&self, namespace: &str, name: &str) -> Result<Option<String>> {
        Ok(self.machine(namespace, name).await?.guest_ip())
    }

    /// Node a Machine runs on, if placed.
    pub async fn get_vm_node(&self, namespace: &str, name: &str) -> Result<Option<String>> {
        Ok(self
            .machine(namespace, name)
            .await?
            .node()
            .map(str::to_string))
    }

    pub async fn get_vm_ip_and_node(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<(Option<String>, Option<String>)> {
        let m = self.machine(namespace, name).await?;
        Ok((m.guest_ip(), m.node().map(str::to_string)))
    }

    /// Get a specific VM
    pub async fn get_vm(&self, namespace: &str, name: &str) -> Result<VirtualMachine> {
        let api: Api<crate::kairon::Machine> = Api::namespaced(self.client.clone(), namespace);
        let m = api.get(name).await?;
        return crate::kairon::compat::machine_as_vm(&m)
            .ok_or_else(|| anyhow::anyhow!("Machine {namespace}/{name} could not be read"));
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

    /// Get the VirtualMachineInstance (running instance) for a VM
    pub async fn get_vmi(&self, namespace: &str, name: &str) -> Result<VirtualMachineInstance> {
        let api: Api<crate::kairon::Machine> = Api::namespaced(self.client.clone(), namespace);
        let m = api.get(name).await?;
        return crate::kairon::compat::machine_as_vmi(&m).ok_or_else(|| {
            anyhow::anyhow!("Machine {namespace}/{name} is not running on a node")
        });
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
        return self.list_machines_as_vmis(namespace).await;
    }

    /// List all VMIs cluster-wide (same VM name + namespace keys as namespaced list)
    pub async fn list_all_vmis(&self) -> Result<Vec<VirtualMachineInstance>> {
        return self.list_machines_as_vmis("all").await;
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
