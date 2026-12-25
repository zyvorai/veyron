// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `GET /blast-radius/:ns/:kind/:name?action=stop|scale|restart|delete|undo[&replicas=][&delete_data=]`
//! (ReadOnly): what that action would affect. Changes nothing; see `blast_radius_core` for the rules.
//!
//! It reads Services, pods, workloads and claims of the namespace, which every unrestricted caller can
//! already list. Keys limited to namespaces or route groups, and tenant-scoped callers, cannot reach
//! this route. Secrets are never read.

use super::blast_radius_core::*;
use super::dependencies::declared_dependencies;
use super::workload_actions::{Kind, LAST_CHANGE_ANNOTATION, LastChange};
use crate::api::http_server::web::SharedState;
use crate::kairon::Machine;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, ReplicaSet, StatefulSet};
use k8s_openapi::api::autoscaling::v2::HorizontalPodAutoscaler;
use k8s_openapi::api::core::v1::{PersistentVolume, PersistentVolumeClaim, Pod, Service};
use k8s_openapi::api::discovery::v1::EndpointSlice;
use k8s_openapi::api::networking::v1::Ingress;
use kube::api::{Api, ListParams};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use std::collections::BTreeMap;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/blast-radius/:ns/:kind/:name", get(blast_radius))
        .with_state(state)
}

#[derive(Deserialize)]
struct Q {
    action: String,
    replicas: Option<i32>,
    #[serde(default)]
    delete_data: bool,
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

/// The target itself could not be read, so there is nothing to report on.
fn target_err(e: kube::Error) -> Response {
    match &e {
        kube::Error::Api(ae) => {
            let status = match ae.code {
                404 => StatusCode::NOT_FOUND,
                403 => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_GATEWAY,
            };
            err(status, format!("could not check: {}", ae.message))
        }
        _ => err(StatusCode::BAD_GATEWAY, format!("could not check: {e}")),
    }
}

fn reason(e: kube::Error) -> String {
    match e {
        kube::Error::Api(ae) if ae.code == 403 => "not permitted".into(),
        kube::Error::Api(ae) => ae.message,
        other => other.to_string(),
    }
}

async fn list<K>(api: Api<K>) -> Read<Vec<K>>
where
    K: Clone + DeserializeOwned + std::fmt::Debug,
{
    api.list(&ListParams::default())
        .await
        .map(|l| l.items)
        .map_err(reason)
}

macro_rules! in_ns {
    ($t:ty, $c:expr, $ns:expr) => {
        list(Api::<$t>::namespaced($c.clone(), $ns))
    };
}

/// VMs of every namespace, for volume users, port forwards and declared dependencies.
async fn machines(c: &kube::Client) -> Read<Vec<Machine>> {
    list(Api::<Machine>::all(c.clone())).await
}

async fn users(c: &kube::Client, ns: &str) -> Users {
    let (pods, deployments, statefulsets, daemonsets, machines) = tokio::join!(
        in_ns!(Pod, c, ns),
        in_ns!(Deployment, c, ns),
        in_ns!(StatefulSet, c, ns),
        in_ns!(DaemonSet, c, ns),
        machines(c),
    );
    Users {
        pods,
        deployments,
        statefulsets,
        daemonsets,
        machines,
    }
}

/// The volumes bound to `claims`, only those: PersistentVolumes are cluster-wide objects.
async fn volumes<'a>(
    c: &kube::Client,
    claims: impl Iterator<Item = &'a PersistentVolumeClaim>,
) -> BTreeMap<String, Read<PersistentVolume>> {
    let api: Api<PersistentVolume> = Api::all(c.clone());
    let mut out = BTreeMap::new();
    for name in claims.filter_map(|p| p.spec.as_ref()?.volume_name.clone()) {
        let read = api.get(&name).await.map_err(reason);
        out.insert(name, read);
    }
    out
}

