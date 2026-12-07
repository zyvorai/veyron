// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! VM catalog sizes: Kairon `MachineInstanceType` objects.
//!
//! * `GET    /instance-types?namespace=`  built-in series merged with what exists in the namespace
//! * `POST   /instance-types`             create a custom size
//! * `POST   /instance-types/seed`        install the built-in series into a namespace
//! * `DELETE /instance-types/:name?namespace=`
//!
//! `POST /vms` with `instance_type` sizes a VM from one of these.
//!
//! Instance types are namespaced and resolved by kairon-controller in the Machine's
//! namespace, so the built-ins are installed per namespace (automatically the first
//! time a create asks for one, see [`ensure_instance_type`]).

// The Err side is a ready-to-send HTTP response, returned straight to the client.
#![allow(clippy::result_large_err)]

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use kube::api::{Api, DeleteParams, ListParams, PostParams};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::http_server::web::SharedState;
use crate::kairon::instance_types::{self as it, BUILTIN, LABEL_BUILTIN};
use crate::kairon::{LABEL_MANAGED_BY, MachineInstanceType};

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/instance-types", get(list_types).post(create_type))
        .route("/instance-types/seed", post(seed_types))
        .route("/instance-types/:name", delete(delete_type))
        .with_state(state)
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn kube_err(e: kube::Error) -> Response {
    match &e {
        kube::Error::Api(ae) => {
            let code = match ae.code {
                404 => StatusCode::NOT_FOUND,
                409 => StatusCode::CONFLICT,
                403 if !ae.message.contains("admission webhook") => StatusCode::FORBIDDEN,
                400 | 403 | 422 => StatusCode::UNPROCESSABLE_ENTITY,
                _ => StatusCode::BAD_GATEWAY,
            };
            err(code, ae.message.clone())
        }
        _ => err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

async fn kairon_client(state: &SharedState) -> Result<kube::Client, Response> {
    if !crate::api::vm_backend::is_kairon() {
        return Err(err(
            StatusCode::NOT_IMPLEMENTED,
            "instance types need the Kairon backend",
        ));
    }
    Ok(state.read().await.kube_client.client())
}

fn ns_ok(ns: &str) -> Result<(), Response> {
    if it::valid_dns_label(ns) {
        Ok(())
    } else {
        Err(err(StatusCode::BAD_REQUEST, "invalid namespace"))
    }
}

#[derive(Deserialize)]
struct NsQuery {
    namespace: Option<String>,
}

fn ns_or_default(q: &NsQuery) -> String {
    q.namespace
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "default".into())
}

fn summarize(o: &MachineInstanceType, installed: bool) -> Value {
    let r = &o.spec.resources;
    let labels = o.metadata.labels.clone().unwrap_or_default();
    json!({
        "name": o.metadata.name.clone().unwrap_or_default(),
        "cpus": crate::kairon::parse_cpu(&r.cpu),
        "memory": r.memory,
        "maxCpu": r.max_cpu,
        "maxMemory": r.max_memory,
        "series": labels.get("veyron.io/instance-type-series"),
        "builtin": labels.get(LABEL_BUILTIN).map(String::as_str) == Some("true"),
        "installed": installed,
    })
}

async fn list_types(State(state): State<SharedState>, Query(q): Query<NsQuery>) -> Response {
    let ns = ns_or_default(&q);
    if let Err(r) = ns_ok(&ns) {
        return r;
    }
    let client = match kairon_client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let api: Api<MachineInstanceType> = Api::namespaced(client, &ns);
    let live = match api.list(&ListParams::default()).await {
        Ok(l) => l.items,
        Err(e) => return kube_err(e),
    };
    let mut items: Vec<Value> = Vec::new();
    for b in BUILTIN {
        // A built-in not yet in the namespace is still listed (installed=false) with its
        // canonical size; a live object of the same name wins, so edits show through.
        match live
            .iter()
            .find(|o| o.metadata.name.as_deref() == Some(b.name))
        {
            Some(o) => items.push(summarize(o, true)),
            None => items.push(summarize(&it::builtin_object(b, &ns), false)),
        }
    }
    for o in &live {
        let n = o.metadata.name.as_deref().unwrap_or("");
        if it::builtin(n).is_none() {
            items.push(summarize(o, true));
        }
    }
    Json(json!({ "namespace": ns, "items": items })).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateType {
    name: String,
    namespace: Option<String>,
    cpu: u32,
    memory: String,
    max_cpu: Option<u32>,
    max_memory: Option<String>,
}

async fn create_type(State(state): State<SharedState>, Json(b): Json<CreateType>) -> Response {
    let ns = b.namespace.clone().unwrap_or_else(|| "default".into());
    if let Err(r) = ns_ok(&ns) {
        return r;
    }
    if !it::valid_name(&b.name) {
        return err(StatusCode::BAD_REQUEST, "invalid instance type name");
    }
    if it::builtin(&b.name).is_some() {
        return err(
            StatusCode::CONFLICT,
            "that name belongs to a built-in size; use POST /instance-types/seed to install it",
        );
    }
    let resources = match it::custom_resources(b.cpu, &b.memory, b.max_cpu, b.max_memory.as_deref())
    {
        Ok(r) => r,
        Err(m) => return err(StatusCode::UNPROCESSABLE_ENTITY, m),
    };
    let client = match kairon_client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let mut o = MachineInstanceType::new(
        &b.name,
        crate::kairon::MachineInstanceTypeSpec { resources },
    );
    o.metadata.namespace = Some(ns.clone());
    o.metadata
        .labels
        .get_or_insert_with(Default::default)
        .insert(LABEL_MANAGED_BY.into(), "veyron".into());
    let api: Api<MachineInstanceType> = Api::namespaced(client, &ns);
    match api.create(&PostParams::default(), &o).await {
        Ok(created) => (StatusCode::CREATED, Json(summarize(&created, true))).into_response(),
        Err(e) => kube_err(e),
    }
}

#[derive(Deserialize)]
struct SeedBody {
    namespace: Option<String>,
}

async fn seed_types(State(state): State<SharedState>, Json(b): Json<SeedBody>) -> Response {
    let ns = b.namespace.unwrap_or_else(|| "default".into());
    if let Err(r) = ns_ok(&ns) {
        return r;
    }
    let client = match kairon_client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let api: Api<MachineInstanceType> = Api::namespaced(client, &ns);
    let mut created = Vec::new();
    let mut existing = Vec::new();
    for b in BUILTIN {
        match api
            .create(&PostParams::default(), &it::builtin_object(b, &ns))
            .await
        {
            Ok(_) => created.push(b.name),
            Err(kube::Error::Api(ae)) if ae.code == 409 => existing.push(b.name),
            Err(e) => return kube_err(e),
        }
    }
    Json(json!({ "namespace": ns, "created": created, "existing": existing })).into_response()
}

async fn delete_type(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Query(q): Query<NsQuery>,
) -> Response {
    let ns = ns_or_default(&q);
    if let Err(r) = ns_ok(&ns) {
        return r;
    }
    let client = match kairon_client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let api: Api<MachineInstanceType> = Api::namespaced(client, &ns);
    match api.delete(&name, &DeleteParams::default()).await {
        Ok(_) => Json(json!({ "deleted": name, "namespace": ns })).into_response(),
        Err(e) => kube_err(e),
    }
}

/// Make sure `name` exists in `ns` before a Machine references it: a built-in size is
/// installed on demand, anything else must already exist. Returns the instance type's
/// resources so create can still describe the size in its response.
pub async fn ensure_instance_type(
    client: &kube::Client,
    ns: &str,
    name: &str,
) -> Result<crate::kairon::MachineResources, (u16, String)> {
    let api: Api<MachineInstanceType> = Api::namespaced(client.clone(), ns);
    match api.get_opt(name).await {
        Ok(Some(o)) => return Ok(o.spec.resources),
        Ok(None) => {}
        Err(e) => return Err((502, format!("reading instance type '{name}': {e}"))),
    }
    let Some(b) = it::builtin(name) else {
        return Err((
            404,
            format!("instance type '{name}' does not exist in namespace '{ns}'"),
        ));
    };
    match api
        .create(&PostParams::default(), &it::builtin_object(b, ns))
        .await
    {
        Ok(o) => Ok(o.spec.resources),
        // Lost a race with another create: the object is there now.
        Err(kube::Error::Api(ae)) if ae.code == 409 => Ok(it::builtin_resources(b)),
        Err(e) => Err((502, format!("installing instance type '{name}': {e}"))),
    }
}

/// Point a create request's config at instance type `name`. Unless the request sized the VM
/// explicitly, the config's own memory is cleared so the converter leaves `spec.resources`
/// to kairon-controller (which resolves the type, including its hot-plug ceilings); the
/// resolved size is recorded in an annotation for tenant quota admission.
pub async fn apply_instance_type(
    client: &kube::Client,
    ns: &str,
    name: &str,
    config: &mut crate::config::VMConfig,
    explicit_size: bool,
) -> Result<(), (u16, String)> {
    if !it::valid_name(name) {
        return Err((400, format!("invalid instance type name '{name}'")));
    }
    let resolved = ensure_instance_type(client, ns, name).await?;
    config.instancetype = Some(crate::config::VmMatcherRef {
        name: name.to_string(),
        kind: Some("MachineInstanceType".into()),
        infer_from_volume: None,
    });
    if !explicit_size {
        config.memory.size = String::new();
    }
    config.annotations.insert(
        it::ANN_RESOLVED_SIZE.to_string(),
        serde_json::to_string(&resolved).unwrap_or_default(),
    );
    Ok(())
}
