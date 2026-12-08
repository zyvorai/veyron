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

/// One capacity figure. Only `current_value` is measured: Veyron records no history, so the
/// prediction fields are null.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForecastPrediction {
    pub metric: String,
    pub current_value: f64,
    pub predicted_value: Option<f64>,
    pub confidence: Option<f64>,
    pub prediction_window: Option<String>,
    pub trend: Option<String>,
    pub alert_threshold: Option<f64>,
    pub estimated_breach: Option<String>,
    pub unavailable_reason: String,
}

const NO_HISTORY: &str = "no history is recorded, so nothing can be projected";

fn current_only(metric: &str, current_value: f64) -> ForecastPrediction {
    ForecastPrediction {
        metric: metric.to_string(),
        current_value: (current_value * 10.0).round() / 10.0,
        predicted_value: None,
        confidence: None,
        prediction_window: None,
        trend: None,
        alert_threshold: None,
        estimated_breach: None,
        unavailable_reason: NO_HISTORY.to_string(),
    }
}

/// The figures that can be read off the cluster right now.
fn current_figures(
    total_vms: usize,
    running_vms: usize,
    nodes: usize,
    vm_vcpus: u64,
    node_cpus: f64,
) -> Vec<ForecastPrediction> {
    let mut out = vec![current_only("vm_count", total_vms as f64)];
    if nodes > 0 {
        out.push(current_only(
            "vm_density_per_node",
            running_vms as f64 / nodes as f64,
        ));
    }
    if total_vms > 0 {
        out.push(current_only(
            "running_vm_ratio",
            running_vms as f64 / total_vms as f64 * 100.0,
        ));
    }
    if node_cpus > 0.0 {
        out.push(current_only(
            "cpu_allocation_percent",
            vm_vcpus as f64 / node_cpus * 100.0,
        ));
    }
    out
}

#[derive(Debug, Clone, Deserialize)]
pub struct ForecastQuery {
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForecastPredictionsResponse {
    pub veyron_context: VmrogueFeatureContext,
    pub predictions: Vec<ForecastPrediction>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/forecasting/predictions", get(list_predictions))
        .with_state(state)
}

/// Current capacity figures. No forecast is made; see [`ForecastPrediction`].
#[cfg(feature = "web")]
async fn list_predictions(
    State(state): State<SharedState>,
    Query(query): Query<ForecastQuery>,
) -> Result<Json<ForecastPredictionsResponse>, (axum::http::StatusCode, Json<serde_json::Value>)> {
    let s = state.read().await;
    let namespace = query.namespace.unwrap_or_else(|| s.namespace.clone());
    let vms = crate::api::vm_backend::list_vm_objects(s.client(), &namespace)
        .await
        .map_err(crate::api::handlers::kube_list_error("VMs"))?;
    let nodes = s
        .client()
        .list_nodes()
        .await
        .map_err(crate::api::handlers::kube_list_error("nodes"))?;

    let running_vms = vms
        .iter()
        .filter(|vm| vm.spec.running.unwrap_or(false))
        .count();
    let node_cpus: f64 = nodes
        .iter()
        .filter_map(|n| {
            n.status
                .as_ref()
                .and_then(|s| s.capacity.as_ref())
                .and_then(|c| c.get("cpu"))
                .and_then(|v| v.0.parse::<f64>().ok())
        })
        .sum();
    let vm_vcpus: u64 = vms
        .iter()
        .filter_map(|vm| vm.spec.template.spec.domain.cpu.as_ref()?.cores)
        .map(u64::from)
        .sum();

    Ok(Json(ForecastPredictionsResponse {
        veyron_context: VmrogueFeatureContext::forecasting_predictions(),
        predictions: current_figures(vms.len(), running_vms, nodes.len(), vm_vcpus, node_cpus),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_projected_without_history() {
        // 9 of 10 running on one node: this used to claim growth, confidence and a breach date.
        let figures = current_figures(10, 9, 1, 18, 20.0);
        assert_eq!(figures.len(), 4);
        for f in &figures {
            assert_eq!(f.predicted_value, None);
            assert_eq!(f.confidence, None);
            assert_eq!(f.trend, None);
            assert_eq!(f.estimated_breach, None);
            assert_eq!(f.unavailable_reason, NO_HISTORY);
        }
        assert_eq!(figures[2].current_value, 90.0);
        assert_eq!(figures[3].current_value, 90.0);
    }

    #[test]
    fn unknown_denominators_drop_the_row() {
        assert_eq!(current_figures(0, 0, 0, 0, 0.0).len(), 1);
    }
}
