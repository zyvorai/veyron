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

#[cfg(feature = "web")]
use super::namespace_scope::{self, DashboardNamespaceQuery};

use super::feature_context::VmrogueFeatureContext;

/// Cost entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostEntry {
    pub vm_name: String,
    pub namespace: String,
    pub cpu_cost: f64,
    pub memory_cost: f64,
    pub storage_cost: f64,
    pub network_cost: f64,
    pub total_cost: f64,
    pub currency: String,
    pub period: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostsListResponse {
    pub veyron_context: VmrogueFeatureContext,
    pub costs: Vec<CostEntry>,
}

/// Cost summary
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostSummary {
    pub veyron_context: VmrogueFeatureContext,
    pub total_cost: f64,
    pub currency: String,
    pub period: String,
    pub by_namespace: std::collections::HashMap<String, f64>,
    pub by_resource_type: std::collections::HashMap<String, f64>,
    /// How these numbers are produced (not cloud billing).
    pub pricing_model: String,
    pub disclaimer: String,
}

/// Cost forecast
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostForecast {
    pub veyron_context: VmrogueFeatureContext,
    pub current_monthly: f64,
    pub projected_monthly: f64,
    pub trend: String,
    pub currency: String,
}

/// Budget entry for cost anomaly detection & budget alerts
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Budget {
    pub name: String,
    pub namespace: String,
    pub monthly_limit: f64,
    pub current_spend: f64,
    pub alert_threshold_percent: f64,
    pub status: String,
}

/// Request body for creating a budget
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateBudgetRequest {
    pub name: String,
    pub namespace: String,
    pub monthly_limit: f64,
    pub alert_threshold_percent: Option<f64>,
}

const CPU_RATE: f64 = 0.048;
const MEMORY_RATE: f64 = 0.006;
const STORAGE_RATE: f64 = 0.0001;
/// Flat network egress cost per VM per month (GiB assumed egress × $/GiB)
const NETWORK_RATE_PER_VM: f64 = 0.50;
const HOURS_PER_MONTH: f64 = 730.0;

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/costs", get(list_costs))
        .route("/costs/summary", get(get_cost_summary))
        .route("/costs/forecast", get(get_cost_forecast))
        .route("/costs/budgets", get(list_budgets).post(create_budget))
        .route("/costs/budgets/:name", axum::routing::delete(delete_budget))
        .with_state(state)
}

#[cfg(feature = "web")]
async fn compute_cost_entries(
    state: &SharedState,
    scope: &str,
) -> (Vec<CostEntry>, VmrogueFeatureContext) {
    let s = state.read().await;

    // Kairon: workloads are `Machine`s, not KubeVirt VirtualMachines, so price those.
    #[cfg(feature = "kairon")]
    if crate::api::vm_backend::is_kairon() {
        let machines = list_machines_for_cost(s.client(), scope).await;
        return (
            cost_entries_from_machines(&machines.0, &machines.1),
            VmrogueFeatureContext::costs_list(),
        );
    }

    let vms = s.client().list_vms_for_scope(scope).await;
    let client = s.client().client();

    if crate::api::integrations::cost_backend() == "opencost" {
        match crate::api::opencost::vm_costs_from_opencost(&client, &vms).await {
            Ok(oc) if oc.iter().any(|(_, _, c)| *c > 0.0) => {
                let costs: Vec<CostEntry> = oc
                    .into_iter()
                    .map(|(namespace, vm_name, total_cost)| CostEntry {
                        vm_name,
                        namespace,
                        cpu_cost: 0.0,
                        memory_cost: 0.0,
                        storage_cost: 0.0,
                        network_cost: 0.0,
                        total_cost: round2(total_cost),
                        currency: "USD".to_string(),
                        period: "monthly".to_string(),
                    })
                    .collect();
                return (costs, VmrogueFeatureContext::costs_opencost());
            }
            Ok(_) | Err(_) => {
                log::warn!("OpenCost unavailable; falling back to static rates");
            }
        }
    }

    (
        cost_entries_from_vms(&vms),
        VmrogueFeatureContext::costs_list(),
    )
}

