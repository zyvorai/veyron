// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Kairon-only VM controls that live on CRDs rather than the relay: migration
//! recovery, idle/lifetime lifecycle, placement, per-VM network policy, and
//! read-only views of claims, quotas, disruption budgets and migration policies.

// The Err side is a ready-to-send HTTP response, returned straight to the client.
#![allow(clippy::result_large_err)]

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use kube::api::{
    Api, ApiResource, DeleteParams, DynamicObject, ListParams, Patch, PatchParams, PostParams,
};
use kube::core::GroupVersionKind;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::http_server::web::SharedState;
use crate::kairon::{
    LABEL_MANAGED_BY, LifecycleSpec, Machine, MachineMigration, MigrationRecovery, PlacementSpec,
};

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route(
            "/vms/:ns/:name/migrations/:mig/recovery",
            post(migration_recovery),
        )
        .route(
            "/vms/:ns/:name/lifecycle",
            get(get_lifecycle).put(put_lifecycle),
        )
        .route(
            "/vms/:ns/:name/placement",
            get(get_placement).put(put_placement),
        )
        .route(
            "/vms/:ns/:name/network-policy",
            get(get_policy).put(put_policy).delete(delete_policy),
        )
        .route("/kairon/advice/migrations", get(migration_advice))
        .route("/kairon/fleet/:kind", post(fleet_create))
        .route(
            "/kairon/fleet/:kind/:ns/:name",
            axum::routing::delete(fleet_delete),
        )
        .route("/kairon/:kind", get(list_kind))
        .with_state(state)
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

