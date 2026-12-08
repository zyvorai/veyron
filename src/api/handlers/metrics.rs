// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

#[cfg(feature = "web")]
use super::namespace_scope::{self, DashboardNamespaceQuery};

/// Metrics response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsResponse {
    pub vm_name: String,
    /// Kairon `status.resourceUsage.cpuPercent`: percent of one core averaged since the VM
    /// started (not the load right now). Null when not reported.
    pub cpu_usage_percent: Option<f64>,
    /// Share of its memory the guest is using. Null for Kairon Machines: nothing they report is a current guest-side
    /// reading, and `host_memory_bytes` must not stand in for one.
    pub memory_usage_percent: Option<f64>,
    /// Memory the host holds for the VM (Kairon `status.resourceUsage.memoryBytes`, the cgroup's `memory.current`):
    /// guest pages plus hypervisor overhead and page cache, so it can exceed `memory_size_bytes`.
    pub host_memory_bytes: Option<u64>,
    /// Memory the VM is configured with.
    pub memory_size_bytes: Option<u64>,
    /// Bytes since the VM started.
    pub disk_read_bytes: Option<u64>,
    pub disk_write_bytes: Option<u64>,
    /// Null: Kairon reports no per-Machine network counters.
    pub network_rx_bytes: Option<u64>,
    pub network_tx_bytes: Option<u64>,
    pub timestamp: String,
}

