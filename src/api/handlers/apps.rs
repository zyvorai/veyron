// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! App catalog: deploy a popular container, or any image, as a Kubernetes Deployment (`crate::apps`).
//!
//! * `GET /apps/catalog` (ReadOnly): the catalog and the fields a custom app takes.
//! * `GET /apps[?namespace=]` (ReadOnly): the apps Veyron deployed.
//! * `POST /apps` (Write): deploy. `dry_run: true` returns the objects, secret values hidden, and creates nothing.
//!   `keep_for_hours` (2, 8 or 24) with `confirm_expiry: true` needs Admin; see [`super::app_expiry`].
//! * `POST /apps/:ns/:name/extend {hours}` (Write): move an app's expiry later.
//! * `DELETE /apps/:ns/:name/expiry` (Write): keep the app forever.
//! * `DELETE /apps/:ns/:name[?delete_data=true]` (Write): remove an app. Its volume is kept unless asked.
//! * `POST /apps/:ns/:name/update` (Write): pull the app's image tag again and restart its pods. A digest-pinned image is refused.
//! * `GET /apps/:ns/:name/command?verb=update|remove|extend|keep[&hours=&delete_data=]` (ReadOnly): the kubectl
//!   equivalent (`super::show_command`). Changes nothing. Deploy, update, extend, keep and remove replies carry it.
//! * `GET /apps/:ns/:name/logs[?tail=&pod=&previous=]` (Write, logs can hold secrets): the last lines of a pod's log, capped.
//!
//! The console, the CLI and the agent tools (`list_app_catalog`, `list_apps`, `deploy_app`, `remove_app`) all use these
//! routes, so every check is made once. Tested with fakes for the planning and manifests; not verified on a live cluster.

use super::app_expiry;
use super::show_command;
use crate::api::auth_context::AuthContext;
use crate::api::handlers::machine_leases::EXPIRES_ANNOTATION;
use crate::api::http_server::web::{ApiRole, SharedState};
use crate::apps::{self, DeployRequest, KIND_APP, LABEL_APP, LABEL_KIND};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Namespace, Node, PersistentVolumeClaim, Pod, Secret, Service};
use k8s_openapi::api::networking::v1::Ingress;
use kube::api::{Api, DeleteParams, ListParams, LogParams, Patch, PatchParams, PostParams};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/apps/catalog", get(catalog))
        .route("/apps", get(list).post(deploy))
        .route("/apps/:ns/:name", delete(remove))
        .route("/apps/:ns/:name/update", post(update))
        .route("/apps/:ns/:name/logs", get(logs))
        .route("/apps/:ns/:name/command", get(command))
        .route("/apps/:ns/:name/drift", get(drift))
        .route("/apps/:ns/:name/extend", post(extend))
        .route("/apps/:ns/:name/expiry", delete(keep))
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

pub(super) fn app_selector() -> ListParams {
    ListParams::default().labels(&format!("{LABEL_KIND}={KIND_APP}"))
}

/// One deployed app, from its Deployment and (when it has one) its Service.
pub fn summarize(d: &Deployment, svc: Option<&Service>) -> Value {
    summarize_with(d, svc, &[], &[])
}

/// Like [`summarize`], with the cluster's Ingresses and node addresses so the app's reachable URL can be derived.
pub fn summarize_with(
    d: &Deployment,
    svc: Option<&Service>,
    ingresses: &[Ingress],
    nodes: &[NodeAddr],
) -> Value {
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
        "access": access(svc, ingresses, nodes),
        "image_pinned": image.as_deref().is_some_and(is_digest_pinned),
        "credentials_secret": format!("{name}-credentials"),
        "undo": super::workload_actions::undo_summary(meta),
        "drift": apps::drift::check(&serde_json::to_value(d).unwrap_or(Value::Null)).to_json(),
        "created": meta.creation_timestamp.as_ref().map(|t| t.0.to_rfc3339()),
    })
}

