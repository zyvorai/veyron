// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Editable project quotas and limit ranges.
//!
//! `POST /quotas/:ns`, `PUT|DELETE /quotas/:ns/:name` write a `ResourceQuota`;
//! `GET /limit-ranges`, `POST /limit-ranges/:ns`, `PUT|DELETE /limit-ranges/:ns/:name`
//! write a `LimitRange`. Admin only (see `auth_context`), audited by the SOC
//! middleware. Everything is validated before it reaches the API server:
//! quantities parse and are not negative, count-like resources are whole
//! numbers, and a limit may not drop below current usage unless `force` is set.
//!
//! Usage on the Kairon backend: Machines are not pods, so Kubernetes reports
//! `limits.cpu`/`limits.memory` as zero. The usage compared here (and shown in
//! the console) is therefore the larger of Kubernetes' figure and the sum of the
//! namespace's Machines, sized the same way tenant admission sizes them.

// The Err side of the route helpers is a ready-to-send HTTP response.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Quantities are held in nano-units (value * 1e9) so decimals and `m`/`Ki` suffixes
/// compare exactly. u128 holds 1Ei (1.15e18) * 1e9.
type Nano = u128;
const NANO: u128 = 1_000_000_000;

/// Parse a Kubernetes quantity (`2`, `500m`, `1.5Gi`, `10G`). Rejects negatives,
/// blanks, unknown suffixes and overflow.
pub fn parse_quantity(input: &str) -> Result<Nano, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("quantity is empty".into());
    }
    if s.starts_with('-') {
        return Err(format!("{s}: must not be negative"));
    }
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, suffix) = s.split_at(split);
    let mult: Nano = match suffix {
        "n" => 1,
        "u" => 1_000,
        "m" => 1_000_000,
        "" => NANO,
        "k" | "K" => NANO * 1_000,
        "M" => NANO * 1_000_000,
        "G" => NANO * 1_000_000_000,
        "T" => NANO * 1_000_000_000_000,
        "P" => NANO * 1_000_000_000_000_000,
        "E" => NANO * 1_000_000_000_000_000_000,
        "Ki" => NANO << 10,
        "Mi" => NANO << 20,
        "Gi" => NANO << 30,
        "Ti" => NANO << 40,
        "Pi" => NANO << 50,
        "Ei" => NANO << 60,
        _ => return Err(format!("{s}: unsupported quantity suffix '{suffix}'")),
    };
    let (int, frac) = match num.split_once('.') {
        Some((i, f)) => (i, f),
        None => (num, ""),
    };
    if (int.is_empty() && frac.is_empty()) || num.matches('.').count() > 1 || frac.len() > 9 {
        return Err(format!("{s}: not a valid number"));
    }
    let int_v: u128 = if int.is_empty() {
        0
    } else {
        int.parse()
            .map_err(|_| format!("{s}: not a valid number"))?
    };
    let mut total = int_v
        .checked_mul(mult)
        .ok_or_else(|| format!("{s}: quantity overflow"))?;
    if !frac.is_empty() {
        let f: u128 = frac
            .parse()
            .map_err(|_| format!("{s}: not a valid number"))?;
        let scale = 10u128.pow(frac.len() as u32);
        total = total
            .checked_add(
                f.checked_mul(mult)
                    .ok_or_else(|| format!("{s}: quantity overflow"))?
                    / scale,
            )
            .ok_or_else(|| format!("{s}: quantity overflow"))?;
    }
    Ok(total)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Cpu,
    Bytes,
    Count,
}

const COUNT_KEYS: &[&str] = &[
    "pods",
    "persistentvolumeclaims",
    "services",
    "services.loadbalancers",
    "services.nodeports",
    "secrets",
    "configmaps",
    "replicationcontrollers",
    "resourcequotas",
];

