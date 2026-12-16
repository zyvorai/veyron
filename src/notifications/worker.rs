// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! The delivery worker: watches the alerts `GET /alerts` shows and sends `alert.triggered` and
//! `alert.resolved` to the notification channels (and to webhooks subscribed to those events).
//!
//! What it has seen is kept in the ConfigMap `veyron-alert-notify-state`, so a restart does not
//! send the same alert again. Run one veyron-api replica: two would each send.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::ConfigMap;
use kube::api::{Api, PostParams};
use serde::{Deserialize, Serialize};

use super::channel_store;
use super::channels::{self, Event, EventKind, NetPolicy};
use crate::api::handlers::alerts::AlertResponse;

pub const STATE_CM: &str = "veyron-alert-notify-state";
/// How many consecutive polls must miss an alert before it counts as resolved. A failed read of
/// the cluster's events looks like "no alerts"; this keeps that from sending a wave of resolves.
const MISSES_TO_RESOLVE: u8 = 2;
const MAX_PER_TICK: usize = 25;

/// What was known about a firing alert when it was last sent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Seen {
    pub event: Event,
    #[serde(default)]
    pub misses: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Transition {
    Triggered(Event),
    Resolved(Event),
}

pub fn event_of(a: &AlertResponse) -> Event {
    Event {
        id: a.id.clone(),
        name: a.name.clone(),
        severity: a.severity.clone(),
        message: a.message.clone(),
        object_kind: a.object_kind.clone(),
        object_name: a.object_name.clone(),
        namespace: a.namespace.clone(),
        source: a.source.clone(),
        fired_at: a.fired_at.clone(),
    }
}

/// Compare what was sent before with the alerts firing now. Returns the changes to announce and
/// the state to keep. An alert that fires again (new `fired_at`) is announced again.
pub fn plan(
    prev: &BTreeMap<String, Seen>,
    firing: &[AlertResponse],
) -> (Vec<Transition>, BTreeMap<String, Seen>) {
    let mut out = Vec::new();
    let mut next: BTreeMap<String, Seen> = BTreeMap::new();
    for a in firing
        .iter()
        .filter(|a| a.status == "firing" && !a.id.is_empty())
    {
        let ev = event_of(a);
        match prev.get(&a.id) {
            Some(seen) if seen.event.fired_at == ev.fired_at => {}
            _ => out.push(Transition::Triggered(ev.clone())),
        }
        next.insert(
            a.id.clone(),
            Seen {
                event: ev,
                misses: 0,
            },
        );
    }
    for (id, seen) in prev {
        if next.contains_key(id) {
            continue;
        }
        let misses = seen.misses + 1;
        if misses >= MISSES_TO_RESOLVE {
            out.push(Transition::Resolved(seen.event.clone()));
        } else {
            next.insert(
                id.clone(),
                Seen {
                    event: seen.event.clone(),
                    misses,
                },
            );
        }
    }
    (out, next)
}

async fn load_state(
    api: &Api<ConfigMap>,
) -> Result<(BTreeMap<String, Seen>, Option<ConfigMap>), String> {
    match api.get_opt(STATE_CM).await {
        Ok(Some(cm)) => {
            let seen = cm
                .data
                .as_ref()
                .map(|d| {
                    d.iter()
                        .filter_map(|(k, v)| Some((k.clone(), serde_json::from_str(v).ok()?)))
                        .collect()
                })
                .unwrap_or_default();
            Ok((seen, Some(cm)))
        }
        Ok(None) => Ok((BTreeMap::new(), None)),
        Err(e) => Err(format!("could not read {STATE_CM}: {e}")),
    }
}

async fn save_state(
    api: &Api<ConfigMap>,
    existing: Option<ConfigMap>,
    state: &BTreeMap<String, Seen>,
    namespace: &str,
) -> Result<(), String> {
    let data: BTreeMap<String, String> = state
        .iter()
        .filter_map(|(k, v)| Some((k.clone(), serde_json::to_string(v).ok()?)))
        .collect();
    let res = match existing {
        Some(mut cm) => {
            cm.data = Some(data);
            api.replace(STATE_CM, &PostParams::default(), &cm).await
        }
        None => {
            let cm = ConfigMap {
                metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
                    name: Some(STATE_CM.into()),
                    namespace: Some(namespace.into()),
                    ..Default::default()
                },
                data: Some(data),
                ..Default::default()
            };
            api.create(&PostParams::default(), &cm).await
        }
    };
    res.map(|_| ())
        .map_err(|e| format!("could not write {STATE_CM}: {e}"))
}

