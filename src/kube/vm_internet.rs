// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Reading and removing the per-VM internet policies older releases created. They selected KubeVirt
//! launcher pods, so they never applied to a Kairon Machine; no new ones are made.

use anyhow::{Context, Result};
use kube::{
    Client,
    api::{Api, ApiResource, DeleteParams, DynamicObject, GroupVersionKind},
};
use serde::Serialize;

const PREFIX: &str = "veyron-net-";

/// The name older releases gave a machine's policy (CNP and NP shared it).
pub fn internet_policy_name(vm_name: &str) -> String {
    let slug: String = vm_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "vm" } else { slug };
    let max_body = 63usize.saturating_sub(PREFIX.len());
    let mut s = slug.to_string();
    if s.len() > max_body {
        s.truncate(max_body);
        while !s.is_empty() && !s.is_char_boundary(s.len()) {
            s.pop();
        }
        while s.ends_with('-') {
            s.pop();
        }
        if s.is_empty() {
            s = "vm".into();
        }
    }
    format!("{PREFIX}{s}")
}

fn cilium_cnp_resource() -> ApiResource {
    let gvk = GroupVersionKind::gvk("cilium.io", "v2", "CiliumNetworkPolicy");
    let mut ar = ApiResource::from_gvk(&gvk);
    ar.plural = "ciliumnetworkpolicies".to_string();
    ar.api_version = "cilium.io/v2".to_string();
    ar
}

#[derive(Debug, Clone, Serialize)]
pub struct VmInternetStatus {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_name: Option<String>,
}

/// Returns whether a Veyron-managed internet policy exists and which backend.
pub async fn vm_internet_status(
    client: &Client,
    namespace: &str,
    vm_name: &str,
) -> VmInternetStatus {
    let pol_name = internet_policy_name(vm_name);
    let cnp_res = cilium_cnp_resource();
    let cnp_api: Api<DynamicObject> = Api::namespaced_with(client.clone(), namespace, &cnp_res);
    if cnp_api.get(&pol_name).await.is_ok() {
        return VmInternetStatus {
            enabled: true,
            backend: Some("cilium".into()),
            policy_name: Some(pol_name),
        };
    }
    use k8s_openapi::api::networking::v1::NetworkPolicy;
    let np_api: Api<NetworkPolicy> = Api::namespaced(client.clone(), namespace);
    if np_api.get(&pol_name).await.is_ok() {
        return VmInternetStatus {
            enabled: true,
            backend: Some("kubernetes".into()),
            policy_name: Some(pol_name),
        };
    }
    VmInternetStatus {
        enabled: false,
        backend: None,
        policy_name: None,
    }
}

/// Deletes Veyron-managed CiliumNetworkPolicy and/or NetworkPolicy with the expected name.
pub async fn remove_vm_internet_egress(
    client: &Client,
    namespace: &str,
    vm_name: &str,
) -> Result<()> {
    let pol_name = internet_policy_name(vm_name);

    let cnp_res = cilium_cnp_resource();
    let cnp_api: Api<DynamicObject> = Api::namespaced_with(client.clone(), namespace, &cnp_res);
    if let Err(e) = cnp_api.delete(&pol_name, &DeleteParams::default()).await {
        if !matches!(&e, kube::Error::Api(ae) if ae.code == 404) {
            return Err(e).with_context(|| {
                format!("failed to delete CiliumNetworkPolicy {namespace}/{pol_name}")
            });
        }
    }

    use k8s_openapi::api::networking::v1::NetworkPolicy;
    let np_api: Api<NetworkPolicy> = Api::namespaced(client.clone(), namespace);
    if let Err(e) = np_api.delete(&pol_name, &DeleteParams::default()).await {
        if !matches!(&e, kube::Error::Api(ae) if ae.code == 404) {
            return Err(e)
                .with_context(|| format!("failed to delete NetworkPolicy {namespace}/{pol_name}"));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_name_sanitizes_and_fits() {
        assert_eq!(internet_policy_name("web-01"), "veyron-net-web-01");
        assert!(internet_policy_name("vm").starts_with("veyron-net-"));
        let long = "a".repeat(80);
        let n = internet_policy_name(&long);
        assert!(n.len() <= 63);
    }
}