/// Machines in scope plus the custom instance types needed to size those that name one.
#[cfg(all(feature = "web", feature = "kairon"))]
async fn list_machines_for_cost(
    c: &crate::kube::KubeClient,
    scope: &str,
) -> (
    Vec<crate::kairon::Machine>,
    Vec<crate::kairon::MachineInstanceType>,
) {
    use kube::Api;
    use kube::api::ListParams;
    let lp = ListParams::default();
    let machines = if scope == "all" {
        Api::<crate::kairon::Machine>::all(c.client())
            .list(&lp)
            .await
    } else {
        Api::<crate::kairon::Machine>::namespaced(c.client(), scope)
            .list(&lp)
            .await
    }
    .map(|l| l.items)
    .unwrap_or_default();
    let types = Api::<crate::kairon::MachineInstanceType>::all(c.client())
        .list(&lp)
        .await
        .map(|l| l.items)
        .unwrap_or_default();
    (machines, types)
}

/// vCPU count and memory (GiB) a Machine is priced on: its resolved `spec.resources`, else the
/// instance type it names (a namespace's custom type first, then a built-in size). `None` when
/// neither is known yet, so the Machine is not priced rather than priced at a made-up size.
#[cfg(feature = "kairon")]
pub(crate) fn machine_size(
    m: &crate::kairon::Machine,
    types: &[crate::kairon::MachineInstanceType],
) -> Option<(f64, f64)> {
    let from = |r: &crate::kairon::MachineResources| {
        (!r.cpu.trim().is_empty() && !r.memory.trim().is_empty()).then(|| {
            (
                f64::from(crate::kairon::parse_cpu(&r.cpu).max(1)),
                parse_memory_gib(r.memory.trim()),
            )
        })
    };
    if let Some(sz) = from(&m.spec.resources) {
        return Some(sz);
    }
    let it = m.spec.instance_type_name.as_deref()?;
    let ns = m.namespace();
    if let Some(t) = types
        .iter()
        .find(|t| {
            t.metadata.name.as_deref() == Some(it) && t.metadata.namespace.as_deref() == Some(ns)
        })
        .or_else(|| {
            types
                .iter()
                .find(|t| t.metadata.name.as_deref() == Some(it))
        })
    {
        if let Some(sz) = from(&t.spec.resources) {
            return Some(sz);
        }
    }
    crate::kairon::instance_types::builtin(it)
        .map(|b| (f64::from(b.cpus), parse_memory_gib(b.memory)))
}

/// Price Kairon Machines from their resolved size with the same rate table as KubeVirt VMs.
#[cfg(feature = "kairon")]
pub(crate) fn cost_entries_from_machines(
    machines: &[crate::kairon::Machine],
    types: &[crate::kairon::MachineInstanceType],
) -> Vec<CostEntry> {
    machines
        .iter()
        .filter_map(|m| {
            let (cpu_cores, memory_gib) = machine_size(m, types)?;
            let cpu_cost = cpu_cores * CPU_RATE * HOURS_PER_MONTH;
            let memory_cost = memory_gib * MEMORY_RATE * HOURS_PER_MONTH;
            let storage_cost = 20.0 * STORAGE_RATE * HOURS_PER_MONTH;
            let network_cost = NETWORK_RATE_PER_VM;
            Some(CostEntry {
                vm_name: m.name().to_string(),
                namespace: m.namespace().to_string(),
                cpu_cost: round2(cpu_cost),
                memory_cost: round2(memory_cost),
                storage_cost: round2(storage_cost),
                network_cost: round2(network_cost),
                total_cost: round2(cpu_cost + memory_cost + storage_cost + network_cost),
                currency: "USD".to_string(),
                period: "monthly".to_string(),
            })
        })
        .collect()
}

