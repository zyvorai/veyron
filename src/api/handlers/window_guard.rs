// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! The maintenance-window hook on the disruptive API actions. One middleware, one table of routes.
//!
//! Guarded (never their dry runs or previews): stop a VM, delete a VM, migrate a VM, start a batch
//! migration, start a guided restore, fence a node. With the policy on `advisory` (the default) the call
//! goes ahead and the response carries `X-Veyron-Maintenance-Warning` when it is outside a window. With
//! `enforce` the call answers 409 `OUTSIDE_MAINTENANCE_WINDOW` and names the next window. Other
//! disruptive routes (the bulk `/vms/batch`, node drain, reboot) are not guarded yet.
//!
//! A failure to read the windows never blocks in advisory mode. In enforce mode it answers 503, because
//! allowing the call would silently skip the policy the admin turned on.

use axum::{
    Json,
    extract::{Request, State},
    http::{Method, StatusCode, header::HeaderValue},
    middleware::Next,
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::maintenance_windows::{self as mw, Decision, Mode, Target};
use crate::api::http_server::web::SharedState;

pub const WARNING_HEADER: &str = "x-veyron-maintenance-warning";

/// A guarded request: what it does and what it touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guarded {
    pub action: &'static str,
    pub namespace: Option<String>,
    pub name: Option<String>,
    pub node: Option<String>,
}

/// Which guarded action a request is, if any. `path` may carry the `/api/v1` or `/api/v1/veyron` prefix.
pub fn classify(method: &Method, path: &str) -> Option<Guarded> {
    let rest = path
        .strip_prefix("/api/v1/veyron")
        .or_else(|| path.strip_prefix("/api/v1"))
        .unwrap_or(path);
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    let g = |action, namespace: Option<&str>, name: Option<&str>, node: Option<&str>| {
        Some(Guarded {
            action,
            namespace: namespace.map(str::to_string),
            name: name.map(str::to_string),
            node: node.map(str::to_string),
        })
    };
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["vms", ns, name, "stop"]) => g("vm.stop", Some(ns), Some(name), None),
        ("POST", ["vms", ns, name, "migrate"]) => g("vm.migrate", Some(ns), Some(name), None),
        ("DELETE", ["vms", ns, name]) => g("vm.delete", Some(ns), Some(name), None),
        ("POST", ["migrations", "batch"]) => g("migration.batch", None, None, None),
        ("POST", ["restore", "start"]) => g("restore.start", None, None, None),
        ("POST", ["fencing", "nodes", node, "fence"]) => g("node.fence", None, None, Some(node)),
        _ => None,
    }
}

/// What Veyron reads off a Machine object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineFacts {
    pub uid: String,
    pub labels: BTreeMap<String, String>,
    pub node: Option<String>,
    pub phase: String,
    pub power_state: String,
}

pub fn machine_facts(m: &Value) -> MachineFacts {
    let text = |p: &str| m.pointer(p).and_then(Value::as_str).map(str::to_string);
    MachineFacts {
        uid: text("/metadata/uid").unwrap_or_default(),
        labels: m
            .pointer("/metadata/labels")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                    .collect()
            })
            .unwrap_or_default(),
        node: text("/status/nodeName").or_else(|| text("/spec/nodeName")),
        phase: text("/status/phase").unwrap_or_default(),
        power_state: text("/spec/powerState").unwrap_or_default(),
    }
}

impl MachineFacts {
    pub fn target(&self, namespace: &str) -> Target {
        Target {
            namespace: Some(namespace.to_string()),
            labels: self.labels.clone(),
            node: self.node.clone(),
        }
    }
}

/// The 409 body for a refused call.
pub fn blocked_body(action: &str, d: &Decision) -> Value {
    json!({
        "error": "OUTSIDE_MAINTENANCE_WINDOW",
        "message": format!("{action} is outside its maintenance window and the window policy is enforce. {}", d.reason),
        "action": action,
        "mode": d.mode,
        "nextWindow": d.next,
        "decision": d,
    })
}

pub fn warning_text(action: &str, d: &Decision) -> String {
    format!(
        "{action} is outside its maintenance window (advisory). {}",
        d.reason
    )
}

fn target_for(g: &Guarded, facts: Option<&MachineFacts>) -> Target {
    match (facts, &g.namespace) {
        (Some(f), Some(ns)) => f.target(ns),
        _ => Target {
            namespace: g.namespace.clone(),
            labels: BTreeMap::new(),
            node: g.node.clone(),
        },
    }
}