/// Kubernetes API errors keep their status (admission-webhook denials are 4xx).
fn kube_err(e: kube::Error) -> Response {
    match &e {
        kube::Error::Api(ae) => {
            let code = match ae.code {
                404 => StatusCode::NOT_FOUND,
                409 => StatusCode::CONFLICT,
                // A 403 is either an admission-webhook denial (the caller's spec was refused)
                // or Veyron's own RBAC; only the first is the caller's to fix.
                403 if !ae.message.contains("admission webhook") => StatusCode::FORBIDDEN,
                400 | 403 | 422 => StatusCode::UNPROCESSABLE_ENTITY,
                _ => StatusCode::BAD_GATEWAY,
            };
            err(code, ae.message.clone())
        }
        _ => err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

async fn client(state: &SharedState) -> Result<kube::Client, Response> {
    if !crate::api::vm_backend::is_kairon() {
        return Err(err(
            StatusCode::NOT_IMPLEMENTED,
            "this operation requires the Kairon backend",
        ));
    }
    Ok(state.read().await.kube_client.client())
}

fn machines(c: &kube::Client, ns: &str) -> Api<Machine> {
    Api::namespaced(c.clone(), ns)
}

// ── Migration recovery ─────────────────────────────────────────────

const RECOVERY_ACTIONS: &[&str] = &[
    "ConfirmDestinationCommitted",
    "ConfirmDestinationNotCommitted",
    "ForceAbort",
];
const RECOVERY_DIAGNOSES: &[&str] = &["DestinationCommitted", "DestinationNotCommitted", "Unknown"];

fn validate_recovery(r: &MigrationRecovery) -> Result<(), String> {
    if !RECOVERY_ACTIONS.contains(&r.action.as_str()) {
        return Err(format!("action must be one of {RECOVERY_ACTIONS:?}"));
    }
    if !RECOVERY_DIAGNOSES.contains(&r.acknowledged_diagnosis.as_str()) {
        return Err(format!(
            "acknowledged_diagnosis must be one of {RECOVERY_DIAGNOSES:?}"
        ));
    }
    if r.reason.trim().is_empty() {
        return Err("reason is required".into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct RecoveryBody {
    action: String,
    acknowledged_diagnosis: String,
    reason: String,
}

async fn migration_recovery(
    State(state): State<SharedState>,
    Path((ns, name, mig)): Path<(String, String, String)>,
    Json(body): Json<RecoveryBody>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let rec = MigrationRecovery {
        action: body.action,
        acknowledged_diagnosis: body.acknowledged_diagnosis,
        reason: body.reason,
    };
    if let Err(m) = validate_recovery(&rec) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, m);
    }
    let api: Api<MachineMigration> = Api::namespaced(c, &ns);
    let existing = match api.get(&mig).await {
        Ok(m) => m,
        Err(e) => return kube_err(e),
    };
    if existing.spec.machine_name != name {
        return err(
            StatusCode::NOT_FOUND,
            format!("migration {mig} does not belong to VM {name}"),
        );
    }
    let patch = json!({ "spec": { "recovery": rec } });
    match api
        .patch(&mig, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        Ok(_) => Json(json!({ "migration": mig, "recovery": rec })).into_response(),
        Err(e) => kube_err(e),
    }
}

// ── Lifecycle / placement ──────────────────────────────────────────

async fn get_machine(c: &kube::Client, ns: &str, name: &str) -> Result<Machine, Response> {
    machines(c, ns).get(name).await.map_err(kube_err)
}

async fn get_lifecycle(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    match get_machine(&c, &ns, &name).await {
        Ok(m) => Json(json!({ "lifecycle": m.spec.lifecycle })).into_response(),
        Err(r) => r,
    }
}

const IDLE_ACTIONS: &[&str] = &["Pause", "Hibernate", "Halt", "Stop", "Delete"];

fn validate_lifecycle(l: &LifecycleSpec) -> Result<(), String> {
    if let Some(a) = &l.idle_action
        && !IDLE_ACTIONS.contains(&a.as_str())
    {
        return Err(format!("idle_action must be one of {IDLE_ACTIONS:?}"));
    }
    if l.idle_timeout_seconds == Some(0) || l.max_lifetime_seconds == Some(0) {
        return Err("timeouts must be positive; omit a field to leave it unset".into());
    }
    Ok(())
}

/// `PUT` replaces the whole block; an empty object clears it.
async fn put_lifecycle(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Json(body): Json<LifecycleSpec>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(m) = validate_lifecycle(&body) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, m);
    }
    let value = if body == LifecycleSpec::default() {
        Value::Null
    } else {
        json!(body)
    };
    let patch = json!({ "spec": { "lifecycle": value } });
    match machines(&c, &ns)
        .patch(&name, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        Ok(m) => Json(json!({ "lifecycle": m.spec.lifecycle })).into_response(),
        Err(e) => kube_err(e),
    }
}

async fn get_placement(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    match get_machine(&c, &ns, &name).await {
        Ok(m) => Json(json!({
            "placement": m.spec.placement,
            "node": m.status.as_ref().and_then(|s| s.node_name.clone()),
        }))
        .into_response(),
        Err(r) => r,
    }
}

fn validate_placement(p: &PlacementSpec) -> Result<(), String> {
    for t in p
        .affinity
        .iter()
        .chain(&p.anti_affinity)
        .chain(&p.preferred_affinity)
        .chain(&p.preferred_anti_affinity)
    {
        if t.topology_key.as_deref().unwrap_or("").is_empty() {
            return Err("every (anti-)affinity term needs a topology_key".into());
        }
    }
    for t in p
        .preferred_affinity
        .iter()
        .chain(&p.preferred_anti_affinity)
    {
        if !(1..=100).contains(&t.weight.unwrap_or(1)) {
            return Err("preferred term weight must be 1-100".into());
        }
    }
    Ok(())
}

/// Replaces `spec.placement`. Kairon's admission webhook can still refuse it
/// (e.g. a `maxSkew` the fleet cannot meet); that denial comes back as 422.
async fn put_placement(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Json(body): Json<PlacementSpec>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(m) = validate_placement(&body) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, m);
    }
    let value = if body == PlacementSpec::default() {
        Value::Null
    } else {
        json!(body)
    };
    let patch = json!({ "spec": { "placement": value } });
    match machines(&c, &ns)
        .patch(&name, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        Ok(m) => Json(json!({ "placement": m.spec.placement })).into_response(),
        Err(e) => kube_err(e),
    }
}

// ── Network policy ─────────────────────────────────────────────────

const POLICY_KEYS: &[&str] = &[
    "defaultAllow",
    "allowCidrs",
    "denyCidrs",
    "allowPorts",
    "maxEgressMbps",
    "maxEgressPps",
    "allowFqdns",
    "auditMode",
    "allowIcmp",
    "sampleRate",
    "allowSNI",
    "allowDNS",
    "maxIngressMbps",
    "maxIngressPps",
];

