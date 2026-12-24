// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! `POST /vms/preflight`: what the create form would run into, without creating anything.
//!
//! Takes the create form's size inputs and answers which nodes have room (and why the others do
//! not), what is left of the namespace's ResourceQuota, and a monthly cost estimate where a
//! configured price exists. Read-only; the route needs the Write role like `POST /vms` so a viewer
//! cannot probe capacity with it. Logic is in `create_preflight_core`; this file only reads the cluster.

use std::collections::BTreeMap;

use axum::{Json, Router, extract::State, routing::post};
use k8s_openapi::api::core::v1::{Node, ResourceQuota};
use kube::api::{Api, ListParams};
use serde::{Deserialize, Serialize};

use super::create_preflight_core::{
    self as core, CostEstimate, NodeVerdict, QuotaLimit, QuotaLine, Size,
};
use super::guided_restore::node_facts;
use super::guided_restore_core::NodeFacts;
use crate::api::http_server::web::SharedState;
use crate::finops::pricing::Pricing;
use crate::kairon::Machine;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/vms/preflight", post(preflight))
        .with_state(state)
}

/// The same inputs `POST /vms` takes for sizing, plus an optional node pin.
#[derive(Debug, Default, Deserialize)]
pub struct PreflightRequest {
    pub namespace: Option<String>,
    pub template: Option<String>,
    pub instance_type: Option<String>,
    pub cpus: Option<u32>,
    pub memory: Option<String>,
    pub disk_size: Option<String>,
    /// Pin the machine to this node.
    pub node: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SizeOut {
    pub vcpus: u32,
    pub memory_mib: u64,
    pub disk_gib: Option<u64>,
    /// Where the size came from: `request`, `instance_type` or `template`.
    pub source: &'static str,
}

#[derive(Debug, Serialize)]
pub struct PreflightResponse {
    pub namespace: String,
    pub size: Option<SizeOut>,
    /// `None` when the nodes could not be read.
    pub nodes: Option<Vec<NodeVerdict>>,
    /// `None` when the nodes could not be read or the size is unknown.
    pub any_node_fits: Option<bool>,
    pub quotas: Vec<QuotaLine>,
    /// `None` when the namespace has no quota that limits cpu, memory or machines.
    pub quota_fits: Option<bool>,
    pub cost: CostEstimate,
    pub notes: Vec<String>,
    pub verified: &'static str,
}

/// Resolve the size from the request, else the instance type, else the template defaults.
pub fn resolve_size(req: &PreflightRequest) -> Result<(Size, &'static str), String> {
    let explicit_mem = match req.memory.as_deref().filter(|m| !m.is_empty()) {
        Some(m) => Some(
            core::memory_mib(m)
                .ok_or_else(|| format!("memory '{m}' is not a quantity such as 4Gi"))?,
        ),
        None => None,
    };
    let disk_req = match req.disk_size.as_deref().filter(|d| !d.is_empty()) {
        Some(d) => Some(
            core::disk_gib(d)
                .ok_or_else(|| format!("disk_size '{d}' is not a quantity such as 20Gi"))?,
        ),
        None => None,
    };
    let template_cfg = req
        .template
        .as_deref()
        .filter(|t| !t.is_empty())
        .and_then(|t| crate::templates::TemplateManager::new().get(t));
    let template_disk = template_cfg
        .as_ref()
        .and_then(|c| c.disks.first())
        .and_then(|d| core::disk_gib(&d.size));
    let disk_gib = disk_req.or(template_disk);

    if let (Some(c), Some(m)) = (req.cpus, explicit_mem) {
        return Ok((
            Size {
                vcpus: c,
                memory_mib: m,
                disk_gib,
            },
            "request",
        ));
    }
    let (base, source) = if let Some(b) = req
        .instance_type
        .as_deref()
        .and_then(crate::kairon::instance_types::builtin)
    {
        (
            Some((b.cpus, core::memory_mib(b.memory).unwrap_or(0))),
            "instance_type",
        )
    } else if let Some(c) = &template_cfg {
        (
            Some((
                c.cpu.cores * c.cpu.sockets * c.cpu.threads,
                core::memory_mib(&c.memory.size).unwrap_or(0),
            )),
            "template",
        )
    } else {
        (None, "")
    };
    let (bc, bm) = base.ok_or_else(|| {
        "The size is not known: pass cpus and memory, a built-in instance type, or a known template.".to_string()
    })?;
    Ok((
        Size {
            vcpus: req.cpus.unwrap_or(bc),
            memory_mib: explicit_mem.unwrap_or(bm),
            disk_gib,
        },
        source,
    ))
}

async fn nodes_of(client: &kube::Client) -> Option<Vec<NodeFacts>> {
    let lp = ListParams::default();
    let nodes = Api::<Node>::all(client.clone()).list(&lp).await.ok()?;
    let machines = Api::<Machine>::all(client.clone()).list(&lp).await.ok()?;
    Some(
        nodes
            .items
            .iter()
            .map(|n| node_facts(n, &machines.items))
            .collect(),
    )
}

async fn quota_limits(
    state: &SharedState,
    client: &kube::Client,
    ns: &str,
    notes: &mut Vec<String>,
) -> Vec<QuotaLimit> {
    let quotas = match Api::<ResourceQuota>::namespaced(client.clone(), ns)
        .list(&ListParams::default())
        .await
    {
        Ok(l) => l.items,
        Err(e) => {
            notes.push(format!("The quotas of '{ns}' could not be read: {e}"));
            return vec![];
        }
    };
    let kube = state.read().await.kube_client.clone();
    let machine_use = super::quota_edit::machine_usage_for(&kube, ns)
        .await
        .map(|(m, _)| m);
    let strings =
        |m: Option<&BTreeMap<String, k8s_openapi::apimachinery::pkg::api::resource::Quantity>>| {
            m.map(|m| m.iter().map(|(k, v)| (k.clone(), v.0.clone())).collect())
                .unwrap_or_default()
        };
    let mut out = Vec::new();
    for q in &quotas {
        let hard = strings(q.spec.as_ref().and_then(|s| s.hard.as_ref()));
        let k8s_used: BTreeMap<String, String> =
            strings(q.status.as_ref().and_then(|s| s.used.as_ref()));
        let used = match &machine_use {
            Some(m) => super::quota_edit::merge_used(&k8s_used, m),
            None => k8s_used,
        };
        out.extend(core::limits_from_quota(
            q.metadata.name.as_deref().unwrap_or(""),
            &hard,
            &used,
        ));
    }
    out
}

async fn preflight(
    State(state): State<SharedState>,
    Json(req): Json<PreflightRequest>,
) -> Result<Json<PreflightResponse>, (axum::http::StatusCode, Json<serde_json::Value>)> {
    let namespace = req
        .namespace
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "default".into());
    let (size, source) = resolve_size(&req).map_err(|m| {
        (
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error": "SIZE_UNKNOWN", "message": m})),
        )
    })?;
    let client = state.read().await.kube_client.client();
    let mut notes = vec![
        "GPU, device claims, node affinity, taints and architecture are not checked.".to_string(),
    ];