/// A node and the address to reach it by. `external` is false when only an internal address is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeAddr {
    pub address: String,
    pub external: bool,
}

/// The addresses of the Ready nodes: the external IP when the node has one, else the internal IP.
pub fn node_addrs(nodes: &[Node]) -> Vec<NodeAddr> {
    nodes
        .iter()
        .filter(|n| {
            n.status
                .as_ref()
                .and_then(|s| s.conditions.as_ref())
                .is_some_and(|c| c.iter().any(|c| c.type_ == "Ready" && c.status == "True"))
        })
        .filter_map(|n| {
            let addrs = n.status.as_ref()?.addresses.as_ref()?;
            let find = |t: &str| {
                addrs
                    .iter()
                    .find(|a| a.type_ == t && !a.address.is_empty())
                    .map(|a| a.address.clone())
            };
            find("ExternalIP")
                .map(|address| NodeAddr {
                    address,
                    external: true,
                })
                .or_else(|| {
                    find("InternalIP").map(|address| NodeAddr {
                        address,
                        external: false,
                    })
                })
        })
        .collect()
}

fn host_for_url(h: &str) -> String {
    if h.contains(':') && !h.starts_with('[') {
        format!("[{h}]")
    } else {
        h.to_string()
    }
}

/// Where an app can be opened from outside the cluster, derived only from its Service (NodePort, LoadBalancer
/// status), the Ingresses that route to it and the node addresses. Nothing is guessed: an app with only a
/// ClusterIP gets no URL and a note saying why.
pub fn access(svc: Option<&Service>, ingresses: &[Ingress], nodes: &[NodeAddr]) -> Value {
    let Some(svc) = svc else {
        return json!({"urls": [], "note": "This app has no Service, so nothing can reach it over the network."});
    };
    let svc_name = svc.metadata.name.clone().unwrap_or_default();
    let spec = svc.spec.as_ref();
    let ty = spec.and_then(|s| s.type_.clone()).unwrap_or_default();
    let port = spec.and_then(|s| s.ports.as_ref()).and_then(|p| p.first());
    let https_port = port.is_some_and(|p| {
        p.port == 443 || p.port == 8443 || p.name.as_deref().is_some_and(|n| n.starts_with("https"))
    });
    let scheme = if https_port { "https" } else { "http" };
    let mut urls: Vec<Value> = Vec::new();

    if ty == "NodePort" || ty == "LoadBalancer" {
        if let Some(np) = port.and_then(|p| p.node_port) {
            for n in nodes {
                urls.push(json!({
                    "url": format!("{scheme}://{}:{np}", host_for_url(&n.address)),
                    "kind": "nodeport",
                    "scope": if n.external { "external" } else { "internal" },
                }));
            }
        }
    }
    if ty == "LoadBalancer" {
        let lb = svc
            .status
            .as_ref()
            .and_then(|s| s.load_balancer.as_ref())
            .and_then(|l| l.ingress.as_ref());
        for i in lb.into_iter().flatten() {
            if let (Some(h), Some(p)) = (i.ip.as_ref().or(i.hostname.as_ref()), port) {
                urls.push(json!({
                    "url": format!("{scheme}://{}:{}", host_for_url(h), p.port),
                    "kind": "loadbalancer", "scope": "external",
                }));
            }
        }
    }
    let svc_ns = svc.metadata.namespace.as_deref();
    for ing in ingresses
        .iter()
        .filter(|i| i.metadata.namespace.as_deref() == svc_ns)
    {
        let Some(sp) = ing.spec.as_ref() else {
            continue;
        };
        let tls_hosts: Vec<&String> = sp
            .tls
            .iter()
            .flatten()
            .flat_map(|t| t.hosts.iter().flatten())
            .collect();
        let tls_any = sp.tls.iter().flatten().any(|t| t.hosts.is_none());
        for rule in sp.rules.iter().flatten() {
            let Some(host) = rule.host.as_ref().filter(|h| !h.is_empty()) else {
                continue;
            };
            let paths = rule.http.iter().flat_map(|h| h.paths.iter());
            for p in paths {
                let to_us = p
                    .backend
                    .service
                    .as_ref()
                    .is_some_and(|b| b.name == svc_name);
                if !to_us {
                    continue;
                }
                let path = p.path.as_deref().filter(|x| {
                    x.starts_with('/')
                        && x.chars()
                            .all(|c| c.is_ascii_alphanumeric() || "/-_.~".contains(c))
                });
                let scheme = if tls_any || tls_hosts.contains(&host) {
                    "https"
                } else {
                    "http"
                };
                urls.push(json!({
                    "url": format!("{scheme}://{host}{}", path.unwrap_or("/")),
                    "kind": "ingress", "scope": "external",
                }));
            }
        }
    }
    urls.dedup();
    let note = if urls.is_empty() {
        Some(match ty.as_str() {
            "NodePort" => {
                "The Service is a NodePort but no Ready node address is known, so there is no URL to open."
            }
            "LoadBalancer" => "The LoadBalancer has no address yet.",
            _ => {
                "ClusterIP only: reachable inside the cluster, not from outside. Redeploy with expose: nodeport or add an Ingress."
            }
        })
    } else if urls.iter().all(|u| u["scope"] == "internal") {
        Some(
            "Only node internal addresses are known; the link works from the cluster network, not necessarily from your browser.",
        )
    } else {
        None
    };
    json!({"urls": urls, "note": note})
}

