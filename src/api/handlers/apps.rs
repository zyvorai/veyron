// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! App catalog: deploy a popular container, or any image, as a Kubernetes Deployment (`crate::apps`).
//!
//! * `GET /apps/catalog` (ReadOnly): the catalog and the fields a custom app takes.
//! * `GET /apps[?namespace=]` (ReadOnly): the apps Veyron deployed.
//! * `POST /apps` (Write): deploy. `dry_run: true` returns the objects, secret values hidden, and creates nothing.
//! * `DELETE /apps/:ns/:name[?delete_data=true]` (Write): remove an app. Its volume is kept unless asked.
//!
//! The console, the CLI and the agent tools (`list_app_catalog`, `list_apps`, `deploy_app`, `remove_app`) all use these
//! routes, so every check is made once. Tested with fakes for the planning and manifests; not verified on a live cluster.

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::apps::{self, DeployRequest, KIND_APP, LABEL_APP, LABEL_KIND};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get},
};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Namespace, PersistentVolumeClaim, Secret, Service};
use kube::api::{Api, DeleteParams, ListParams, PostParams};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/apps/catalog", get(catalog))
        .route("/apps", get(list).post(deploy))
        .route("/apps/:ns/:name", delete(remove))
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

async fn catalog() -> Json<Value> {
    Json(apps::catalog_json())
}

#[derive(Deserialize)]
struct NsQuery {
    namespace: Option<String>,
}

fn app_selector() -> ListParams {
    ListParams::default().labels(&format!("{LABEL_KIND}={KIND_APP}"))
}

/// One deployed app, from its Deployment and (when it has one) its Service.
pub fn summarize(d: &Deployment, svc: Option<&Service>) -> Value {
    let meta = &d.metadata;
    let labels = meta.labels.clone().unwrap_or_default();
    let st = d.status.as_ref();
    let spec = d.spec.as_ref();
    let image = spec
        .and_then(|s| s.template.spec.as_ref())
        .and_then(|p| p.containers.first())
        .and_then(|c| c.image.clone());
    let service = svc.and_then(|s| s.spec.as_ref()).map(|sp| {
        let port = sp.ports.as_ref().and_then(|p| p.first());
        json!({
            "type": sp.type_,
            "port": port.map(|p| p.port),
            "node_port": port.and_then(|p| p.node_port),
        })
    });
    let name = meta.name.clone().unwrap_or_default();
    json!({
        "name": name,
        "namespace": meta.namespace,
        "app": labels.get(LABEL_APP),
        "image": image,
        "replicas": spec.and_then(|s| s.replicas).unwrap_or(1),
        "ready": st.and_then(|s| s.ready_replicas).unwrap_or(0),
        "available": st.and_then(|s| s.available_replicas).unwrap_or(0),
        "service": service,
        "credentials_secret": format!("{name}-credentials"),
        "created": meta.creation_timestamp.as_ref().map(|t| t.0.to_rfc3339()),
    })
}

async fn list(State(state): State<SharedState>, Query(q): Query<NsQuery>) -> Response {
    let c = state.read().await.kube_client.client();
    let (deps, svcs): (Api<Deployment>, Api<Service>) = match q.namespace.as_deref() {
        None | Some("") | Some("all") => (Api::all(c.clone()), Api::all(c)),
        Some(ns) => (Api::namespaced(c.clone(), ns), Api::namespaced(c, ns)),
    };
    let lp = app_selector();
    let (d, s) = match tokio::try_join!(deps.list(&lp), svcs.list(&lp)) {
        Ok(v) => v,
        Err(e) => return kube_err(e),
    };
    let by_key: BTreeMap<(String, String), &Service> = s
        .items
        .iter()
        .map(|x| {
            (
                (
                    x.metadata.namespace.clone().unwrap_or_default(),
                    x.metadata.name.clone().unwrap_or_default(),
                ),
                x,
            )
        })
        .collect();
    let items: Vec<Value> = d
        .items
        .iter()
        .map(|x| {
            let key = (
                x.metadata.namespace.clone().unwrap_or_default(),
                x.metadata.name.clone().unwrap_or_default(),
            );
            summarize(x, by_key.get(&key).copied())
        })
        .collect();
    Json(json!({ "items": items })).into_response()
}