async fn blast_radius(
    State(state): State<SharedState>,
    Path((ns, kind, name)): Path<(String, String, String)>,
    Query(q): Query<Q>,
) -> Response {
    let c = state.read().await.kube_client.client();
    match assess(&c, &ns, &kind.to_ascii_lowercase(), &name, &q).await {
        Ok(sections) => Json(Report {
            namespace: ns,
            kind,
            name,
            sections,
        })
        .into_response(),
        Err(r) => r,
    }
}

fn parse_action(q: &Q) -> Result<Action, Response> {
    Ok(match q.action.as_str() {
        "stop" => Action::Stop,
        "restart" => Action::Restart,
        "delete" => Action::Delete,
        "scale" => match q.replicas {
            Some(n) if n >= 0 => Action::Scale(n),
            _ => {
                return Err(err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "replicas required for scale",
                ));
            }
        },
        _ => {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "action must be stop, scale, restart, delete or undo",
            ));
        }
    })
}

fn not_offered() -> Response {
    err(
        StatusCode::BAD_REQUEST,
        "that action is not offered for this kind",
    )
}

async fn assess(
    c: &kube::Client,
    ns: &str,
    kind: &str,
    name: &str,
    q: &Q,
) -> Result<Vec<Section>, Response> {
    if let Some(k) = Kind::parse(kind) {
        return assess_workload(c, ns, k, name, q).await;
    }
    let action = parse_action(q)?;
    match kind {
        "pod" => {
            if !matches!(action, Action::Restart | Action::Delete) {
                return Err(not_offered());
            }
            let found = Api::<Pod>::namespaced(c.clone(), ns)
                .get(name)
                .await
                .map_err(target_err)?;
            let (services, ingresses, users) =
                tokio::join!(in_ns!(Service, c, ns), in_ns!(Ingress, c, ns), users(c, ns));
            Ok(pod(
                ns,
                &PodFacts {
                    pod: found,
                    services,
                    ingresses,
                    users,
                },
            ))
        }
        "vm" => {
            if matches!(action, Action::Scale(_)) {
                return Err(not_offered());
            }
            let machine = Api::<Machine>::namespaced(c.clone(), ns)
                .get(name)
                .await
                .map_err(target_err)?;
            let (services, slices, ingresses, claims, users) = tokio::join!(
                in_ns!(Service, c, ns),
                in_ns!(EndpointSlice, c, ns),
                in_ns!(Ingress, c, ns),
                in_ns!(PersistentVolumeClaim, c, ns),
                users(c, ns)
            );
            let me = format!("{ns}/{name}");
            let dependents = users.machines.as_ref().map_err(Clone::clone).map(|all| {
                all.iter()
                    .filter(|m| {
                        declared_dependencies(
                            m.namespace(),
                            m.metadata.annotations.as_ref(),
                            m.metadata.labels.as_ref(),
                        )
                        .contains(&me)
                    })
                    .map(|m| format!("{}/{}", m.namespace(), m.name()))
                    .collect()
            });
            Ok(vm(
                ns,
                action,
                &VmFacts {
                    machine,
                    services,
                    slices,
                    ingresses,
                    claims,
                    users,
                    dependents,
                },
            ))
        }
        "volume" => {
            if action != Action::Delete {
                return Err(not_offered());
            }
            let claim = Api::<PersistentVolumeClaim>::namespaced(c.clone(), ns)
                .get(name)
                .await
                .map_err(target_err)?;
            let pvs = volumes(c, std::iter::once(&claim)).await;
            let users = users(c, ns).await;
            Ok(volume(ns, &VolumeFacts { claim, pvs, users }))
        }
        "app" => {
            if action != Action::Delete {
                return Err(not_offered());
            }
            Api::<Deployment>::namespaced(c.clone(), ns)
                .get(name)
                .await
                .map_err(target_err)?;
            let services: Api<Service> = Api::namespaced(c.clone(), ns);
            let claims: Api<PersistentVolumeClaim> = Api::namespaced(c.clone(), ns);
            let service = services.get_opt(name).await.map_err(reason);
            let claim = claims
                .get_opt(&format!("{name}-data"))
                .await
                .map_err(reason);
            let pvs = match &claim {
                Ok(Some(found)) => volumes(c, std::iter::once(found)).await,
                _ => BTreeMap::new(),
            };
            let (ingresses, users) = tokio::join!(in_ns!(Ingress, c, ns), users(c, ns));
            Ok(app(
                ns,
                name,
                q.delete_data,
                &AppFacts {
                    service,
                    ingresses,
                    claim,
                    pvs,
                    users,
                },
            ))
        }
        _ => Err(err(
            StatusCode::BAD_REQUEST,
            "kind must be Deployment, StatefulSet, DaemonSet, pod, vm, volume or app",
        )),
    }
}

