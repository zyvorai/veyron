// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Tells the notification channels when a DR plan's readiness turns failing, and when it recovers.
//!
//! Every `VEYRON_DR_WATCH_INTERVAL_SECS` (default 300, `0` turns the worker off) it works out each
//! plan's readiness and compares the overall status with what it last announced. Only a change to or
//! from `fail` is announced. `unknown` (a source that could not be read) changes nothing, so a failed
//! read does not send a wave of "recovered" messages.
//!
//! What was announced is kept in the ConfigMap `veyron-dr-notify-state`. The worker runs only on the
//! replica that holds the snapshot-scheduler Lease (`veyron-snapshot-scheduler`), the same leader
//! guard the snapshot scheduler uses; without that Lease (`VEYRON_SCHEDULER_LEASE_DISABLED=1`)
//! it assumes a single veyron-api replica, as the alert notifier does.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::ConfigMap;
use kube::api::{Api, PostParams};
use serde::{Deserialize, Serialize};

use super::dr_plans::{self, Readiness};
use crate::notifications::channels::{Event, NetPolicy};
use crate::notifications::worker::{Transition, dispatch, recipients};

pub const STATE_CM: &str = "veyron-dr-notify-state";
const MAX_REASONS: usize = 5;

/// What was last announced for one plan.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Seen {
    pub failing: bool,
    /// The event sent when it started failing (sent again, as resolved, when it recovers).
    pub event: Event,
}

pub fn event_id(plan: &str) -> String {
    format!("dr-readiness-{plan}")
}

/// The notification for a plan that is not ready.
pub fn failing_event(r: &Readiness, namespace: &str, now: &str) -> Event {
    let mut reasons: Vec<String> = r
        .plan_checks
        .iter()
        .filter(|c| c.status == "fail")
        .map(|c| c.reason.clone())
        .collect();
    for m in &r.machines {
        for c in m.checks.iter().filter(|c| c.status == "fail") {
            reasons.push(format!("{}: {}", m.name, c.reason));
        }
    }
    let total = reasons.len();
    reasons.truncate(MAX_REASONS);
    let more = if total > MAX_REASONS {
        format!(" (and {} more)", total - MAX_REASONS)
    } else {
        String::new()
    };
    Event {
        id: event_id(&r.plan),
        name: "DR plan not ready".into(),
        severity: "warning".into(),
        message: format!(
            "DR plan {} is not ready: {}{more}. Details: veyron dr-readiness {}",
            r.plan,
            reasons.join("; "),
            r.plan
        ),
        object_kind: "DrPlan".into(),
        object_name: r.plan.clone(),
        namespace: namespace.into(),
        source: "veyron-dr".into(),
        fired_at: now.into(),
    }
}

