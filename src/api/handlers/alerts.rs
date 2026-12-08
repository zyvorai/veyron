// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, put},
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

#[cfg(feature = "web")]
use super::namespace_scope;

/// Alert response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertResponse {
    pub id: String,
    pub name: String,
    pub severity: String,
    pub status: String,
    pub message: String,
    pub source: String,
    pub fired_at: String,
    pub resolved_at: Option<String>,
}

/// Create alert request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAlertRequest {
    pub name: String,
    pub severity: String,
    pub metric: String,
    pub operator: String,
    pub threshold: f64,
    pub duration: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AlertQuery {
    pub namespace: Option<String>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/alerts", get(list_alerts).post(create_alert))
        .route("/alerts/:id/resolve", put(resolve_alert))
        .with_state(state)
}

/// `(namespace, name)` of every existing pod, mapped to whether it is Ready.
pub fn pod_readiness(
    pods: &[k8s_openapi::api::core::v1::Pod],
) -> std::collections::HashMap<(String, String), bool> {
    pods.iter()
        .map(|p| {
            let ready = p
                .status
                .as_ref()
                .and_then(|s| s.conditions.as_ref())
                .is_some_and(|c| c.iter().any(|c| c.type_ == "Ready" && c.status == "True"));
            (
                (
                    p.metadata.namespace.clone().unwrap_or_default(),
                    p.metadata.name.clone().unwrap_or_default(),
                ),
                ready,
            )
        })
        .collect()
}

/// A Warning event about a Pod counts only while that pod still exists and is not Ready.
/// Events about other kinds are kept (their existence is not checked here).
pub fn is_live_warning(
    ev: &k8s_openapi::api::core::v1::Event,
    pods: &std::collections::HashMap<(String, String), bool>,
) -> bool {
    let o = &ev.involved_object;
    if o.kind.as_deref() != Some("Pod") {
        return true;
    }
    let ns = o
        .namespace
        .clone()
        .or_else(|| ev.metadata.namespace.clone())
        .unwrap_or_default();
    match pods.get(&(ns, o.name.clone().unwrap_or_default())) {
        Some(ready) => !ready,
        None => false,
    }
}

/// A Warning event about a Machine counts only while that Machine exists (same UID when the
/// event names one). `machines` maps `(namespace, name)` to UID.
pub fn about_a_gone_machine(
    ev: &k8s_openapi::api::core::v1::Event,
    machines: &std::collections::HashMap<(String, String), String>,
) -> bool {
    let o = &ev.involved_object;
    if o.kind.as_deref() != Some("Machine") {
        return false;
    }
    let ns = o
        .namespace
        .clone()
        .or_else(|| ev.metadata.namespace.clone())
        .unwrap_or_default();
    match machines.get(&(ns, o.name.clone().unwrap_or_default())) {
        Some(uid) => o.uid.as_ref().is_some_and(|u| !u.is_empty() && u != uid),
        None => true,
    }
}

const RESOLVED_LABEL: &str = "veyron.io/type=alert-resolved";

/// A resolved alert stays hidden until its event fires again after the resolve.
pub fn still_resolved(resolved_at: Option<&String>, fired_at: &str) -> bool {
    let parse = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
    match resolved_at.and_then(|r| parse(r)) {
        Some(resolved) => parse(fired_at).is_none_or(|fired| fired <= resolved),
        None => false,
    }
}