fn who(auth: &Option<Extension<AuthContext>>) -> String {
    auth.as_ref()
        .map(|a| a.0.subject.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

async fn audit(state: &SharedState, actor: &str, action: &str, outcome: &str, detail: String) {
    let (client, ns) = {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    };
    let ev = crate::soc::SecurityEvent::new(
        "audit",
        "low",
        "veyron",
        format!("{action} {outcome}: {detail}"),
    )
    .with_actor(actor.to_string())
    .with_action(action.to_string())
    .with_outcome(outcome.to_string());
    crate::soc::store::append_events(&client, &ns, vec![ev]).await;
}

fn typed<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}

/// Undo what a failed deploy already created, newest first. Best effort: a failure here is logged, not returned.
async fn undo(c: &kube::Client, ns: &str, created: &[(&'static str, String)]) {
    let dp = DeleteParams::default();
    for (kind, name) in created.iter().rev() {
        let r = match *kind {
            "Service" => Api::<Service>::namespaced(c.clone(), ns)
                .delete(name, &dp)
                .await
                .map(|_| ()),
            "Deployment" => Api::<Deployment>::namespaced(c.clone(), ns)
                .delete(name, &dp)
                .await
                .map(|_| ()),
            "PersistentVolumeClaim" => Api::<PersistentVolumeClaim>::namespaced(c.clone(), ns)
                .delete(name, &dp)
                .await
                .map(|_| ()),
            _ => Api::<Secret>::namespaced(c.clone(), ns)
                .delete(name, &dp)
                .await
                .map(|_| ()),
        };
        if let Err(e) = r {
            log::warn!("app deploy rollback: could not delete {kind} {ns}/{name}: {e}");
        }
    }
}

async fn deploy(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(body): Json<Value>,
) -> Response {
    let req: DeployRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => return err(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()),
    };
    let plan = match apps::plan(&req, &mut apps::generate_password) {
        Ok(p) => p,
        Err(m) => return err(StatusCode::UNPROCESSABLE_ENTITY, m),
    };
    let m = apps::manifests(&plan);
    if req.dry_run {
        return Json(json!({ "dry_run": true, "plan": apps::redacted(&m) })).into_response();
    }
    let actor = who(&auth);
    let c = state.read().await.kube_client.client();
    let ns = plan.namespace.clone();

    match Api::<Namespace>::all(c.clone()).get_opt(&ns).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return err(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("namespace '{ns}' does not exist; create it first"),
            );
        }
        Err(e) => return kube_err(e),
    }
    match Api::<Deployment>::namespaced(c.clone(), &ns)
        .get_opt(&plan.name)
        .await
    {
        Ok(None) => {}
        Ok(Some(_)) => {
            return err(
                StatusCode::CONFLICT,
                format!(
                    "{ns}/{} already exists; pick another name or remove it first",
                    plan.name
                ),
            );
        }
        Err(e) => return kube_err(e),
    }

    let pp = PostParams::default();
    let mut created: Vec<(&'static str, String)> = Vec::new();
    macro_rules! make {
        ($kind:literal, $ty:ty, $value:expr, $name:expr) => {{
            let obj: $ty = match typed(&$value) {
                Ok(o) => o,
                Err(e) => {
                    undo(&c, &ns, &created).await;
                    return err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("building the {}: {e}", $kind),
                    );
                }
            };
            match Api::<$ty>::namespaced(c.clone(), &ns)
                .create(&pp, &obj)
                .await
            {
                Ok(_) => created.push(($kind, $name)),
                Err(e) => {
                    undo(&c, &ns, &created).await;
                    audit(
                        &state,
                        &actor,
                        "app.deploy",
                        "failure",
                        format!("{ns}/{}: {e}", plan.name),
                    )
                    .await;
                    return kube_err(e);
                }
            }
        }};
    }
    if let Some(s) = &m.secret {
        make!("Secret", Secret, s, plan.secret_name());
    }
    if let Some(p) = &m.pvc {
        make!(
            "PersistentVolumeClaim",
            PersistentVolumeClaim,
            p,
            format!("{}-data", plan.name)
        );
    }
    make!("Deployment", Deployment, m.deployment, plan.name.clone());
    if let Some(s) = &m.service {
        make!("Service", Service, s, plan.name.clone());
    }

    audit(
        &state,
        &actor,
        "app.deploy",
        "success",
        format!("{ns}/{} app={} image={}", plan.name, plan.app, plan.image),
    )
    .await;
    (
        StatusCode::CREATED,
        Json(json!({
            "name": plan.name,
            "namespace": ns,
            "app": plan.app,
            "image": plan.image,
            "replicas": plan.replicas,
            "service": m.service.as_ref().map(|s| json!({
                "type": s["spec"]["type"], "port": plan.port,
                "dns": format!("{}.{}.svc", plan.name, ns),
            })),
            "storage": plan.storage.as_ref().map(|(size, path)| json!({"size": size, "mount_path": path})),
            "credentials": m.secret.as_ref().map(|_| json!({
                "secret": plan.secret_name(),
                "keys": plan.secrets.keys().collect::<Vec<_>>(),
                "read": format!("kubectl -n {ns} get secret {} -o jsonpath='{{.data}}'", plan.secret_name()),
            })),
            "next": format!("GET /api/v1/apps?namespace={ns} shows when it is ready"),
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct RemoveQuery {
    #[serde(default)]
    delete_data: bool,
}

async fn remove(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
    Query(q): Query<RemoveQuery>,
) -> Response {
    if !apps::valid_dns_label(&ns) || !apps::valid_dns_label(&name) {
        return err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid namespace or name",
        );
    }
    let actor = who(&auth);
    let c = state.read().await.kube_client.client();
    let deps: Api<Deployment> = Api::namespaced(c.clone(), &ns);
    let d = match deps.get_opt(&name).await {
        Ok(Some(d)) => d,
        Ok(None) => return err(StatusCode::NOT_FOUND, format!("no app {ns}/{name}")),
        Err(e) => return kube_err(e),
    };
    let labels = d.metadata.labels.clone().unwrap_or_default();
    if labels.get(LABEL_KIND).map(String::as_str) != Some(KIND_APP)
        || labels.get(apps::LABEL_MANAGED_BY).map(String::as_str) != Some("veyron")
    {
        return err(
            StatusCode::CONFLICT,
            format!(
                "{ns}/{name} was not deployed by the Veyron app catalog; it is not removed here"
            ),
        );
    }
    let dp = DeleteParams::default();
    let mut removed = vec!["Deployment".to_string()];
    if let Err(e) = deps.delete(&name, &dp).await {
        return kube_err(e);
    }
    let svc = Api::<Service>::namespaced(c.clone(), &ns)
        .delete(&name, &dp)
        .await;
    if svc.is_ok() {
        removed.push("Service".into());
    }
    let sec = Api::<Secret>::namespaced(c.clone(), &ns)
        .delete(&format!("{name}-credentials"), &dp)
        .await;
    if sec.is_ok() {
        removed.push("Secret".into());
    }
    let pvc_name = format!("{name}-data");
    let pvcs: Api<PersistentVolumeClaim> = Api::namespaced(c, &ns);
    let kept = match pvcs.get_opt(&pvc_name).await {
        Ok(Some(_)) if q.delete_data => {
            if pvcs.delete(&pvc_name, &dp).await.is_ok() {
                removed.push("PersistentVolumeClaim".into());
            }
            None
        }
        Ok(Some(_)) => Some(pvc_name),
        _ => None,
    };
    audit(
        &state,
        &actor,
        "app.remove",
        "success",
        format!(
            "{ns}/{name} removed {} data_kept={}",
            removed.join(","),
            kept.is_some()
        ),
    )
    .await;
    Json(json!({
        "removed": removed,
        "data_kept": kept,
        "note": kept.as_ref().map(|k| format!("The volume {k} was kept; remove the app again with ?delete_data=true to delete it.")),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deployment_and_its_service_summarize_with_the_node_port() {
        let m = apps::manifests(
            &apps::plan(
                &serde_json::from_value(
                    json!({"app": "nginx", "expose": "nodeport", "namespace": "web"}),
                )
                .unwrap(),
                &mut || "x".into(),
            )
            .unwrap(),
        );
        let d: Deployment = serde_json::from_value(m.deployment).unwrap();
        let mut svc: Service = serde_json::from_value(m.service.unwrap()).unwrap();
        svc.spec.as_mut().unwrap().ports.as_mut().unwrap()[0].node_port = Some(31234);
        let v = summarize(&d, Some(&svc));
        assert_eq!(v["name"], "nginx");
        assert_eq!(v["app"], "nginx");
        assert_eq!(v["image"], "nginxinc/nginx-unprivileged:1.30-alpine");
        assert_eq!(v["service"]["type"], "NodePort");
        assert_eq!(v["service"]["node_port"], 31234);
        assert_eq!(v["credentials_secret"], "nginx-credentials");
        assert_eq!(summarize(&d, None)["service"], Value::Null);
    }

    #[test]
    fn every_catalog_manifest_deserializes_into_the_typed_kubernetes_objects() {
        for a in apps::CATALOG {
            let p = apps::plan(
                &serde_json::from_value(json!({"app": a.id, "expose": "nodeport"})).unwrap(),
                &mut || "pw".into(),
            )
            .unwrap();
            let m = apps::manifests(&p);
            let _: Deployment =
                typed(&m.deployment).unwrap_or_else(|e| panic!("{} deployment: {e}", a.id));
            let _: Service = typed(m.service.as_ref().unwrap())
                .unwrap_or_else(|e| panic!("{} service: {e}", a.id));
            if let Some(s) = &m.secret {
                let sec: Secret = typed(s).unwrap_or_else(|e| panic!("{} secret: {e}", a.id));
                assert!(sec.string_data.is_some());
            }
            if let Some(v) = &m.pvc {
                let _: PersistentVolumeClaim =
                    typed(v).unwrap_or_else(|e| panic!("{} pvc: {e}", a.id));
            }
        }
    }
}