fn dyn_api(c: &kube::Client, ns: &str, kind: &str, plural: &str) -> Api<DynamicObject> {
    let gvk = GroupVersionKind::gvk("kairon.zyvor.dev", "v1beta1", kind);
    Api::namespaced_with(
        c.clone(),
        ns,
        &ApiResource::from_gvk_with_plural(&gvk, plural),
    )
}

fn policy_name(vm: &str) -> String {
    format!("{vm}-netpol")
}

fn validate_policy(p: &Value) -> Result<(), String> {
    let obj = p.as_object().ok_or("policy must be an object")?;
    if let Some(bad) = obj.keys().find(|k| !POLICY_KEYS.contains(&k.as_str())) {
        return Err(format!("unknown policy field '{bad}'"));
    }
    for k in ["maxIngressMbps", "maxIngressPps"] {
        if obj.get(k).and_then(Value::as_u64) == Some(0) {
            return Err(format!("{k} must be at least 1; omit it for no limit"));
        }
    }
    Ok(())
}

async fn get_policy(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    match dyn_api(&c, &ns, "MachineNetworkPolicy", "machinenetworkpolicies")
        .get_opt(&policy_name(&name))
        .await
    {
        // A deleted policy lingers while kairon removes its enforcement; it is already off.
        Ok(Some(o)) if o.metadata.deletion_timestamp.is_none() => Json(json!({
            "policy": o.data.get("spec").and_then(|s| s.get("policy")),
            "status": o.data.get("status"),
        }))
        .into_response(),
        Ok(_) => err(StatusCode::NOT_FOUND, "no network policy for this VM"),
        Err(e) => kube_err(e),
    }
}

/// Body is the `policy` block (allowCidrs, allowFqdns, allowSNI, allowDNS,
/// maxEgressMbps, maxIngressMbps, ...); unknown fields are refused so typos
/// don't silently leave a VM open.
async fn put_policy(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Json(policy): Json<Value>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(m) = validate_policy(&policy) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, m);
    }
    if let Err(r) = get_machine(&c, &ns, &name).await {
        return r;
    }
    let api = dyn_api(&c, &ns, "MachineNetworkPolicy", "machinenetworkpolicies");
    let pname = policy_name(&name);
    let spec = json!({ "machineName": name, "policy": policy });
    let res = match api.get_opt(&pname).await {
        Ok(Some(o)) if o.metadata.deletion_timestamp.is_some() => {
            return err(
                StatusCode::CONFLICT,
                "the previous network policy is still being removed; retry shortly",
            );
        }
        Ok(Some(_)) => {
            api.patch(
                &pname,
                &PatchParams::default(),
                &Patch::Merge(&json!({ "spec": spec })),
            )
            .await
        }
        Ok(None) => {
            let obj: DynamicObject = match serde_json::from_value(json!({
                "apiVersion": "kairon.zyvor.dev/v1beta1",
                "kind": "MachineNetworkPolicy",
                "metadata": {
                    "name": pname,
                    "namespace": ns,
                    "labels": {LABEL_MANAGED_BY: "veyron"},
                },
                "spec": spec,
            })) {
                Ok(o) => o,
                Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            };
            api.create(&PostParams::default(), &obj).await
        }
        Err(e) => Err(e),
    };
    match res {
        Ok(o) => Json(json!({
            "name": o.metadata.name,
            "policy": o.data.get("spec").and_then(|s| s.get("policy")),
        }))
        .into_response(),
        Err(e) => kube_err(e),
    }
}

async fn delete_policy(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    match dyn_api(&c, &ns, "MachineNetworkPolicy", "machinenetworkpolicies")
        .delete(&policy_name(&name), &DeleteParams::default())
        .await
    {
        Ok(_) => Json(json!({ "deleted": policy_name(&name) })).into_response(),
        Err(e) => kube_err(e),
    }
}

// ── Claims, quotas, budgets, migration policies (read-only) ───────

