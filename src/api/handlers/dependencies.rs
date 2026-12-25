// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{Json, Router, extract::State, routing::get};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

/// Dependency graph
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependencyGraph {
    pub nodes: Vec<DependencyNode>,
    pub edges: Vec<DependencyEdge>,
}

/// Dependency node
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependencyNode {
    pub id: String,
    pub name: String,
    pub resource_type: String,
    pub namespace: String,
}

/// Dependency edge
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependencyEdge {
    pub from: String,
    pub to: String,
    pub dependency_type: String,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/dependencies/graph", get(get_dependency_graph))
        .with_state(state)
}

/// The `namespace/name` of everything a VM's `veyron.io/depends-on` annotation or label names
/// (comma-separated; a bare name means the VM's own namespace), without repeats.
pub fn declared_dependencies(
    namespace: &str,
    annotations: Option<&std::collections::BTreeMap<String, String>>,
    labels: Option<&std::collections::BTreeMap<String, String>>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for list in [annotations, labels]
        .into_iter()
        .filter_map(|m| m?.get("veyron.io/depends-on"))
    {
        for dep in list.split(',').map(str::trim).filter(|d| !d.is_empty()) {
            let id = if dep.contains('/') {
                dep.to_string()
            } else {
                format!("{namespace}/{dep}")
            };
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

#[cfg(feature = "web")]
async fn get_dependency_graph(State(state): State<SharedState>) -> Json<DependencyGraph> {
    let s = state.read().await;

    let mut nodes = Vec::new();
    let mut edges = Vec::new();

    // List all VMs
    if let Ok(vms) = crate::api::vm_backend::list_vm_objects(s.client(), "all").await {
        for vm in &vms {
            let name = vm.metadata.name.clone().unwrap_or_default();
            let namespace = vm.metadata.namespace.clone().unwrap_or_default();

            nodes.push(DependencyNode {
                id: format!("{}/{}", namespace, name),
                name: name.clone(),
                resource_type: "VirtualMachine".to_string(),
                namespace: namespace.clone(),
            });

            for dep in declared_dependencies(
                &namespace,
                vm.metadata.annotations.as_ref(),
                vm.metadata.labels.as_ref(),
            ) {
                edges.push(DependencyEdge {
                    from: format!("{}/{}", namespace, name),
                    to: dep,
                    dependency_type: "depends_on".to_string(),
                });
            }
        }
    }

    Json(DependencyGraph { nodes, edges })
}
