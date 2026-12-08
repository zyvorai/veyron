// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! CPU/memory resize of a Kairon Machine.
//!
//! * `GET  /vms/:ns/:name/resize`  current size and hot-add ceilings
//! * `POST /vms/:ns/:name/resize`  `{cpus?, memory?, mode?: auto|cold|hot}`
//!
//! Hot goes through the existing Kairon hot-plug (grow-only, inside `maxCpu`/`maxMemory`);
//! cold stops the Machine, patches `spec.resources` and starts it again, because
//! kairon-controller treats a resources change on a running Machine as a hot-plug.
//! `auto` never restarts a running VM: it goes hot or refuses with 409.

// The Err side is a ready-to-send HTTP response, returned straight to the client.
#![allow(clippy::result_large_err)]

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use kube::api::{Api, Patch, PatchParams};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

use crate::api::http_server::web::SharedState;
use crate::kairon::Machine;
use crate::kairon::resize::{self as rz, ResizeError, ResizeMode};

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/vms/:ns/:name/resize", get(resize_info).post(resize_vm))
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
    Ok(state.read().await.kube_client.client())
}

/// A tenant budget refusal is a conflict the user can act on; anything else is upstream.
fn admission_status(e: &anyhow::Error) -> StatusCode {
    if e.is::<crate::api::tenant_admission::QuotaExceeded>() {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_GATEWAY
    }
}

fn ns_ok(ns: &str) -> Result<(), Response> {
    if rz::valid_dns_label(ns) {
        Ok(())
    } else {
        Err(err(StatusCode::BAD_REQUEST, "invalid namespace"))
    }
}

#[derive(Deserialize)]
struct ResizeBody {
    cpus: Option<u32>,
    memory: Option<String>,
    /// `auto` (default), `cold` or `hot`.
    mode: Option<String>,
}

async fn resize_info(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    if let Err(r) = ns_ok(&ns) {
        return r;
    }
    let client = match kairon_client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let machines: Api<Machine> = Api::namespaced(client, &ns);
    match machines.get(&name).await {
        Ok(m) => {
            let r = &m.spec.resources;
            Json(json!({
                "running": m.is_running(),
                "phase": m.printable_status(),
                "cpus": crate::kairon::parse_cpu(&r.cpu).max(1),
                "memory": r.memory,
                "maxCpu": r.max_cpu.as_deref().map(crate::kairon::parse_cpu),
                "maxMemory": r.max_memory,
                "instanceType": m.spec.instance_type_name,
            }))
            .into_response()
        }
        Err(e) => kube_err(e),
    }
}

const STOP_WAIT: Duration = Duration::from_secs(90);

async fn resize_vm(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Json(b): Json<ResizeBody>,
) -> Response {
    if let Err(r) = ns_ok(&ns) {
        return r;
    }
    if !rz::valid_dns_label(&name) {
        return err(StatusCode::BAD_REQUEST, "invalid name");
    }
    let kube = match kairon_client(&state).await {
        Ok(_) => state.read().await.kube_client.clone(),
        Err(r) => return r,
    };
    let machines: Api<Machine> = Api::namespaced(kube.client(), &ns);
    let m = match machines.get(&name).await {
        Ok(m) => m,
        Err(e) => return kube_err(e),
    };
    let plan = match rz::plan_resize(
        &m.spec.resources,
        m.is_running(),
        b.cpus,
        b.memory.as_deref(),
        b.mode.as_deref(),
    ) {
        Ok(p) => p,
        Err(ResizeError::Invalid(msg)) => return err(StatusCode::UNPROCESSABLE_ENTITY, msg),
        Err(ResizeError::Conflict(msg)) => return err(StatusCode::CONFLICT, msg),
    };
    let backend = crate::api::vm_backend::VmBackend::for_client(&kube);
    let mut notes = plan.notes.clone();
    if m.spec.instance_type_name.is_some() {
        notes.push(format!(
            "this Machine references instance type '{}'; its spec.resources now hold the \
             resized values",
            m.spec.instance_type_name.as_deref().unwrap_or("")
        ));
    }

    // A cold resize asks for budget before it stops anything. Hot resizes ask inside hotplug.
    let hold = if plan.mode == ResizeMode::Cold {
        let mut target = m.clone();
        target.metadata.namespace = Some(ns.clone());
        target.spec.resources.cpu = plan.cpus.to_string();
        target.spec.resources.memory = plan.memory.clone();
        match crate::api::tenant_admission::reserve_resize(&kube, &m, &target).await {
            Ok(hold) => hold,
            Err(e) => return err(admission_status(&e), format!("{e:#}")),
        }
    } else {
        None
    };

    let result: Result<(), (StatusCode, String)> = match (plan.mode, plan.needs_power_cycle) {
        (ResizeMode::Hot, _) => backend
            .hotplug(&ns, &name, b.cpus, b.memory.as_deref())
            .await
            .map_err(|e| (admission_status(&e), format!("{e:#}"))),
        (ResizeMode::Cold, false) => patch_resources(&machines, &name, &plan)
            .await
            .map_err(|e| (StatusCode::BAD_GATEWAY, e)),
        (ResizeMode::Cold, true) => cold_resize(&backend, &machines, &ns, &name, &plan).await,
    };
    if let Some(hold) = hold {
        hold.release().await;
    }
    match result {
        Ok(()) => Json(json!({
            "ok": true,
            "vm": name,
            "namespace": ns,
            "mode": plan.mode,
            "cpus": plan.cpus,
            "memory": plan.memory,
            "restarted": plan.needs_power_cycle,
            "notes": notes,
        }))
        .into_response(),
        Err((status, e)) => err(status, e),
    }
}

/// kairon-controller treats a spec.resources change on a running Machine as a hot-plug (and
/// refuses shrinks), so power off first and only then patch.
async fn cold_resize(
    backend: &crate::api::vm_backend::VmBackend,
    machines: &Api<Machine>,
    ns: &str,
    name: &str,
    plan: &rz::ResizePlan,
) -> Result<(), (StatusCode, String)> {
    let upstream = |e: String| (StatusCode::BAD_GATEWAY, e);
    backend
        .stop(ns, name)
        .await
        .map_err(|e| upstream(format!("stopping: {e:#}")))?;
    if !wait_stopped(machines, name).await {
        return Err((
            StatusCode::GATEWAY_TIMEOUT,
            "the Machine did not reach a stopped state in time; nothing was resized \
             (it was asked to stop, start it again if needed)"
                .into(),
        ));
    }
    patch_resources(machines, name, plan)
        .await
        .map_err(upstream)?;
    backend
        .start(ns, name)
        .await
        .map_err(|e| upstream(format!("resized, but starting failed: {e:#}")))
}

async fn patch_resources(
    machines: &Api<Machine>,
    name: &str,
    plan: &rz::ResizePlan,
) -> Result<(), String> {
    let patch = json!({ "spec": { "resources": {
        "cpu": plan.cpus.to_string(),
        "memory": plan.memory,
    } } });
    machines
        .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
        .await
        .map(|_| ())
        .map_err(|e| match e {
            kube::Error::Api(ae) => ae.message,
            other => other.to_string(),
        })
}

async fn wait_stopped(machines: &Api<Machine>, name: &str) -> bool {
    let deadline = tokio::time::Instant::now() + STOP_WAIT;
    loop {
        match machines.get(name).await {
            Ok(m) if matches!(m.printable_status().as_str(), "Stopped" | "Halted") => {
                return true;
            }
            Ok(_) => {}
            Err(_) => return false,
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