/// Where one Kairon kind lives. The core kinds are `kairon.zyvor.dev/v1beta1`; the enterprise
/// fleet kinds are a separate group (`fleet.kairon.zyvor.dev/v1alpha1`) and two core kinds are
/// cluster-scoped, so the API group, version and scope must come from the table, not a default.
#[derive(Debug, Clone, Copy)]
struct KindInfo {
    slug: &'static str,
    kind: &'static str,
    plural: &'static str,
    group: &'static str,
    version: &'static str,
    namespaced: bool,
    /// May be created and deleted through `/kairon/fleet/:slug`. Ledgers are written by the
    /// controller, and action approvals and node-fence requests need Kairon's own authenticated
    /// approval flow, so those stay read-only here.
    writable: bool,
}

const CORE: &str = "kairon.zyvor.dev";
const FLEET: &str = "fleet.kairon.zyvor.dev";

const fn core(
    slug: &'static str,
    kind: &'static str,
    plural: &'static str,
    namespaced: bool,
) -> KindInfo {
    KindInfo {
        slug,
        kind,
        plural,
        group: CORE,
        version: "v1beta1",
        namespaced,
        writable: false,
    }
}

const fn fleet(
    slug: &'static str,
    kind: &'static str,
    plural: &'static str,
    writable: bool,
) -> KindInfo {
    KindInfo {
        slug,
        kind,
        plural,
        group: FLEET,
        version: "v1alpha1",
        namespaced: true,
        writable,
    }
}

const KINDS: &[KindInfo] = &[
    core("claims", "MachineClaim", "machineclaims", true),
    core("quotas", "MachineQuota", "machinequotas", true),
    core(
        "disruption-budgets",
        "MachineDisruptionBudget",
        "machinedisruptionbudgets",
        true,
    ),
    core(
        "migration-policies",
        "MigrationPolicy",
        "migrationpolicies",
        true,
    ),
    core(
        "backup-policies",
        "MachineBackupPolicy",
        "machinebackuppolicies",
        true,
    ),
    core(
        "protection-plans",
        "MachineProtectionPlan",
        "machineprotectionplans",
        true,
    ),
    core(
        "accelerator-profiles",
        "MachineAcceleratorProfile",
        "machineacceleratorprofiles",
        false,
    ),
    core("node-topologies", "NodeTopology", "nodetopologies", false),
    fleet(
        "virtual-networks",
        "MachineVirtualNetwork",
        "machinevirtualnetworks",
        true,
    ),
    fleet(
        "network-claims",
        "MachineNetworkClaim",
        "machinenetworkclaims",
        true,
    ),
    fleet(
        "balance-policies",
        "MachineBalancePolicy",
        "machinebalancepolicies",
        true,
    ),
    fleet(
        "autoscalers",
        "MachineAutoscaler",
        "machineautoscalers",
        true,
    ),
    fleet(
        "recovery-plans",
        "MachineRecoveryPlan",
        "machinerecoveryplans",
        true,
    ),
    fleet("ha-profiles", "MachineHAProfile", "machinehaprofiles", true),
    fleet(
        "backup-groups",
        "MachineBackupGroup",
        "machinebackupgroups",
        true,
    ),
    fleet(
        "import-plans",
        "MachineImportPlan",
        "machineimportplans",
        true,
    ),
    fleet(
        "template-versions",
        "MachineTemplateVersion",
        "machinetemplateversions",
        true,
    ),
    fleet(
        "template-claims",
        "MachineTemplateClaim",
        "machinetemplateclaims",
        true,
    ),
    fleet(
        "usage-ledgers",
        "MachineUsageLedger",
        "machineusageledgers",
        false,
    ),
    fleet(
        "node-fence-requests",
        "NodeFenceRequest",
        "nodefencerequests",
        false,
    ),
    fleet(
        "action-approvals",
        "MachineActionApproval",
        "machineactionapprovals",
        false,
    ),
];

fn kind_info(slug: &str) -> Option<KindInfo> {
    KINDS.iter().copied().find(|k| k.slug == slug)
}