/// True for an image fixed by digest (`repo@sha256:...`): a restart can never fetch anything newer.
pub fn is_digest_pinned(image: &str) -> bool {
    image.contains("@sha256:")
}

/// Strategic merge patch that restarts the pods and makes them pull the tag again. The containers list merges by
/// name, so only `imagePullPolicy` of this container changes. The catalog's default `IfNotPresent` would reuse a
/// cached image and a restart alone would change nothing.
pub fn update_patch(container: &str, restarted_at: &str) -> Value {
    json!({"spec": {"template": {
        "metadata": {"annotations": {"kubectl.kubernetes.io/restartedAt": restarted_at}},
        "spec": {"containers": [{"name": container, "imagePullPolicy": "Always"}]},
    }}})
}

pub const LOG_DEFAULT_TAIL: i64 = 200;
pub const LOG_MAX_TAIL: i64 = 1000;
pub const LOG_MAX_BYTES: i64 = 256 * 1024;

pub fn clamp_tail(t: Option<i64>) -> i64 {
    t.unwrap_or(LOG_DEFAULT_TAIL).clamp(1, LOG_MAX_TAIL)
}

pub(super) fn is_managed(d: &Deployment) -> bool {
    let labels = d.metadata.labels.clone().unwrap_or_default();
    labels.get(LABEL_KIND).map(String::as_str) == Some(KIND_APP)
        && labels.get(apps::LABEL_MANAGED_BY).map(String::as_str) == Some("veyron")
}

async fn managed_deployment(
    c: &kube::Client,
    ns: &str,
    name: &str,
) -> Result<Deployment, Response> {
    if !apps::valid_dns_label(ns) || !apps::valid_dns_label(name) {
        return Err(err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid namespace or name",
        ));
    }
    match Api::<Deployment>::namespaced(c.clone(), ns)
        .get_opt(name)
        .await
    {
        Ok(Some(d)) if is_managed(&d) => Ok(d),
        Ok(Some(_)) => Err(err(
            StatusCode::CONFLICT,
            format!(
                "{ns}/{name} was not deployed by the Veyron app catalog; it is not managed here"
            ),
        )),
        Ok(None) => Err(err(StatusCode::NOT_FOUND, format!("no app {ns}/{name}"))),
        Err(e) => Err(kube_err(e)),
    }
}

