// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{Json, Router, extract::State, routing::get};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::{
    SharedState,
    resources::{node_usage, usage_percent},
};

use super::feature_context::VmrogueFeatureContext;

/// Resource heatmap
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceHeatmap {
    pub veyron_context: VmrogueFeatureContext,
    pub nodes: Vec<NodeHeatmapEntry>,
    pub timestamp: String,
}

/// Node heatmap entry. A null reading is not measured; `unavailable_reason` says why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeHeatmapEntry {
    pub node_name: String,
    /// Live node usage over allocatable, from metrics-server.
    pub cpu_utilization: Option<f64>,
    pub memory_utilization: Option<f64>,
    /// Always null: nothing measures node disk or network use.
    pub disk_utilization: Option<f64>,
    pub network_utilization: Option<f64>,
    pub vm_count: u32,
    /// Mean of CPU and memory utilization.
    pub heat_score: Option<f64>,
    pub unavailable_reason: Option<String>,
}

fn entry(name: String, cpu: Option<f64>, memory: Option<f64>, vm_count: u32) -> NodeHeatmapEntry {
    let heat_score = cpu
        .zip(memory)
        .map(|(c, m)| ((c + m) / 2.0 * 10.0).round() / 10.0);
    NodeHeatmapEntry {
        node_name: name,
        cpu_utilization: cpu,
        memory_utilization: memory,
        disk_utilization: None,
        network_utilization: None,
        vm_count,
        heat_score,
        unavailable_reason: heat_score
            .is_none()
            .then(|| "metrics-server reports no usage for this node".to_string()),
    }
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/heatmap/resources", get(get_resource_heatmap))
        .with_state(state)
}

#[cfg(feature = "web")]
async fn get_resource_heatmap(
    State(state): State<SharedState>,
) -> Result<Json<ResourceHeatmap>, (axum::http::StatusCode, Json<serde_json::Value>)> {
    let kube_client = {
        let s = state.read().await;
        s.kube_client.clone()
    };
    let nodes = kube_client
        .list_nodes()
        .await
        .map_err(crate::api::handlers::kube_list_error("nodes"))?;

    // Count VMIs per node
    let mut vmi_per_node: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    {
        for vmi in &kube_client.list_vmis_for_scope("all").await {
            if let Some(ref status) = vmi.status {
                if let Some(ref node) = status.node_name {
                    *vmi_per_node.entry(node.clone()).or_insert(0) += 1;
                }
            }
        }
    }

    let usage = node_usage(&kube_client).await;
    let entries: Vec<NodeHeatmapEntry> = nodes
        .iter()
        .map(|node| {
            let name = node.metadata.name.clone().unwrap_or_default();
            let allocatable = node.status.as_ref().and_then(|s| s.allocatable.as_ref());
            let used = usage.get(&name);
            let cpu = used.and_then(|(nanocores, _)| {
                let total = allocatable?.get("cpu")?;
                usage_percent(*nanocores, crate::utils::parse_cpu_nanocores(&total.0))
            });
            let memory = used.and_then(|(_, bytes)| {
                let total = allocatable?.get("memory")?;
                usage_percent(*bytes, crate::utils::parse_memory_bytes(&total.0))
            });
            let vm_count = vmi_per_node.get(&name).copied().unwrap_or(0);
            entry(name, cpu, memory, vm_count)
        })
        .collect();

    Ok(Json(ResourceHeatmap {
        veyron_context: VmrogueFeatureContext::heatmap(),
        nodes: entries,
        timestamp: chrono::Utc::now().to_rfc3339(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_metrics_server_means_null_not_a_reserved_fraction_or_vm_count_guess() {
        let e = entry("n1".into(), None, None, 5);
        assert_eq!(e.network_utilization, None);
        assert_eq!(e.heat_score, None);
        assert!(e.unavailable_reason.is_some());
        assert_eq!(e.vm_count, 5);
    }

    #[test]
    fn heat_score_averages_measured_usage() {
        let e = entry("n1".into(), Some(20.0), Some(60.0), 0);
        assert_eq!(e.heat_score, Some(40.0));
        assert_eq!(e.disk_utilization, None);
        assert_eq!(e.unavailable_reason, None);
    }
}
