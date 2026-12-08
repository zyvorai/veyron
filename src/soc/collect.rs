// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::kube::KubeClient;

use super::event::SecurityEvent;

/// Collect security events from Kubernetes audit trail (events) and API-derived signals.
#[cfg(feature = "web")]
pub async fn collect_from_cluster(client: &KubeClient, scope: &str) -> Vec<SecurityEvent> {
    let mut events = Vec::new();
    let k8s_events = client.list_events_for_scope(scope).await;

    for ev in &k8s_events {
        let involved = &ev.involved_object;
        let resource_type = involved.kind.clone().unwrap_or_default();
        let resource_name = involved.name.clone().unwrap_or_default();
        let ns = involved.namespace.clone().unwrap_or_default();
        let reason = ev.reason.clone().unwrap_or_default();
        let message = ev.message.clone().unwrap_or_default();
        let severity = match ev.type_.as_deref() {
            Some("Warning") => "medium",
            Some("Normal") => "low",
            _ => "info",
        };
        let mut se = SecurityEvent::new("audit", severity, "kubernetes", &message)
            .with_namespace(&ns)
            .with_action(&reason)
            .with_target(format!("{resource_type}/{resource_name}"))
            .with_outcome(ev.type_.as_deref().unwrap_or("Unknown"));
        if resource_type == "VirtualMachine" || resource_type == "VirtualMachineInstance" {
            se = se.with_vm(&resource_name);
        }
        se = se.label("k8s.reason", &reason);
        events.push(se);
    }

    events.extend(collect_finding_events(client, scope).await);
    events
}

#[cfg(feature = "web")]
async fn collect_finding_events(client: &KubeClient, scope: &str) -> Vec<SecurityEvent> {
    let vms = client.list_vms_for_scope(scope).await;
    let mut out = Vec::new();
    for vm in &vms {
        let name = vm.metadata.name.as_deref().unwrap_or("unknown");
        let ns = vm.metadata.namespace.as_deref().unwrap_or(scope);
        let vmi_spec = &vm.spec.template.spec;
        if vmi_spec
            .networks
            .as_ref()
            .map(|nets| nets.iter().any(|n| n.name == "host"))
            .unwrap_or(false)
        {
            out.push(
                SecurityEvent::new(
                    "finding",
                    "critical",
                    "veyron",
                    format!("Host network on {ns}/{name}"),
                )
                .with_namespace(ns)
                .with_vm(name)
                .with_action("privileged-vm-spec")
                .label("finding.category", "Network"),
            );
        }
    }
    out
}

/// What a mutating call was about when its path does not say, because the names travel in the body. A handler
/// puts this in its response extensions. Names only: never request bodies or secrets.
#[derive(Debug, Clone, Default)]
pub struct AuditSubject {
    pub namespace: String,
    pub name: String,
    /// A short word on what was done, e.g. `delete` for a bulk delete or the new name of a clone.
    pub detail: String,
    /// The call answered success although the work failed (a bulk action with failures).
    pub failed: bool,
}

#[cfg(feature = "web")]
impl SecurityEvent {
    pub fn with_audit_subject(mut self, s: &AuditSubject) -> Self {
        self.labels
            .insert("name".into(), clip(&s.name, MAX_AUDIT_PATH));
        if !s.detail.is_empty() {
            self.labels
                .insert("detail".into(), clip(&s.detail, MAX_AUDIT_ACTOR));
        }
        if !s.namespace.is_empty() {
            self.namespace = clip(&s.namespace, MAX_AUDIT_ACTOR);
        }
        self
    }
}

const MAX_AUDIT_PATH: usize = 256;
const MAX_AUDIT_ACTOR: usize = 128;

/// `s` cut to at most `max` bytes on a char boundary, with an ellipsis when it was cut.
fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Diagnostics download tokens are credentials that travel in the path; they are not recorded.
fn redact_path(path: &str) -> String {
    match path.split_once("/diagnostics/") {
        Some((head, tail)) => {
            let rest = tail.find('/').map_or("", |i| &tail[i..]);
            format!("{head}/diagnostics/redacted{rest}")
        }
        None => path.to_string(),
    }
}

/// Record an API mutation for SOC audit (called from middleware).
#[cfg(feature = "web")]
pub fn api_audit_event(
    actor: &str,
    method: &str,
    path: &str,
    outcome: &str,
    namespace: Option<&str>,
) -> SecurityEvent {
    let severity = if outcome == "success" {
        "low"
    } else {
        "medium"
    };
    // The path is whatever the caller sent. Bound it (and the actor) so one request cannot
    // bloat the stored event log past the ConfigMap size limit and silence all later audit.
    let path = clip(&redact_path(path), MAX_AUDIT_PATH);
    let path = path.as_str();
    let actor = clip(actor, MAX_AUDIT_ACTOR);
    let actor = actor.as_str();
    let mut ev = SecurityEvent::new(
        "audit",
        severity,
        "veyron",
        format!("{method} {path} — {outcome}"),
    )
    .with_actor(actor)
    .with_action(method)
    .with_target(path)
    .with_outcome(outcome);
    if let Some(ns) = namespace {
        ev = ev.with_namespace(ns);
    }
    if path.contains("/vms/") {
        if let Some((_, rest)) = path.split_once("/vms/") {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() >= 2 {
                ev = ev.with_namespace(parts[0]).with_vm(parts[1]);
            }
        }
    }
    ev
}

#[cfg(all(test, feature = "web"))]
mod audit_tests {
    use super::*;

    #[test]
    fn audit_event_bounds_caller_controlled_text() {
        let path = format!("/api/v1/vms/{}/b/{}", "n".repeat(5_000), "é".repeat(5_000));
        let ev = api_audit_event(&"a".repeat(5_000), "POST", &path, "failure", None);
        let size = serde_json::to_string(&ev).unwrap().len();
        assert!(size < 2_000, "event is {size} bytes");
        assert!(ev.target.ends_with('…'));
        assert!(ev.actor.len() <= 132);
    }

    #[test]
    fn diagnostics_tokens_are_not_recorded() {
        let ev = api_audit_event(
            "ops",
            "DELETE",
            "/api/v1/vms/ns/vm/diagnostics/s3cret",
            "success",
            None,
        );
        assert!(!ev.target.contains("s3cret") && !ev.message.contains("s3cret"));
    }

    #[test]
    fn short_paths_are_untouched() {
        let ev = api_audit_event("ops", "DELETE", "/api/v1/vms/ns1/vm1", "success", None);
        assert_eq!(ev.target, "/api/v1/vms/ns1/vm1");
        assert_eq!(ev.namespace, "ns1");
        assert_eq!(ev.vm_name.as_deref(), Some("vm1"));
    }
}