#[cfg(feature = "web")]
fn cost_entries_from_vms(vms: &[crate::kube::types::VirtualMachine]) -> Vec<CostEntry> {
    vms.iter()
        .map(|vm| {
            let meta = &vm.metadata;
            let name = meta.name.clone().unwrap_or_default();
            let namespace = meta.namespace.clone().unwrap_or_default();

            let cpu_cores = vm
                .spec
                .template
                .spec
                .domain
                .cpu
                .as_ref()
                .map(|c| c.cores.unwrap_or(1) as f64)
                .unwrap_or(1.0);

            let memory_str = vm
                .spec
                .template
                .spec
                .domain
                .resources
                .requests
                .as_ref()
                .and_then(|r| r.get("memory"))
                .map(|v| v.as_str())
                .unwrap_or("0");

            let memory_gib = parse_memory_gib(memory_str);

            let cpu_cost = cpu_cores * CPU_RATE * HOURS_PER_MONTH;
            let memory_cost = memory_gib * MEMORY_RATE * HOURS_PER_MONTH;
            let total_disk_gib: f64 = vm
                .spec
                .template
                .spec
                .domain
                .resources
                .requests
                .as_ref()
                .and_then(|r| r.get("storage"))
                .map(|v| parse_memory_gib(v.as_str()))
                .unwrap_or(20.0);
            let storage_cost = total_disk_gib * STORAGE_RATE * HOURS_PER_MONTH;
            let network_cost = NETWORK_RATE_PER_VM;
            let total_cost = cpu_cost + memory_cost + storage_cost + network_cost;

            CostEntry {
                vm_name: name,
                namespace,
                cpu_cost: round2(cpu_cost),
                memory_cost: round2(memory_cost),
                storage_cost: round2(storage_cost),
                network_cost: round2(network_cost),
                total_cost: round2(total_cost),
                currency: "USD".to_string(),
                period: "monthly".to_string(),
            }
        })
        .collect()
}

#[cfg(feature = "web")]
async fn list_costs(State(state): State<SharedState>) -> Json<CostsListResponse> {
    let (costs, ctx) = compute_cost_entries(&state, "all").await;
    Json(CostsListResponse {
        veyron_context: ctx,
        costs,
    })
}

#[cfg(feature = "web")]
async fn get_cost_summary(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<CostSummary> {
    let scope = {
        let s = state.read().await;
        namespace_scope::resolve_opt(q.namespace.clone(), &s.namespace)
    };
    let (costs, ctx) = compute_cost_entries(&state, &scope).await;

    let total: f64 = costs.iter().map(|c| c.total_cost).sum();
    let mut by_namespace: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    let mut cpu_total = 0.0;
    let mut mem_total = 0.0;
    let mut storage_total = 0.0;
    let mut network_total = 0.0;

    for c in &costs {
        *by_namespace.entry(c.namespace.clone()).or_default() += c.total_cost;
        cpu_total += c.cpu_cost;
        mem_total += c.memory_cost;
        storage_total += c.storage_cost;
        network_total += c.network_cost;
    }

    let mut by_resource_type = std::collections::HashMap::new();
    by_resource_type.insert("cpu".to_string(), round2(cpu_total));
    by_resource_type.insert("memory".to_string(), round2(mem_total));
    by_resource_type.insert("storage".to_string(), round2(storage_total));
    by_resource_type.insert("network".to_string(), round2(network_total));

    let is_opencost = ctx.data_source.contains("opencost");
    let disclaimer = ctx.limitations.clone();
    Json(CostSummary {
        veyron_context: ctx,
        total_cost: round2(total),
        currency: "USD".to_string(),
        period: "monthly".to_string(),
        by_namespace,
        by_resource_type,
        pricing_model: if is_opencost {
            "opencost_allocation".to_string()
        } else {
            "static_reference_rates".to_string()
        },
        disclaimer,
    })
}

#[cfg(feature = "web")]
async fn get_cost_forecast(State(state): State<SharedState>) -> Json<CostForecast> {
    let (costs, ctx) = compute_cost_entries(&state, "all").await;
    let current: f64 = costs.iter().map(|c| c.total_cost).sum();

    Json(CostForecast {
        veyron_context: ctx,
        current_monthly: round2(current),
        projected_monthly: round2(current * 1.05),
        trend: if current > 0.0 { "growing" } else { "stable" }.to_string(),
        currency: "USD".to_string(),
    })
}

#[cfg(feature = "web")]
async fn list_budgets(
    State(state): State<SharedState>,
) -> Result<Json<Vec<Budget>>, (axum::http::StatusCode, Json<serde_json::Value>)> {
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, ListParams};

    let s = state.read().await;
    let client = s.client().client();

    // List ConfigMaps with label veyron.io/type=budget in veyron-system namespace
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), "veyron-system");
    let lp = ListParams::default().labels("veyron.io/type=budget");
    let cm_list = cms
        .list(&lp)
        .await
        .map_err(crate::api::handlers::kube_list_error("budgets"))?;

    // Current spend is derived from KubeVirt VirtualMachines. `list_vms_for_scope` degrades to an
    // empty list when that CRD is absent (Kairon backend), like the sibling cost endpoints, instead
    // of failing the whole budgets listing with a 500.
    let vms = s.client().list_vms_for_scope("all").await;

    // Build namespace -> total cost mapping
    let mut namespace_costs: std::collections::HashMap<String, f64> =
        std::collections::HashMap::new();
    #[cfg(feature = "kairon")]
    if crate::api::vm_backend::is_kairon() {
        let (machines, types) = list_machines_for_cost(s.client(), "all").await;
        for e in cost_entries_from_machines(&machines, &types) {
            *namespace_costs.entry(e.namespace).or_default() += e.total_cost;
        }
    }
    for vm in &vms {
        let ns = vm
            .metadata
            .namespace
            .clone()
            .unwrap_or_else(|| "default".to_string());
        let cpu_cores = vm
            .spec
            .template
            .spec
            .domain
            .cpu
            .as_ref()
            .map(|c| c.cores.unwrap_or(1) as f64)
            .unwrap_or(1.0);
        let memory_str = vm
            .spec
            .template
            .spec
            .domain
            .resources
            .requests
            .as_ref()
            .and_then(|r| r.get("memory"))
            .map(|v| v.as_str())
            .unwrap_or("0");
        let memory_gib = parse_memory_gib(memory_str);
        let cpu_cost = cpu_cores * CPU_RATE * HOURS_PER_MONTH;
        let memory_cost = memory_gib * MEMORY_RATE * HOURS_PER_MONTH;
        let storage_cost = 20.0 * STORAGE_RATE * HOURS_PER_MONTH;
        let total = cpu_cost + memory_cost + storage_cost;
        *namespace_costs.entry(ns).or_default() += total;
    }

    let budgets: Vec<Budget> = cm_list
        .items
        .iter()
        .filter_map(|cm| {
            let data = cm.data.as_ref()?;
            let name = data.get("name")?.clone();
            let namespace = data.get("namespace")?.clone();
            let monthly_limit: f64 = data.get("monthly_limit")?.parse().ok()?;
            let alert_threshold_percent: f64 = data
                .get("alert_threshold_percent")
                .and_then(|v| v.parse().ok())
                .unwrap_or(80.0);

            let current_spend = namespace_costs.get(&namespace).copied().unwrap_or(0.0);
            let utilization = if monthly_limit > 0.0 {
                (current_spend / monthly_limit) * 100.0
            } else {
                0.0
            };

            let status = if utilization >= 100.0 {
                "exceeded".to_string()
            } else if utilization >= alert_threshold_percent {
                "warning".to_string()
            } else {
                "healthy".to_string()
            };

            Some(Budget {
                name,
                namespace,
                monthly_limit: round2(monthly_limit),
                current_spend: round2(current_spend),
                alert_threshold_percent,
                status,
            })
        })
        .collect();

    Ok(Json(budgets))
}