fn kind_api(c: kube::Client, k: &KindInfo, ns: Option<&str>) -> Api<DynamicObject> {
    let gvk = GroupVersionKind::gvk(k.group, k.version, k.kind);
    let ar = ApiResource::from_gvk_with_plural(&gvk, k.plural);
    match ns {
        // A cluster-scoped kind ignores any namespace filter.
        Some(ns) if k.namespaced && !ns.is_empty() && ns != "all" => {
            Api::namespaced_with(c, ns, &ar)
        }
        _ => Api::all_with(c, &ar),
    }
}

fn unknown_kind() -> Response {
    let known: Vec<&str> = KINDS.iter().map(|k| k.slug).collect();
    err(
        StatusCode::NOT_FOUND,
        format!("kind must be one of {}", known.join(", ")),
    )
}

#[derive(Deserialize)]
struct NsQuery {
    namespace: Option<String>,
}

async fn list_kind(
    State(state): State<SharedState>,
    Path(kind): Path<String>,
    Query(q): Query<NsQuery>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Some(k) = kind_info(&kind) else {
        return unknown_kind();
    };
    let api = kind_api(c, &k, q.namespace.as_deref());
    match api.list(&ListParams::default()).await {
        Ok(l) => Json(json!({
            "kind": k.kind,
            "group": k.group,
            "items": l.items.iter().map(|o| json!({
                "name": o.metadata.name,
                "namespace": o.metadata.namespace,
                "spec": o.data.get("spec"),
                "status": o.data.get("status"),
            })).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(e) => kube_err(e),
    }
}

#[derive(Deserialize)]
struct FleetCreate {
    name: String,
    #[serde(default)]
    namespace: Option<String>,
    spec: Value,
}

/// Create a fleet object. Kairon's admission webhook validates the spec; a denial comes back
/// as 422 with its message.
async fn fleet_create(
    State(state): State<SharedState>,
    Path(kind): Path<String>,
    Json(req): Json<FleetCreate>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Some(k) = kind_info(&kind).filter(|k| k.group == FLEET && k.writable) else {
        return err(
            StatusCode::NOT_FOUND,
            "not a writable fleet kind (usage ledgers, node fence requests and action approvals are read-only here)",
        );
    };
    if !valid_dns_label(&req.name) {
        return err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "name must be a lowercase DNS label",
        );
    }
    let ns = req.namespace.unwrap_or_else(|| "default".into());
    if !valid_dns_label(&ns) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "invalid namespace");
    }
    if !req.spec.is_object() {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "spec must be an object");
    }
    let obj: DynamicObject = match serde_json::from_value(json!({
        "apiVersion": format!("{}/{}", k.group, k.version),
        "kind": k.kind,
        "metadata": {
            "name": req.name,
            "namespace": ns,
            "labels": {LABEL_MANAGED_BY: "veyron"},
        },
        "spec": req.spec,
    })) {
        Ok(o) => o,
        Err(e) => return err(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()),
    };
    match kind_api(c, &k, Some(&ns))
        .create(&PostParams::default(), &obj)
        .await
    {
        Ok(o) => (
            StatusCode::CREATED,
            Json(json!({"name": o.metadata.name, "namespace": ns, "kind": k.kind})),
        )
            .into_response(),
        Err(e) => kube_err(e),
    }
}

async fn fleet_delete(
    State(state): State<SharedState>,
    Path((kind, ns, name)): Path<(String, String, String)>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Some(k) = kind_info(&kind).filter(|k| k.group == FLEET && k.writable) else {
        return err(StatusCode::NOT_FOUND, "not a writable fleet kind");
    };
    match kind_api(c, &k, Some(&ns))
        .delete(&name, &DeleteParams::default())
        .await
    {
        Ok(_) => Json(json!({"deleted": name, "kind": k.kind})).into_response(),
        Err(e) => kube_err(e),
    }
}

fn valid_dns_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

// ── Migration advisor ──────────────────────────────────────────────

fn psi(v: &Value, ptr: &str) -> f64 {
    v.pointer(ptr).and_then(Value::as_f64).unwrap_or(0.0)
}

