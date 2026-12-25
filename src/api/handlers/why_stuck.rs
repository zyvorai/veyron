// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! * `GET /why/:ns/:kind/:name` (ReadOnly): why a Pod, Deployment, StatefulSet or DaemonSet is stuck
//!   (`super::why_stuck_core`). Apps are Deployments. Reads only what a read-only caller can already list: pods,
//!   workloads, events and nodes. Namespace-scoped callers are refused by `tenant_scope` like every route it does
//!   not list.
//!
//! A pod or workload that cannot be read is an error. Events or a node that cannot be read are listed in
//! `read_errors`, and the verdict is then never `not_stuck`.

use super::why_stuck_core::{Evidence, Finding, diagnose_pod, events_for};
use super::workload_actions::Kind;
use crate::api::http_server::web::SharedState;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Utc};
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, StatefulSet};
use k8s_openapi::api::core::v1::{Event, Node, Pod};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{LabelSelector, ObjectMeta};
use kube::api::{Api, ListParams};
use serde::Serialize;
use serde_json::json;

/// A workload's pods beyond this are not examined.
const MAX_PODS: usize = 100;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/why/:ns/:kind/:name", get(why))
        .with_state(state)
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub namespace: String,
    pub kind: String,
    pub name: String,
    /// `stuck`, `not_stuck` or `unknown`.
    pub verdict: &'static str,
    pub summary: String,
    pub findings: Vec<Finding>,
    pub read_errors: Vec<String>,
    pub pods_checked: usize,
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn kube_err(e: kube::Error) -> Response {
    let code = match &e {
        kube::Error::Api(a) if a.code == 404 => StatusCode::NOT_FOUND,
        kube::Error::Api(a) if a.code == 403 => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_GATEWAY,
    };
    err(code, format!("could not read it: {e}"))
}

/// A Kubernetes object name, so nothing from the URL can reach another API path.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
}

/// The label selector as the API's query string. `None` when it would select every pod.
pub fn selector_string(s: &LabelSelector) -> Option<String> {
    let mut parts: Vec<String> = s
        .match_labels
        .iter()
        .flatten()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    for e in s.match_expressions.iter().flatten() {
        let values = e.values.clone().unwrap_or_default().join(",");
        parts.push(match e.operator.as_str() {
            "In" => format!("{} in ({values})", e.key),
            "NotIn" => format!("{} notin ({values})", e.key),
            "Exists" => e.key.clone(),
            "DoesNotExist" => format!("!{}", e.key),
            _ => return None,
        });
    }
    (!parts.is_empty()).then(|| parts.join(","))
}

/// What the workload object itself says.
pub struct Workload {
    pub uid: Option<String>,
    pub desired: i32,
    pub ready: i32,
    /// `type`, `status`, `reason`, `message` of its conditions.
    pub conditions: Vec<(String, String, String, String)>,
    pub selector: LabelSelector,
}

fn node_ready(node: &Node) -> bool {
    node.status
        .as_ref()
        .and_then(|s| s.conditions.as_ref())
        .is_some_and(|c| c.iter().any(|c| c.type_ == "Ready" && c.status == "True"))
}

/// Same problem, same words: one finding listing every pod it applies to.
pub fn merge(findings: Vec<Finding>) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    for f in findings {
        match out.iter_mut().find(|o| {
            o.problem == f.problem && o.sentence == f.sentence && o.container == f.container
        }) {
            Some(o) => o.pods.extend(f.pods),
            None => out.push(f),
        }
    }
    // Known causes first: they are what can be acted on.
    out.sort_by_key(|f| !f.cause_known);
    out
}

