// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! The daily digest: one short message to the notification channels saying how the cluster looks,
//! so a quiet day is visible and not only a bad one.
//!
//! Off unless `VEYRON_DIGEST_ENABLED=1`. It is sent once a day, after `VEYRON_DIGEST_HOUR_UTC`
//! (default 6), and the day it was last sent is kept in the ConfigMap `veyron-digest-state`, so a
//! restart does not send it twice. Run one veyron-api replica. The digest goes out as an `info`
//! event, so a channel that routes only warnings and worse will not get it.

use k8s_openapi::api::core::v1::{ConfigMap, Node, Pod};
use kube::api::{Api, PostParams};
use serde::Serialize;
use std::collections::BTreeMap;

use super::channels::{Event, NetPolicy};
use super::worker::{self, Transition};

pub const STATE_CM: &str = "veyron-digest-state";
const SHOWN: usize = 5;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Facts {
    /// (severity, name, object) of every alert firing now.
    pub alerts: Vec<(String, String, String)>,
    pub machines_total: usize,
    pub machines_running: usize,
    pub machines_other: Vec<String>,
    pub nodes_total: usize,
    pub nodes_not_ready: Vec<String>,
    pub pods_total: usize,
    pub pods_unhealthy: usize,
    /// What could not be read. Said in the digest, never read as "all well".
    pub unread: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Digest {
    pub subject: String,
    /// `warning` when something needs a look, else `info`.
    pub severity: String,
    pub lines: Vec<String>,
}

fn some(names: &[String]) -> String {
    let mut s = names
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > SHOWN {
        s.push_str(&format!(" and {} more", names.len() - SHOWN));
    }
    s
}

pub fn build(f: &Facts, date: &str) -> Digest {
    let mut lines = Vec::new();
    let mut attention = false;

    if f.alerts.is_empty() && !f.unread.iter().any(|u| u == "alerts") {
        lines.push("Alerts: none firing.".to_string());
    } else if !f.alerts.is_empty() {
        attention = true;
        let crit = f.alerts.iter().filter(|a| a.0 == "critical").count();
        let names: Vec<String> = f
            .alerts
            .iter()
            .map(|a| {
                format!(
                    "{} on {}",
                    a.1,
                    if a.2.is_empty() { "the cluster" } else { &a.2 }
                )
            })
            .collect();
        lines.push(format!(
            "Alerts: {} firing ({crit} critical): {}.",
            f.alerts.len(),
            some(&names)
        ));
    }

    if f.nodes_not_ready.is_empty() && !f.unread.iter().any(|u| u == "nodes") {
        lines.push(format!(
            "Nodes: {} of {} ready.",
            f.nodes_total, f.nodes_total
        ));
    } else if !f.nodes_not_ready.is_empty() {
        attention = true;
        lines.push(format!(
            "Nodes: {} of {} ready; not ready: {}.",
            f.nodes_total - f.nodes_not_ready.len(),
            f.nodes_total,
            some(&f.nodes_not_ready)
        ));
    }

    if !f.unread.iter().any(|u| u == "machines") {
        if f.machines_other.is_empty() {
            lines.push(format!(
                "Machines: {} of {} running.",
                f.machines_running, f.machines_total
            ));
        } else {
            lines.push(format!(
                "Machines: {} of {} running; not running: {}.",
                f.machines_running,
                f.machines_total,
                some(&f.machines_other)
            ));
        }
    }

    if !f.unread.iter().any(|u| u == "pods") {
        if f.pods_unhealthy == 0 {
            lines.push(format!("Pods: {} total, none unhealthy.", f.pods_total));
        } else {
            attention = true;
            lines.push(format!(
                "Pods: {} total, {} failing, pending or crash-looping.",
                f.pods_total, f.pods_unhealthy
            ));
        }
    }

    if !f.unread.is_empty() {
        attention = true;
        lines.push(format!(
            "Could not read: {}. Those lines are left out, not reported as healthy.",
            f.unread.join(", ")
        ));
    }

    Digest {
        subject: format!(
            "Veyron daily digest {date}: {}",
            if attention {
                "needs a look"
            } else {
                "all quiet"
            }
        ),
        severity: if attention { "warning" } else { "info" }.into(),
        lines,
    }
}

/// True once per UTC day, after `hour`, if it was not already sent today.
pub fn is_due(now: chrono::DateTime<chrono::Utc>, hour: u32, last_sent: Option<&str>) -> bool {
    use chrono::Timelike;
    now.hour() >= hour && last_sent != Some(now.format("%Y-%m-%d").to_string().as_str())
}

pub fn node_ready(n: &Node) -> bool {
    n.status
        .as_ref()
        .and_then(|s| s.conditions.as_ref())
        .map(|c| c.iter().any(|c| c.type_ == "Ready" && c.status == "True"))
        .unwrap_or(false)
}

pub fn pod_unhealthy(p: &Pod) -> bool {
    let Some(s) = p.status.as_ref() else {
        return false;
    };
    if matches!(s.phase.as_deref(), Some("Failed") | Some("Pending")) {
        return true;
    }
    s.container_statuses.iter().flatten().any(|c| {
        c.state
            .as_ref()
            .and_then(|st| st.waiting.as_ref())
            .and_then(|w| w.reason.as_deref())
            .is_some_and(|r| matches!(r, "CrashLoopBackOff" | "ImagePullBackOff" | "ErrImagePull"))
    })
}

pub async fn gather(kube: &crate::kube::KubeClient, namespace: &str) -> Facts {
    let mut f = Facts::default();
    for a in crate::api::handlers::alerts::collect_alerts(kube, namespace, "all")
        .await
        .into_iter()
        .filter(|a| a.status == "firing")
    {
        let obj = if a.object_name.is_empty() {
            String::new()
        } else {
            format!("{}/{}", a.namespace, a.object_name)
        };
        f.alerts.push((a.severity, a.name, obj));
    }
    match kube.list_nodes().await {
        Ok(nodes) => {
            f.nodes_total = nodes.len();
            f.nodes_not_ready = nodes
                .iter()
                .filter(|n| !node_ready(n))
                .map(|n| n.metadata.name.clone().unwrap_or_default())
                .collect();
        }
        Err(_) => f.unread.push("nodes".into()),
    }
    match kube.list_machines_strict("all").await {
        Ok(ms) => {
            f.machines_total = ms.len();
            f.machines_running = ms.iter().filter(|m| m.phase() == "Running").count();
            f.machines_other = ms
                .iter()
                .filter(|m| m.phase() != "Running")
                .map(|m| format!("{} ({})", m.name(), m.phase()))
                .collect();
        }
        Err(_) => f.unread.push("machines".into()),
    }
    match kube.list_pods_for_scope("all").await {
        Ok(pods) => {
            f.pods_total = pods.len();
            f.pods_unhealthy = pods.iter().filter(|p| pod_unhealthy(p)).count();
        }
        Err(_) => f.unread.push("pods".into()),
    }
    f
}

pub fn event_of(d: &Digest, date: &str) -> Event {
    Event {
        id: format!("veyron-digest-{date}"),
        name: d.subject.clone(),
        severity: d.severity.clone(),
        message: d.lines.join("\n"),
        object_kind: String::new(),
        object_name: String::new(),
        namespace: String::new(),
        source: "veyron-digest".into(),
        fired_at: chrono::Utc::now().to_rfc3339(),
    }
}

/// Gather and send to every enabled channel. Returns the digest and how many channels it went to.
pub async fn send_now(kube: &crate::kube::KubeClient, namespace: &str) -> (Digest, usize) {
    let client = kube.client();
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let d = build(&gather(kube, namespace).await, &date);
    let records = worker::recipients(&client, namespace).await;
    let n = worker::dispatch(
        &client,
        namespace,
        &records,
        &Transition::Triggered(event_of(&d, &date)),
        NetPolicy::from_env(),
    )
    .await;
    (d, n)
}

async fn last_sent(api: &Api<ConfigMap>) -> Option<String> {
    api.get_opt(STATE_CM)
        .await
        .ok()??
        .data?
        .get("last_sent")
        .cloned()
}

async fn remember(api: &Api<ConfigMap>, namespace: &str, day: &str) {
    let mut data = BTreeMap::new();
    data.insert("last_sent".to_string(), day.to_string());
    let cm = ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(STATE_CM.into()),
            namespace: Some(namespace.into()),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };
    if api
        .replace(STATE_CM, &PostParams::default(), &cm)
        .await
        .is_err()
    {
        let _ = api.create(&PostParams::default(), &cm).await;
    }
}