fn first_container(d: &Deployment) -> Option<(String, String)> {
    let c = d
        .spec
        .as_ref()?
        .template
        .spec
        .as_ref()?
        .containers
        .first()?;
    Some((c.name.clone(), c.image.clone().unwrap_or_default()))
}

async fn update(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let actor = who(&auth);
    let c = state.read().await.kube_client.client();
    let d = match managed_deployment(&c, &ns, &name).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let Some((container, image)) = first_container(&d) else {
        return err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the Deployment has no container",
        );
    };
    if is_digest_pinned(&image) {
        return err(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "{ns}/{name} runs {image}, pinned by digest, so there is no newer image to pull. Redeploy it with a tag or a new digest."
            ),
        );
    }
    let patch = update_patch(&container, &chrono::Utc::now().to_rfc3339());
    if let Err(e) = Api::<Deployment>::namespaced(c, &ns)
        .patch(&name, &PatchParams::default(), &Patch::Strategic(&patch))
        .await
    {
        audit(
            &state,
            &actor,
            "app.update",
            "failure",
            format!("{ns}/{name}: {e}"),
        )
        .await;
        return kube_err(e);
    }
    audit(
        &state,
        &actor,
        "app.update",
        "success",
        format!("{ns}/{name} image={image}"),
    )
    .await;
    let recreate = d
        .spec
        .as_ref()
        .and_then(|s| s.strategy.as_ref())
        .and_then(|s| s.type_.as_deref())
        == Some("Recreate");
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "name": name, "namespace": ns, "image": image,
            "restarting": true,
            "command": show_command::app_update(&ns, &name, &patch),
            "note": if recreate {
                format!("Restarting {name} and pulling {image} again. It has storage, so the old pod stops first and the app is down for a moment.")
            } else {
                format!("Rolling {name} onto a fresh pull of {image}.")
            },
            "next": format!("GET /api/v1/apps?namespace={ns} shows when it is ready"),
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct CommandQuery {
    verb: String,
    hours: Option<f64>,
    #[serde(default)]
    delete_data: bool,
}

/// What an app action would run, without running it.
async fn command(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Query(q): Query<CommandQuery>,
) -> Response {
    let c = state.read().await.kube_client.client();
    let d = match managed_deployment(&c, &ns, &name).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let shown = match q.verb.as_str() {
        "update" => {
            let Some((container, image)) = first_container(&d) else {
                return err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "the Deployment has no container",
                );
            };
            if is_digest_pinned(&image) {
                return err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "the image is pinned by digest, so there is nothing to update",
                );
            }
            let patch = update_patch(&container, &chrono::Utc::now().to_rfc3339());
            show_command::app_update(&ns, &name, &patch)
        }
        "remove" => {
            // The removal deletes each of these if it is there.
            let mut kinds: Vec<String> =
                ["Deployment", "Service", "Secret"].map(String::from).into();
            let pvc = format!("{name}-data");
            let has_data = match Api::<PersistentVolumeClaim>::namespaced(c, &ns)
                .get_opt(&pvc)
                .await
            {
                Ok(p) => p.is_some(),
                Err(e) => return kube_err(e),
            };
            if has_data && q.delete_data {
                kinds.push("PersistentVolumeClaim".into());
            }
            let kept = (has_data && !q.delete_data).then_some(pvc.as_str());
            show_command::app_remove(&ns, &name, &kinds, kept)
        }
        "extend" => {
            let Some(hours) = q.hours else {
                return err(StatusCode::UNPROCESSABLE_ENTITY, "hours required");
            };
            let at = match app_expiry::extended(chrono::Utc::now(), &d, hours) {
                Ok(t) => app_expiry::rfc3339(t),
                Err(m) => return err(StatusCode::UNPROCESSABLE_ENTITY, m),
            };
            show_command::app_expiry(&ns, &name, &app_expiry::expiry_patch(Some(&at)))
        }
        "keep" => show_command::app_expiry(&ns, &name, &app_expiry::expiry_patch(None)),
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "verb must be update, remove, extend or keep",
            );
        }
    };
    Json(shown).into_response()
}