/// Event UIDs only: the id becomes part of a ConfigMap name.
pub fn valid_alert_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// List alerts derived from Warning events in the namespace.
#[cfg(feature = "web")]
async fn list_alerts(
    State(state): State<SharedState>,
    Query(query): Query<AlertQuery>,
) -> Json<Vec<AlertResponse>> {
    let (kube_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let scope = namespace_scope::resolve_opt(query.namespace.clone(), &default_ns);
    let events = kube_client.list_events_for_scope(&scope).await;
    // Events linger about an hour after their pod is gone; only count the ones still true. When
    // pods cannot be listed, keep every event rather than hide real alerts.
    let pods = kube_client
        .list_all_pods()
        .await
        .ok()
        .map(|p| pod_readiness(&p));

    // The same for Machines: a deleted one cannot still be failing.
    let machines = kube::api::Api::<crate::kairon::Machine>::all(kube_client.client())
        .list(&kube::api::ListParams::default())
        .await
        .ok()
        .map(|l| {
            l.items
                .into_iter()
                .map(|m| {
                    (
                        (m.namespace().to_string(), m.name().to_string()),
                        m.metadata.uid.clone().unwrap_or_default(),
                    )
                })
                .collect::<std::collections::HashMap<_, _>>()
        });

    // Alerts someone resolved. If they cannot be read, show everything.
    let resolved: std::collections::HashMap<String, String> = {
        use k8s_openapi::api::core::v1::ConfigMap;
        let api: kube::api::Api<ConfigMap> =
            kube::api::Api::namespaced(kube_client.client(), &default_ns);
        api.list(&kube::api::ListParams::default().labels(RESOLVED_LABEL))
            .await
            .map(|l| {
                l.items
                    .into_iter()
                    .filter_map(|cm| {
                        let d = cm.data?;
                        Some((d.get("alert_id")?.clone(), d.get("resolved_at")?.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut results: Vec<AlertResponse> = events
        .iter()
        .filter(|e| e.type_.as_deref() == Some("Warning"))
        .filter(|e| pods.as_ref().is_none_or(|p| is_live_warning(e, p)))
        .filter(|e| {
            machines
                .as_ref()
                .is_none_or(|m| !about_a_gone_machine(e, m))
        })
        .map(|event| {
            let meta = &event.metadata;
            AlertResponse {
                id: meta.uid.clone().unwrap_or_default(),
                name: event.reason.clone().unwrap_or_default(),
                severity: "warning".to_string(),
                status: "firing".to_string(),
                message: event.message.clone().unwrap_or_default(),
                source: event
                    .reporting_component
                    .clone()
                    .unwrap_or_else(|| "kubernetes".to_string()),
                fired_at: event
                    .last_timestamp
                    .as_ref()
                    .or(meta.creation_timestamp.as_ref())
                    .map(|t| t.0.to_rfc3339())
                    .unwrap_or_default(),
                resolved_at: None,
            }
        })
        .collect();
    results.retain(|a| !still_resolved(resolved.get(&a.id), &a.fired_at));

    Json(results)
}

#[cfg(feature = "web")]
async fn create_alert(
    State(state): State<SharedState>,
    Json(req): Json<CreateAlertRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    use k8s_openapi::api::core::v1::ConfigMap;

    let (raw_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    };
    let api: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(raw_client, &default_ns);

    let cm_name = format!("veyron-alert-{}", req.name.to_lowercase().replace(' ', "-"));
    let mut data = std::collections::BTreeMap::new();
    data.insert("name".to_string(), req.name.clone());
    data.insert("severity".to_string(), req.severity.clone());
    data.insert("metric".to_string(), req.metric.clone());
    data.insert("operator".to_string(), req.operator.clone());
    data.insert("threshold".to_string(), req.threshold.to_string());
    if let Some(ref dur) = req.duration {
        data.insert("duration".to_string(), dur.clone());
    }
    data.insert("status".to_string(), "active".to_string());
    data.insert("created_at".to_string(), chrono::Utc::now().to_rfc3339());

    let cm = ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(cm_name),
            namespace: Some(default_ns.clone()),
            labels: Some(
                [("veyron.io/type".to_string(), "alert-rule".to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };

    match api.create(&kube::api::PostParams::default(), &cm).await {
        Ok(_) => (
            StatusCode::CREATED,
            Json(serde_json::json!({
                "status": "created",
                "name": req.name,
                "severity": req.severity,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "CREATE_FAILED",
                "message": format!("Failed to persist alert rule: {}", e)
            })),
        ),
    }
}

#[cfg(feature = "web")]
async fn resolve_alert(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    use k8s_openapi::api::core::v1::ConfigMap;

    let (raw_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    };
    let now = chrono::Utc::now().to_rfc3339();
    if !valid_alert_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "That is not an alert id." })),
        );
    }

    // Persist resolved state in a ConfigMap keyed by alert id
    let cm_name = format!("veyron-resolved-{}", id);
    let mut data = std::collections::BTreeMap::new();
    data.insert("alert_id".to_string(), id.clone());
    data.insert("resolved_at".to_string(), now.clone());
    data.insert("status".to_string(), "resolved".to_string());

    let cm = ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(cm_name),
            namespace: Some(default_ns.clone()),
            labels: Some(
                [("veyron.io/type".to_string(), "alert-resolved".to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };

    let api: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(raw_client, &default_ns);
    let saved = match api.create(&kube::api::PostParams::default(), &cm).await {
        // Resolved before and fired again: move the resolve time forward.
        Err(kube::Error::Api(e)) if e.code == 409 => api
            .patch(
                cm.metadata.name.as_deref().unwrap_or_default(),
                &kube::api::PatchParams::default(),
                &kube::api::Patch::Merge(serde_json::json!({ "data": { "resolved_at": now } })),
            )
            .await
            .map(|_| ()),
        other => other.map(|_| ()),
    };
    if let Err(e) = saved {
        log::error!("could not record alert {id} as resolved: {e}");
        return (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": "The alert could not be marked resolved." })),
        );
    }

    log::info!("Alert resolved: id={}", id);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "resolved",
            "id": id,
            "resolved_at": now,
        })),
    )
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    #[test]
    fn resolved_until_it_fires_again() {
        let at = "2026-12-08T10:00:00Z".to_string();
        assert!(still_resolved(Some(&at), "2026-12-08T09:59:00+00:00"));
        assert!(!still_resolved(Some(&at), "2026-12-08T10:05:00+00:00"));
        assert!(!still_resolved(None, "2026-12-08T09:00:00Z"));
        assert!(still_resolved(Some(&at), ""));
    }

    #[test]
    fn events_about_deleted_machines_are_not_alerts() {
        let ev = |name: &str, uid: &str| -> k8s_openapi::api::core::v1::Event {
            serde_json::from_value(serde_json::json!({
                "metadata": {"namespace": "default"},
                "involvedObject": {"kind": "Machine", "name": name, "uid": uid}
            }))
            .unwrap()
        };
        let live = std::collections::HashMap::from([(
            ("default".to_string(), "web".to_string()),
            "u1".to_string(),
        )]);
        assert!(!about_a_gone_machine(&ev("web", "u1"), &live));
        assert!(about_a_gone_machine(&ev("web", "u0"), &live));
        assert!(about_a_gone_machine(&ev("gone", "u1"), &live));
    }

    #[test]
    fn alert_ids_are_uids() {
        assert!(valid_alert_id("3f2a91bc-0000-4000-8000-abcdefabcdef"));
        assert!(!valid_alert_id("../x"));
        assert!(!valid_alert_id(""));
    }
}

#[cfg(test)]
mod live_warning_tests {
    use super::*;
    use k8s_openapi::api::core::v1::{Event, ObjectReference, Pod, PodCondition, PodStatus};

    fn ev(kind: &str, name: &str) -> Event {
        Event {
            involved_object: ObjectReference {
                kind: Some(kind.into()),
                name: Some(name.into()),
                namespace: Some("ns".into()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn pod(name: &str, ready: bool) -> Pod {
        Pod {
            metadata: kube::api::ObjectMeta {
                name: Some(name.into()),
                namespace: Some("ns".into()),
                ..Default::default()
            },
            status: Some(PodStatus {
                conditions: Some(vec![PodCondition {
                    type_: "Ready".into(),
                    status: if ready { "True" } else { "False" }.into(),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn pod_warnings_need_a_live_unready_pod() {
        let pods = pod_readiness(&[pod("sick", false), pod("fine", true)]);
        assert!(is_live_warning(&ev("Pod", "sick"), &pods));
        assert!(!is_live_warning(&ev("Pod", "fine"), &pods), "healthy now");
        assert!(!is_live_warning(&ev("Pod", "gone"), &pods), "deleted pod");
        assert!(is_live_warning(&ev("Node", "n1"), &pods), "non-pod kept");
    }
}
