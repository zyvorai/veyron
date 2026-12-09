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

#[cfg(feature = "web")]
use super::namespace_scope;

#[cfg(feature = "web")]
use crate::soc::SecurityEvent;

/// Audit trail entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: String,
    pub timestamp: String,
    pub user: String,
    pub action: String,
    pub resource_type: String,
    pub resource_name: String,
    pub namespace: String,
    pub outcome: String,
    pub details: Option<String>,
}

/// Audit statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditStats {
    pub total_events: u64,
    pub by_action: std::collections::HashMap<String, u64>,
    pub by_user: std::collections::HashMap<String, u64>,
    pub by_outcome: std::collections::HashMap<String, u64>,
    pub period: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AuditQuery {
    pub namespace: Option<String>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/audit/trail", get(list_audit_trail))
        .route("/audit/stats", get(get_audit_stats))
        .with_state(state)
}

/// Who changed what: the mutating API calls Veyron recorded (see `soc_audit_middleware`), newest first. Kubernetes
/// events are not user actions and stay on the Events page.
#[cfg(feature = "web")]
async fn list_audit_trail(
    State(state): State<SharedState>,
    Query(query): Query<AuditQuery>,
) -> Json<Vec<AuditEntry>> {
    let (k8s, soc_ns) = {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    };
    let scope = namespace_scope::resolve_opt(query.namespace.clone(), &soc_ns);
    let events = crate::soc::store::load_events(&k8s, &soc_ns).await;
    Json(map_audit_entries(&events, &scope))
}

#[cfg(feature = "web")]
fn map_audit_entries(events: &[SecurityEvent], scope: &str) -> Vec<AuditEntry> {
    let mut out: Vec<AuditEntry> = events
        .iter()
        // Request records carry the path they were made on; the other "audit" events repeat those requests.
        .filter(|e| e.category == "audit" && e.target.starts_with("/api/"))
        .map(|e| {
            let mut d = describe(&e.action, &e.target);
            if let Some(name) = e.labels.get("name") {
                d.name = name.clone();
            }
            if let Some(detail) = e.labels.get("detail") {
                if d.action == "bulk" {
                    d.action = format!("bulk {detail}");
                } else {
                    d.action = format!("{} {detail}", d.action);
                }
            }
            AuditEntry {
                id: e.id.clone(),
                timestamp: e.timestamp.clone(),
                user: e.actor.clone(),
                action: d.action,
                resource_type: d.kind,
                resource_name: d.name,
                namespace: if e.namespace.is_empty() {
                    d.namespace
                } else {
                    e.namespace.clone()
                },
                outcome: if e.outcome == "success" {
                    "Succeeded".to_string()
                } else {
                    "Failed".to_string()
                },
                details: Some(format!("{} {}", e.action, e.target)),
            }
        })
        .filter(|a| scope == "all" || a.namespace == scope)
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(chrono::DateTime::parse_from_rfc3339(&a.timestamp).ok()));
    out
}

#[cfg(feature = "web")]
#[derive(Debug, Default, PartialEq)]
struct Described {
    action: String,
    kind: String,
    name: String,
    namespace: String,
}

/// Actions that can follow a machine name directly in a path.
#[cfg(feature = "web")]
const NAME_ACTIONS: &[&str] = &[
    "start",
    "stop",
    "restart",
    "pause",
    "unpause",
    "resume",
    "snapshots",
    "clone",
    "fork",
    "migrate",
    "expose",
    "capture",
    "resize",
    "yaml",
    "halt",
];

/// Plain words for an API call, from its method and path alone.
#[cfg(feature = "web")]
fn describe(method: &str, path: &str) -> Described {
    let rest = path
        .strip_prefix("/api/v1/veyron/")
        .or_else(|| path.strip_prefix("/api/v1/"))
        .unwrap_or(path);
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    let area = parts.first().copied().unwrap_or_default();
    let tail = parts.get(1..).unwrap_or_default();
    let verb = match method {
        "DELETE" => "delete",
        "PUT" | "PATCH" => "update",
        _ => "create",
    };
    let kind = match area {
        "vms" => "Machine",
        "snapshots" => "Snapshot",
        "snapshot-schedules" => "Snapshot schedule",
        "backups" => "Backup",
        "backup-schedules" => "Backup schedule",
        "nodes" => "Node",
        "storage" => "Storage",
        "quotas" => "Quota",
        "limit-ranges" => "Limit range",
        "machine-images" => "Image",
        "auth" => "Account",
        "costs" => "Budget",
        other => other,
    }
    .to_string();
    let mut d = Described {
        action: verb.to_string(),
        kind,
        ..Default::default()
    };
    // A POST to a collection one level down names nothing in the path.
    let nested = match (area, tail) {
        ("velero", ["backups"]) => Some("Velero backup"),
        ("velero", ["restores"]) => Some("Velero restore"),
        ("auth", ["users"]) => Some("Account"),
        ("auth", ["api-keys"]) => Some("API key"),
        ("ai", ["models"]) => Some("Model"),
        ("costs", ["budgets"]) => Some("Budget"),
        _ => None,
    };
    if let Some(kind) = nested {
        d.kind = kind.to_string();
        return d;
    }
    // `/vms/<name>/<action>` (default namespace) has the same two segments as `/vms/<ns>/<name>`;
    // a trailing action word tells them apart. A DELETE of a machine named like an action stays a delete.
    if matches!(area, "vms" | "snapshots")
        && method != "DELETE"
        && tail.len() == 2
        && NAME_ACTIONS.contains(&tail[1])
    {
        d.name = tail[0].to_string();
        d.action = tail[1].to_string();
        return d;
    }
    // `/self-healing/run` is an action on the feature, not a thing called "run".
    if area == "self-healing" && tail.len() == 1 {
        d.action = tail[0].to_string();
        return d;
    }
    // `<ns>/<name>[/<what>...]`, the shape of machine and snapshot routes.
    let namespaced = matches!(area, "vms" | "snapshots") && tail.len() >= 2;
    if namespaced {
        d.namespace = tail[0].to_string();
        d.name = tail[1].to_string();
        let what = tail[2..].join(" ");
        if !what.is_empty() {
            d.action = match method {
                "DELETE" if what != "delete" => format!("remove {what}"),
                _ => what,
            };
        }
    } else if area == "vms" && matches!(tail, ["bulk"] | ["batch"]) {
        d.action = tail[0].to_string();
    } else if let Some(last) = tail.last() {
        if method == "POST" && tail.len() > 1 {
            d.action = last.to_string();
            d.name = tail[tail.len() - 2].to_string();
        } else {
            d.name = last.to_string();
        }
    }
    d
}