/// The middleware. Mounted once on the whole API, so a request that is not guarded costs one match.
pub async fn guard(State(state): State<SharedState>, request: Request, next: Next) -> Response {
    let Some(g) = classify(request.method(), request.uri().path()) else {
        return next.run(request).await;
    };
    // Nothing is read for a name the path check is going to refuse.
    let unusable = |v: &Option<String>| {
        v.as_deref()
            .is_some_and(|v| !crate::api::path_names::is_subdomain(v))
    };
    if unusable(&g.namespace) || unusable(&g.name) || unusable(&g.node) {
        return next.run(request).await;
    }
    let (kube, ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let client = kube.client();
    let mode = match mw::get_mode(client.clone(), &ns).await {
        Ok((m, _)) => m,
        Err(e) => {
            log::warn!(
                "maintenance windows: policy unreadable, not checking {}: {e}",
                g.action
            );
            return next.run(request).await;
        }
    };
    let windows = match mw::list_windows(client, &ns).await {
        Ok(w) => w,
        Err(e) if mode == Mode::Enforce => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": "MAINTENANCE_WINDOWS_UNAVAILABLE",
                    "message": format!("The maintenance windows could not be read, and the policy is enforce: {e}"),
                })),
            )
                .into_response();
        }
        Err(e) => {
            log::warn!("maintenance windows: not checking {}: {e}", g.action);
            return next.run(request).await;
        }
    };
    if windows.is_empty() {
        return next.run(request).await;
    }
    // Labels only matter to a scope that names them.
    let facts = match (&g.namespace, &g.name) {
        (Some(n), Some(name))
            if windows
                .iter()
                .any(|w| !w.scope.labels.is_empty() || !w.scope.nodes.is_empty()) =>
        {
            crate::api::vm_backend::VmBackend::for_client(&kube)
                .get(n, name)
                .await
                .ok()
                .map(|m| machine_facts(&m))
        }
        _ => None,
    };
    let d = mw::evaluate(&windows, &target_for(&g, facts.as_ref()), mode, Utc::now());
    if d.would_block {
        return (StatusCode::CONFLICT, Json(blocked_body(g.action, &d))).into_response();
    }
    let outside = !d.allowed;
    let mut response = next.run(request).await;
    if outside {
        let text = warning_text(g.action, &d);
        log::warn!("{text}");
        if let Ok(v) = HeaderValue::from_str(&text.replace(['\n', '\r'], " ")) {
            response.headers_mut().insert(WARNING_HEADER, v);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(m: &str, p: &str) -> Option<Guarded> {
        classify(&m.parse().unwrap(), p)
    }

    #[test]
    fn the_disruptive_actions_are_recognised_under_both_prefixes() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let g = c("POST", &format!("{prefix}/vms/prod/db1/stop")).unwrap();
            assert_eq!(
                (g.action, g.namespace.as_deref(), g.name.as_deref()),
                ("vm.stop", Some("prod"), Some("db1"))
            );
            assert_eq!(
                c("DELETE", &format!("{prefix}/vms/prod/db1"))
                    .unwrap()
                    .action,
                "vm.delete"
            );
            assert_eq!(
                c("POST", &format!("{prefix}/vms/prod/db1/migrate"))
                    .unwrap()
                    .action,
                "vm.migrate"
            );
            assert_eq!(
                c("POST", &format!("{prefix}/restore/start"))
                    .unwrap()
                    .action,
                "restore.start"
            );
            assert_eq!(
                c("POST", &format!("{prefix}/migrations/batch"))
                    .unwrap()
                    .action,
                "migration.batch"
            );
            let f = c("POST", &format!("{prefix}/fencing/nodes/w3/fence")).unwrap();
            assert_eq!((f.action, f.node.as_deref()), ("node.fence", Some("w3")));
        }
    }

    #[test]
    fn dry_runs_reads_and_harmless_actions_are_not_guarded() {
        assert!(c("POST", "/api/v1/fencing/nodes/w3/plan").is_none());
        assert!(c("POST", "/api/v1/fencing/nodes/w3/unfence").is_none());
        assert!(c("POST", "/api/v1/restore/preview").is_none());
        assert!(c("POST", "/api/v1/vms/preflight").is_none());
        assert!(c("POST", "/api/v1/migrations/batch/plan").is_none());
        assert!(c("POST", "/api/v1/migrations/batch/abc/abort").is_none());
        assert!(c("GET", "/api/v1/vms/prod/db1").is_none());
        assert!(c("POST", "/api/v1/vms/prod/db1/start").is_none());
        assert!(c("POST", "/api/v1/vms/prod/db1/restart").is_none());
        assert!(c("GET", "/api/v1/migrations/batch").is_none());
        assert!(c("POST", "/api/v1/change-requests").is_none());
    }

    #[test]
    fn machine_facts_are_read_from_the_object() {
        let m = json!({
            "metadata": {"uid": "u1", "labels": {"tier": "db", "n": 3}},
            "spec": {"powerState": "Running", "nodeName": "spec-node"},
            "status": {"phase": "Running", "nodeName": "n1"}
        });
        let f = machine_facts(&m);
        assert_eq!(f.uid, "u1");
        assert_eq!(f.node.as_deref(), Some("n1"));
        assert_eq!(f.labels.get("tier").map(String::as_str), Some("db"));
        assert!(!f.labels.contains_key("n"));
        assert_eq!(f.power_state, "Running");
        let t = f.target("prod");
        assert_eq!(t.namespace.as_deref(), Some("prod"));
    }

    #[test]
    fn the_refusal_names_the_next_window() {
        use chrono::DateTime;
        let w = mw::validate(
            &mw::WindowInput {
                name: "sat".into(),
                kind: "recurring".into(),
                start_time: "22:00".into(),
                duration_minutes: 60,
                days: vec!["sat".into()],
                ..Default::default()
            },
            "a",
            Utc::now(),
        )
        .unwrap();
        let now = DateTime::parse_from_rfc3339("2026-01-05T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let d = mw::evaluate(&[w], &Target::default(), Mode::Enforce, now);
        let b = blocked_body("vm.stop", &d);
        assert_eq!(b["error"], "OUTSIDE_MAINTENANCE_WINDOW");
        assert_eq!(b["nextWindow"]["window"], "sat");
        assert!(
            b["message"]
                .as_str()
                .unwrap()
                .contains("2026-01-10T22:00:00")
        );
    }
}