/// Whether the app's Deployment still matches what Veyron applied. Read-only: it never changes anything.
async fn drift(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let c = state.read().await.kube_client.client();
    let d = match managed_deployment(&c, &ns, &name).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let report = apps::drift::check(&serde_json::to_value(&d).unwrap_or(Value::Null));
    let mut body = report.to_json();
    body["name"] = json!(name);
    body["namespace"] = json!(ns);
    Json(body).into_response()
}

#[derive(Deserialize)]
struct LogQuery {
    tail: Option<i64>,
    pod: Option<String>,
    #[serde(default)]
    previous: bool,
}

async fn logs(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Query(q): Query<LogQuery>,
) -> Response {
    let c = state.read().await.kube_client.client();
    let d = match managed_deployment(&c, &ns, &name).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let Some((container, _)) = first_container(&d) else {
        return err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the Deployment has no container",
        );
    };
    let selector = d
        .spec
        .as_ref()
        .and_then(|s| s.selector.match_labels.as_ref())
        .map(|m| {
            m.iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    if selector.is_empty() {
        return err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the Deployment has no selector",
        );
    }
    let pods_api: Api<Pod> = Api::namespaced(c, &ns);
    let pods = match pods_api
        .list(&ListParams::default().labels(&selector))
        .await
    {
        Ok(p) => p.items,
        Err(e) => return kube_err(e),
    };
    let names = pod_names_newest_first(&pods);
    let pod = match q.pod.as_deref() {
        // Only a pod of this app: the name must come from the selector's own list.
        Some(p) if names.iter().any(|n| n == p) => p.to_string(),
        Some(p) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("{p} is not a pod of {ns}/{name}"),
            );
        }
        None => match names.first() {
            Some(p) => p.clone(),
            None => {
                return err(
                    StatusCode::NOT_FOUND,
                    format!("{ns}/{name} has no pods right now"),
                );
            }
        },
    };
    let tail = clamp_tail(q.tail);
    let lp = LogParams {
        container: Some(container.clone()),
        tail_lines: Some(tail),
        limit_bytes: Some(LOG_MAX_BYTES),
        previous: q.previous,
        ..Default::default()
    };
    match pods_api.logs(&pod, &lp).await {
        Ok(text) => Json(json!({
            "pod": pod, "container": container, "tail": tail, "previous": q.previous,
            "truncated": text.len() as i64 >= LOG_MAX_BYTES,
            "pods": names, "logs": text,
        }))
        .into_response(),
        Err(e) => kube_err(e),
    }
}