    let verdicts = nodes_of(&client)
        .await
        .map(|n| core::node_verdicts(&n, &size, req.node.as_deref().filter(|n| !n.is_empty())));
    let any = verdicts
        .as_ref()
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().any(|n| n.fits));
    if verdicts.is_none() {
        notes.push("The nodes could not be read, so room was not checked.".into());
    }

    let limits = quota_limits(&state, &client, &namespace, &mut notes).await;
    let quotas = core::quota_lines(&limits, &size);
    let quota_fits = (!quotas.is_empty()).then(|| quotas.iter().all(|q| q.fits));

    let cost = match Pricing::from_env() {
        Ok(p) => core::estimate_cost(&p, &size),
        Err(e) => CostEstimate {
            available: false,
            monthly: None,
            currency: None,
            note: format!("No list price: the price settings are invalid ({e})."),
        },
    };

    Ok(Json(PreflightResponse {
        namespace,
        size: Some(SizeOut {
            vcpus: size.vcpus,
            memory_mib: size.memory_mib,
            disk_gib: size.disk_gib,
            source,
        }),
        nodes: verdicts,
        any_node_fits: any,
        quotas,
        quota_fits,
        cost,
        notes,
        verified: "unit tests on fixtures only; not run on a cluster",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(cpus: Option<u32>, memory: Option<&str>) -> PreflightRequest {
        PreflightRequest {
            cpus,
            memory: memory.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn explicit_size_wins() {
        let r = PreflightRequest {
            disk_size: Some("30Gi".into()),
            ..req(Some(2), Some("4Gi"))
        };
        let (s, src) = resolve_size(&r).unwrap();
        assert_eq!(
            (s.vcpus, s.memory_mib, s.disk_gib, src),
            (2, 4096, Some(30), "request")
        );
    }

    #[test]
    fn instance_type_gives_the_size_and_explicit_values_override_it() {
        let r = PreflightRequest {
            instance_type: Some("u1.nano".into()),
            ..Default::default()
        };
        let (s, src) = resolve_size(&r).unwrap();
        assert_eq!((s.vcpus, s.memory_mib, src), (1, 512, "instance_type"));
        let r = PreflightRequest {
            instance_type: Some("u1.nano".into()),
            memory: Some("2Gi".into()),
            ..Default::default()
        };
        assert_eq!(resolve_size(&r).unwrap().0.memory_mib, 2048);
    }

    #[test]
    fn an_unknown_size_is_refused_not_guessed() {
        assert!(resolve_size(&PreflightRequest::default()).is_err());
        assert!(resolve_size(&req(Some(1), Some("lots"))).is_err());
        let r = PreflightRequest {
            instance_type: Some("custom.nonesuch".into()),
            ..Default::default()
        };
        assert!(resolve_size(&r).is_err());
    }
}
