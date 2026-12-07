// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

/// Topology map
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopologyMap {
    pub nodes: Vec<TopologyNode>,
    pub edges: Vec<TopologyEdge>,
}

/// Topology node
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopologyNode {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub metadata: std::collections::HashMap<String, String>,
}

/// Topology edge
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopologyEdge {
    pub source: String,
    pub target: String,
    pub relation: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TopologyQuery {
    pub namespace: Option<String>,
}

/// Machines live in the namespaces of the people who created them, not in Veyron's own
/// namespace, so without an explicit namespace the Kairon map covers all of them.
#[cfg(feature = "kairon")]
fn kairon_topology_scope(requested: Option<&str>) -> &str {
    requested.filter(|n| !n.is_empty()).unwrap_or("all")
}

/// Adds each machine as a `VirtualMachine` node with a `runs_on` edge to its host node
/// (only when that host is already a node of the map, so no edge dangles).
pub fn append_machines(
    nodes: &mut Vec<TopologyNode>,
    edges: &mut Vec<TopologyEdge>,
    vms: &[crate::tui::state::VmInfo],
) {
    for vm in vms {
        let id = format!("vm/{}", vm.name);
        let mut metadata = std::collections::HashMap::new();
        metadata.insert("namespace".to_string(), vm.namespace.clone());
        if !vm.node.is_empty() {
            metadata.insert("node".to_string(), vm.node.clone());
        }
        if let Some(b) = &vm.backend {
            metadata.insert("backend".to_string(), b.clone());
        }
        nodes.push(TopologyNode {
            id: id.clone(),
            name: vm.name.clone(),
            kind: "VirtualMachine".to_string(),
            status: vm.status.clone(),
            metadata,
        });
        let host = format!("node/{}", vm.node);
        if !vm.node.is_empty() && nodes.iter().any(|n| n.id == host) {
            edges.push(TopologyEdge {
                source: id,
                target: host,
                relation: "runs_on".to_string(),
            });
        }
    }
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/topology/map", get(get_topology_map))
        .with_state(state)
}

#[cfg(feature = "web")]
async fn get_topology_map(
    State(state): State<SharedState>,
    Query(query): Query<TopologyQuery>,
) -> Json<TopologyMap> {
    use kube::api::{Api, ListParams};

    let s = state.read().await;

    let mut nodes = Vec::new();
    let mut edges = Vec::new();

    // List cluster nodes
    if let Ok(k8s_nodes) = s.client().list_nodes().await {
        for node in &k8s_nodes {
            let name = node.metadata.name.clone().unwrap_or_default();
            let status = node
                .status
                .as_ref()
                .and_then(|s| s.conditions.as_ref())
                .and_then(|conds| {
                    conds.iter().find(|c| c.type_ == "Ready").map(|c| {
                        if c.status == "True" {
                            "Ready"
                        } else {
                            "NotReady"
                        }
                    })
                })
                .unwrap_or("Unknown")
                .to_string();

            let mut metadata = std::collections::HashMap::new();
            if let Some(labels) = &node.metadata.labels {
                if let Some(role) = labels.get("kubernetes.io/role") {
                    metadata.insert("role".to_string(), role.clone());
                }
                if let Some(os) = labels.get("kubernetes.io/os") {
                    metadata.insert("os".to_string(), os.clone());
                }
            }

            nodes.push(TopologyNode {
                id: format!("node/{}", name),
                name: name.clone(),
                kind: "Node".to_string(),
                status,
                metadata,
            });
        }
    }

    // Kairon: machines instead of KubeVirt VMIs.
    #[cfg(feature = "kairon")]
    if crate::api::vm_backend::is_kairon() {
        let scope = kairon_topology_scope(query.namespace.as_deref());
        if let Ok(vms) = crate::api::vm_backend::VmBackend::for_client(s.client())
            .list(scope)
            .await
        {
            append_machines(&mut nodes, &mut edges, &vms);
        }
        return Json(TopologyMap { nodes, edges });
    }

    // List VMIs
    let client = s.client().client();
    let vmi_api: Api<crate::kube::VirtualMachineInstance> = match query.namespace.as_deref() {
        Some("all") => Api::all(client),
        Some(ns) => Api::namespaced(client, ns),
        None => Api::namespaced(client, &s.namespace),
    };

    if let Ok(vmi_list) = vmi_api.list(&ListParams::default()).await {
        let vmis = vmi_list.items;
        for vmi in &vmis {
            let vmi_name = vmi.metadata.name.clone().unwrap_or_default();
            let vmi_status = vmi
                .status
                .as_ref()
                .and_then(|s| s.phase.as_deref())
                .unwrap_or("Unknown")
                .to_string();

            let node_name = vmi.status.as_ref().and_then(|s| s.node_name.clone());

            let mut metadata = std::collections::HashMap::new();
            metadata.insert(
                "namespace".to_string(),
                vmi.metadata.namespace.clone().unwrap_or_default(),
            );
            if let Some(ref n) = node_name {
                metadata.insert("node".to_string(), n.clone());
            }

            nodes.push(TopologyNode {
                id: format!("vm/{}", vmi_name),
                name: vmi_name.clone(),
                kind: "VirtualMachine".to_string(),
                status: vmi_status,
                metadata,
            });

            // Create edge: VM runs_on Node
            if let Some(ref n) = node_name {
                edges.push(TopologyEdge {
                    source: format!("vm/{}", vmi_name),
                    target: format!("node/{}", n),
                    relation: "runs_on".to_string(),
                });
            }
        }
    }

    Json(TopologyMap { nodes, edges })
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "kairon")]
    #[test]
    fn kairon_map_defaults_to_all_namespaces() {
        assert_eq!(super::kairon_topology_scope(None), "all");
        assert_eq!(super::kairon_topology_scope(Some("")), "all");
        assert_eq!(super::kairon_topology_scope(Some("team-a")), "team-a");
    }

    use super::*;
    use crate::tui::state::VmInfo;

    fn vm(name: &str, node: &str) -> VmInfo {
        serde_json::from_value(serde_json::json!({
            "name": name, "namespace": "default", "status": "Running", "cpu": "1",
            "memory": "1Gi", "age": "1m", "ready": true, "disk": "N/A", "ip": "", "node": node,
        }))
        .unwrap()
    }

    #[test]
    fn machines_become_vm_nodes_with_host_edges() {
        let mut nodes = vec![TopologyNode {
            id: "node/n1".into(),
            name: "n1".into(),
            kind: "Node".into(),
            status: "Ready".into(),
            metadata: Default::default(),
        }];
        let mut edges = vec![];
        append_machines(
            &mut nodes,
            &mut edges,
            &[vm("a", "n1"), vm("b", "gone"), vm("c", "")],
        );
        assert_eq!(nodes.len(), 4);
        assert_eq!(nodes[1].kind, "VirtualMachine");
        assert_eq!(nodes[1].metadata["node"], "n1");
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].source, "vm/a");
        assert_eq!(edges[0].target, "node/n1");
        assert_eq!(edges[0].relation, "runs_on");
    }
}