/// Why a workload is short of pods when no pod of its own explains it.
fn replica_finding(name: &str, kind: Kind, w: &Workload, pods: usize, events: &[Event]) -> Finding {
    let kind_name = match kind {
        Kind::Deployment => "Deployment",
        Kind::StatefulSet => "StatefulSet",
        Kind::DaemonSet => "DaemonSet",
    };
    let own = events_for(events, kind_name, name, w.uid.as_deref());
    let failure = w
        .conditions
        .iter()
        .find(|(t, s, _, _)| t == "ReplicaFailure" && s == "True")
        .map(|(t, s, r, m)| Evidence {
            source: "condition",
            text: format!("{t}={s} {r}: {m}"),
        })
        .or_else(|| {
            own.iter()
                .find(|e| e.reason.as_deref() == Some("FailedCreate"))
                .map(|e| Evidence {
                    source: "event",
                    text: format!("FailedCreate: {}", e.message.as_deref().unwrap_or("")),
                })
        });
    if let Some(evidence) = failure {
        let quota = evidence.text.contains("exceeded quota");
        return Finding {
            problem: "replicas",
            container: None,
            pods: vec![],
            cause_known: true,
            sentence: if quota {
                "New pods are refused because they would exceed the namespace's quota.".into()
            } else {
                "The cluster is refusing to create new pods; its message is below.".into()
            },
            evidence: vec![evidence],
            fix: if quota {
                "Lower the requests or replicas, or raise the quota.".into()
            } else {
                "Fix what the message names.".into()
            },
        };
    }
    let mut evidence = vec![Evidence {
        source: "condition",
        text: format!("{} of {} pods ready, {pods} pods exist", w.ready, w.desired),
    }];
    evidence.extend(w.conditions.iter().map(|(t, s, r, m)| Evidence {
        source: "condition",
        text: format!("{t}={s} {r}: {m}"),
    }));
    evidence.extend(own.iter().take(5).map(|e| Evidence {
        source: "event",
        text: format!(
            "{}: {}",
            e.reason.as_deref().unwrap_or("Event"),
            e.message.as_deref().unwrap_or("")
        ),
    }));
    Finding {
        problem: "replicas",
        container: None,
        pods: vec![],
        cause_known: false,
        sentence: format!(
            "Only {} of {} pods are ready; why is unknown.",
            w.ready, w.desired
        ),
        evidence,
        fix: "Look at the workload with kubectl describe.".into(),
    }
}

fn verdict_of(findings: &[Finding], read_errors: &[String]) -> (&'static str, String) {
    match findings.first() {
        Some(f) => ("stuck", f.sentence.clone()),
        None if !read_errors.is_empty() => (
            "unknown",
            "Unknown: not everything could be read, so this cannot say nothing is wrong.".into(),
        ),
        None => ("not_stuck", "Nothing looks stuck.".into()),
    }
}

/// The report for a workload from what was read.
#[allow(clippy::too_many_arguments)]
pub fn workload_report(
    ns: &str,
    kind: Kind,
    name: &str,
    w: &Workload,
    pods: &[Pod],
    events: Option<&[Event]>,
    nodes_ready: &dyn Fn(&str) -> Option<bool>,
    mut read_errors: Vec<String>,
    now: DateTime<Utc>,
) -> Report {
    let mut findings = Vec::new();
    for p in pods.iter().take(MAX_PODS) {
        let node = p.spec.as_ref().and_then(|s| s.node_name.as_deref());
        findings.extend(diagnose_pod(p, events, node.and_then(nodes_ready), now));
    }
    if pods.len() > MAX_PODS {
        read_errors.push(format!(
            "only {MAX_PODS} of {} pods were examined",
            pods.len()
        ));
    }
    let mut findings = merge(findings);
    let young = !pods.is_empty()
        && pods.iter().all(|p: &Pod| {
            let m: &ObjectMeta = &p.metadata;
            m.creation_timestamp
                .as_ref()
                .is_some_and(|t| (now - t.0).num_seconds() < 60)
        });
    let short = w.ready < w.desired;
    let refused = w
        .conditions
        .iter()
        .any(|(t, s, _, _)| t == "ReplicaFailure" && s == "True");
    if short && (refused || (findings.is_empty() && !young)) {
        findings.insert(
            0,
            replica_finding(name, kind, w, pods.len(), events.unwrap_or_default()),
        );
    }
    let (verdict, mut summary) = verdict_of(&findings, &read_errors);
    if findings.is_empty() && verdict == "not_stuck" {
        summary = if w.desired == 0 {
            "It is scaled to 0, so it has no pods on purpose.".into()
        } else if short {
            "Its pods were just created and are still starting.".into()
        } else {
            format!("All {} pods are ready.", w.desired)
        };
    }
    Report {
        namespace: ns.into(),
        kind: kind.resource().into(),
        name: name.into(),
        verdict,
        summary,
        findings,
        read_errors,
        pods_checked: pods.len().min(MAX_PODS),
    }
}