#[cfg(feature = "web")]
async fn get_audit_stats(
    State(state): State<SharedState>,
    Query(query): Query<AuditQuery>,
) -> Json<AuditStats> {
    let entries = list_audit_trail(State(state), Query(query)).await.0;

    let mut by_action: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    let mut by_user: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    let mut by_outcome: std::collections::HashMap<String, u64> = std::collections::HashMap::new();

    for entry in &entries {
        *by_action.entry(entry.action.clone()).or_insert(0) += 1;
        *by_user.entry(entry.user.clone()).or_insert(0) += 1;
        *by_outcome.entry(entry.outcome.clone()).or_insert(0) += 1;
    }

    Json(AuditStats {
        total_events: entries.len() as u64,
        by_action,
        by_user,
        by_outcome,
        period: "all".to_string(),
    })
}

#[cfg(all(test, feature = "web"))]
mod tests {
    use super::*;

    fn event(actor: &str, method: &str, path: &str, ts: &str) -> SecurityEvent {
        let mut e = SecurityEvent::new("audit", "low", "veyron", "")
            .with_actor(actor)
            .with_action(method)
            .with_target(path)
            .with_outcome("success");
        e.timestamp = ts.to_string();
        e
    }

    #[test]
    fn user_actions_are_listed_newest_first_with_their_actor() {
        let mut create = event("admin", "POST", "/api/v1/vms", "2026-01-01T00:01:00+00:00");
        create.labels.insert("name".into(), "web".into());
        create.namespace = "default".into();
        let events = vec![
            create,
            event(
                "admin",
                "DELETE",
                "/api/v1/vms/default/web",
                "2026-01-01T00:09:00+00:00",
            ),
            event(
                "ops",
                "POST",
                "/api/v1/vms/default/web/clone",
                "2026-01-01T00:05:00+00:00",
            ),
            SecurityEvent::new("vm", "low", "kubevirt", "not an audit record"),
        ];
        let rows = map_audit_entries(&events, "all");
        let got: Vec<_> = rows
            .iter()
            .map(|r| (r.user.as_str(), r.action.as_str(), r.resource_name.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("admin", "delete", "web"),
                ("ops", "clone", "web"),
                ("admin", "create", "web")
            ]
        );
        assert!(
            rows.iter()
                .all(|r| r.resource_type == "Machine" && r.outcome == "Succeeded")
        );
        assert!(map_audit_entries(&events, "other").is_empty());
    }

    #[test]
    fn describes_common_calls() {
        let d = |m: &str, p: &str| {
            let d = describe(m, p);
            (d.action, d.kind, d.name)
        };
        let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        assert_eq!(
            d("POST", "/api/v1/snapshots/default/web/create"),
            s("create", "Snapshot", "web")
        );
        assert_eq!(
            d("DELETE", "/api/v1/backups/b1"),
            s("delete", "Backup", "b1")
        );
        assert_eq!(
            d("POST", "/api/v1/nodes/n1/cordon"),
            s("cordon", "Node", "n1")
        );
        assert_eq!(
            d("DELETE", "/api/v1/vms/default/web/expose"),
            s("remove expose", "Machine", "web")
        );
    }

    #[test]
    fn an_action_after_a_bare_machine_name_is_not_read_as_the_name() {
        let d = describe("POST", "/api/v1/vms/vdemo/stop");
        assert_eq!(
            (d.action.as_str(), d.name.as_str(), d.namespace.as_str()),
            ("stop", "vdemo", "")
        );
        let d = describe("POST", "/api/v1/vms/vdemo/snapshots");
        assert_eq!((d.action.as_str(), d.name.as_str()), ("snapshots", "vdemo"));
        // namespace/name still reads as before, including a DELETE of a machine called "stop".
        let d = describe("DELETE", "/api/v1/vms/default/stop");
        assert_eq!((d.name.as_str(), d.namespace.as_str()), ("stop", "default"));
        let d = describe("POST", "/api/v1/self-healing/run");
        assert_eq!((d.action.as_str(), d.name.as_str()), ("run", ""));
    }
}

#[cfg(all(test, feature = "web"))]
mod collection_tests {
    use super::describe;

    #[test]
    fn a_post_to_a_nested_collection_does_not_name_the_collection() {
        let d = describe("POST", "/api/v1/velero/backups");
        assert_eq!((d.kind.as_str(), d.name.as_str()), ("Velero backup", ""));
        let d = describe("POST", "/api/v1/auth/users");
        assert_eq!((d.action.as_str(), d.name.as_str()), ("create", ""));
        assert_eq!(describe("DELETE", "/api/v1/auth/users/ann").name, "ann");
    }
}
