// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! SOC audit events for discovery: every change to a source and every scan, plan and migration.

use crate::soc::event::SecurityEvent;

/// `action` is `discovery.source.create`, `discovery.scan`, `discovery.migrate`, ... Credentials
/// are never part of an event; `detail` is a short note (for example that TLS verification is off).
pub fn event(
    actor: &str,
    action: &str,
    source: &str,
    outcome: &str,
    severity: &str,
    detail: &str,
) -> SecurityEvent {
    let mut ev = SecurityEvent::new(
        "audit",
        severity,
        "veyron",
        format!("{action} {source} - {outcome}"),
    )
    .with_actor(actor)
    .with_action(action)
    .with_target(source)
    .with_outcome(outcome);
    ev.labels.insert("via".into(), "discovery".into());
    if !detail.is_empty() {
        ev.labels
            .insert("detail".into(), detail.chars().take(200).collect());
    }
    ev
}

/// Severity for a source change: loud when TLS verification is off or private targets are allowed.
pub fn source_severity(insecure: bool, allow_private: bool) -> &'static str {
    if insecure {
        "high"
    } else if allow_private {
        "medium"
    } else {
        "low"
    }
}

pub async fn emit(client: &kube::Client, namespace: &str, ev: SecurityEvent) {
    crate::soc::store::append_events(client, namespace, vec![ev]).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_names_the_actor_action_and_source() {
        let e = event(
            "alice",
            "discovery.source.create",
            "dc1",
            "success",
            "high",
            "TLS verification off",
        );
        assert_eq!(e.actor, "alice");
        assert_eq!(e.action, "discovery.source.create");
        assert_eq!(e.target, "dc1");
        assert_eq!(e.severity, "high");
        assert_eq!(e.labels["detail"], "TLS verification off");
        assert_eq!(e.labels["via"], "discovery");
    }

    #[test]
    fn insecure_sources_are_high_severity() {
        assert_eq!(source_severity(true, false), "high");
        assert_eq!(source_severity(false, true), "medium");
        assert_eq!(source_severity(false, false), "low");
    }
}