/// What to announce, and the state to keep. `now` maps each plan to its readiness (plans whose
/// readiness could not be worked out at all are left out and keep their state).
pub fn plan_transitions(
    prev: &BTreeMap<String, Seen>,
    now: &BTreeMap<String, Readiness>,
    existing_plans: &[String],
    namespace: &str,
    stamp: &str,
) -> (Vec<Transition>, BTreeMap<String, Seen>) {
    let mut out = Vec::new();
    let mut next = prev.clone();
    for (name, r) in now {
        let was_failing = prev.get(name).is_some_and(|s| s.failing);
        match r.status {
            "fail" if !was_failing => {
                let ev = failing_event(r, namespace, stamp);
                out.push(Transition::Triggered(ev.clone()));
                next.insert(
                    name.clone(),
                    Seen {
                        failing: true,
                        event: ev,
                    },
                );
            }
            "pass" if was_failing => {
                out.push(Transition::Resolved(prev[name].event.clone()));
                next.remove(name);
            }
            // Still failing, still fine, or unknown: nothing to say.
            _ => {}
        }
    }
    // A failing plan that was deleted is resolved.
    for (name, seen) in prev {
        if !existing_plans.contains(name) {
            if seen.failing {
                out.push(Transition::Resolved(seen.event.clone()));
            }
            next.remove(name);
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

/// One poll: work out every plan's readiness, announce the changes, remember them.
pub async fn tick(kube: &crate::kube::KubeClient, namespace: &str, policy: NetPolicy) {
    let client = kube.client();
    let plans = match dr_plans::list_plans(client.clone(), namespace).await {
        Ok(p) => p,
        Err(e) => {
            log::warn!("dr watch: {e}");
            return;
        }
    };
    let api: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    let (prev, existing) = match load_state(&api).await {
        Ok(s) => s,
        Err(e) => {
            log::warn!("dr watch: {e}");
            return;
        }
    };
    if plans.is_empty() && prev.is_empty() {
        return;
    }
    let records = recipients(&client, namespace).await;
    let mut now = BTreeMap::new();
    for p in &plans {
        match dr_plans::gather(kube, namespace, p).await {
            Ok((members, missing, src)) => {
                now.insert(
                    p.name.clone(),
                    dr_plans::assess(p, &members, &missing, &src, chrono::Utc::now()),
                );
            }
            Err(e) => log::warn!("dr watch: plan {}: {e}", p.name),
        }
    }
    let names: Vec<String> = plans.iter().map(|p| p.name.clone()).collect();
    let (transitions, next) = plan_transitions(
        &prev,
        &now,
        &names,
        namespace,
        &chrono::Utc::now().to_rfc3339(),
    );
    // Nothing to send to: do not mark anything as announced, so a channel added later hears it.
    if transitions.is_empty() || !records.iter().any(|r| r.channel.enabled) {
        return;
    }
    for t in &transitions {
        dispatch(&client, namespace, &records, t, policy).await;
    }
    if next != prev
        && let Err(e) = save_state(&api, existing, &next, namespace).await
    {
        log::warn!("dr watch: {e}");
    }
}

/// Poll every `VEYRON_DR_WATCH_INTERVAL_SECS` (default 300; `0` turns the worker off).
pub fn spawn(kube: crate::kube::KubeClient, namespace: String) {
    let secs: u64 = std::env::var("VEYRON_DR_WATCH_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    if secs == 0 {
        log::info!("DR readiness watcher disabled (VEYRON_DR_WATCH_INTERVAL_SECS=0)");
        return;
    }
    let lease_ns = std::env::var("VEYRON_SCHEDULER_LEASE_NAMESPACE").unwrap_or(namespace.clone());
    let use_lease = std::env::var("VEYRON_SCHEDULER_LEASE_DISABLED").is_err();
    let holder = crate::snapshots::scheduler_lease::scheduler_holder_identity();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if use_lease {
                match crate::snapshots::scheduler_lease::acquire_snapshot_scheduler_leader(
                    kube.client(),
                    &lease_ns,
                    &holder,
                )
                .await
                {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => {
                        log::warn!("dr watch: leader lease: {e}");
                        continue;
                    }
                }
            }
            tick(&kube, &namespace, NetPolicy::from_env()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::handlers::dr_plans::{BackupIn, DrPlan, PlanInput, Sources, assess, validate};
    use crate::api::handlers::machine_groups::Member;
    use chrono::{DateTime, Utc};

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-16T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn plan() -> DrPlan {
        validate(
            &PlanInput {
                name: "web".into(),
                namespace: "prod".into(),
                names: vec!["web-1".into()],
                rpo_minutes: 60,
                rto_minutes: 30,
                ..Default::default()
            },
            now(),
        )
        .unwrap()
    }

    fn member() -> Member {
        Member {
            name: "web-1".into(),
            namespace: "prod".into(),
            status: "Running".into(),
            running: true,
            stopped: false,
            protected: false,
        }
    }

    fn readiness(backups: Option<Vec<BackupIn>>) -> Readiness {
        assess(
            &plan(),
            &[member()],
            &[],
            &Sources {
                backups,
                ..Default::default()
            },
            now(),
        )
    }

    fn map(r: Readiness) -> BTreeMap<String, Readiness> {
        BTreeMap::from([(r.plan.clone(), r)])
    }

    #[test]
    fn a_plan_turning_failing_is_announced_once_with_its_reasons() {
        let failing = readiness(Some(vec![]));
        assert_eq!(failing.status, "fail");
        let plans = vec!["web".to_string()];
        let (t, state) = plan_transitions(
            &BTreeMap::new(),
            &map(failing.clone()),
            &plans,
            "veyron-system",
            "t1",
        );
        assert_eq!(t.len(), 1);
        let Transition::Triggered(e) = &t[0] else {
            panic!("{t:?}")
        };
        assert_eq!(e.id, "dr-readiness-web");
        assert!(
            e.message.contains("web-1: No successful backup"),
            "{}",
            e.message
        );
        assert!(e.message.contains("veyron dr-readiness web"));
        assert_eq!(e.object_kind, "DrPlan");
        // Still failing on the next poll: silence.
        let (t, state2) = plan_transitions(&state, &map(failing), &plans, "veyron-system", "t2");
        assert!(t.is_empty());
        assert_eq!(state2, state);
    }

    #[test]
    fn recovering_sends_resolved_with_the_original_event() {
        let plans = vec!["web".to_string()];
        let (_, state) = plan_transitions(
            &BTreeMap::new(),
            &map(readiness(Some(vec![]))),
            &plans,
            "ns",
            "t1",
        );
        // Every check passing needs a test, a schedule and a backup; build the passing status directly.
        let mut ok = readiness(Some(vec![]));
        ok.status = "pass";
        let (t, next) = plan_transitions(&state, &map(ok), &plans, "ns", "t2");
        assert!(matches!(&t[..], [Transition::Resolved(e)] if e.fired_at == "t1"));
        assert!(next.is_empty());
    }

    #[test]
    fn unknown_changes_nothing_either_way() {
        let plans = vec!["web".to_string()];
        let mut unknown = readiness(None);
        unknown.status = "unknown";
        let (t, s) = plan_transitions(&BTreeMap::new(), &map(unknown.clone()), &plans, "ns", "t1");
        assert!(t.is_empty() && s.is_empty());
        let (_, failing) = plan_transitions(
            &BTreeMap::new(),
            &map(readiness(Some(vec![]))),
            &plans,
            "ns",
            "t1",
        );
        let (t, s) = plan_transitions(&failing, &map(unknown), &plans, "ns", "t2");
        assert!(t.is_empty(), "a failed read must not look like a recovery");
        assert_eq!(s, failing);
    }

    #[test]
    fn a_deleted_failing_plan_is_resolved_and_forgotten() {
        let plans = vec!["web".to_string()];
        let (_, state) = plan_transitions(
            &BTreeMap::new(),
            &map(readiness(Some(vec![]))),
            &plans,
            "ns",
            "t1",
        );
        let (t, next) = plan_transitions(&state, &BTreeMap::new(), &[], "ns", "t2");
        assert!(matches!(&t[..], [Transition::Resolved(_)]));
        assert!(next.is_empty());
    }

    #[test]
    fn long_reason_lists_are_cut() {
        let mut r = readiness(Some(vec![]));
        for i in 0..8 {
            let mut m = r.machines[0].clone();
            m.name = format!("m{i}");
            r.machines.push(m);
        }
        let e = failing_event(&r, "ns", "t");
        assert!(e.message.contains("more)"), "{}", e.message);
    }
}
