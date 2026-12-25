// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get},
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::auth_context::AuthContext;
#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

#[cfg(feature = "web")]
use super::namespace_scope::{self, DashboardNamespaceQuery};
#[cfg(feature = "web")]
use super::workload_actions::{audit, protected_namespace, who};

/// Pod response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PodResponse {
    pub name: String,
    pub namespace: String,
    pub phase: String,
    pub node_name: Option<String>,
    pub ip: Option<String>,
    pub containers: Vec<String>,
    pub restart_count: u32,
    pub created_at: String,
}

/// Pod log entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PodLogEntry {
    pub timestamp: String,
    pub container: String,
    pub message: String,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/pods", get(list_pods))
        .route("/pods/:name", get(get_pod))
        .route("/pods/:name/logs", get(get_pod_logs))
        .route("/pods/:ns/:name", delete(delete_pod))
        .with_state(state)
}

#[cfg(feature = "web")]
async fn list_pods_resolved(
    client: &crate::kube::KubeClient,
    scope: &str,
) -> Result<Vec<k8s_openapi::api::core::v1::Pod>, (StatusCode, Json<serde_json::Value>)> {
    client.list_pods_for_scope(scope).await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({"error": format!("could not list pods: {e}")})),
        )
    })
}

#[cfg(feature = "web")]
fn pod_to_response(pod: &k8s_openapi::api::core::v1::Pod) -> PodResponse {
    let meta = &pod.metadata;
    let spec = pod.spec.as_ref();
    let status = pod.status.as_ref();

    let containers: Vec<String> = spec
        .map(|s| s.containers.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();

    let restart_count: u32 = status
        .and_then(|s| s.container_statuses.as_ref())
        .map(|cs| cs.iter().map(|c| c.restart_count as u32).sum())
        .unwrap_or(0);

    PodResponse {
        name: meta.name.clone().unwrap_or_default(),
        namespace: meta.namespace.clone().unwrap_or_default(),
        phase: status
            .and_then(|s| s.phase.clone())
            .unwrap_or_else(|| "Unknown".to_string()),
        node_name: spec.and_then(|s| s.node_name.clone()),
        ip: status.and_then(|s| s.pod_ip.clone()),
        containers,
        restart_count,
        created_at: meta
            .creation_timestamp
            .as_ref()
            .map(|t| t.0.to_rfc3339())
            .unwrap_or_default(),
    }
}

#[cfg(feature = "web")]
async fn list_pods(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Result<Json<Vec<PodResponse>>, (StatusCode, Json<serde_json::Value>)> {
    let (kube_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &default_ns);
    let pods = list_pods_resolved(&kube_client, &scope).await?;
    let results: Vec<PodResponse> = pods.iter().map(pod_to_response).collect();
    Ok(Json(results))
}

#[cfg(feature = "web")]
pub async fn get_pod(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Result<Json<Option<PodResponse>>, (StatusCode, Json<serde_json::Value>)> {
    let (kube_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &default_ns);
    let pods = list_pods_resolved(&kube_client, &scope).await?;
    Ok(Json(
        pods.iter().map(pod_to_response).find(|p| p.name == name),
    ))
}

#[cfg(feature = "web")]
async fn get_pod_logs(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<Vec<PodLogEntry>> {
    use k8s_openapi::api::core::v1::Pod;
    use kube::api::LogParams;

    let (kube_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &default_ns);
    let pod_ns = if namespace_scope::is_all_namespaces(&scope) {
        list_pods_resolved(&kube_client, &scope)
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|p| p.metadata.name.as_deref() == Some(name.as_str()))
            .and_then(|p| p.metadata.namespace)
            .unwrap_or(default_ns)
    } else {
        scope
    };

    let pods_api: kube::api::Api<Pod> = kube::api::Api::namespaced(kube_client.client(), &pod_ns);

    let container_names: Vec<String> = match pods_api.get(&name).await {
        Ok(pod) => pod
            .spec
            .as_ref()
            .map(|spec| spec.containers.iter().map(|c| c.name.clone()).collect())
            .unwrap_or_default(),
        Err(_) => vec![],
    };

    let try_names: Vec<Option<String>> = if container_names.is_empty() {
        vec![None]
    } else {
        container_names.into_iter().map(Some).collect()
    };

    for container in try_names {
        let params = LogParams {
            container: container.clone(),
            tail_lines: Some(200),
            timestamps: true,
            ..Default::default()
        };
        let log_text = match pods_api.logs(&name, &params).await {
            Ok(text) => text,
            Err(_) => continue,
        };
        let label = container.unwrap_or_else(|| "default".to_string());
        let results: Vec<PodLogEntry> = log_text
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                let (timestamp, message) = match line.find(' ') {
                    Some(pos) => (line[..pos].to_string(), line[pos + 1..].to_string()),
                    None => (String::new(), line.to_string()),
                };
                PodLogEntry {
                    timestamp,
                    container: label.clone(),
                    message,
                }
            })
            .collect();
        return Json(results);
    }

    Json(vec![])
}

#[cfg(feature = "web")]
pub async fn delete_pod(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    use k8s_openapi::api::core::v1::Pod;
    use kube::api::{Api, DeleteParams};

    if ns.is_empty() || name.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "namespace and name required" })),
        ));
    }
    if protected_namespace(&ns) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": format!("{ns} runs the platform itself; its pods are not deleted from here"),
            })),
        ));
    }
    let actor = who(&auth);
    let client = { state.read().await.kube_client.client() };
    let api: Api<Pod> = Api::namespaced(client, &ns);
    let what = format!("{ns}/{name}");
    match api.delete(&name, &DeleteParams::default()).await {
        Ok(_) => {
            audit(&state, &actor, "pod.delete", "success", what).await;
            Ok(Json(serde_json::json!({
                "status": "deleted",
                "name": name,
                "namespace": ns,
            })))
        }
        Err(e) => {
            let msg = e.to_string();
            audit(
                &state,
                &actor,
                "pod.delete",
                "failure",
                format!("{what}: {msg}"),
            )
            .await;
            let code = if msg.contains("NotFound") || msg.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            Err((code, Json(serde_json::json!({ "error": msg }))))
        }
    }
}