async fn sample_node(client: &kube::Client, node: &str) -> crate::kairon::advisor::NodeLoad {
    use crate::kairon::relay::RelayTarget;
    let mut load = crate::kairon::advisor::NodeLoad {
        name: node.to_string(),
        ..Default::default()
    };
    let target = match RelayTarget::for_node(client, node).await {
        Ok(t) => t,
        Err(e) => {
            load.error = Some(format!("{e:#}"));
            return load;
        }
    };
    match target
        .call_node(reqwest::Method::GET, "host-pressure", "", None)
        .await
    {
        Ok(p) => {
            load.cpu_psi = psi(&p, "/cpu_some/avg60");
            load.mem_psi = psi(&p, "/memory_some/avg60");
            load.io_psi = psi(&p, "/io_some/avg60");
        }
        Err(e) => {
            load.error = Some(format!("{e:#}"));
            return load;
        }
    }
    // Memory is a best effort: PSI alone still marks a node hot.
    if let Ok(m) = target
        .call_node(reqwest::Method::GET, "host-memory", "", None)
        .await
    {
        load.mem_total_mib = m.get("mem_total_mib").and_then(Value::as_u64);
        load.mem_available_mib = m.get("mem_available_mib").and_then(Value::as_u64);
    }
    load
}

/// Which running VMs to move off nodes that are stalling, and where. Advice only:
/// each entry carries the `POST …/migrate` body that would carry it out.
async fn migration_advice(State(state): State<SharedState>) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let (advice, nodes) = match compute_advice(&c).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    Json(json!({
        "advice": advice,
        "nodes": nodes,
        "note": "Advice only. Run each entry's request with POST /vms/:ns/:name/migrate, or apply with POST /kairon/advice/migrations/apply.",
    }))
    .into_response()
}

/// Sample every node that hosts a Machine and run the advisor over it. Shared with the
/// rebalance apply route so both see exactly the same advice.
pub(crate) async fn compute_advice(
    c: &kube::Client,
) -> Result<
    (
        Vec<crate::kairon::advisor::Advice>,
        Vec<crate::kairon::advisor::NodeLoad>,
    ),
    Response,
