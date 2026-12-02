// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! RDP NodePort / LoadBalancer exposure for Windows KubeVirt VMs.
//!
//! Selects **virt-launcher** pods via `kubevirt.io/vm=<vm>` (SSH expose uses `vm.kubevirt.io/name`).

use anyhow::{Result, anyhow};
use k8s_openapi::api::core::v1::{Service, ServicePort, ServiceSpec};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use kube::Client;
use kube::api::{Api, DeleteParams, ListParams, PostParams};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

use super::windows_rdp::{WINDOWS_RDP_PORT, veyron_rdp_service_name};

/// Within Kubernetes NodePort range 30000–32767.
pub const RDP_NODEPORT_RANGE_START: i32 = 30_100;
pub const RDP_NODEPORT_RANGE_END: i32 = 30_199;

const LABEL_RDP_EXPOSE: &str = "veyron.io/rdp-expose";
const LABEL_VM_NAME: &str = "veyron.io/vm-name";
const ANN_VM_NAME: &str = "veyron.io/vm-name";
const ANN_VM_NS: &str = "veyron.io/vm-namespace";

#[derive(Debug, Clone, Serialize)]
pub struct RdpNodePortInUse {
    pub node_port: i32,
    pub vm_name: String,
    pub namespace: String,
    pub service_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RdpExposePortRow {
    pub name: String,
    pub service_port: i32,
    pub target_port: i32,
    pub node_port: Option<i32>,
    pub protocol: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RdpAccessStatus {
    pub guest_ip: Option<String>,
    pub is_windows_vm: bool,
    pub exposed: bool,
    pub node_port: Option<i32>,
    pub cluster_ip: Option<String>,
    pub service_name: String,
    pub service_type: Option<String>,
    pub expose_ports: Vec<RdpExposePortRow>,
    pub rdp_via_nodeport_example: Option<String>,
    pub vm_spec_has_rdp_port: bool,
    pub used_node_ports: Vec<RdpNodePortInUse>,
    pub suggested_node_port: Option<i32>,
    pub nodes: Vec<String>,
}

pub fn suggest_rdp_node_port(used: &HashSet<i32>) -> Option<i32> {
    for p in RDP_NODEPORT_RANGE_START..=RDP_NODEPORT_RANGE_END {
        if !used.contains(&p) {
            return Some(p);
        }
    }
    (30_000..=32_767).find(|&p| !used.contains(&p))
}

/// Reject NodePorts outside the cluster-valid range.
pub fn validate_node_port(np: i32) -> Result<()> {
    if (30_000..=32_767).contains(&np) {
        Ok(())
    } else {
        Err(anyhow!(
            "node_port must be between 30000 and 32767 (got {np})"
        ))
    }
}

pub fn rdp_node_port_from_service(svc: &Service) -> Option<i32> {
    svc.spec
        .as_ref()?
        .ports
        .as_ref()?
        .iter()
        .find_map(|p| p.node_port)
}

/// All NodePorts allocated on Services in the cluster (any app).
pub async fn list_cluster_node_ports(client: Client) -> Result<HashSet<i32>> {
    let svc_api: Api<Service> = Api::all(client);
    let list = svc_api.list(&ListParams::default()).await?;
    let mut ports = HashSet::new();
    for svc in list.items {
        if let Some(spec_ports) = svc.spec.as_ref().and_then(|s| s.ports.as_ref()) {
            for p in spec_ports {
                if let Some(np) = p.node_port {
                    ports.insert(np);
                }
            }
        }
    }
    Ok(ports)
}

pub async fn list_rdp_nodeport_entries(client: Client) -> Result<Vec<RdpNodePortInUse>> {
    let svc_api: Api<Service> = Api::all(client);
    let list = svc_api
        .list(&ListParams::default().labels(&format!("{LABEL_RDP_EXPOSE}=true")))
        .await?;
    let mut out = Vec::new();
    for svc in list.items {
        let ns = svc.metadata.namespace.clone().unwrap_or_default();
        let vm_name = svc
            .metadata
            .annotations
            .as_ref()
            .and_then(|a| a.get(ANN_VM_NAME))
            .cloned()
            .or_else(|| {
                svc.metadata
                    .labels
                    .as_ref()
                    .and_then(|l| l.get(LABEL_VM_NAME))
                    .cloned()
            });
        let Some(vmn) = vm_name else { continue };
        let Some(np) = rdp_node_port_from_service(&svc) else {
            continue;
        };
        out.push(RdpNodePortInUse {
            node_port: np,
            vm_name: vmn,
            namespace: ns,
            service_name: svc.metadata.name.clone(),
        });
    }
    out.sort_by_key(|e| e.node_port);
    Ok(out)
}

fn service_to_port_rows(svc: &Service) -> Vec<RdpExposePortRow> {
    let Some(ports) = svc.spec.as_ref().and_then(|s| s.ports.as_ref()) else {
        return Vec::new();
    };
    ports
        .iter()
        .map(|p| {
            let target = match &p.target_port {
                Some(IntOrString::Int(i)) => *i,
                Some(IntOrString::String(s)) => s.parse().unwrap_or(WINDOWS_RDP_PORT),
                None => p.port,
            };
            RdpExposePortRow {
                name: p.name.clone().unwrap_or_else(|| "rdp".to_string()),
                service_port: p.port,
                target_port: target,
                node_port: p.node_port,
                protocol: p.protocol.clone().unwrap_or_else(|| "TCP".to_string()),
            }
        })
        .collect()
}

fn rdp_svc_owns_vm(svc: &Service, vm_name: &str) -> bool {
    svc.metadata
        .labels
        .as_ref()
        .and_then(|l| l.get(LABEL_VM_NAME))
        .map(|v| v == vm_name)
        .unwrap_or(false)
}

pub async fn get_rdp_expose_service(
    client: Client,
    namespace: &str,
    vm_name: &str,
) -> Result<Option<Service>> {
    let svc_name = veyron_rdp_service_name(vm_name);
    let svc_api: Api<Service> = Api::namespaced(client, namespace);
    match svc_api.get(&svc_name).await {
        Ok(s) if rdp_svc_owns_vm(&s, vm_name) => Ok(Some(s)),
        Ok(_) => Ok(None),
        Err(kube::Error::Api(ae)) if ae.code == 404 => Ok(None),
        Err(e) => Err(e.into()),
    }
}

async fn validate_node_ports_available(
    client: Client,
    namespace: &str,
    vm_name: &str,
    node_port: i32,
    existing: Option<&Service>,
) -> Result<()> {
    validate_node_port(node_port)?;
    let mut own = HashSet::new();
    if let Some(svc) = existing {
        if let Some(np) = rdp_node_port_from_service(svc) {
            own.insert(np);
        }
    }
    if own.contains(&node_port) {
        return Ok(());
    }
    // Both checks below are a best-effort pre-flight. If listing Services fails
    // (transient API error, an object the typed client can't deserialize, RBAC
    // in a locked-down cluster), DEGRADE rather than 500 the whole request — the
    // API server still rejects a genuinely-allocated NodePort at create time with
    // a clear message. Previously the `?` here surfaced as an opaque
    // "Internal server error" for every RDP expose, while the status endpoint
    // swallowed the identical failure — so the suggested port looked valid but the
    // upsert always failed.
    match list_rdp_nodeport_entries(client.clone()).await {
        Ok(entries) => {
            if let Some(conflict) = entries.iter().find(|e| {
                e.node_port == node_port && !(e.namespace == namespace && e.vm_name == vm_name)
            }) {
                return Err(anyhow!(
                    "NodePort {} is already used by VM {}/{} (Service {}). Choose a different port.",
                    node_port,
                    conflict.namespace,
                    conflict.vm_name,
                    conflict.service_name.as_deref().unwrap_or("?")
                ));
            }
        }
        Err(e) => log::warn!(
            "RDP expose: could not list RDP NodePort services for pre-check ({e}); \
             relying on the API server to reject a colliding port"
        ),
    }
    match list_cluster_node_ports(client).await {
        Ok(cluster_ports) if cluster_ports.contains(&node_port) => {
            return Err(anyhow!(
                "NodePort {} is already allocated on this cluster. Choose a different port (e.g. 30101–30199).",
                node_port
            ));
        }
        Ok(_) => {}
        Err(e) => log::warn!(
            "RDP expose: could not list cluster NodePorts for pre-check ({e}); \
             relying on the API server to reject a colliding port"
        ),
    }
    Ok(())
}

/// Opt-in for exposing RDP directly on a node/LB address.
///
/// A NodePort/LoadBalancer on 3389 puts Windows authentication on the network with
/// no gateway, no MFA, and no TLS termination in front of it — it is the single most
/// commonly brute-forced port on the internet. Veyron therefore refuses to create one
/// unless the operator explicitly accepts that, and prefers `ClusterIP` + a broker
/// (VPN / zero-trust gateway / `kubectl port-forward`).
const ALLOW_PUBLIC_RDP_ENV: &str = "VEYRON_ALLOW_PUBLIC_RDP";

fn public_rdp_allowed() -> bool {
    matches!(
        std::env::var(ALLOW_PUBLIC_RDP_ENV).as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    )
}

pub async fn upsert_rdp_expose_service(
    client: Client,
    namespace: &str,
    vm_name: &str,
    service_type: &str,
    node_port: i32,
) -> Result<()> {
    // Refuse to put bare RDP on a routable address unless explicitly authorized.
    if (service_type == "NodePort" || service_type == "LoadBalancer") && !public_rdp_allowed() {
        return Err(anyhow!(
            "refusing to expose RDP for {namespace}/{vm_name} as a {service_type}: this publishes \
             Windows authentication on 3389 with no gateway, MFA, or TLS in front of it. \
             Use service_type=ClusterIP and reach it through a VPN / zero-trust gateway, or \
             `kubectl port-forward -n {namespace} svc/{svc} 13389:3389`. \
             To accept the risk anyway, set {ALLOW_PUBLIC_RDP_ENV}=1 on the API.",
            svc = veyron_rdp_service_name(vm_name),
        ));
    }

    let svc_name = veyron_rdp_service_name(vm_name);
    let svc_api: Api<Service> = Api::namespaced(client.clone(), namespace);

    let existing = match svc_api.get(&svc_name).await {
        Ok(s) => {
            if !rdp_svc_owns_vm(&s, vm_name) {
                return Err(anyhow!(
                    "Service {svc_name} exists but is not the RDP exposure for this VM"
                ));
            }
            Some(s)
        }
        Err(kube::Error::Api(ae)) if ae.code == 404 => None,
        Err(e) => return Err(e.into()),
    };

    if service_type == "NodePort" || service_type == "LoadBalancer" {
        validate_node_ports_available(
            client.clone(),
            namespace,
            vm_name,
            node_port,
            existing.as_ref(),
        )
        .await?;
    }

    let mut port = ServicePort {
        name: Some("rdp".to_string()),
        port: WINDOWS_RDP_PORT,
        target_port: Some(IntOrString::Int(WINDOWS_RDP_PORT)),
        protocol: Some("TCP".to_string()),
        ..Default::default()
    };
    if service_type == "NodePort" || service_type == "LoadBalancer" {
        port.node_port = Some(node_port);
    }

    let mut labels = BTreeMap::new();
    labels.insert("veyron.io/managed-by".to_string(), "veyron".to_string());
    labels.insert(LABEL_RDP_EXPOSE.to_string(), "true".to_string());
    labels.insert(LABEL_VM_NAME.to_string(), vm_name.to_string());

    let mut annotations = BTreeMap::new();
    annotations.insert(ANN_VM_NAME.to_string(), vm_name.to_string());
    annotations.insert(ANN_VM_NS.to_string(), namespace.to_string());

    let mut selector = BTreeMap::new();
    selector.insert("kubevirt.io/vm".to_string(), vm_name.to_string());

    let svc = Service {
        metadata: ObjectMeta {
            name: Some(svc_name.clone()),
            namespace: Some(namespace.to_string()),
            labels: Some(labels),
            annotations: Some(annotations),
            ..Default::default()
        },
        spec: Some(ServiceSpec {
            type_: Some(service_type.to_string()),
            selector: Some(selector),
            ports: Some(vec![port]),
            ..Default::default()
        }),
        ..Default::default()
    };

    match existing {
        Some(prev) => {
            let mut desired = svc;
            desired.metadata.resource_version = prev.metadata.resource_version;
            svc_api
                .replace(&svc_name, &PostParams::default(), &desired)
                .await?;
        }
        None => {
            svc_api.create(&PostParams::default(), &svc).await?;
        }
    }
    Ok(())
}

pub async fn delete_rdp_expose_service(
    client: Client,
    namespace: &str,
    vm_name: &str,
) -> Result<()> {
    let svc_name = veyron_rdp_service_name(vm_name);
    let svc_api: Api<Service> = Api::namespaced(client, namespace);
    match svc_api.get(&svc_name).await {
        Ok(s) if rdp_svc_owns_vm(&s, vm_name) => {
            svc_api.delete(&svc_name, &DeleteParams::default()).await?;
        }
        Ok(_) => {}
        Err(kube::Error::Api(ae)) if ae.code == 404 => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub async fn assemble_rdp_access(
    client: Client,
    namespace: &str,
    vm_name: &str,
    guest_ip: Option<String>,
    is_windows: bool,
    spec_has_rdp_port: bool,
    node_ips: Vec<String>,
) -> Result<RdpAccessStatus> {
    let service_name = veyron_rdp_service_name(vm_name);
    let used_entries = list_rdp_nodeport_entries(client.clone())
        .await
        .unwrap_or_default();
    let mut used_set: HashSet<i32> = used_entries.iter().map(|e| e.node_port).collect();
    if let Ok(cluster_ports) = list_cluster_node_ports(client.clone()).await {
        used_set.extend(cluster_ports);
    }
    let used_node_ports: Vec<RdpNodePortInUse> = used_entries
        .into_iter()
        .filter(|e| !(e.namespace == namespace && e.vm_name == vm_name))
        .collect();
    let suggested_node_port = suggest_rdp_node_port(&used_set);

    let resolved = get_rdp_expose_service(client, namespace, vm_name).await?;

    let (exposed, node_port, cluster_ip, service_type, expose_ports, rdp_via_nodeport_example) =
        match resolved {
            Some(svc) => {
                let rows = service_to_port_rows(&svc);
                let np = rdp_node_port_from_service(&svc);
                let cip = svc
                    .spec
                    .as_ref()
                    .and_then(|s| s.cluster_ip.as_ref())
                    .filter(|c| !c.is_empty() && *c != "None")
                    .cloned();
                let st = svc.spec.as_ref().and_then(|s| s.type_.clone());
                let example = match (np, node_ips.first()) {
                    (Some(port), Some(ip)) => Some(format!("{ip}:{port}")),
                    _ => None,
                };
                (true, np, cip, st, rows, example)
            }
            None => (false, None, None, None, Vec::new(), None),
        };

    Ok(RdpAccessStatus {
        guest_ip,
        is_windows_vm: is_windows,
        exposed,
        node_port,
        cluster_ip,
        service_name,
        service_type,
        expose_ports,
        rdp_via_nodeport_example,
        vm_spec_has_rdp_port: spec_has_rdp_port,
        used_node_ports,
        suggested_node_port,
        nodes: node_ips,
    })
}

#[cfg(test)]
mod port_tests {
    use super::*;

    #[test]
    fn suggest_starts_at_rdp_range_start() {
        assert_eq!(
            suggest_rdp_node_port(&HashSet::new()),
            Some(RDP_NODEPORT_RANGE_START)
        );
    }

    #[test]
    fn suggest_skips_used_ports() {
        let used: HashSet<i32> = [30_100, 30_101, 30_103].into_iter().collect();
        assert_eq!(suggest_rdp_node_port(&used), Some(30_102));
    }

    #[test]
    fn suggest_falls_back_to_full_nodeport_range_when_rdp_range_is_full() {
        let used: HashSet<i32> = (RDP_NODEPORT_RANGE_START..=RDP_NODEPORT_RANGE_END).collect();
        assert_eq!(suggest_rdp_node_port(&used), Some(30_000));
    }

    #[test]
    fn suggest_returns_none_when_every_nodeport_is_used() {
        let used: HashSet<i32> = (30_000..=32_767).collect();
        assert_eq!(suggest_rdp_node_port(&used), None);
    }

    #[test]
    fn validate_node_port_bounds() {
        assert!(validate_node_port(30_000).is_ok());
        assert!(validate_node_port(32_767).is_ok());
        for bad in [29_999, 32_768, 0, -1, i32::MIN, i32::MAX, 3389] {
            let err = validate_node_port(bad).unwrap_err().to_string();
            assert!(err.contains("30000") && err.contains("32767"), "{err}");
            assert!(err.contains(&bad.to_string()), "{err}");
        }
    }

    #[test]
    fn node_port_from_service_handles_missing_pieces() {
        assert_eq!(rdp_node_port_from_service(&Service::default()), None);

        let svc = Service {
            spec: Some(ServiceSpec::default()),
            ..Default::default()
        };
        assert_eq!(rdp_node_port_from_service(&svc), None);

        let mut svc = svc;
        svc.spec = Some(ServiceSpec {
            ports: Some(vec![
                ServicePort {
                    port: 1,
                    ..Default::default()
                },
                ServicePort {
                    port: 3389,
                    node_port: Some(30_150),
                    ..Default::default()
                },
                ServicePort {
                    port: 2,
                    node_port: Some(30_151),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        });
        // First port that actually carries a node port wins.
        assert_eq!(rdp_node_port_from_service(&svc), Some(30_150));
    }
}
