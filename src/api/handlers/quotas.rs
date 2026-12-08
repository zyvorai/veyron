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

/// Quota response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaResponse {
    pub name: String,
    pub namespace: String,
    pub cpu_limit: String,
    pub cpu_used: String,
    pub memory_limit: String,
    pub memory_used: String,
    pub vm_limit: Option<u32>,
    pub vm_count: u32,
    /// Every limit of the ResourceQuota, as written.
    #[serde(default)]
    pub hard: std::collections::BTreeMap<String, String>,
    /// Effective usage: Kubernetes' figure, raised to the Machines' total on Kairon
    /// (Machines are not pods, so Kubernetes reports their cpu/memory as zero).
    #[serde(default)]
    pub used: std::collections::BTreeMap<String, String>,
    /// The namespace is a Veyron tenant, so VM admission also enforces cpu/memory/GPU.
    #[serde(default)]
    pub tenant_managed: bool,
    /// Where cpu/memory usage comes from.
    #[serde(default)]
    pub usage_source: String,
    /// `ResourceQuota` (editable here) or Kairon's `MachineQuota` (shown only).
    #[serde(default)]
    pub source: String,
    /// What actually stops a Machine from exceeding these limits.
    #[serde(default)]
    pub enforcement: String,
}

/// Machines are not pods: Kubernetes enforces only the object count of a ResourceQuota on them. CPU and memory
/// are checked by Veyron's tenant admission, which runs on creates, clones, resizes, hot-plugs and YAML edits made
/// through Veyron. Other writers (kubectl, the Kairon dashboard, controllers) are not checked.
pub fn enforcement_of(
    hard: &std::collections::BTreeMap<String, String>,
    tenant: bool,
) -> &'static str {
    let count = hard.contains_key("count/machines.kairon.zyvor.dev");
    match (tenant, count) {
        (true, true) => {
            "VM count by Kubernetes; CPU and memory only on creates, clones and resizes through Veyron"
        }
        (true, false) => "CPU and memory only on creates, clones and resizes through Veyron",
        (false, true) => "VM count only; CPU and memory are not enforced on VMs",
        (false, false) => "Not enforced on VMs",
    }
}

