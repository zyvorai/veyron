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
}

/// CPU/memory limits on Kairon Machines are enforced by Veyron's tenant admission,
/// not by Kubernetes; say so instead of implying a hard guarantee elsewhere.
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
        Ok(list) => list,
        Err(_) => return Json(vec![]),
    };

    // Per-namespace VM count (backend-aware: Machines on Kairon, VirtualMachines on KubeVirt)
    // and Machine-derived usage, fetched once per namespace.
    let mut vm_counts: BTreeMap<String, u32> = BTreeMap::new();
    let mut machine_use: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut tenant: BTreeMap<String, bool> = BTreeMap::new();
    for q in &quotas.items {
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

    let results: Vec<QuotaResponse> = quotas
        .items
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
                namespace: ns,
                hard,
                used,
            }
        })
        .collect();

    Json(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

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