pub fn spawn(kube: crate::kube::KubeClient, namespace: String) {
    if std::env::var("VEYRON_DIGEST_ENABLED").as_deref() != Ok("1") {
        return;
    }
    let hour: u32 = std::env::var("VEYRON_DIGEST_HOUR_UTC")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|h| *h < 24)
        .unwrap_or(6);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(300));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let api: Api<ConfigMap> = Api::namespaced(kube.client(), &namespace);
            let now = chrono::Utc::now();
            if !is_due(now, hour, last_sent(&api).await.as_deref()) {
                continue;
            }
            // Mark the day first: a failure sends nothing twice, and the next day tries again.
            remember(&api, &namespace, &now.format("%Y-%m-%d").to_string()).await;
            let (d, n) = send_now(&kube, &namespace).await;
            log::info!("daily digest sent to {n} channel(s): {}", d.subject);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn quiet() -> Facts {
        Facts {
            machines_total: 3,
            machines_running: 3,
            nodes_total: 2,
            pods_total: 40,
            ..Default::default()
        }
    }

    #[test]
    fn a_quiet_cluster_is_all_quiet_and_info() {
        let d = build(&quiet(), "2026-12-24");
        assert_eq!(d.severity, "info");
        assert!(d.subject.ends_with("all quiet"));
        assert!(d.lines.contains(&"Alerts: none firing.".to_string()));
        assert!(d.lines.contains(&"Nodes: 2 of 2 ready.".to_string()));
        assert!(d.lines.contains(&"Machines: 3 of 3 running.".to_string()));
    }

    #[test]
    fn alerts_and_unready_nodes_make_it_a_warning_naming_them() {
        let mut f = quiet();
        f.alerts = vec![
            ("critical".into(), "NodeDown".into(), "n/a".into()),
            ("warning".into(), "Disk".into(), String::new()),
        ];
        f.nodes_not_ready = vec!["node-2".into()];
        let d = build(&f, "2026-12-24");
        assert_eq!(d.severity, "warning");
        assert!(d.subject.ends_with("needs a look"));
        assert!(d.lines[0].contains("2 firing (1 critical)"));
        assert!(d.lines[0].contains("Disk on the cluster"));
        assert!(
            d.lines
                .iter()
                .any(|l| l.contains("1 of 2 ready; not ready: node-2"))
        );
    }

    #[test]
    fn long_lists_are_cut_with_a_count() {
        let mut f = quiet();
        f.machines_other = (0..8).map(|i| format!("m{i}")).collect();
        let d = build(&f, "x");
        assert!(d.lines.iter().any(|l| l.contains("and 3 more")));
    }

    #[test]
    fn what_could_not_be_read_is_never_reported_as_healthy() {
        let mut f = quiet();
        f.unread = vec!["nodes".into(), "machines".into()];
        let d = build(&f, "x");
        assert_eq!(d.severity, "warning");
        assert!(
            !d.lines
                .iter()
                .any(|l| l.starts_with("Nodes:") || l.starts_with("Machines:"))
        );
        assert!(
            d.lines
                .last()
                .unwrap()
                .contains("Could not read: nodes, machines")
        );
    }

    #[test]
    fn it_is_due_once_a_day_after_the_hour() {
        let at = |h| chrono::Utc.with_ymd_and_hms(2026, 12, 24, h, 0, 0).unwrap();
        assert!(!is_due(at(5), 6, None));
        assert!(is_due(at(6), 6, None));
        assert!(is_due(at(20), 6, Some("2026-12-23")));
        assert!(!is_due(at(20), 6, Some("2026-12-24")));
    }

    #[test]
    fn the_event_carries_the_lines_and_a_per_day_id() {
        let d = build(&quiet(), "2026-12-24");
        let e = event_of(&d, "2026-12-24");
        assert_eq!(e.id, "veyron-digest-2026-12-24");
        assert_eq!(e.severity, "info");
        assert!(e.message.contains("Alerts: none firing."));
    }
}
