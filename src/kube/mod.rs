// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

pub mod api_key_store;
pub mod gpu_inventory;
pub mod guest_filesystem;
pub mod guest_os;
pub mod guestkit_client;
pub mod kubevirt_subresources;
pub mod mfa_store;
pub mod migration_guard;
pub mod session_key;
pub mod status;
pub mod storage_caps;
pub mod types;
pub mod user_store;
pub mod vm_internet;
pub mod vm_rdp;
pub mod windows_rdp;

use crate::config::{VMConfig, VmExposeConfig};
use anyhow::{Context, Result};
use k8s_openapi::api::core::v1::PersistentVolumeClaim;
use k8s_openapi::api::core::v1::{Service, ServicePort, ServiceSpec};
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

static KUBECONFIG_FROM_CONFIG_FILE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The kubeconfig file to load. A path named with `--kubeconfig` or in the config file is returned
/// whether or not it exists, so that reading it fails instead of falling back to another cluster.
/// `$KUBECONFIG` and `~/.kube/config` count only when they name an existing file.
fn kubeconfig_file_to_load() -> Option<String> {
    if let Some(path) = KUBECONFIG_PATH.get() {
        return Some(path.clone());
    }
    std::env::var("KUBECONFIG")
        .ok()
        .filter(|p| !p.is_empty())
        .or_else(|| dirs::home_dir().map(|h| h.join(".kube/config").to_string_lossy().into_owned()))
        .filter(|p| std::path::Path::new(p).exists())
}

/// The kubeconfig named with `--kubeconfig` or in the config file, if any.
pub fn explicit_kubeconfig() -> Option<&'static str> {
    KUBECONFIG_PATH.get().map(String::as_str)
}

/// Where [`explicit_kubeconfig`] was named, for messages.
pub fn explicit_kubeconfig_source() -> &'static str {
    if KUBECONFIG_FROM_CONFIG_FILE.load(std::sync::atomic::Ordering::Relaxed) {
        "the config file"
    } else {
        "--kubeconfig"
    }
}

/// Error if an explicitly named kubeconfig is missing, unreadable or not a kubeconfig.
pub fn check_explicit_kubeconfig() -> Result<()> {
    let Some(path) = explicit_kubeconfig() else {
        return Ok(());
    };
    kube::config::Kubeconfig::read_from(path)
        .map(drop)
        .map_err(|e| {
            anyhow::anyhow!(
                "cannot use kubeconfig '{path}' from {}: {e}",
                explicit_kubeconfig_source()
            )
        })
}

/// Set the global kubeconfig path (called once at startup)
pub fn set_kubeconfig_path(path: String) {
    let _ = KUBECONFIG_PATH.set(path);
}

/// [`set_kubeconfig_path`] for a path that came from the Veyron config file.
pub fn set_kubeconfig_path_from_config_file(path: String) {
    KUBECONFIG_FROM_CONFIG_FILE.store(true, std::sync::atomic::Ordering::Relaxed);
    set_kubeconfig_path(path);
}

/// Resolve the kube `Config`, caching it for subsequent calls.
///
/// The config is pure data (no runtime handles), so it is safe to cache
/// across await points and even across tokio runtimes in tests.
/// The client configuration for a kubeconfig context (the caller may tighten timeouts).
pub async fn config_for_context(ctx: &str) -> Result<Config> {
    resolve_config_for_context(ctx).await
}

async fn resolve_config_for_context(ctx: &str) -> Result<Config> {
    let path = kubeconfig_file_to_load()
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
    resolve_home_config().await
}