/// What a ResourceQuota key measures; `None` means Veyron does not accept it.
pub fn class_of(key: &str) -> Option<Class> {
    match key {
        "cpu" | "requests.cpu" | "limits.cpu" => Some(Class::Cpu),
        "memory"
        | "requests.memory"
        | "limits.memory"
        | "requests.storage"
        | "requests.ephemeral-storage"
        | "limits.ephemeral-storage"
        | "ephemeral-storage" => Some(Class::Bytes),
        k if COUNT_KEYS.contains(&k) => Some(Class::Count),
        k if k.ends_with(".storageclass.storage.k8s.io/requests.storage")
            && !k.starts_with('.') =>
        {
            Some(Class::Bytes)
        }
        k if k.ends_with(".storageclass.storage.k8s.io/persistentvolumeclaims") => {
            Some(Class::Count)
        }
        k if k.starts_with("count/") && k.len() > 6 && valid_key_chars(k) => Some(Class::Count),
        // Extended resources (GPUs, SR-IOV) are only quota-able as `requests.<vendor>/<name>`.
        k if k.starts_with("requests.") && k.contains('/') && valid_key_chars(k) => {
            Some(Class::Count)
        }
        _ => None,
    }
}

fn valid_key_chars(k: &str) -> bool {
    k.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/'))
}

/// Validate the `hard` map of a ResourceQuota. Returns every problem, not just the first.
pub fn validate_hard(hard: &BTreeMap<String, String>) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    if hard.is_empty() {
        errs.push("at least one limit is required".to_string());
    }
    for (k, v) in hard {
        let Some(class) = class_of(k) else {
            if k.starts_with("limits.") && k.contains('/') {
                errs.push(format!(
                    "{k}: extended resources can only be limited with requests.<name>"
                ));
            } else {
                errs.push(format!("{k}: unsupported quota resource"));
            }
            continue;
        };
        match parse_quantity(v) {
            Err(e) => errs.push(format!("{k}: {e}")),
            Ok(n) if class == Class::Count && n % NANO != 0 => {
                errs.push(format!("{k}: {v} must be a whole number"));
            }
            Ok(_) => {}
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

/// Limits that would drop below what is already in use. Keys without a usage figure,
/// or whose usage is unparseable, are not conflicts.
pub fn below_usage(
    hard: &BTreeMap<String, String>,
    used: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut out = Vec::new();
    for (k, limit) in hard {
        let (Some(u), Ok(l)) = (used.get(k), parse_quantity(limit)) else {
            continue;
        };
        if let Ok(un) = parse_quantity(u) {
            if l < un {
                out.push(format!("{k}: new limit {limit} is below current usage {u}"));
            }
        }
    }
    out
}

/// Keys tenant admission (`tenant_admission::reserve`) reads from `tenant-quota`.
/// Removing one makes every VM create in that tenant fail, so they cannot be dropped.
pub fn tenant_required_keys(kairon: bool) -> [&'static str; 4] {
    [
        "limits.cpu",
        "limits.memory",
        "requests.nvidia.com/gpu",
        if kairon {
            "count/machines.kairon.zyvor.dev"
        } else {
            "count/virtualmachines.kubevirt.io"
        },
    ]
}

pub fn missing_tenant_keys(hard: &BTreeMap<String, String>, kairon: bool) -> Vec<&'static str> {
    tenant_required_keys(kairon)
        .into_iter()
        .filter(|k| !hard.contains_key(*k))
        .collect()
}

/// Per-key usage of a namespace's Machines, in ResourceQuota notation.
pub fn machine_usage(
    cpu_millis: u64,
    memory_bytes: u64,
    gpu: u64,
    count: u64,
) -> BTreeMap<String, String> {
    let cpu = format!("{cpu_millis}m");
    let mem = memory_bytes.to_string();
    BTreeMap::from([
        ("cpu".into(), cpu.clone()),
        ("requests.cpu".into(), cpu.clone()),
        ("limits.cpu".into(), cpu),
        ("memory".into(), mem.clone()),
        ("requests.memory".into(), mem.clone()),
        ("limits.memory".into(), mem),
        ("requests.nvidia.com/gpu".into(), gpu.to_string()),
        ("count/machines.kairon.zyvor.dev".into(), count.to_string()),
    ])
}

/// Effective usage: for every key we can measure from Machines, the larger of
/// Kubernetes' reported value and the Machine-derived one.
pub fn merge_used(
    k8s: &BTreeMap<String, String>,
    machines: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = k8s.clone();
    for (k, mv) in machines {
        let m = parse_quantity(mv).unwrap_or(0);
        let kv = k8s.get(k).and_then(|v| parse_quantity(v).ok());
        if kv.is_none_or(|kv| kv < m) {
            out.insert(k.clone(), mv.clone());
        }
    }
    out
}

// ── LimitRange ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LimitItem {
    #[serde(rename = "type")]
    pub type_: String,
    pub max: BTreeMap<String, String>,
    pub min: BTreeMap<String, String>,
    pub default: BTreeMap<String, String>,
    pub default_request: BTreeMap<String, String>,
    pub max_limit_request_ratio: BTreeMap<String, String>,
}