fn pod_names_newest_first(pods: &[Pod]) -> Vec<String> {
    let mut v: Vec<(&Pod, String)> = pods
        .iter()
        .filter_map(|p| p.metadata.name.clone().map(|n| (p, n)))
        .collect();
    v.sort_by(|a, b| {
        let t = |p: &Pod| p.metadata.creation_timestamp.as_ref().map(|t| t.0);
        t(b.0).cmp(&t(a.0)).then_with(|| a.1.cmp(&b.1))
    });
    v.into_iter().map(|(_, n)| n).collect()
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
    // Best effort: without nodes or ingresses an app just shows no URL, with a note.
    let nodes = match Api::<Node>::all(state.read().await.kube_client.client())
        .list(&ListParams::default())
        .await
    {
        Ok(n) => node_addrs(&n.items),
        Err(e) => {
            log::warn!("apps: listing nodes for app URLs failed: {e}");
            Vec::new()
        }
    };
    let ingresses = match Api::<Ingress>::all(state.read().await.kube_client.client())
        .list(&ListParams::default())
        .await
    {
        Ok(i) => i.items,
        Err(e) => {
            log::warn!("apps: listing ingresses for app URLs failed: {e}");
            Vec::new()
        }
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
    let cfg = app_expiry::config(&state.read().await.namespace);
    let reaper_on = app_expiry::reaper_on();
    let items: Vec<Value> = d
        .items
        .iter()
        .map(|x| {
            let key = (
                x.metadata.namespace.clone().unwrap_or_default(),
                x.metadata.name.clone().unwrap_or_default(),
            );
            let mut v = summarize_with(x, by_key.get(&key).copied(), &ingresses, &nodes);
            if let Some(e) = app_expiry::expiry_view(chrono::Utc::now(), x, &cfg, reaper_on) {
                v["expiry"] = e;
            }
            v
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
    let mut m = apps::manifests(&plan);
    let secret_name = plan.secret_name();
    // An expiry ends in a removal, so setting one is opt-in like a delete lease on a machine.
    let expires_at = match req.keep_for_hours {
        None => None,
        Some(_) if !auth.as_ref().is_some_and(|a| a.0.allows(&ApiRole::Admin)) => {
            return err(
                StatusCode::FORBIDDEN,
                "Only an admin may deploy an app that removes itself",
            );
        }
        Some(h) => Some(app_expiry::rfc3339(
            chrono::Utc::now() + chrono::Duration::hours(i64::from(h)),
        )),
    };
    if let Some(at) = &expires_at {
        m.deployment["metadata"]["annotations"][EXPIRES_ANNOTATION] = json!(at);
    }
    let shown = show_command::app_deploy(
        &plan.namespace,
        m.secret.as_ref().map(|_| {
            (
                secret_name.as_str(),
                plan.secrets.keys().collect::<Vec<_>>(),
            )
        }),
        m.pvc.as_ref(),
        &m.deployment,
        m.service.as_ref(),
    );
    if req.dry_run {
        return Json(json!({ "dry_run": true, "plan": apps::redacted(&m), "command": shown }))
            .into_response();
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
        format!(
            "{ns}/{} app={} image={}{}",
            plan.name,
            plan.app,
            plan.image,
            expires_at
                .as_deref()
                .map(|t| format!(" expires_at={t}"))
                .unwrap_or_default()
        ),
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
            "expires_at": expires_at,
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
            "command": shown,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct ExtendRequest {
    hours: f64,
}

/// Moves an app's expiry later. It never creates one, so it cannot make an app removable.
async fn extend(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
    Json(req): Json<ExtendRequest>,
) -> Response {
    let c = state.read().await.kube_client.client();
    let d = match managed_deployment(&c, &ns, &name).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let at = match app_expiry::extended(chrono::Utc::now(), &d, req.hours) {
        Ok(t) => app_expiry::rfc3339(t),
        Err(m) => return err(StatusCode::UNPROCESSABLE_ENTITY, m),
    };
    set_expiry(&state, &auth, c, &ns, &name, "app.extend", Some(at)).await
}

async fn keep(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let c = state.read().await.kube_client.client();
    if let Err(r) = managed_deployment(&c, &ns, &name).await {
        return r;
    }
    set_expiry(&state, &auth, c, &ns, &name, "app.keep", None).await
}

async fn set_expiry(
    state: &SharedState,
    auth: &Option<Extension<AuthContext>>,
    c: kube::Client,
    ns: &str,
    name: &str,
    action: &str,
    at: Option<String>,
) -> Response {
    let actor = who(auth);
    let patch = app_expiry::expiry_patch(at.as_deref());
    if let Err(e) = Api::<Deployment>::namespaced(c, ns)
        .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        audit(
            state,
            &actor,
            action,
            "failure",
            format!("{ns}/{name}: {e}"),
        )
        .await;
        return kube_err(e);
    }
    let detail = match &at {
        Some(t) => format!("{ns}/{name} expires_at={t}"),
        None => format!("{ns}/{name} has no expiry"),
    };
    audit(state, &actor, action, "success", detail).await;
    Json(json!({
        "name": name, "namespace": ns, "expires_at": at,
        "command": show_command::app_expiry(ns, name, &patch),
    }))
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
        "command": show_command::app_remove(&ns, &name, &removed, kept.as_deref()),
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

    fn svc(v: Value) -> Service {
        serde_json::from_value(v).unwrap()
    }
    fn nodes() -> Vec<NodeAddr> {
        let n: Vec<Node> = serde_json::from_value(json!([
            {"metadata":{"name":"a"},"status":{"conditions":[{"type":"Ready","status":"True"}],
              "addresses":[{"type":"InternalIP","address":"10.0.0.1"},{"type":"ExternalIP","address":"203.0.113.5"}]}},
            {"metadata":{"name":"b"},"status":{"conditions":[{"type":"Ready","status":"True"}],
              "addresses":[{"type":"InternalIP","address":"10.0.0.2"}]}},
            {"metadata":{"name":"c"},"status":{"conditions":[{"type":"Ready","status":"False"}],
              "addresses":[{"type":"InternalIP","address":"10.0.0.3"}]}},
            {"metadata":{"name":"d"},"status":{"conditions":[{"type":"Ready","status":"True"}]}}
        ]))
        .unwrap();
        node_addrs(&n)
    }

    #[test]
    fn only_ready_nodes_with_an_address_are_used_and_external_wins() {
        let n = nodes();
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].address, "203.0.113.5");
        assert!(n[0].external);
        assert_eq!(n[1].address, "10.0.0.2");
        assert!(!n[1].external);
    }

    #[test]
    fn a_nodeport_service_gets_a_url_per_node_and_a_clusterip_gets_none() {
        let np = svc(json!({"metadata":{"name":"web","namespace":"s"},
            "spec":{"type":"NodePort","ports":[{"port":80,"nodePort":31000}]}}));
        let a = access(Some(&np), &[], &nodes());
        assert_eq!(a["urls"][0]["url"], "http://203.0.113.5:31000");
        assert_eq!(a["urls"][0]["scope"], "external");
        assert_eq!(a["urls"][1]["scope"], "internal");
        let tls = svc(json!({"metadata":{"name":"web"},
            "spec":{"type":"NodePort","ports":[{"port":8443,"nodePort":31001}]}}));
        assert_eq!(
            access(Some(&tls), &[], &nodes())["urls"][0]["url"],
            "https://203.0.113.5:31001"
        );
        let cip = svc(
            json!({"metadata":{"name":"db"},"spec":{"type":"ClusterIP","ports":[{"port":5432}]}}),
        );
        let a = access(Some(&cip), &[], &nodes());
        assert_eq!(a["urls"].as_array().unwrap().len(), 0);
        assert!(a["note"].as_str().unwrap().contains("ClusterIP only"));
        // NodePort with no known node: no dead link, a reason instead.
        let a = access(Some(&np), &[], &[]);
        assert!(a["urls"].as_array().unwrap().is_empty());
        assert!(a["note"].as_str().unwrap().contains("no Ready node"));
        assert!(
            access(None, &[], &nodes())["note"]
                .as_str()
                .unwrap()
                .contains("no Service")
        );
    }

    #[test]
    fn internal_only_nodes_are_flagged_and_ingress_and_loadbalancer_are_derived() {
        let np = svc(json!({"metadata":{"name":"web","namespace":"s"},
            "spec":{"type":"NodePort","ports":[{"port":80,"nodePort":31000}]}}));
        let internal = vec![NodeAddr {
            address: "10.0.0.2".into(),
            external: false,
        }];
        assert!(
            access(Some(&np), &[], &internal)["note"]
                .as_str()
                .unwrap()
                .contains("internal")
        );

        let ing: Ingress = serde_json::from_value(json!({
            "metadata":{"name":"i","namespace":"s"},
            "spec":{"tls":[{"hosts":["app.example.com"]}],"rules":[
              {"host":"app.example.com","http":{"paths":[{"path":"/","pathType":"Prefix","backend":{"service":{"name":"web","port":{"number":80}}}}]}},
              {"host":"other.example.com","http":{"paths":[{"path":"/","pathType":"Prefix","backend":{"service":{"name":"other","port":{"number":80}}}}]}}]}
        })).unwrap();
        let cip = svc(
            json!({"metadata":{"name":"web","namespace":"s"},"spec":{"type":"ClusterIP","ports":[{"port":80}]}}),
        );
        let a = access(Some(&cip), std::slice::from_ref(&ing), &[]);
        assert_eq!(a["urls"].as_array().unwrap().len(), 1);
        assert_eq!(a["urls"][0]["url"], "https://app.example.com/");
        // An Ingress in another namespace is not this app's.
        let other = svc(
            json!({"metadata":{"name":"web","namespace":"t"},"spec":{"type":"ClusterIP","ports":[{"port":80}]}}),
        );
        assert!(
            access(Some(&other), &[ing], &[])["urls"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let lb = svc(json!({"metadata":{"name":"web","namespace":"s"},
            "spec":{"type":"LoadBalancer","ports":[{"port":80,"nodePort":31002}]},
            "status":{"loadBalancer":{"ingress":[{"ip":"198.51.100.9"}]}}}));
        let a = access(Some(&lb), &[], &[]);
        assert_eq!(a["urls"][0]["url"], "http://198.51.100.9:80");
        let pending = svc(
            json!({"metadata":{"name":"web"},"spec":{"type":"LoadBalancer","ports":[{"port":80}]}}),
        );
        assert!(
            access(Some(&pending), &[], &[])["note"]
                .as_str()
                .unwrap()
                .contains("no address")
        );
    }

    #[test]
    fn update_pulls_again_and_restarts_but_a_digest_cannot_update() {
        assert!(is_digest_pinned(&format!(
            "redis@sha256:{}",
            "a".repeat(64)
        )));
        assert!(!is_digest_pinned("redis:7"));
        let p = update_patch("app", "2026-12-23T00:00:00Z");
        assert_eq!(
            p["spec"]["template"]["metadata"]["annotations"]["kubectl.kubernetes.io/restartedAt"],
            "2026-12-23T00:00:00Z"
        );
        let c = &p["spec"]["template"]["spec"]["containers"][0];
        assert_eq!(c["name"], "app");
        assert_eq!(c["imagePullPolicy"], "Always");
        // Only those two keys: nothing else of the container is touched.
        assert_eq!(c.as_object().unwrap().len(), 2);
    }

    #[test]
    fn the_summary_carries_access_and_the_pinned_flag() {
        let m = apps::manifests(
            &apps::plan(
                &serde_json::from_value(json!({"app": "nginx", "expose": "nodeport"})).unwrap(),
                &mut || "x".into(),
            )
            .unwrap(),
        );
        let d: Deployment = serde_json::from_value(m.deployment).unwrap();
        assert!(is_managed(&d));
        let v = summarize(&d, None);
        assert_eq!(v["image_pinned"], false);
        assert!(v["access"]["note"].is_string());
        assert_eq!(first_container(&d).unwrap().0, "app");
    }

    #[test]
    fn log_size_is_capped_and_pods_are_listed_newest_first() {
        assert_eq!(clamp_tail(None), 200);
        assert_eq!(clamp_tail(Some(0)), 1);
        assert_eq!(clamp_tail(Some(-5)), 1);
        assert_eq!(clamp_tail(Some(1_000_000)), 1000);
        let pods: Vec<Pod> = serde_json::from_value(json!([
            {"metadata":{"name":"old","creationTimestamp":"2026-01-01T00:00:00Z"}},
            {"metadata":{"name":"new","creationTimestamp":"2026-02-01T00:00:00Z"}}
        ]))
        .unwrap();
        assert_eq!(pod_names_newest_first(&pods), vec!["new", "old"]);
    }
}