async fn read_workload(
    c: &kube::Client,
    kind: Kind,
    ns: &str,
    name: &str,
) -> kube::Result<Workload> {
    macro_rules! conditions {
        ($status:expr) => {
            $status
                .and_then(|s| s.conditions.clone())
                .unwrap_or_default()
                .into_iter()
                .map(|c| {
                    (
                        c.type_,
                        c.status,
                        c.reason.unwrap_or_default(),
                        c.message.unwrap_or_default(),
                    )
                })
                .collect()
        };
    }
    Ok(match kind {
        Kind::Deployment => {
            let d = Api::<Deployment>::namespaced(c.clone(), ns)
                .get(name)
                .await?;
            let spec = d.spec.unwrap_or_default();
            Workload {
                uid: d.metadata.uid,
                desired: spec.replicas.unwrap_or(1),
                ready: d
                    .status
                    .as_ref()
                    .and_then(|s| s.ready_replicas)
                    .unwrap_or(0),
                conditions: conditions!(d.status.as_ref()),
                selector: spec.selector,
            }
        }
        Kind::StatefulSet => {
            let d = Api::<StatefulSet>::namespaced(c.clone(), ns)
                .get(name)
                .await?;
            let spec = d.spec.unwrap_or_default();
            Workload {
                uid: d.metadata.uid,
                desired: spec.replicas.unwrap_or(1),
                ready: d
                    .status
                    .as_ref()
                    .and_then(|s| s.ready_replicas)
                    .unwrap_or(0),
                conditions: conditions!(d.status.as_ref()),
                selector: spec.selector,
            }
        }
        Kind::DaemonSet => {
            let d = Api::<DaemonSet>::namespaced(c.clone(), ns)
                .get(name)
                .await?;
            let status = d.status.as_ref();
            Workload {
                uid: d.metadata.uid,
                desired: status.map_or(0, |s| s.desired_number_scheduled),
                ready: status.map_or(0, |s| s.number_ready),
                conditions: conditions!(d.status.as_ref()),
                selector: d.spec.unwrap_or_default().selector,
            }
        }
    })
}

/// Readiness of the nodes of the pods being deleted; a node that cannot be read is reported.
async fn read_nodes(
    c: &kube::Client,
    pods: &[Pod],
    read_errors: &mut Vec<String>,
) -> std::collections::BTreeMap<String, bool> {
    let api: Api<Node> = Api::all(c.clone());
    let mut out = std::collections::BTreeMap::new();
    for p in pods
        .iter()
        .filter(|p| p.metadata.deletion_timestamp.is_some())
    {
        let Some(node) = p.spec.as_ref().and_then(|s| s.node_name.clone()) else {
            continue;
        };
        if out.contains_key(&node) {
            continue;
        }
        match api.get(&node).await {
            Ok(n) => {
                out.insert(node, node_ready(&n));
            }
            Err(e) => read_errors.push(format!("node {node}: {e}")),
        }
    }
    out
}

async fn why(
    State(state): State<SharedState>,
    Path((ns, kind, name)): Path<(String, String, String)>,
) -> Response {
    if !crate::apps::valid_dns_label(&ns) || !valid_name(&name) {
        return err(StatusCode::BAD_REQUEST, "invalid namespace or name");
    }
    let workload_kind = match kind.to_ascii_lowercase().as_str() {
        "pod" | "pods" => None,
        other => match Kind::parse(other) {
            Some(k) => Some(k),
            None => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "kind must be Pod, Deployment, StatefulSet or DaemonSet",
                );
            }
        },
    };
    let c = state.read().await.kube_client.client();
    let pods_api: Api<Pod> = Api::namespaced(c.clone(), &ns);
    let now = Utc::now();
    let mut read_errors = Vec::new();

    let (workload, pods) = match workload_kind {
        None => match pods_api.get(&name).await {
            Ok(p) => (None, vec![p]),
            Err(e) => return kube_err(e),
        },
        Some(k) => {
            let w = match read_workload(&c, k, &ns, &name).await {
                Ok(w) => w,
                Err(e) => return kube_err(e),
            };
            let Some(selector) = selector_string(&w.selector) else {
                return err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "the workload has no usable selector, so its pods cannot be found",
                );
            };
            match pods_api
                .list(&ListParams::default().labels(&selector))
                .await
            {
                Ok(l) => (Some((k, w)), l.items),
                Err(e) => return kube_err(e),
            }
        }
    };
    let events = match Api::<Event>::namespaced(c.clone(), &ns)
        .list(&ListParams::default())
        .await
    {
        Ok(l) => Some(l.items),
        Err(e) => {
            read_errors.push(format!("events: {e}"));
            None
        }
    };
    let nodes = read_nodes(&c, &pods, &mut read_errors).await;
    let ready_of = |n: &str| nodes.get(n).copied();

    let report = match workload {
        Some((k, w)) => workload_report(
            &ns,
            k,
            &name,
            &w,
            &pods,
            events.as_deref(),
            &ready_of,
            read_errors,
            now,
        ),
        None => {
            let pod = &pods[0];
            let node = pod.spec.as_ref().and_then(|s| s.node_name.as_deref());
            let findings = merge(diagnose_pod(
                pod,
                events.as_deref(),
                node.and_then(ready_of),
                now,
            ));
            let (verdict, summary) = verdict_of(&findings, &read_errors);
            Report {
                namespace: ns,
                kind: "pod".into(),
                name,
                verdict,
                summary,
                findings,
                read_errors,
                pods_checked: 1,
            }
        }
    };
    Json(report).into_response()
}

#[cfg(test)]
#[path = "why_stuck_tests.rs"]
mod tests;