pub fn validate_limit_items(items: &[LimitItem]) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    if items.is_empty() {
        errs.push("at least one limit is required".to_string());
    }
    let mut seen = Vec::new();
    for it in items {
        let t = it.type_.as_str();
        if !["Container", "Pod", "PersistentVolumeClaim"].contains(&t) {
            errs.push(format!(
                "type '{t}' must be Container, Pod or PersistentVolumeClaim"
            ));
            continue;
        }
        if seen.contains(&t) {
            errs.push(format!("{t}: listed twice"));
        }
        seen.push(t);
        let allowed: &[&str] = if t == "PersistentVolumeClaim" {
            &["storage"]
        } else {
            &["cpu", "memory", "ephemeral-storage"]
        };
        if t != "Container" && (!it.default.is_empty() || !it.default_request.is_empty()) {
            errs.push(format!(
                "{t}: default and defaultRequest only apply to Container"
            ));
        }
        let mut parsed: BTreeMap<(&str, &str), Nano> = BTreeMap::new();
        for (field, map) in [
            ("max", &it.max),
            ("min", &it.min),
            ("default", &it.default),
            ("defaultRequest", &it.default_request),
            ("maxLimitRequestRatio", &it.max_limit_request_ratio),
        ] {
            for (res, v) in map {
                if !allowed.contains(&res.as_str()) {
                    errs.push(format!("{t}.{field}.{res}: resource not allowed for {t}"));
                    continue;
                }
                match parse_quantity(v) {
                    Ok(n) => {
                        if field == "maxLimitRequestRatio" && n < NANO {
                            errs.push(format!("{t}.{field}.{res}: ratio must be at least 1"));
                        }
                        parsed.insert((field, res.as_str()), n);
                    }
                    Err(e) => errs.push(format!("{t}.{field}.{res}: {e}")),
                }
            }
        }
        // min <= defaultRequest <= default <= max, wherever both ends are set.
        let order = ["min", "defaultRequest", "default", "max"];
        for res in allowed {
            let present: Vec<(&str, Nano)> = order
                .iter()
                .filter_map(|f| parsed.get(&(*f, *res)).map(|n| (*f, *n)))
                .collect();
            for w in present.windows(2) {
                if w[0].1 > w[1].1 {
                    errs.push(format!("{t}.{res}: {} must not exceed {}", w[0].0, w[1].0));
                }
            }
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

/// DNS-1123 subdomain, the rule for ResourceQuota/LimitRange names.
pub fn valid_object_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
}

pub fn is_system_namespace(ns: &str) -> bool {
    ns.starts_with("kube-")
}

#[cfg(feature = "web")]
pub use routes::{machine_usage_for, router};

#[cfg(feature = "web")]
mod routes {
    use super::*;
    use crate::api::http_server::web::SharedState;
    use axum::{
        Json, Router,
        extract::{Path, Query, State},
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::{get, post, put},
    };
    use k8s_openapi::api::core::v1::{
        LimitRange, LimitRangeItem, LimitRangeSpec, Namespace, ResourceQuota, ResourceQuotaSpec,
    };
    use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
    use kube::api::{Api, DeleteParams, ListParams, ObjectMeta, PostParams};
    use serde_json::json;

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/quotas/:ns", post(create_quota))
            .route("/quotas/:ns/:name", put(update_quota).delete(delete_quota))
            .route("/limit-ranges", get(list_limit_ranges))
            .route("/limit-ranges/:ns", post(create_limit_range))
            .route(
                "/limit-ranges/:ns/:name",
                put(update_limit_range).delete(delete_limit_range),
            )
            .with_state(state)
    }

    fn err(status: StatusCode, msg: impl Into<String>) -> Response {
        (status, Json(json!({ "error": msg.into() }))).into_response()
    }

    fn invalid(errs: Vec<String>) -> Response {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": errs.join("; "), "violations": errs })),
        )
            .into_response()
    }

    fn kube_err(e: kube::Error) -> Response {
        match &e {
            kube::Error::Api(ae) => {
                let code = match ae.code {
                    404 => StatusCode::NOT_FOUND,
                    409 => StatusCode::CONFLICT,
                    403 => StatusCode::FORBIDDEN,
                    400 | 422 => StatusCode::UNPROCESSABLE_ENTITY,
                    _ => StatusCode::BAD_GATEWAY,
                };
                err(code, ae.message.clone())
            }
            _ => err(StatusCode::BAD_GATEWAY, e.to_string()),
        }
    }

    fn to_quantities(m: &BTreeMap<String, String>) -> BTreeMap<String, Quantity> {
        m.iter()
            .map(|(k, v)| (k.clone(), Quantity(v.trim().to_string())))
            .collect()
    }

    fn from_quantities(m: Option<&BTreeMap<String, Quantity>>) -> BTreeMap<String, String> {
        m.map(|m| m.iter().map(|(k, v)| (k.clone(), v.0.clone())).collect())
            .unwrap_or_default()
    }

    /// Namespace must exist and not be a system namespace; returns whether it is a Veyron tenant.
    async fn target_namespace(client: &kube::Client, ns: &str) -> Result<bool, Response> {
        if !super::super::vm_manifest::valid_k8s_name(ns) {
            return Err(err(StatusCode::BAD_REQUEST, "invalid namespace"));
        }
        if is_system_namespace(ns) {
            return Err(err(
                StatusCode::FORBIDDEN,
                "system namespaces cannot be edited here",
            ));
        }
        match Api::<Namespace>::all(client.clone()).get_opt(ns).await {
            Ok(Some(n)) => Ok(n
                .metadata
                .labels
                .as_ref()
                .is_some_and(|l| l.contains_key(super::super::tenants::TENANT_NS_LABEL))),
            Ok(None) => Err(err(
                StatusCode::NOT_FOUND,
                format!("namespace '{ns}' not found"),
            )),
            Err(e) => Err(kube_err(e)),
        }
    }

    /// Machine-derived usage for the namespace (Kairon only).
    pub async fn machine_usage_for(
        kube: &crate::kube::KubeClient,
        ns: &str,
    ) -> Option<(BTreeMap<String, String>, bool)> {
        if !crate::api::vm_backend::is_kairon() {
            return None;
        }
        #[cfg(feature = "kairon")]
        {
            let machines = Api::<crate::kairon::Machine>::namespaced(kube.client(), ns)
                .list(&ListParams::default())
                .await
                .ok()?;
            let (mut cpu, mut mem, mut gpu, mut partial) = (0u64, 0u64, 0u64, false);
            for m in &machines.items {
                match serde_json::to_value(m)
                    .map_err(anyhow::Error::from)
                    .and_then(|v| crate::api::tenant_admission::object_size(&v, true))
                {
                    Ok(c) => {
                        cpu = cpu.saturating_add(c.cpu_millis);
                        mem = mem.saturating_add(c.memory_bytes);
                        gpu = gpu.saturating_add(c.gpu);
                    }
                    Err(_) => partial = true,
                }
            }
            Some((
                machine_usage(cpu, mem, gpu, machines.items.len() as u64),
                partial,
            ))
        }
        #[cfg(not(feature = "kairon"))]
        {
            let _ = (kube, ns);
            None
        }
    }

    async fn effective_used(
        state: &SharedState,
        ns: &str,
        q: &ResourceQuota,
    ) -> BTreeMap<String, String> {
        let k8s = from_quantities(q.status.as_ref().and_then(|s| s.used.as_ref()));
        let kube = state.read().await.kube_client.clone();
        match machine_usage_for(&kube, ns).await {
            Some((m, _)) => merge_used(&k8s, &m),
            None => k8s,
        }
    }

    #[derive(Deserialize)]
    struct CreateQuota {
        #[serde(default)]
        name: Option<String>,
        hard: BTreeMap<String, String>,
    }

    #[derive(Deserialize)]
    struct UpdateQuota {
        hard: BTreeMap<String, String>,
        /// Allow limits below current usage (existing VMs keep running; new ones are refused).
        #[serde(default)]
        force: bool,
    }

    fn quota_json(q: &ResourceQuota) -> serde_json::Value {
        json!({
            "name": q.metadata.name,
            "namespace": q.metadata.namespace,
            "hard": from_quantities(q.spec.as_ref().and_then(|s| s.hard.as_ref())),
        })
    }

    async fn create_quota(
        State(state): State<SharedState>,
        Path(ns): Path<String>,
        Json(body): Json<CreateQuota>,
    ) -> Response {
        let client = state.read().await.kube_client.client();
        if let Err(r) = target_namespace(&client, &ns).await {
            return r;
        }
        let name = body.name.unwrap_or_else(|| "veyron-quota".into());
        if !valid_object_name(&name) {
            return err(StatusCode::BAD_REQUEST, "invalid quota name");
        }
        if let Err(e) = validate_hard(&body.hard) {
            return invalid(e);
        }
        let rq = ResourceQuota {
            metadata: ObjectMeta {
                name: Some(name.clone()),
                namespace: Some(ns.clone()),
                labels: Some(BTreeMap::from([(
                    "veyron.io/managed-by".into(),
                    "veyron".into(),
                )])),
                ..Default::default()
            },
            spec: Some(ResourceQuotaSpec {
                hard: Some(to_quantities(&body.hard)),
                ..Default::default()
            }),
            ..Default::default()
        };
        match Api::<ResourceQuota>::namespaced(client, &ns)
            .create(&PostParams::default(), &rq)
            .await
        {
            Ok(q) => (StatusCode::CREATED, Json(quota_json(&q))).into_response(),
            Err(e) => kube_err(e),
        }
    }

    async fn update_quota(
        State(state): State<SharedState>,
        Path((ns, name)): Path<(String, String)>,
        Json(body): Json<UpdateQuota>,
    ) -> Response {
        let client = state.read().await.kube_client.client();
        let tenant = match target_namespace(&client, &ns).await {
            Ok(t) => t,
            Err(r) => return r,
        };
        if let Err(e) = validate_hard(&body.hard) {
            return invalid(e);
        }
        if tenant && name == "tenant-quota" {
            let missing = missing_tenant_keys(&body.hard, crate::api::vm_backend::is_kairon());
            if !missing.is_empty() {
                return invalid(vec![format!(
                    "tenant-quota must keep {}: VM admission in a tenant namespace reads them",
                    missing.join(", ")
                )]);
            }
        }
        let api = Api::<ResourceQuota>::namespaced(client, &ns);
        let mut existing = match api.get(&name).await {
            Ok(q) => q,
            Err(e) => return kube_err(e),
        };
        if !body.force {
            let used = effective_used(&state, &ns, &existing).await;
            let low = below_usage(&body.hard, &used);
            if !low.is_empty() {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({
                        "error": format!("{}. Send force=true to apply anyway; running VMs are not stopped, new ones are refused.", low.join("; ")),
                        "violations": low,
                        "forceable": true,
                    })),
                )
                    .into_response();
            }
        }
        let spec = existing.spec.get_or_insert_with(Default::default);
        spec.hard = Some(to_quantities(&body.hard));
        // `existing` carries the resourceVersion we read, so a concurrent edit is a 409.
        match api.replace(&name, &PostParams::default(), &existing).await {
            Ok(q) => Json(quota_json(&q)).into_response(),
            Err(e) => kube_err(e),
        }
    }

    async fn delete_quota(
        State(state): State<SharedState>,
        Path((ns, name)): Path<(String, String)>,
    ) -> Response {
        let client = state.read().await.kube_client.client();
        let tenant = match target_namespace(&client, &ns).await {
            Ok(t) => t,
            Err(r) => return r,
        };
        if tenant && name == "tenant-quota" {
            return err(
                StatusCode::CONFLICT,
                "tenant-quota is read by VM admission in this tenant namespace; deleting it would block every VM create. Delete the tenant instead.",
            );
        }
        match Api::<ResourceQuota>::namespaced(client, &ns)
            .delete(&name, &DeleteParams::default())
            .await
        {
            Ok(_) => Json(json!({ "deleted": name, "namespace": ns })).into_response(),
            Err(e) => kube_err(e),
        }
    }

    // ── LimitRange ──────────────────────────────────────────────────

    #[derive(Deserialize)]
    struct LimitRangeQuery {
        namespace: Option<String>,
    }

    fn item_to_json(i: &LimitRangeItem) -> LimitItem {
        LimitItem {
            type_: i.type_.clone(),
            max: from_quantities(i.max.as_ref()),
            min: from_quantities(i.min.as_ref()),
            default: from_quantities(i.default.as_ref()),
            default_request: from_quantities(i.default_request.as_ref()),
            max_limit_request_ratio: from_quantities(i.max_limit_request_ratio.as_ref()),
        }
    }

    fn opt(m: &BTreeMap<String, String>) -> Option<BTreeMap<String, Quantity>> {
        (!m.is_empty()).then(|| to_quantities(m))
    }

    fn item_from(i: &LimitItem) -> LimitRangeItem {
        LimitRangeItem {
            type_: i.type_.clone(),
            max: opt(&i.max),
            min: opt(&i.min),
            default: opt(&i.default),
            default_request: opt(&i.default_request),
            max_limit_request_ratio: opt(&i.max_limit_request_ratio),
        }
    }

    fn lr_json(lr: &LimitRange) -> serde_json::Value {
        json!({
            "name": lr.metadata.name,
            "namespace": lr.metadata.namespace,
            "limits": lr.spec.as_ref().map(|s| s.limits.iter().map(item_to_json).collect::<Vec<_>>()).unwrap_or_default(),
        })
    }

    async fn list_limit_ranges(
        State(state): State<SharedState>,
        Query(q): Query<LimitRangeQuery>,
    ) -> Response {
        let (client, default_ns) = {
            let s = state.read().await;
            (s.kube_client.client(), s.namespace.clone())
        };
        let api: Api<LimitRange> = match q.namespace.as_deref() {
            Some("all") => Api::all(client),
            Some(ns) if super::super::vm_manifest::valid_k8s_name(ns) => {
                Api::namespaced(client, ns)
            }
            Some(_) => return err(StatusCode::BAD_REQUEST, "invalid namespace"),
            None => Api::namespaced(client, &default_ns),
        };
        match api.list(&ListParams::default()).await {
            Ok(l) => Json(l.items.iter().map(lr_json).collect::<Vec<_>>()).into_response(),
            Err(e) => kube_err(e),
        }
    }

    #[derive(Deserialize)]
    struct CreateLimitRange {
        #[serde(default)]
        name: Option<String>,
        limits: Vec<LimitItem>,
    }

    #[derive(Deserialize)]
    struct UpdateLimitRange {
        limits: Vec<LimitItem>,
    }

    async fn create_limit_range(
        State(state): State<SharedState>,
        Path(ns): Path<String>,
        Json(body): Json<CreateLimitRange>,
    ) -> Response {
        let client = state.read().await.kube_client.client();
        if let Err(r) = target_namespace(&client, &ns).await {
            return r;
        }
        let name = body.name.unwrap_or_else(|| "veyron-limits".into());
        if !valid_object_name(&name) {
            return err(StatusCode::BAD_REQUEST, "invalid limit range name");
        }
        if let Err(e) = validate_limit_items(&body.limits) {
            return invalid(e);
        }
        let lr = LimitRange {
            metadata: ObjectMeta {
                name: Some(name),
                namespace: Some(ns.clone()),
                labels: Some(BTreeMap::from([(
                    "veyron.io/managed-by".into(),
                    "veyron".into(),
                )])),
                ..Default::default()
            },
            spec: Some(LimitRangeSpec {
                limits: body.limits.iter().map(item_from).collect(),
            }),
        };
        match Api::<LimitRange>::namespaced(client, &ns)
            .create(&PostParams::default(), &lr)
            .await
        {
            Ok(l) => (StatusCode::CREATED, Json(lr_json(&l))).into_response(),
            Err(e) => kube_err(e),
        }
    }

    async fn update_limit_range(
        State(state): State<SharedState>,
        Path((ns, name)): Path<(String, String)>,
        Json(body): Json<UpdateLimitRange>,
    ) -> Response {
        let client = state.read().await.kube_client.client();
        if let Err(r) = target_namespace(&client, &ns).await {
            return r;
        }
        if let Err(e) = validate_limit_items(&body.limits) {
            return invalid(e);
        }
        let api = Api::<LimitRange>::namespaced(client, &ns);
        let mut existing = match api.get(&name).await {
            Ok(l) => l,
            Err(e) => return kube_err(e),
        };
        existing.spec = Some(LimitRangeSpec {
            limits: body.limits.iter().map(item_from).collect(),
        });
        match api.replace(&name, &PostParams::default(), &existing).await {
            Ok(l) => Json(lr_json(&l)).into_response(),
            Err(e) => kube_err(e),
        }
    }

    async fn delete_limit_range(
        State(state): State<SharedState>,
        Path((ns, name)): Path<(String, String)>,
    ) -> Response {
        let client = state.read().await.kube_client.client();
        if let Err(r) = target_namespace(&client, &ns).await {
            return r;
        }
        match Api::<LimitRange>::namespaced(client, &ns)
            .delete(&name, &DeleteParams::default())
            .await
        {
            Ok(_) => Json(json!({ "deleted": name, "namespace": ns })).into_response(),
            Err(e) => kube_err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn quantities_parse_exactly() {
        assert_eq!(parse_quantity("2").unwrap(), 2 * NANO);
        assert_eq!(parse_quantity("500m").unwrap(), NANO / 2);
        assert_eq!(parse_quantity("1.5").unwrap(), NANO * 3 / 2);
        assert_eq!(parse_quantity("1Gi").unwrap(), NANO << 30);
        assert_eq!(parse_quantity("1.5Gi").unwrap(), (NANO << 30) * 3 / 2);
        assert_eq!(parse_quantity("10G").unwrap(), 10 * NANO * 1_000_000_000);
        assert!(parse_quantity("1024Mi").unwrap() == parse_quantity("1Gi").unwrap());
        assert!(parse_quantity("2000m").unwrap() == parse_quantity("2").unwrap());
    }

    #[test]
    fn bad_quantities_are_rejected() {
        for bad in [
            "", " ", "-1", "abc", "1x", "1..2", ".", "1Gi2", "1e3Z", "+1",
        ] {
            assert!(parse_quantity(bad).is_err(), "{bad}");
        }
        assert!(parse_quantity("99999999999999999999999999999Ei").is_err());
    }

    #[test]
    fn hard_validation_classes() {
        assert!(
            validate_hard(&m(&[
                ("limits.cpu", "20"),
                ("limits.memory", "64Gi"),
                ("count/machines.kairon.zyvor.dev", "10"),
                ("requests.nvidia.com/gpu", "2"),
                ("requests.storage", "1Ti"),
                ("persistentvolumeclaims", "30"),
            ]))
            .is_ok()
        );
        let e = validate_hard(&m(&[
            ("limits.cpu", "-1"),
            ("pods", "1.5"),
            ("bogus", "1"),
            ("limits.nvidia.com/gpu", "1"),
            ("memory", "lots"),
        ]))
        .unwrap_err();
        assert_eq!(e.len(), 5, "{e:?}");
        assert!(e.iter().any(|x| x.contains("negative")));
        assert!(e.iter().any(|x| x.contains("whole number")));
        assert!(e.iter().any(|x| x.contains("unsupported quota resource")));
        assert!(e.iter().any(|x| x.contains("requests.<name>")));
        assert!(validate_hard(&BTreeMap::new()).is_err());
    }

    #[test]
    fn below_usage_compares_across_units() {
        let used = m(&[
            ("limits.cpu", "4000m"),
            ("limits.memory", "8Gi"),
            ("pods", "3"),
        ]);
        let low = below_usage(
            &m(&[
                ("limits.cpu", "2"),
                ("limits.memory", "16Gi"),
                ("pods", "3"),
                ("secrets", "1"),
            ]),
            &used,
        );
        assert_eq!(low.len(), 1);
        assert!(low[0].starts_with("limits.cpu") && low[0].contains("below current usage 4000m"));
        assert!(below_usage(&m(&[("limits.cpu", "4")]), &used).is_empty());
    }

    #[test]
    fn machine_usage_overrides_zero_kubernetes_usage() {
        // Kubernetes counts pods; Kairon Machines are not pods, so limits.cpu reads 0.
        let k8s = m(&[("limits.cpu", "0"), ("limits.memory", "0"), ("pods", "2")]);
        let mach = machine_usage(6000, 16 << 30, 1, 3);
        let eff = merge_used(&k8s, &mach);
        assert_eq!(eff["limits.cpu"], "6000m");
        assert_eq!(eff["limits.memory"], (16u64 << 30).to_string());
        assert_eq!(eff["count/machines.kairon.zyvor.dev"], "3");
        assert_eq!(eff["pods"], "2");
        // A larger Kubernetes figure wins.
        let eff = merge_used(&m(&[("limits.cpu", "10")]), &mach);
        assert_eq!(eff["limits.cpu"], "10");
        // Shrinking a Kairon namespace's cpu limit below the Machines' total is caught.
        let low = below_usage(&m(&[("limits.cpu", "4")]), &merge_used(&k8s, &mach));
        assert_eq!(low.len(), 1);
    }

    #[test]
    fn tenant_quota_keeps_admission_keys() {
        let full = m(&[
            ("limits.cpu", "1"),
            ("limits.memory", "1Gi"),
            ("requests.nvidia.com/gpu", "0"),
            ("count/machines.kairon.zyvor.dev", "1"),
        ]);
        assert!(missing_tenant_keys(&full, true).is_empty());
        assert_eq!(
            missing_tenant_keys(&full, false),
            ["count/virtualmachines.kubevirt.io"]
        );
        let mut cut = full.clone();
        cut.remove("limits.cpu");
        assert_eq!(missing_tenant_keys(&cut, true), ["limits.cpu"]);
    }

    fn item(t: &str) -> LimitItem {
        LimitItem {
            type_: t.into(),
            ..Default::default()
        }
    }

    #[test]
    fn limit_range_ordering_is_enforced() {
        let mut ok = item("Container");
        ok.min = m(&[("cpu", "100m")]);
        ok.default_request = m(&[("cpu", "250m")]);
        ok.default = m(&[("cpu", "500m")]);
        ok.max = m(&[("cpu", "2")]);
        assert!(validate_limit_items(&[ok.clone()]).is_ok());

        let mut bad = ok.clone();
        bad.default = m(&[("cpu", "4")]);
        let e = validate_limit_items(&[bad]).unwrap_err();
        assert!(e[0].contains("default must not exceed max"), "{e:?}");

        let mut bad = ok.clone();
        bad.min = m(&[("cpu", "1")]);
        assert!(validate_limit_items(&[bad]).is_err());
    }

    #[test]
    fn limit_range_rejects_wrong_shapes() {
        assert!(validate_limit_items(&[]).is_err());
        assert!(validate_limit_items(&[item("Node")]).is_err());
        assert!(validate_limit_items(&[item("Pod"), item("Pod")]).is_err());
        let mut pod = item("Pod");
        pod.default = m(&[("cpu", "1")]);
        assert!(validate_limit_items(&[pod]).is_err());
        let mut pvc = item("PersistentVolumeClaim");
        pvc.max = m(&[("storage", "100Gi")]);
        assert!(validate_limit_items(&[pvc.clone()]).is_ok());
        pvc.max = m(&[("cpu", "1")]);
        assert!(validate_limit_items(&[pvc]).is_err());
        let mut c = item("Container");
        c.max_limit_request_ratio = m(&[("cpu", "0.5")]);
        assert!(validate_limit_items(&[c]).is_err());
        let mut c = item("Container");
        c.max = m(&[("memory", "-1Gi")]);
        assert!(validate_limit_items(&[c]).is_err());
    }

    #[test]
    fn names() {
        assert!(valid_object_name("tenant-quota"));
        assert!(!valid_object_name("Bad_Name"));
        assert!(is_system_namespace("kube-system"));
        assert!(!is_system_namespace("prod"));
    }
}
