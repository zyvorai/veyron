// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

use super::feature_context::VmrogueFeatureContext;

/// One entry in the incident timeline
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncidentEvent {
    pub id: String,
    pub timestamp: String,
    pub kind: String,
    pub severity: String,
    pub title: String,
    pub description: String,
    pub vm_name: Option<String>,
    pub namespace: String,
    pub resolved: bool,
}

/// Full incident timeline response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncidentTimeline {
    pub veyron_context: VmrogueFeatureContext,
    pub total_incidents: u32,
    pub open_incidents: u32,
    pub resolved_last_24h: u32,
    pub critical: u32,
    pub warning: u32,
    pub events: Vec<IncidentEvent>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IncidentQuery {
    pub namespace: Option<String>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/incidents/timeline", get(get_incident_timeline))
        .with_state(state)
}

/// Build an incident timeline by correlating K8s Warning events and SLO status.
#[cfg(feature = "web")]
async fn get_incident_timeline(
    State(state): State<SharedState>,
    Query(query): Query<IncidentQuery>,
) -> Json<IncidentTimeline> {
    let s = state.read().await;
    let namespace = query.namespace.unwrap_or_else(|| s.namespace.clone());

    let mut incidents: Vec<IncidentEvent> = Vec::new();
    let now = chrono::Utc::now();
    let mut ctx = VmrogueFeatureContext::incidents();

    if let Some(am_url) = crate::api::integrations::env_var("VEYRON_ALERTMANAGER_URL") {
        match crate::api::integrations::fetch_alertmanager_alerts(&am_url).await {
            Ok(alerts) if !alerts.is_empty() => {
                ctx = VmrogueFeatureContext::incidents_alertmanager();
                for (i, alert) in alerts.iter().enumerate() {
                    let labels = alert.labels.as_ref();
                    let ns = labels
                        .and_then(|l| l.get("namespace"))
                        .cloned()
                        .unwrap_or_else(|| namespace.clone());
                    if namespace != "all" && ns != namespace {
                        continue;
                    }
                    let title = labels
                        .and_then(|l| l.get("alertname"))
                        .cloned()
                        .unwrap_or_else(|| "Alert".into());
                    let desc = alert
                        .annotations
                        .as_ref()
                        .and_then(|a| a.get("description"))
                        .or_else(|| alert.annotations.as_ref().and_then(|a| a.get("summary")))
                        .cloned()
                        .unwrap_or_default();
                    let state = alert
                        .status
                        .as_ref()
                        .and_then(|st| st.state.as_deref())
                        .unwrap_or("active");
                    incidents.push(IncidentEvent {
                        id: format!("am-{i}-{title}"),
                        timestamp: now.to_rfc3339(),
                        kind: "alertmanager".to_string(),
                        severity: labels
                            .and_then(|l| l.get("severity"))
                            .cloned()
                            .unwrap_or_else(|| "warning".into()),
                        title,
                        description: desc,
                        vm_name: labels.and_then(|l| l.get("vm")).cloned(),
                        namespace: ns,
                        resolved: state == "suppressed",
                    });
                }
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("Alertmanager fetch failed: {}", e);
            }
        }
    }

    if incidents.is_empty() {
        let events = if namespace == "all" {
            s.client().list_all_events().await.unwrap_or_default()
        } else {
            s.client().list_events(&namespace).await.unwrap_or_default()
        };

        let live = crate::ai::incidents::Live::load(&s.client().client()).await;

        for event in &events {
            if event.type_.as_deref() != Some("Warning") {
                continue;
            }

            let reason = event.reason.as_deref().unwrap_or("Unknown");
            let msg = event.message.as_deref().unwrap_or("");
            let obj = event.involved_object.name.as_deref().unwrap_or("unknown");
            let obj_kind = event.involved_object.kind.as_deref().unwrap_or("Object");
            let ev_ns = event
                .metadata
                .namespace
                .as_deref()
                .unwrap_or(namespace.as_str());

            let ts = event
                .last_timestamp
                .as_ref()
                .or(event.first_timestamp.as_ref())
                .or(event.metadata.creation_timestamp.as_ref())
                .map(|t| t.0)
                .unwrap_or(now);

            let age_hours = (now - ts).num_hours();

            // Map K8s warning reason to severity
            let severity = match reason {
                "OOMKilling" | "BackOff" | "Failed" | "FailedMount" | "FailedScheduling" => {
                    "critical"
                }
                _ => "warning",
            };

            // VM-related events get the vm_name extracted from the object name
            let vm_name = (obj_kind == "Machine").then(|| obj.to_string());

            let target = crate::ai::incidents::Target {
                kind: match obj_kind {
                    "Machine" => "vm",
                    "Node" => "node",
                    _ => "object",
                }
                .to_string(),
                namespace: ev_ns.to_string(),
                name: obj.to_string(),
                object_kind: obj_kind.to_string(),
            };
            // Resolved: the object is gone or has recovered, or the event is over an hour old.
            let gone = live.gone(&target);
            if is_replaced_pod_noise(obj_kind, reason, gone) {
                continue;
            }
            let resolved = age_hours > 1 || gone || live.recovered(&target, reason);

            let id = format!("{}-{}-{}", ev_ns, obj, ts.timestamp());

            incidents.push(IncidentEvent {
                id,
                timestamp: ts.to_rfc3339(),
                kind: "k8s-event".to_string(),
                severity: severity.to_string(),
                title: format!("{}/{}: {}", obj_kind, obj, reason),
                description: msg.to_string(),
                vm_name,
                namespace: ev_ns.to_string(),
                resolved,
            });
        }
    } // incidents.is_empty() fallback

    // Same measurement as the SLO page: only machines meant to be running count.
    let machines = crate::api::vm_backend::list_machines(s.client(), &namespace)
        .await
        .unwrap_or_else(|e| {
            log::warn!("SLO check skipped, could not list machines: {e}");
            Vec::new()
        });
    let snap = super::slo::Snapshot::of(&machines);
    let status = snap.status(super::slo::TARGET);
    if let Some(availability) = snap.availability()
        && status != "met"
    {
        incidents.push(IncidentEvent {
            id: format!("slo-breach-{}", namespace),
            timestamp: now.to_rfc3339(),
            kind: "slo-breach".to_string(),
            severity: if status == "breached" {
                "critical"
            } else {
                "warning"
            }
            .to_string(),
            title: format!(
                "SLO breach — VM availability {:.1}% < {}% target",
                availability,
                super::slo::TARGET
            ),
            description: format!(
                "{} of {} machines meant to be running are running in namespace {}",
                snap.available, snap.eligible, namespace
            ),
            vm_name: None,
            namespace: namespace.clone(),
            resolved: false,
        });
    }

    // Sort by timestamp descending
    incidents.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

    let total = incidents.len() as u32;
    let open = incidents.iter().filter(|e| !e.resolved).count() as u32;
    let resolved_24h = incidents.iter().filter(|e| e.resolved).count() as u32;
    let critical = incidents
        .iter()
        .filter(|e| !e.resolved && e.severity == "critical")
        .count() as u32;
    let warning = incidents.iter().filter(|e| e.severity == "warning").count() as u32;

    Json(IncidentTimeline {
        veyron_context: ctx,
        total_incidents: total,
        open_incidents: open,
        resolved_last_24h: resolved_24h,
        critical,
        warning,
        events: incidents,
    })
}

/// A pod that was replaced (a rollout with `hostPort`, or `maxSurge: 0`) leaves "could not schedule" and
/// "probe failed" events behind. Once the pod is gone they describe a planned swap, not a failure.
fn is_replaced_pod_noise(object_kind: &str, reason: &str, gone: bool) -> bool {
    gone && object_kind == "Pod" && matches!(reason, "FailedScheduling" | "Unhealthy")
}

#[cfg(test)]
mod replaced_pod_tests {
    use super::is_replaced_pod_noise as noise;

    #[test]
    fn events_of_a_replaced_pod_are_not_incidents() {
        assert!(noise("Pod", "FailedScheduling", true));
        assert!(noise("Pod", "Unhealthy", true));
        assert!(!noise("Pod", "FailedScheduling", false));
        assert!(!noise("Pod", "BackOff", true));
        assert!(!noise("Machine", "FailedScheduling", true));
    }
}