/// Send one transition to every channel and webhook that wants it. Returns each attempt's
/// channel name, whether it should be remembered on the channel, and the outcome.
pub async fn deliver_transition(
    records: &[channels::Record],
    t: &Transition,
    policy: NetPolicy,
) -> Vec<(String, bool, channels::Outcome)> {
    let (ev, kind) = match t {
        Transition::Triggered(e) => (e, EventKind::Triggered),
        Transition::Resolved(e) => (e, EventKind::Resolved),
    };
    let mut results = Vec::new();
    for rec in records {
        if !channels::wants(&rec.channel, kind, &ev.severity, &ev.fired_at) {
            continue;
        }
        let out = channels::deliver_with_retry(rec, ev, kind, policy).await;
        if out.success {
            log::info!(
                "notification {} for alert {} delivered to {}",
                kind.name(),
                ev.id,
                rec.channel.name
            );
        } else {
            log::warn!(
                "notification {} for alert {} to {} failed: {}",
                kind.name(),
                ev.id,
                rec.channel.name,
                out.detail
            );
        }
        // Webhook registrations (from `webhook-create`) keep no delivery status here.
        let tracked = rec.channel.config.get("origin").map(String::as_str) != Some("webhook");
        results.push((rec.channel.name.clone(), tracked, out));
    }
    results
}

/// [`deliver_transition`], then the outcome is written on each channel for the console.
pub async fn dispatch(
    client: &kube::Client,
    namespace: &str,
    records: &[channels::Record],
    t: &Transition,
    policy: NetPolicy,
) -> usize {
    let results = deliver_transition(records, t, policy).await;
    for (name, tracked, out) in &results {
        if *tracked {
            let _ = channel_store::record_delivery(
                client.clone(),
                namespace,
                name,
                out.success,
                &out.detail,
            )
            .await;
        }
    }
    results.len()
}

/// Every channel plus the webhooks that subscribe to alert events.
pub async fn recipients(client: &kube::Client, namespace: &str) -> Vec<channels::Record> {
    let mut all = channel_store::list(client.clone(), namespace)
        .await
        .unwrap_or_default();
    let chan_names: Vec<String> = all.iter().map(|r| r.channel.name.clone()).collect();
    if let Ok(hooks) = channel_store::list_webhooks(client.clone(), namespace).await {
        all.extend(
            hooks
                .into_iter()
                .filter(|h| !chan_names.contains(&h.channel.name)),
        );
    }
    all
}

/// One poll: read alerts, announce what changed, remember it.
pub async fn tick(kube_client: &crate::kube::KubeClient, namespace: &str, policy: NetPolicy) {
    let client = kube_client.client();
    let records = recipients(&client, namespace).await;
    // Nothing to send to: do not even read the alerts.
    if !records.iter().any(|r| r.channel.enabled) {
        return;
    }
    let api: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    let (prev, existing) = match load_state(&api).await {
        Ok(s) => s,
        Err(e) => {
            log::warn!("alert notifier: {e}");
            return;
        }
    };
    let alerts = crate::api::handlers::alerts::collect_alerts(kube_client, namespace, "all").await;
    let (transitions, mut next) = plan(&prev, &alerts);
    // Past the per-tick cap, leave the rest unannounced so the next poll picks them up.
    let held: Vec<Transition> = transitions.iter().skip(MAX_PER_TICK).cloned().collect();
    for t in &held {
        match t {
            Transition::Triggered(e) => {
                next.remove(&e.id);
            }
            Transition::Resolved(e) => {
                next.insert(
                    e.id.clone(),
                    Seen {
                        event: e.clone(),
                        misses: MISSES_TO_RESOLVE,
                    },
                );
            }
        }
    }
    for t in transitions.iter().take(MAX_PER_TICK) {
        dispatch(&client, namespace, &records, t, policy).await;
    }
    if next != prev
        && let Err(e) = save_state(&api, existing, &next, namespace).await
    {
        log::warn!("alert notifier: {e}");
    }
}