#[cfg(feature = "web")]
async fn create_budget(
    State(state): State<SharedState>,
    Json(req): Json<CreateBudgetRequest>,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, PostParams};
    use std::collections::BTreeMap;

    let s = state.read().await;
    let client = s.client().client();

    let alert_threshold = req.alert_threshold_percent.unwrap_or(80.0);

    // Ensure veyron-system namespace exists
    {
        use k8s_openapi::api::core::v1::Namespace;
        let ns_api: kube::Api<Namespace> = kube::Api::all(client.clone());
        if ns_api.get("veyron-system").await.is_err() {
            let ns = Namespace {
                metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
                    name: Some("veyron-system".to_string()),
                    ..Default::default()
                },
                ..Default::default()
            };
            let _ = ns_api.create(&kube::api::PostParams::default(), &ns).await;
        }
    }

    // Build ConfigMap data
    let mut data = BTreeMap::new();
    data.insert("name".to_string(), req.name.clone());
    data.insert("namespace".to_string(), req.namespace.clone());
    data.insert("monthly_limit".to_string(), req.monthly_limit.to_string());
    data.insert(
        "alert_threshold_percent".to_string(),
        alert_threshold.to_string(),
    );

    // Build labels
    let mut labels = BTreeMap::new();
    labels.insert("veyron.io/type".to_string(), "budget".to_string());
    labels.insert("veyron.io/budget-name".to_string(), req.name.clone());
    labels.insert(
        "veyron.io/budget-namespace".to_string(),
        req.namespace.clone(),
    );

    let cm_name = format!("veyron-budget-{}", req.name);

    let cm = ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(cm_name.clone()),
            namespace: Some("veyron-system".to_string()),
            labels: Some(labels),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };

    let cms: Api<ConfigMap> = Api::namespaced(client, "veyron-system");
    match cms.create(&PostParams::default(), &cm).await {
        Ok(_) => (
            axum::http::StatusCode::CREATED,
            Json(serde_json::json!({
                "status": "created",
                "name": req.name,
                "namespace": req.namespace,
                "monthly_limit": req.monthly_limit,
                "alert_threshold_percent": alert_threshold,
            })),
        ),
        Err(e) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "BUDGET_CREATE_FAILED",
                "message": format!("Failed to create budget ConfigMap: {}", e),
            })),
        ),
    }
}