/// The cluster this API started on (the kubeconfig default or the in-cluster account),
/// ignoring any context switched to at runtime.
async fn resolve_home_config() -> Result<Config> {
    let config = CACHED_CONFIG
        .get_or_try_init(|| async {
            let cfg = if let Some(path) = kubeconfig_file_to_load() {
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
        let hint = if let Some(path) = explicit_kubeconfig() {
            format!(
                "Check that kubeconfig '{path}' from {} is correct and readable.",
                explicit_kubeconfig_source()
            )
        } else {
            "Set KUBECONFIG, pass --kubeconfig, or run inside a Kubernetes pod.\n  \
             Verify with: kubectl cluster-info"
                .to_string()
        };
        anyhow::anyhow!("Failed to connect to Kubernetes: {}\n  Hint: {}", e, hint)
    })?;
    crate::install_crypto_provider();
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

    /// A client for the cluster this API started on, whatever context is active now.
    /// Settings Veyron keeps about itself (such as the active context) live there.
    pub async fn home() -> Result<Self> {
        Ok(Self {
            client: {
                crate::install_crypto_provider();
                Client::try_from(resolve_home_config().await?)?
            },
        })
    }

    /// The home-cluster client, or this one if the home config cannot be resolved.
    /// Accounts, sessions and API keys live on the home cluster, whichever cluster is shown.
    pub async fn home_or_self(&self) -> Self {
        Self::home().await.unwrap_or_else(|_| self.clone())
    }

    /// Create a client using an explicit kubeconfig context (does not mutate global override).
    pub async fn for_context(context: &str) -> Result<Self> {
        let config = resolve_config_for_context(context).await?;
        Ok(Self {
            client: {
                crate::install_crypto_provider();
                Client::try_from(config)?
            },
        })
    }

    /// Create a new KubeClient with custom kubeconfig path
    pub async fn with_kubeconfig(path: &str) -> Result<Self> {
        let kubeconfig = kube::config::Kubeconfig::read_from(path)?;
        let config =
            Config::from_custom_kubeconfig(kubeconfig, &kube::config::KubeConfigOptions::default())
                .await?;
        crate::install_crypto_provider();
        let client = Client::try_from(config)?;
        Ok(Self { client })
    }

    /// Get a clone of the underlying kube::Client
    pub fn client(&self) -> Client {
        self.client.clone()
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

    /// Machines in `scope` (one namespace or `"all"`). Unlike `list_vms_for_scope`, a failed
    /// list is an error, for callers that must not read it as "there are none".
    pub async fn list_machines_strict(&self, scope: &str) -> Result<Vec<crate::kairon::Machine>> {
        let api: Api<crate::kairon::Machine> = if scope == "all" {
            Api::all(self.client.clone())
        } else {
            Api::namespaced(self.client.clone(), scope)
        };
        Ok(api.list(&ListParams::default()).await?.items)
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

    /// Where a guest can reach the Veyron API: the node the API pod runs on and the NodePort of the
    /// `veyron-api` Service. `None` when either is missing (not a NodePort Service, no pod, no access).
    pub async fn discover_api_node_endpoint(&self) -> Option<(String, u16)> {
        use k8s_openapi::api::core::v1::Pod;
        const NS: &str = "veyron-system";
        let svc = Api::<Service>::namespaced(self.client.clone(), NS)
            .get("veyron-api")
            .await
            .ok()?;
        let pods = Api::<Pod>::namespaced(self.client.clone(), NS)
            .list(&ListParams::default().labels("app.kubernetes.io/component=api"))
            .await
            .ok()?;
        pick_api_node_endpoint(&svc, &pods.items)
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

    pub async fn set_run_strategy(
        &self,
        namespace: &str,
        name: &str,
        strategy: &str,
    ) -> Result<()> {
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

    /// The Machine itself (its phase, power state, placement and conditions).
    pub async fn get_machine(&self, namespace: &str, name: &str) -> Result<crate::kairon::Machine> {
        self.machine(namespace, name).await
    }

    async fn machine(&self, namespace: &str, name: &str) -> Result<crate::kairon::Machine> {
        Ok(
            Api::<crate::kairon::Machine>::namespaced(self.client.clone(), namespace)
                .get(name)
                .await?,
        )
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
        crate::kairon::compat::machine_as_vm(&m)
            .ok_or_else(|| anyhow::anyhow!("Machine {namespace}/{name} could not be read"))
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

    /// Get the VirtualMachineInstance (running instance) for a VM
    pub async fn get_vmi(&self, namespace: &str, name: &str) -> Result<VirtualMachineInstance> {
        let api: Api<crate::kairon::Machine> = Api::namespaced(self.client.clone(), namespace);
        let m = api.get(name).await?;
        crate::kairon::compat::machine_as_vmi(&m)
            .ok_or_else(|| anyhow::anyhow!("Machine {namespace}/{name} is not running on a node"))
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

    /// Pods in one namespace or cluster-wide (`scope == "all"`). A failed read is an error, never an
    /// empty list. Cluster-wide it falls back to a per-namespace sweep (for namespaced RBAC); that
    /// fails too when nothing was found and some namespace could not be read, since "no pods" is
    /// then unknown.
    pub async fn list_pods_for_scope(
        &self,
        scope: &str,
    ) -> Result<Vec<k8s_openapi::api::core::v1::Pod>> {
        if scope != "all" {
            return self.list_pods(scope).await;
        }
        let first_err = match self.list_all_pods().await {
            Ok(pods) => return Ok(pods),
            Err(e) => e,
        };
        let Ok(namespaces) = self.list_namespaces().await else {
            return Err(first_err);
        };
        let mut out = Vec::new();
        let mut failed = false;
        for ns in namespaces.into_iter().filter_map(|n| n.metadata.name) {
            match self.list_pods(&ns).await {
                Ok(mut pods) => out.append(&mut pods),
                Err(_) => failed = true,
            }
        }
        if failed && out.is_empty() {
            Err(first_err)
        } else {
            Ok(out)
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

    /// Events in one namespace or cluster-wide (`scope == "all"`). Callers that need to tell "no
    /// events" from "could not read events" use [`Self::try_list_events_for_scope`].
    pub async fn list_events_for_scope(
        &self,
        scope: &str,
    ) -> Vec<k8s_openapi::api::core::v1::Event> {
        self.try_list_events_for_scope(scope)
            .await
            .unwrap_or_default()
    }

    /// Like [`Self::list_events_for_scope`] but reports a failed read (RBAC, network, ...) instead
    /// of turning it into an empty list. Cluster-wide it falls back to a per-namespace sweep and
    /// only fails when no namespace could be read.
    pub async fn try_list_events_for_scope(
        &self,
        scope: &str,
    ) -> Result<Vec<k8s_openapi::api::core::v1::Event>> {
        if scope != "all" {
            return self.list_events(scope).await;
        }
        let first_err = match self.list_all_events().await {
            Ok(events) => return Ok(events),
            Err(e) => e,
        };
        let Ok(namespaces) = self.list_namespaces().await else {
            return Err(first_err);
        };
        let mut out = Vec::new();
        let mut ok_any = false;
        for ns in namespaces.into_iter().filter_map(|n| n.metadata.name) {
            if let Ok(mut ev) = self.list_events(&ns).await {
                ok_any = true;
                out.append(&mut ev);
            }
        }
        if ok_any { Ok(out) } else { Err(first_err) }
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

/// The NodePort that fronts the API's HTTPS port (5151) and the node address of a pod serving it.
fn pick_api_node_endpoint(
    svc: &Service,
    pods: &[k8s_openapi::api::core::v1::Pod],
) -> Option<(String, u16)> {
    let node_port = svc
        .spec
        .as_ref()?
        .ports
        .as_ref()?
        .iter()
        .find(|p| p.port == 5151 || p.name.as_deref() == Some("https"))?
        .node_port?;
    let host = pods
        .iter()
        .filter_map(|p| p.status.as_ref()?.host_ip.clone())
        .find(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok())?;
    Some((host, u16::try_from(node_port).ok()?))
}

#[cfg(test)]
mod tests {
    use super::pick_api_node_endpoint;
    use k8s_openapi::api::core::v1::{Pod, PodStatus, Service, ServicePort, ServiceSpec};

    fn api_service(ports: Vec<(i32, Option<i32>)>) -> Service {
        Service {
            spec: Some(ServiceSpec {
                ports: Some(
                    ports
                        .into_iter()
                        .map(|(port, node_port)| ServicePort {
                            port,
                            node_port,
                            ..Default::default()
                        })
                        .collect(),
                ),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn pod_on(host_ip: Option<&str>) -> Pod {
        Pod {
            status: Some(PodStatus {
                host_ip: host_ip.map(str::to_string),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn api_endpoint_uses_the_node_port_of_the_https_port_and_the_pods_node() {
        let svc = api_service(vec![(5150, Some(30150)), (5151, Some(30151))]);
        let got = pick_api_node_endpoint(&svc, &[pod_on(None), pod_on(Some("192.0.2.7"))]);
        assert_eq!(got, Some(("192.0.2.7".to_string(), 30151)));
    }

    #[test]
    fn api_endpoint_matches_the_https_port_by_name_as_the_chart_exposes_it() {
        // The deployed Service publishes https on port 443 and a redirect on 80, not 5151.
        let named = |name: &str, port, node_port| ServicePort {
            name: Some(name.to_string()),
            port,
            node_port: Some(node_port),
            ..Default::default()
        };
        let svc = Service {
            spec: Some(ServiceSpec {
                ports: Some(vec![
                    named("http-redirect", 80, 30150),
                    named("https", 443, 30151),
                ]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let got = pick_api_node_endpoint(&svc, &[pod_on(Some("203.0.113.5"))]);
        assert_eq!(got, Some(("203.0.113.5".to_string(), 30151)));
    }

    #[test]
    fn api_endpoint_is_none_without_a_node_port_or_a_usable_node_address() {
        let cluster_ip_only = api_service(vec![(5151, None)]);
        assert_eq!(
            pick_api_node_endpoint(&cluster_ip_only, &[pod_on(Some("192.0.2.7"))]),
            None
        );
        let svc = api_service(vec![(5151, Some(30151))]);
        assert_eq!(pick_api_node_endpoint(&svc, &[]), None);
        assert_eq!(
            pick_api_node_endpoint(&svc, &[pod_on(Some("fe80::1"))]),
            None
        );
    }

    use super::*;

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