/// Poll every `VEYRON_ALERT_NOTIFY_INTERVAL_SECS` (default 30; `0` turns the worker off).
pub fn spawn(kube_client: crate::kube::KubeClient, namespace: String) {
    let secs: u64 = std::env::var("VEYRON_ALERT_NOTIFY_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    if secs == 0 {
        log::info!("alert notifier disabled (VEYRON_ALERT_NOTIFY_INTERVAL_SECS=0)");
        return;
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            tick(&kube_client, &namespace, NetPolicy::from_env()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(id: &str, status: &str, fired: &str) -> AlertResponse {
        AlertResponse {
            id: id.into(),
            name: "BackOff".into(),
            severity: "warning".into(),
            status: status.into(),
            message: "restarting".into(),
            source: "kubelet".into(),
            fired_at: fired.into(),
            resolved_at: None,
            object_kind: "Pod".into(),
            object_name: "p".into(),
            namespace: "d".into(),
            needs_power_cycle: false,
        }
    }

    #[tokio::test]
    async fn a_transition_reaches_a_local_listener_and_respects_routing() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let mut got = String::new();
            while !got.contains("\"alert\"") {
                let n = s.read(&mut buf).await.unwrap();
                got.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let _ = tx.send(got);
        });
        let lab = NetPolicy {
            allow_private: true,
        };
        let mk = |name: &str, sev: &str| {
            channels::ChannelInput {
                name: name.into(),
                kind: "webhook".into(),
                url: Some(format!("http://127.0.0.1:{port}/in")),
                min_severity: Some(sev.into()),
                ..Default::default()
            }
            .into_record(lab, "2000-01-01T00:00:00Z")
            .unwrap()
        };
        // The critical-only channel must not receive a warning; the other one does.
        let records = vec![mk("quiet", "critical"), mk("loud", "warning")];
        let (t, _) = plan(
            &BTreeMap::new(),
            &[alert("a1", "firing", "2026-12-16T10:00:00Z")],
        );
        let results = deliver_transition(&records, &t[0], lab).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, "loud");
        assert!(results[0].2.success, "{}", results[0].2.detail);
        let raw = rx.await.unwrap();
        assert!(raw.contains("\"event\":\"alert.triggered\""), "{raw}");
        assert!(raw.contains("\"id\":\"a1\""), "{raw}");
    }

    #[test]
    fn a_new_alert_is_announced_once() {
        let (t, state) = plan(&BTreeMap::new(), &[alert("a", "firing", "t1")]);
        assert!(matches!(t.as_slice(), [Transition::Triggered(e)] if e.id == "a"));
        let (t2, _) = plan(&state, &[alert("a", "firing", "t1")]);
        assert!(t2.is_empty(), "same alert, same fire time: nothing to send");
    }

    #[test]
    fn firing_again_is_announced_again() {
        let (_, state) = plan(&BTreeMap::new(), &[alert("a", "firing", "t1")]);
        let (t, _) = plan(&state, &[alert("a", "firing", "t2")]);
        assert!(matches!(t.as_slice(), [Transition::Triggered(_)]));
    }

    #[test]
    fn resolved_alerts_are_not_announced_as_firing_and_resolve_after_two_misses() {
        let (t, _) = plan(&BTreeMap::new(), &[alert("a", "resolved", "t1")]);
        assert!(t.is_empty());
        let (_, s1) = plan(&BTreeMap::new(), &[alert("a", "firing", "t1")]);
        let (t, s2) = plan(&s1, &[]);
        assert!(t.is_empty(), "one empty read is not a resolve");
        assert_eq!(s2["a"].misses, 1);
        let (t, s3) = plan(&s2, &[]);
        assert!(matches!(t.as_slice(), [Transition::Resolved(e)] if e.id == "a"));
        assert!(s3.is_empty());
        // The alert reappearing after one miss resets the count and sends nothing.
        let (t, s) = plan(&s2, &[alert("a", "firing", "t1")]);
        assert!(t.is_empty());
        assert_eq!(s["a"].misses, 0);
    }
}