/// A Kairon `MachineQuota`, which kairon-controller applies to every client when it schedules a Machine.
#[cfg(feature = "web")]
fn machine_quota_row(q: &crate::kairon::MachineQuota) -> QuotaResponse {
    let text = |v: Option<&serde_json::Value>| match v {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let spec = |k: &str| text(q.spec.fields.get(k));
    let used = |k: &str| text(q.status.as_ref().and_then(|s| s.extra.get(k)));
    let or_zero = |v: String| if v.is_empty() { "0".to_string() } else { v };
    QuotaResponse {
        name: q.metadata.name.clone().unwrap_or_default(),
        namespace: q.metadata.namespace.clone().unwrap_or_default(),
        cpu_limit: spec("maxTotalCpu"),
        cpu_used: or_zero(used("usedTotalCpuCores")),
        memory_limit: spec("maxTotalMemory"),
        memory_used: format!("{}Mi", or_zero(used("usedTotalMemoryMiB"))),
        vm_limit: spec("maxMachines").parse().ok(),
        vm_count: used("usedMachines").parse().unwrap_or(0),
        hard: Default::default(),
        used: Default::default(),
        tenant_managed: false,
        usage_source: "kairon".to_string(),
        source: "MachineQuota".to_string(),
        enforcement: "Kairon, when it schedules a Machine (any client)".to_string(),
    }
}

pub fn vm_limit_of(hard: &std::collections::BTreeMap<String, String>) -> Option<u32> {
    [
        "count/machines.kairon.zyvor.dev",
        "count/virtualmachines.kubevirt.io",
        "count/vms.kubevirt.io",
        "count/virtualmachineinstances.kubevirt.io",
    ]
    .iter()
    .find_map(|k| hard.get(*k))
    .and_then(|v| v.parse::<u32>().ok())
}

/// One VM count per namespace: the Machine/VM-derived count in the effective `used` map (the figure
/// the Quota tab bars show) and the separately listed objects can disagree when the synthesized
/// listing drops items; the larger is the real one.
pub fn vm_count_of(used: &std::collections::BTreeMap<String, String>, listed: u32) -> u32 {
    let counted = [
        "count/machines.kairon.zyvor.dev",
        "count/virtualmachines.kubevirt.io",
        "count/vms.kubevirt.io",
        "count/virtualmachineinstances.kubevirt.io",
    ]
    .iter()
    .find_map(|k| used.get(*k))
    .and_then(|v| v.parse::<u32>().ok())
    .unwrap_or(0);
    counted.max(listed)
}

pub fn first_of(m: &std::collections::BTreeMap<String, String>, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| m.get(*k))
        .cloned()
        .unwrap_or_default()
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuotaQuery {
    pub namespace: Option<String>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/quotas", get(list_quotas))
        .with_state(state)
}

#[cfg(feature = "web")]
async fn list_quotas(
    State(state): State<SharedState>,
    Query(query): Query<QuotaQuery>,
) -> Json<Vec<QuotaResponse>> {
    use k8s_openapi::api::core::v1::{Namespace, ResourceQuota};
    use std::collections::BTreeMap;

    let s = state.read().await;
    let client = s.client().client();
    let api: kube::api::Api<ResourceQuota> = match query.namespace.as_deref() {
        Some("all") => kube::api::Api::all(client.clone()),
        Some(ns) => kube::api::Api::namespaced(client.clone(), ns),
        None => kube::api::Api::namespaced(client.clone(), &s.namespace),
    };
    let quotas = match api.list(&kube::api::ListParams::default()).await {
        Ok(list) => list.items,
        Err(_) => Vec::new(),
    };
    let machine_quotas: kube::api::Api<crate::kairon::MachineQuota> =
        match query.namespace.as_deref() {
            Some("all") => kube::api::Api::all(client.clone()),
            Some(ns) => kube::api::Api::namespaced(client.clone(), ns),
            None => kube::api::Api::namespaced(client.clone(), &s.namespace),
        };
    let machine_quotas = machine_quotas
        .list(&kube::api::ListParams::default())
        .await
        .map(|l| l.items)
        .unwrap_or_else(|e| {
            log::warn!("MachineQuotas not listed: {e}");
            Vec::new()
        });

    // Per-namespace VM count (backend-aware: Machines on Kairon, VirtualMachines on KubeVirt)
    // and Machine-derived usage, fetched once per namespace.
    let mut vm_counts: BTreeMap<String, u32> = BTreeMap::new();
    let mut machine_use: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut tenant: BTreeMap<String, bool> = BTreeMap::new();
    for q in &quotas {
        let Some(ns) = q.metadata.namespace.as_deref() else {
            continue;
        };
        if vm_counts.contains_key(ns) {
            continue;
        }
        let count = crate::api::vm_backend::list_vm_objects(s.client(), ns)
            .await
            .map(|v| v.len() as u32)
            .unwrap_or(0);
        vm_counts.insert(ns.to_string(), count);
        if let Some((m, _)) =
            crate::api::handlers::quota_edit::machine_usage_for(s.client(), ns).await
        {
            machine_use.insert(ns.to_string(), m);
        }
        let is_tenant = kube::api::Api::<Namespace>::all(client.clone())
            .get_opt(ns)
            .await
            .ok()
            .flatten()
            .and_then(|n| n.metadata.labels)
            .is_some_and(|l| l.contains_key(crate::api::handlers::tenants::TENANT_NS_LABEL));
        tenant.insert(ns.to_string(), is_tenant);
    }

    let strings = |m: Option<
        &BTreeMap<String, k8s_openapi::apimachinery::pkg::api::resource::Quantity>,
    >|
     -> BTreeMap<String, String> {
        m.map(|m| m.iter().map(|(k, v)| (k.clone(), v.0.clone())).collect())
            .unwrap_or_default()
    };

    let mut results: Vec<QuotaResponse> = quotas
        .iter()
        .map(|q| {
            let ns = q.metadata.namespace.clone().unwrap_or_default();
            // `status.hard` lags `spec.hard` right after an edit; prefer the spec.
            let hard = strings(
                q.spec
                    .as_ref()
                    .and_then(|s| s.hard.as_ref())
                    .or_else(|| q.status.as_ref().and_then(|s| s.hard.as_ref())),
            );
            let k8s_used = strings(q.status.as_ref().and_then(|s| s.used.as_ref()));
            let (used, source) = match machine_use.get(&ns) {
                Some(m) => (
                    crate::api::handlers::quota_edit::merge_used(&k8s_used, m),
                    "kubernetes+machines",
                ),
                None => (k8s_used, "kubernetes"),
            };
            QuotaResponse {
                name: q.metadata.name.clone().unwrap_or_default(),
                vm_limit: vm_limit_of(&hard),
                vm_count: vm_count_of(&used, vm_counts.get(&ns).copied().unwrap_or(0)),
                cpu_limit: first_of(&hard, &["limits.cpu", "cpu", "requests.cpu"]),
                cpu_used: first_of(&used, &["limits.cpu", "cpu", "requests.cpu"]),
                memory_limit: first_of(&hard, &["limits.memory", "memory", "requests.memory"]),
                memory_used: first_of(&used, &["limits.memory", "memory", "requests.memory"]),
                tenant_managed: tenant.get(&ns).copied().unwrap_or(false),
                usage_source: source.to_string(),
                source: "ResourceQuota".to_string(),
                enforcement: enforcement_of(&hard, tenant.get(&ns).copied().unwrap_or(false))
                    .to_string(),
                namespace: ns,
                hard,
                used,
            }
        })
        .collect();
    results.extend(machine_quotas.iter().map(machine_quota_row));

    Json(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn only_the_vm_count_is_enforced_outside_tenants() {
        let hard = m(&[
            ("count/machines.kairon.zyvor.dev", "3"),
            ("limits.cpu", "4"),
        ]);
        assert!(enforcement_of(&hard, false).starts_with("VM count only"));
        assert_eq!(
            enforcement_of(&m(&[("limits.cpu", "4")]), false),
            "Not enforced on VMs"
        );
        assert!(enforcement_of(&hard, true).contains("through Veyron"));
    }

    #[cfg(feature = "web")]
    #[test]
    fn machine_quotas_show_their_limits_and_usage() {
        let q: crate::kairon::MachineQuota = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "MachineQuota",
            "metadata": {"name": "team", "namespace": "d"},
            "spec": {"maxMachines": 5, "maxTotalCpu": "8", "maxTotalMemory": "16Gi"},
            "status": {"usedMachines": 2, "usedTotalCpuCores": 3, "usedTotalMemoryMiB": 2048}
        }))
        .unwrap();
        let r = machine_quota_row(&q);
        assert_eq!((r.vm_count, r.vm_limit), (2, Some(5)));
        assert_eq!((r.cpu_used.as_str(), r.cpu_limit.as_str()), ("3", "8"));
        assert_eq!(r.memory_used, "2048Mi");
        assert_eq!(r.source, "MachineQuota");
    }

    fn m(p: &[(&str, &str)]) -> BTreeMap<String, String> {
        p.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn vm_limit_reads_kairon_and_kubevirt_keys() {
        assert_eq!(
            vm_limit_of(&m(&[("count/machines.kairon.zyvor.dev", "7")])),
            Some(7)
        );
        assert_eq!(
            vm_limit_of(&m(&[("count/virtualmachines.kubevirt.io", "3")])),
            Some(3)
        );
        assert_eq!(vm_limit_of(&m(&[("limits.cpu", "2")])), None);
        // Kairon key wins when both are present.
        assert_eq!(
            vm_limit_of(&m(&[
                ("count/virtualmachines.kubevirt.io", "3"),
                ("count/machines.kairon.zyvor.dev", "9"),
            ])),
            Some(9)
        );
    }

    #[test]
    fn vm_count_agrees_with_effective_usage() {
        let used = m(&[("count/machines.kairon.zyvor.dev", "3")]);
        assert_eq!(vm_count_of(&used, 0), 3);
        assert_eq!(vm_count_of(&used, 5), 5);
        assert_eq!(vm_count_of(&m(&[]), 2), 2);
    }

    #[test]
    fn first_of_prefers_limits_over_plain_keys() {
        assert_eq!(
            first_of(
                &m(&[("cpu", "1"), ("limits.cpu", "2")]),
                &["limits.cpu", "cpu"]
            ),
            "2"
        );
        assert_eq!(first_of(&m(&[]), &["cpu"]), "");
    }
}
