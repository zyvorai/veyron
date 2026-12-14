// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Kairon `MachineSet`: list them and change their replica count. Creating and deleting a set
//! stays with `kubectl` or `kaironctl`: removing a set removes its machines, and the template a
//! set stamps out is too large to edit in a form.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use kube::api::{Api, ApiResource, DynamicObject, ListParams, Patch, PatchParams};
use kube::core::GroupVersionKind;
use serde::Deserialize;
use serde_json::{Value, json};

use super::machine_images::{Reply, fail, ok, require_kairon};
use crate::api::http_server::web::SharedState;

/// Largest replica count the API accepts in one call; a typo should not ask for a thousand VMs.
const MAX_REPLICAS: u64 = 200;

fn resource() -> ApiResource {
    ApiResource::from_gvk_with_plural(
        &GroupVersionKind::gvk("kairon.zyvor.dev", "v1", "MachineSet"),
        "machinesets",
    )
}

pub(crate) fn view(o: &DynamicObject) -> Value {
    let spec = o.data.get("spec");
    let st = o.data.get("status");
    json!({
        "name": o.metadata.name,
        "namespace": o.metadata.namespace,
        "replicas": spec.and_then(|s| s.get("replicas")),
        "ready": st.and_then(|s| s.get("readyReplicas")),
        "updated": st.and_then(|s| s.get("updatedReplicas")),
        "strategy": spec.and_then(|s| s.get("strategy")),
        "paused": spec.and_then(|s| s.get("paused")).and_then(Value::as_bool).unwrap_or(false),
        "message": st.and_then(|s| s.get("message")),
        "created": o.metadata.creation_timestamp.as_ref().map(|t| t.0.to_rfc3339()),
    })
}

/// A replica count worth sending: whole, and no larger than [`MAX_REPLICAS`].
pub(crate) fn check_replicas(n: u64) -> Result<u64, String> {
    if n > MAX_REPLICAS {
        return Err(format!(
            "replicas must be between 0 and {MAX_REPLICAS} (asked for {n})"
        ));
    }
    Ok(n)
}

async fn list_all(State(state): State<SharedState>) -> Reply {
    require_kairon()?;
    let client = { state.read().await.client().client() };
    let api: Api<DynamicObject> = Api::all_with(client, &resource());
    match api.list(&ListParams::default()).await {
        Ok(l) => ok(
            StatusCode::OK,
            json!({"items": l.items.iter().map(view).collect::<Vec<_>>()}),
        ),
        Err(kube::Error::Api(ae)) if ae.code == 404 => Err(fail(
            StatusCode::NOT_IMPLEMENTED,
            "MACHINESET_UNAVAILABLE",
            "the MachineSet CRD is not installed on this cluster",
        )),
        Err(e) => Err(fail(
            StatusCode::BAD_GATEWAY,
            "UPSTREAM_QUERY_FAILED",
            e.to_string(),
        )),
    }
}

#[derive(Debug, Deserialize)]
struct ScaleReq {
    replicas: u64,
}

async fn scale(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Json(req): Json<ScaleReq>,
) -> Reply {
    require_kairon()?;
    let replicas = check_replicas(req.replicas)
        .map_err(|m| fail(StatusCode::UNPROCESSABLE_ENTITY, "INVALID_REPLICAS", m))?;
    let client = { state.read().await.client().client() };
    let api: Api<DynamicObject> = Api::namespaced_with(client, &ns, &resource());
    match api
        .patch(
            &name,
            &PatchParams::default(),
            &Patch::Merge(json!({"spec": {"replicas": replicas}})),
        )
        .await
    {
        Ok(o) => ok(StatusCode::OK, view(&o)),
        Err(kube::Error::Api(ae)) if ae.code == 404 => Err(fail(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            format!("MachineSet {ns}/{name} not found"),
        )),
        Err(e) => Err(fail(
            StatusCode::BAD_GATEWAY,
            "UPSTREAM_QUERY_FAILED",
            e.to_string(),
        )),
    }
}

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/machinesets", get(list_all))
        .route("/machinesets/:ns/:name/scale", post(scale))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(spec: Value, status: Value) -> DynamicObject {
        serde_json::from_value(json!({
            "apiVersion": "kairon.zyvor.dev/v1", "kind": "MachineSet",
            "metadata": {"name": "web", "namespace": "default", "creationTimestamp": "2026-12-14T10:00:00Z"},
            "spec": spec, "status": status,
        }))
        .unwrap()
    }

    #[test]
    fn view_reports_desired_ready_and_updated() {
        let v = view(&set(
            json!({"replicas": 3, "strategy": "RollingUpdate"}),
            json!({"readyReplicas": 2, "updatedReplicas": 3}),
        ));
        assert_eq!(v["name"], "web");
        assert_eq!(v["replicas"], 3);
        assert_eq!(v["ready"], 2);
        assert_eq!(v["updated"], 3);
        assert_eq!(v["strategy"], "RollingUpdate");
        assert_eq!(v["paused"], false);
    }

    #[test]
    fn a_set_with_no_status_yet_still_lists() {
        let v = view(&set(json!({"replicas": 1, "paused": true}), Value::Null));
        assert_eq!(v["replicas"], 1);
        assert!(v["ready"].is_null());
        assert_eq!(v["paused"], true);
    }

    #[test]
    fn replicas_are_bounded() {
        assert_eq!(check_replicas(0), Ok(0));
        assert_eq!(check_replicas(200), Ok(200));
        assert!(
            check_replicas(201)
                .unwrap_err()
                .contains("between 0 and 200")
        );
    }
}