#[cfg(feature = "web")]
async fn delete_budget(
    State(state): State<SharedState>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, DeleteParams};

    let s = state.read().await;
    let client = s.client().client();
    let cms: Api<ConfigMap> = Api::namespaced(client, "veyron-system");
    let cm_name = format!("veyron-budget-{}", name);

    match cms.delete(&cm_name, &DeleteParams::default()).await {
        Ok(_) => (
            axum::http::StatusCode::OK,
            Json(serde_json::json!({"status": "deleted", "name": name})),
        ),
        Err(e) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "BUDGET_DELETE_FAILED",
                "message": format!("Failed to delete budget: {}", e),
            })),
        ),
    }
}

fn parse_memory_gib(s: &str) -> f64 {
    crate::utils::parse_memory_gib(s)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(all(test, feature = "kairon"))]
mod tests {
    use super::*;
    use crate::kairon::{
        Machine, MachineInstanceType, MachineInstanceTypeSpec, MachineResources, MachineSpec,
    };

    fn machine(name: &str, ns: &str, res: MachineResources, it: Option<&str>) -> Machine {
        let mut m = Machine::new(
            name,
            MachineSpec {
                resources: res,
                instance_type_name: it.map(str::to_string),
                ..Default::default()
            },
        );
        m.metadata.namespace = Some(ns.to_string());
        m
    }

    fn res(cpu: &str, mem: &str) -> MachineResources {
        MachineResources {
            cpu: cpu.into(),
            memory: mem.into(),
            ..Default::default()
        }
    }

    #[test]
    fn machines_are_priced_from_resolved_resources() {
        let ms = vec![machine("a", "default", res("2", "4Gi"), Some("u1.medium"))];
        let e = cost_entries_from_machines(&ms, &[]);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].vm_name, "a");
        assert_eq!(e[0].namespace, "default");
        assert_eq!(e[0].cpu_cost, round2(2.0 * CPU_RATE * HOURS_PER_MONTH));
        assert_eq!(
            e[0].memory_cost,
            round2(4.0 * MEMORY_RATE * HOURS_PER_MONTH)
        );
        assert!(e[0].total_cost > 0.0);
    }

    #[test]
    fn instance_type_prices_machines_without_resolved_resources() {
        let mut custom = MachineInstanceType::new(
            "custom.one",
            MachineInstanceTypeSpec {
                resources: res("3", "6Gi"),
            },
        );
        custom.metadata.namespace = Some("team".into());
        let ms = vec![
            machine("b", "team", MachineResources::default(), Some("custom.one")),
            machine("c", "team", MachineResources::default(), Some("m1.xlarge")),
        ];
        let e = cost_entries_from_machines(&ms, &[custom]);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].cpu_cost, round2(3.0 * CPU_RATE * HOURS_PER_MONTH));
        assert_eq!(e[1].cpu_cost, round2(4.0 * CPU_RATE * HOURS_PER_MONTH));
        assert_eq!(
            e[1].memory_cost,
            round2(32.0 * MEMORY_RATE * HOURS_PER_MONTH)
        );
    }

    #[test]
    fn unresolved_machines_are_not_counted_as_priced() {
        let ms = vec![
            machine("d", "default", MachineResources::default(), None),
            machine(
                "e",
                "default",
                MachineResources::default(),
                Some("nope.type"),
            ),
            machine("f", "default", res("1", "1Gi"), None),
        ];
        let e = cost_entries_from_machines(&ms, &[]);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].vm_name, "f");
    }
}