/// Cluster-wide metrics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterMetrics {
    pub total_vms: u32,
    pub running_vms: u32,
    pub total_cpu_cores: u32,
    pub used_cpu_cores: f64,
    pub total_memory_bytes: u64,
    pub used_memory_bytes: u64,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/metrics", get(get_cluster_metrics))
        .route("/metrics/timeline", get(get_metrics_timeline))
        .route("/metrics/:vm", get(get_vm_metrics))
        .with_state(state)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsTimelinePoint {
    pub timestamp: i64,
    pub value: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsTimelineResponse {
    pub veyron_context: super::feature_context::VmrogueFeatureContext,
    pub namespace: String,
    pub vm_name: String,
    pub metric: String,
    pub unit: String,
    pub points: Vec<MetricsTimelinePoint>,
    /// Why `points` is empty, when it is.
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TimelineQuery {
    pub namespace: Option<String>,
    pub vm: Option<String>,
    #[serde(default = "default_metric")]
    pub metric: String,
    #[serde(default = "default_hours")]
    pub hours: u32,
}

fn default_metric() -> String {
    "cpu".to_string()
}

fn default_hours() -> u32 {
    6
}

#[cfg(feature = "web")]
async fn get_cluster_metrics(
    State(state): State<SharedState>,
) -> Result<Json<ClusterMetrics>, (axum::http::StatusCode, Json<serde_json::Value>)> {
    let s = state.read().await;
    let client = s.client();

    let vms = crate::api::vm_backend::list_vm_objects(client, "all")
        .await
        .map_err(crate::api::handlers::kube_list_error("VMs"))?;
    let nodes = client
        .list_nodes()
        .await
        .map_err(crate::api::handlers::kube_list_error("nodes"))?;

    let total_vms = vms.len() as u32;
    let running_vms = vms
        .iter()
        .filter(|vm| {
            vm.status
                .as_ref()
                .and_then(|s| s.printable_status.as_deref())
                .map(|s| s == "Running")
                .unwrap_or(false)
        })
        .count() as u32;

    let mut total_cpu: u32 = 0;
    let mut total_mem: u64 = 0;
    for node in &nodes {
        if let Some(cap) = node.status.as_ref().and_then(|s| s.capacity.as_ref()) {
            if let Some(cpu) = cap.get("cpu") {
                total_cpu += cpu.0.parse::<u32>().unwrap_or(0);
            }
            if let Some(mem) = cap.get("memory") {
                total_mem += parse_k8s_memory(&mem.0);
            }
        }
    }

    let used_cpu_cores: f64 = vms
        .iter()
        .filter(|vm| {
            vm.status
                .as_ref()
                .and_then(|s| s.printable_status.as_deref())
                .map(|s| s == "Running")
                .unwrap_or(false)
        })
        .filter_map(|vm| {
            vm.spec
                .template
                .spec
                .domain
                .cpu
                .as_ref()
                .and_then(|c| c.cores)
                .map(|c| c as f64)
        })
        .sum();

    let used_memory_bytes: u64 = vms
        .iter()
        .filter(|vm| {
            vm.status
                .as_ref()
                .and_then(|s| s.printable_status.as_deref())
                .map(|s| s == "Running")
                .unwrap_or(false)
        })
        .filter_map(|vm| {
            vm.spec
                .template
                .spec
                .domain
                .resources
                .requests
                .as_ref()
                .and_then(|r| r.get("memory"))
                .map(|v| parse_k8s_memory(v))
        })
        .sum();

    Ok(Json(ClusterMetrics {
        total_vms,
        running_vms,
        total_cpu_cores: total_cpu,
        used_cpu_cores,
        total_memory_bytes: total_mem,
        used_memory_bytes,
    }))
}

#[cfg(feature = "web")]
async fn get_vm_metrics(
    State(state): State<SharedState>,
    Path(vm): Path<String>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<Option<MetricsResponse>> {
    let s = state.read().await;
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &s.namespace);
    let metrics_ns = if namespace_scope::is_all_namespaces(&scope) {
        s.client()
            .list_vms_for_scope("all")
            .await
            .into_iter()
            .find(|v| v.metadata.name.as_deref() == Some(vm.as_str()))
            .and_then(|v| v.metadata.namespace)
            .unwrap_or_else(|| s.namespace.clone())
    } else {
        scope
    };
    // A Kairon Machine carries its usage in status.resourceUsage (kairon-node samples it).
    let detail = crate::api::vm_backend::VmBackend::for_client(s.client())
        .get(&metrics_ns, &vm)
        .await
        .ok();
    Json(detail.as_ref().and_then(|d| machine_usage(&vm, d)))
}

/// CPU percentage and host memory from a Kairon Machine's `status.resourceUsage`, or None when the node has not
/// reported usage yet. Network counters are not sampled for Machines and stay null.
fn machine_usage(vm: &str, machine: &serde_json::Value) -> Option<MetricsResponse> {
    let usage = machine
        .pointer("/status/resourceUsage")
        .filter(|u| u.is_object())?;
    let host = usage
        .get("memoryBytes")
        .and_then(|v| v.as_u64())
        .filter(|b| *b > 0);
    let size = machine
        .pointer("/info/memory")
        .and_then(|v| v.as_str())
        .map(crate::utils::parse_memory_bytes)
        .filter(|b| *b > 0);
    Some(MetricsResponse {
        vm_name: vm.to_string(),
        cpu_usage_percent: usage.get("cpuPercent").and_then(|v| v.as_f64()),
        memory_usage_percent: None,
        host_memory_bytes: host,
        memory_size_bytes: size,
        disk_read_bytes: usage.get("diskReadBytes").and_then(|v| v.as_u64()),
        disk_write_bytes: usage.get("diskWriteBytes").and_then(|v| v.as_u64()),
        network_rx_bytes: None,
        network_tx_bytes: None,
        timestamp: chrono::Utc::now().to_rfc3339(),
    })
}

#[cfg(feature = "web")]
async fn get_metrics_timeline(
    State(state): State<SharedState>,
    Query(q): Query<TimelineQuery>,
) -> Json<MetricsTimelineResponse> {
    let s = state.read().await;
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &s.namespace);
    let vm_name = q.vm.clone().unwrap_or_default();
    let hours = q.hours.clamp(1, 72);
    let metric = if q.metric.is_empty() {
        "cpu".to_string()
    } else {
        q.metric.clone()
    };

    let ctx = super::feature_context::VmrogueFeatureContext {
        data_source: "prometheus_range_query".to_string(),
        scope: format!("Prometheus range series for VM {vm_name} ({metric}) over {hours}h."),
        limitations: "Needs VEYRON_PROMETHEUS_URL with kairon-node scraped. cpu is the percent of one core averaged since the VM started (not the load at that moment); memory is host memory held for the VM, not guest usage."
            .to_string(),
    };

    let unit = if metric == "memory" {
        "host bytes"
    } else {
        "percent of one core, average since start"
    };
    let result = timeline_points(&scope, &vm_name, &metric, hours).await;
    let (points, unavailable_reason) = match result {
        Ok(points) => (points, None),
        Err(reason) => (Vec::new(), Some(reason)),
    };

    Json(MetricsTimelineResponse {
        veyron_context: ctx,
        namespace: scope,
        vm_name,
        metric,
        unit: unit.to_string(),
        points,
        unavailable_reason,
    })
}

#[cfg(feature = "web")]
async fn timeline_points(
    namespace: &str,
    vm: &str,
    metric: &str,
    hours: u32,
) -> Result<Vec<MetricsTimelinePoint>, String> {
    let query = timeline_query(namespace, vm, metric)?;
    let base = std::env::var("VEYRON_PROMETHEUS_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .ok_or("history needs Prometheus: VEYRON_PROMETHEUS_URL is not set")?;
    let end = chrono::Utc::now().timestamp();
    let start = end - i64::from(hours) * 3600;
    let series = crate::api::prometheus::range_query_series(&base, &query, start, end, 300)
        .await
        .map_err(|e| {
            log::warn!("metrics timeline query failed: {e:#}");
            "the Prometheus query failed".to_string()
        })?;
    let points: Vec<MetricsTimelinePoint> = series
        .into_iter()
        .next()
        .map(|(_, vals)| vals)
        .unwrap_or_default()
        .into_iter()
        .map(|(timestamp, value)| MetricsTimelinePoint { timestamp, value })
        .collect();
    if points.is_empty() {
        return Err(
            "Prometheus has no kairon_machine_resource_usage samples for this Machine".to_string(),
        );
    }
    Ok(points)
}

/// PromQL for one Machine's series of what kairon-node exports.
#[cfg(feature = "web")]
fn timeline_query(namespace: &str, vm: &str, metric: &str) -> Result<String, String> {
    let resource = match metric {
        "cpu" => "cpu_percent",
        "memory" => "memory_bytes",
        other => {
            return Err(format!(
                "Kairon exports no '{other}' series; use cpu or memory"
            ));
        }
    };
    // Names go into a PromQL string, so only Kubernetes name characters are let through.
    let is_name = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    };
    if !is_name(namespace) || !is_name(vm) || namespace_scope::is_all_namespaces(namespace) {
        return Err("choose one namespace and one VM".to_string());
    }
    Ok(format!(
        "kairon_machine_resource_usage{{namespace=\"{namespace}\",machine=\"{vm}\",resource=\"{resource}\"}}"
    ))
}

fn parse_k8s_memory(s: &str) -> u64 {
    crate::utils::parse_memory_bytes(s)
}

#[cfg(test)]
mod machine_usage_tests {
    use super::machine_usage;

    #[test]
    fn usage_reports_cpu_and_host_memory() {
        let m = serde_json::json!({
            "info": {"memory": "2Gi"},
            "status": {"resourceUsage": {"cpuPercent": 12.5, "memoryBytes": 1073741824u64, "diskReadBytes": 5, "diskWriteBytes": 7}}
        });
        let u = machine_usage("vm", &m).expect("usage");
        assert_eq!(u.cpu_usage_percent, Some(12.5));
        assert_eq!(u.host_memory_bytes, Some(1 << 30));
        assert_eq!(u.memory_size_bytes, Some(2 << 30));
        assert_eq!(u.disk_write_bytes, Some(7));
        assert_eq!(u.network_rx_bytes, None);
    }

    /// A fresh idle 1 GiB VM whose cgroup held 1664 MB (guest pages, overhead, page cache) used to read "100%".
    #[test]
    fn host_footprint_above_guest_size_is_not_a_guest_percentage() {
        let m = serde_json::json!({
            "info": {"memory": "1Gi"},
            "status": {"resourceUsage": {"memoryBytes": 1664u64 << 20}}
        });
        let u = machine_usage("vm", &m).expect("usage");
        assert_eq!(u.cpu_usage_percent, None);
        assert_eq!(u.memory_usage_percent, None);
        assert_eq!(u.host_memory_bytes, Some(1664 << 20));
        assert!(u.host_memory_bytes > u.memory_size_bytes);
        let json = serde_json::to_value(&u).expect("json");
        assert!(json["memory_usage_percent"].is_null());
    }

    #[cfg(feature = "web")]
    #[test]
    fn timeline_queries_what_kairon_exports() {
        let q = super::timeline_query("ns", "vm", "memory").expect("query");
        assert_eq!(
            q,
            r#"kairon_machine_resource_usage{namespace="ns",machine="vm",resource="memory_bytes"}"#
        );
        assert!(super::timeline_query("ns", "vm", "network").is_err());
        assert!(super::timeline_query("all", "vm", "cpu").is_err());
        assert!(super::timeline_query("ns", "x\"} or up{", "cpu").is_err());
    }

    #[test]
    fn no_report_is_none() {
        assert!(machine_usage("vm", &serde_json::json!({"info": {"memory": "2Gi"}})).is_none());
    }
}