async fn assess_workload(
    c: &kube::Client,
    ns: &str,
    kind: Kind,
    name: &str,
    q: &Q,
) -> Result<Vec<Section>, Response> {
    let workload = match kind {
        Kind::Deployment => Workload::Deployment(Box::new(
            Api::<Deployment>::namespaced(c.clone(), ns)
                .get(name)
                .await
                .map_err(target_err)?,
        )),
        Kind::StatefulSet => Workload::StatefulSet(Box::new(
            Api::<StatefulSet>::namespaced(c.clone(), ns)
                .get(name)
                .await
                .map_err(target_err)?,
        )),
        Kind::DaemonSet => Workload::DaemonSet(Box::new(
            Api::<DaemonSet>::namespaced(c.clone(), ns)
                .get(name)
                .await
                .map_err(target_err)?,
        )),
    };
    // Undo goes back to the recorded count.
    let action = if q.action == "undo" {
        let annotations = match &workload {
            Workload::Deployment(d) => d.metadata.annotations.as_ref(),
            Workload::StatefulSet(d) => d.metadata.annotations.as_ref(),
            Workload::DaemonSet(d) => d.metadata.annotations.as_ref(),
        };
        let record: Option<LastChange> = annotations
            .and_then(|a| a.get(LAST_CHANGE_ANNOTATION))
            .and_then(|v| serde_json::from_str(v).ok());
        match record {
            Some(r) => Action::Scale(r.from),
            None => return Err(err(StatusCode::NOT_FOUND, "nothing to undo")),
        }
    } else {
        parse_action(q)?
    };
    // A workload is not deleted from the console; an app is (kind "app").
    if action == Action::Delete
        || (kind == Kind::DaemonSet && matches!(action, Action::Stop | Action::Scale(_)))
    {
        return Err(not_offered());
    }
    let (services, ingresses, replicasets, hpas, claims, users) = tokio::join!(
        in_ns!(Service, c, ns),
        in_ns!(Ingress, c, ns),
        in_ns!(ReplicaSet, c, ns),
        in_ns!(HorizontalPodAutoscaler, c, ns),
        in_ns!(PersistentVolumeClaim, c, ns),
        users(c, ns)
    );
    let pvs = match (&workload, &claims) {
        (Workload::StatefulSet(s), Ok(all))
            if s.spec
                .as_ref()
                .and_then(|s| s.persistent_volume_claim_retention_policy.as_ref())
                .and_then(|p| p.when_scaled.as_deref())
                == Some("Delete") =>
        {
            let suffix = format!("-{name}-");
            volumes(
                c,
                all.iter().filter(|p| {
                    p.metadata
                        .name
                        .as_deref()
                        .is_some_and(|n| n.contains(&suffix))
                }),
            )
            .await
        }
        _ => BTreeMap::new(),
    };
    Ok(super::blast_radius_core::workload(
        ns,
        action,
        &WorkloadFacts {
            workload,
            services,
            ingresses,
            replicasets,
            hpas,
            claims,
            pvs,
            users,
        },
    ))
}