> {
    let machines = match Api::<Machine>::all(c.clone())
        .list(&ListParams::default())
        .await
    {
        Ok(l) => l.items,
        Err(e) => return Err(kube_err(e)),
    };
    let mut node_names: Vec<String> = machines
        .iter()
        .filter_map(|m| m.status.as_ref().and_then(|s| s.node_name.clone()))
        .filter(|n| !n.is_empty())
        .collect();
    node_names.sort();
    node_names.dedup();
    let vms: Vec<crate::kairon::advisor::VmLoad> = machines
        .iter()
        .filter_map(|m| {
            Some(crate::kairon::advisor::VmLoad {
                namespace: m.namespace().to_string(),
                name: m.name().to_string(),
                node: m.status.as_ref()?.node_name.clone()?,
                memory_mib: m.memory_bytes() / (1024 * 1024),
                running: m.is_running(),
                passthrough: m.has_device_claims(),
            })
        })
        .collect();
    let mut nodes = Vec::new();
    for n in &node_names {
        nodes.push(sample_node(c, n).await);
    }
    let advice = crate::kairon::advisor::advise(&nodes, &vms);
    Ok((advice, nodes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::AffinityTerm;

    #[test]
    fn recovery_requires_known_action_and_reason() {
        let ok = MigrationRecovery {
            action: "ForceAbort".into(),
            acknowledged_diagnosis: "Unknown".into(),
            reason: "node lost".into(),
        };
        assert!(validate_recovery(&ok).is_ok());
        let mut bad = ok.clone();
        bad.action = "Nuke".into();
        assert!(validate_recovery(&bad).is_err());
        let mut bad = ok;
        bad.reason = "  ".into();
        assert!(validate_recovery(&bad).is_err());
    }

    #[test]
    fn lifecycle_rejects_unknown_idle_action_and_zero() {
        let l = LifecycleSpec {
            idle_action: Some("Explode".into()),
            ..Default::default()
        };
        assert!(validate_lifecycle(&l).is_err());
        let l = LifecycleSpec {
            idle_timeout_seconds: Some(0),
            ..Default::default()
        };
        assert!(validate_lifecycle(&l).is_err());
        let l = LifecycleSpec {
            idle_action: Some("Pause".into()),
            idle_timeout_seconds: Some(300),
            ..Default::default()
        };
        assert!(validate_lifecycle(&l).is_ok());
    }

    #[test]
    fn placement_terms_need_topology_key_and_sane_weight() {
        let mut p = PlacementSpec::default();
        p.anti_affinity.push(AffinityTerm::default());
        assert!(validate_placement(&p).is_err());
        let mut p = PlacementSpec::default();
        p.preferred_affinity.push(AffinityTerm {
            weight: Some(500),
            topology_key: Some("kubernetes.io/hostname".into()),
            ..Default::default()
        });
        assert!(validate_placement(&p).is_err());
        p.preferred_affinity[0].weight = Some(50);
        assert!(validate_placement(&p).is_ok());
    }

    #[test]
    fn every_listed_kind_is_a_known_plural() {
        for k in KINDS {
            assert!(
                crate::kairon::ALL_PLURALS.contains(&k.plural),
                "{}",
                k.plural
            );
        }
        assert!(kind_info("nope").is_none());
    }

    #[test]
    fn fleet_kinds_use_the_fleet_group_and_core_kinds_do_not() {
        // These were queried under kairon.zyvor.dev/v1beta1 before and would have 404ed.
        for slug in [
            "virtual-networks",
            "balance-policies",
            "autoscalers",
            "recovery-plans",
            "ha-profiles",
            "usage-ledgers",
        ] {
            let k = kind_info(slug).unwrap();
            assert_eq!((k.group, k.version), (FLEET, "v1alpha1"), "{slug}");
        }
        for slug in ["claims", "quotas", "backup-policies", "node-topologies"] {
            assert_eq!(kind_info(slug).unwrap().group, CORE, "{slug}");
        }
    }

    #[test]
    fn cluster_scoped_kinds_ignore_the_namespace_filter() {
        let cluster: Vec<&str> = KINDS
            .iter()
            .filter(|k| !k.namespaced && k.group == CORE)
            .map(|k| k.slug)
            .collect();
        assert_eq!(cluster, ["accelerator-profiles", "node-topologies"]);
    }

    #[test]
    fn only_policy_style_fleet_kinds_are_writable() {
        for k in KINDS.iter().filter(|k| k.writable) {
            assert_eq!(k.group, FLEET, "{}", k.slug);
        }
        for slug in [
            "usage-ledgers",
            "node-fence-requests",
            "action-approvals",
            "claims",
        ] {
            assert!(!kind_info(slug).unwrap().writable, "{slug}");
        }
        assert!(kind_info("ha-profiles").unwrap().writable);
    }

    fn api_error(code: u16, message: &str) -> kube::Error {
        kube::Error::Api(kube::core::ErrorResponse {
            status: "Failure".into(),
            message: message.into(),
            reason: String::new(),
            code,
        })
    }

    #[test]
    fn rbac_denials_are_403_but_webhook_denials_are_422() {
        // Veyron's own ServiceAccount lacking a permission is not the caller's mistake.
        let rbac = kube_err(api_error(
            403,
            "machinehaprofiles.fleet.kairon.zyvor.dev is forbidden: cannot list resource",
        ));
        assert_eq!(rbac.status(), StatusCode::FORBIDDEN);
        let webhook = kube_err(api_error(
            403,
            "admission webhook \"validate.kairon.zyvor.dev\" denied the request: bad spec",
        ));
        assert_eq!(webhook.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            kube_err(api_error(422, "invalid")).status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            kube_err(api_error(404, "nf")).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            kube_err(api_error(409, "dup")).status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            kube_err(api_error(500, "boom")).status(),
            StatusCode::BAD_GATEWAY
        );
    }

    #[test]
    fn dns_label_validation() {
        assert!(valid_dns_label("ha-1"));
        assert!(!valid_dns_label("Ha"));
        assert!(!valid_dns_label("-a"));
        assert!(!valid_dns_label(""));
    }

    #[test]
    fn policy_refuses_unknown_fields() {
        assert!(validate_policy(&json!({"allowFqdns": ["a.com"]})).is_ok());
        assert!(validate_policy(&json!({"allowFqdn": ["a.com"]})).is_err());
        assert!(validate_policy(&json!({"maxIngressMbps": 0})).is_err());
        assert!(validate_policy(&json!([])).is_err());
    }
}
