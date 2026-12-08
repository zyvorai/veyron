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

use super::feature_context::VmrogueFeatureContext;

/// Performance profile. A null field is not measured; `unavailable_reason` says why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceProfile {
    pub name: String,
    pub vm_name: String,
    /// Percent of the VM's vCPUs, averaged since the VM started.
    pub cpu_average_percent: Option<f64>,
    /// Host memory held for the VM; not guest usage.
    pub host_memory_bytes: Option<u64>,
    pub disk_read_bytes_total: Option<u64>,
    pub disk_write_bytes_total: Option<u64>,
    /// Percentiles, IOPS and latency are null: Kairon exports nothing they can be computed from.
    pub cpu_p50: Option<f64>,
    pub cpu_p95: Option<f64>,
    pub cpu_p99: Option<f64>,
    pub memory_p50: Option<f64>,
    pub memory_p95: Option<f64>,
    pub memory_p99: Option<f64>,
    pub iops_read: Option<u64>,
    pub iops_write: Option<u64>,
    pub latency_avg_ms: Option<f64>,
    pub unavailable_reason: String,
    pub collected_at: String,
}

fn profile(
    vm_name: &str,
    metrics: &crate::monitoring::metrics::VMMetrics,
    collected_at: &str,
) -> PerformanceProfile {
    PerformanceProfile {
        name: format!("profile-{vm_name}"),
        vm_name: vm_name.to_string(),
        cpu_average_percent: metrics.cpu.usage_percent,
        host_memory_bytes: metrics.memory.host_bytes,
        disk_read_bytes_total: metrics.disk.read_bytes_total,
        disk_write_bytes_total: metrics.disk.write_bytes_total,
        cpu_p50: None,
        cpu_p95: None,
        cpu_p99: None,
        memory_p50: None,
        memory_p95: None,
        memory_p99: None,
        iops_read: None,
        iops_write: None,
        latency_avg_ms: None,
        unavailable_reason: metrics.unavailable.clone().unwrap_or_else(|| {
            "Kairon reports a CPU average since start, host memory and disk byte totals only: no percentiles, guest memory use, IOPS or latency".to_string()
        }),
        collected_at: collected_at.to_string(),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PerformanceQuery {
    pub namespace: Option<String>,
}

/// One stack frame in a flamegraph
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlameFrame {
    pub name: String,
    pub value: u64,
    pub color: String,
    pub children: Vec<FlameFrame>,
}

/// Flamegraph data for a single VM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlameGraph {
    pub vm_name: String,
    pub collected_at: String,
    pub total_cpu_percent: f64,
    pub frames: Vec<FlameFrame>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceProfilesResponse {
    pub veyron_context: VmrogueFeatureContext,
    pub profiles: Vec<PerformanceProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlameGraphListResponse {
    pub veyron_context: VmrogueFeatureContext,
    pub flamegraphs: Vec<FlameGraph>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/performance/profiles", get(list_performance_profiles))
        .route("/performance/flamegraph", get(get_flamegraph))
        .with_state(state)
}

/// Collect basic performance profiles from live VM metrics.
#[cfg(feature = "web")]
async fn list_performance_profiles(
    State(state): State<SharedState>,
    Query(query): Query<PerformanceQuery>,
) -> Result<Json<PerformanceProfilesResponse>, (axum::http::StatusCode, Json<serde_json::Value>)> {
    let s = state.read().await;
    let namespace = query.namespace.unwrap_or_else(|| s.namespace.clone());
    let vms = crate::api::vm_backend::list_vm_objects(s.client(), &namespace)
        .await
        .map_err(crate::api::handlers::kube_list_error("VMs"))?;
    let now = chrono::Utc::now().to_rfc3339();

    let mut profiles = Vec::new();

    for vm in &vms {
        let vm_name = vm.metadata.name.as_deref().unwrap_or("unknown");
        let vm_ns = vm
            .metadata
            .namespace
            .clone()
            .unwrap_or_else(|| namespace.clone());
        let collector = crate::monitoring::metrics::MetricsCollector::new(vm_ns);
        if let Ok(metrics) = collector.collect(vm_name).await {
            profiles.push(profile(vm_name, &metrics, &now));
        }
    }

    Ok(Json(PerformanceProfilesResponse {
        veyron_context: VmrogueFeatureContext::performance_profiles(),
        profiles,
    }))
}

/// No CPU profiler runs for Machines, so there are no stacks to show.
#[cfg(feature = "web")]
async fn get_flamegraph() -> Json<FlameGraphListResponse> {
    Json(FlameGraphListResponse {
        veyron_context: VmrogueFeatureContext::performance_flamegraph(),
        flamegraphs: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitoring::metrics::VMMetrics;

    #[test]
    fn percentiles_and_latency_are_never_derived_from_one_sample() {
        let mut m = VMMetrics::new();
        m.cpu.usage_percent = Some(40.0);
        let p = profile("vm", &m, "now");
        assert_eq!(p.cpu_average_percent, Some(40.0));
        let json = serde_json::to_value(&p).expect("json");
        for field in [
            "cpu_p50",
            "cpu_p95",
            "cpu_p99",
            "memory_p95",
            "latency_avg_ms",
            "iops_read",
        ] {
            assert!(json[field].is_null(), "{field}");
        }
    }
}
