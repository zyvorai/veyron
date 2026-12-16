// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Reading the target, evaluating a policy against the real utilisation source, applying the
//! result, and the loop that does it for every policy.
//!
//! Enforce policies change the cluster, write a SOC audit event and notify the channels.
//! Dry-run policies are evaluated too, but only record what they would do. Paused policies are
//! skipped. Run one veyron-api replica: two would both act (the cooldown is read from history,
//! which both would write).

use std::collections::HashMap;

use chrono::Utc;
use kube::api::{Api, ApiResource, DynamicObject, ListParams, Patch, PatchParams};
use kube::core::GroupVersionKind;

use super::store::{self, HistoryEntry};
use super::{
    Action, BlockKind, Decision, Member, Metrics, Mode, Observed, Policy, TargetKind, decide,
    utilisation,
};
use crate::finops::utilisation::{MachineUsage, PrometheusSource, UtilisationSource};
use crate::kairon::{Machine, parse_cpu, parse_quantity_bytes};
use crate::notifications::channels::{Event, NetPolicy};
use crate::notifications::worker::{self as notify, Transition};

/// Kairon labels every MachineSet replica with this.
pub const MACHINESET_LABEL: &str = "kairon.zyvor.dev/machineset";

/// Utilisation fetched once per window length per pass: `Err` is why there is none.
pub type UsageCache = HashMap<u32, Result<(String, Vec<MachineUsage>), String>>;

fn machineset_resource() -> ApiResource {
    ApiResource::from_gvk_with_plural(
        &GroupVersionKind::gvk("kairon.zyvor.dev", "v1", "MachineSet"),
        "machinesets",
    )
}

fn member_of(m: &Machine) -> Member {
    Member {
        name: m.metadata.name.clone().unwrap_or_default(),
        cpus: parse_cpu(&m.spec.resources.cpu).max(1),
        memory_bytes: parse_quantity_bytes(&m.spec.resources.memory).unwrap_or(0),
    }
}

/// The target as the cluster has it. `Err` is a message for the user (usually: it does not exist).
pub async fn observe(client: &kube::Client, p: &Policy) -> Result<Observed, String> {
    let t = &p.target;
    match t.kind {
        TargetKind::MachineSet => {
            let sets: Api<DynamicObject> =
                Api::namespaced_with(client.clone(), &t.namespace, &machineset_resource());
            let set = match sets.get_opt(&t.name).await {
                Ok(Some(s)) => s,
                Ok(None) => {
                    return Err(format!(
                        "MachineSet {}/{} does not exist",
                        t.namespace, t.name
                    ));
                }
                Err(kube::Error::Api(a)) if a.code == 404 => {
                    return Err("the MachineSet CRD is not installed on this cluster".into());
                }
                Err(e) => return Err(format!("could not read the MachineSet: {e}")),
            };
            let replicas = set
                .data
                .pointer("/spec/replicas")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let machines: Api<Machine> = Api::namespaced(client.clone(), &t.namespace);
            let members = machines
                .list(&ListParams::default().labels(&format!("{MACHINESET_LABEL}={}", t.name)))
                .await
                .map_err(|e| format!("could not list the MachineSet's Machines: {e}"))?
                .items
                .iter()
                .map(member_of)
                .collect();
            Ok(Observed::Set { replicas, members })
        }
        TargetKind::Machine => {
            let machines: Api<Machine> = Api::namespaced(client.clone(), &t.namespace);
            match machines.get_opt(&t.name).await {
                Ok(Some(m)) => Ok(Observed::Machine {
                    resources: m.spec.resources.clone(),
                    running: m.is_running(),
                    member: member_of(&m),
                }),
                Ok(None) => Err(format!("Machine {}/{} does not exist", t.namespace, t.name)),
                Err(e) => Err(format!("could not read the Machine: {e}")),
            }
        }
    }
}

/// Query one source for `hours`. Tests pass a fake.
pub async fn fetch_usage<S: UtilisationSource>(
    src: &S,
    hours: u32,
) -> Result<(String, Vec<MachineUsage>), String> {
    src.usage(hours)
        .await
        .map(|rows| (src.name().to_string(), rows))
        .map_err(|e| e.reason)
}

async fn cached_usage(
    cache: &mut UsageCache,
    hours: u32,
) -> Result<(String, Vec<MachineUsage>), String> {
    if let Some(r) = cache.get(&hours) {
        return r.clone();
    }
    let r = match PrometheusSource::from_env() {
        Ok(src) => fetch_usage(&src, hours).await,
        Err(e) => Err(e.reason),
    };
    cache.insert(hours, r.clone());
    r
}

fn metrics_for(
    p: &Policy,
    observed: &Observed,
    usage: &Result<(String, Vec<MachineUsage>), String>,
) -> Metrics {
    let members: Vec<Member> = match observed {
        Observed::Set { members, .. } => members.clone(),
        Observed::Machine { member, .. } => vec![member.clone()],
    };
    match usage {
        Err(why) => Metrics::Unavailable(why.clone()),
        Ok((source, rows)) => Metrics::Available(utilisation(
            &p.target.namespace,
            &members,
            rows,
            source,
            p.window_hours,
        )),
    }
}

/// Decide for one policy now. Reads the target, the utilisation and the history (for cooldown).
pub async fn evaluate(
    client: &kube::Client,
    ns: &str,
    p: &Policy,
    cache: &mut UsageCache,
) -> Result<Decision, String> {
    let observed = observe(client, p).await?;
    // Schedule-only policies need no metrics, so do not query for them.
    let needs = p.cpu.is_some() || p.memory.is_some();
    let metrics = if needs {
        let usage = cached_usage(cache, p.window_hours).await;
        metrics_for(p, &observed, &usage)
    } else {
        Metrics::Unavailable("not needed: the policy has no utilisation signal".into())
    };
    let hist = store::history(client.clone(), ns, Some(&p.name))
        .await
        .map_err(|e| e.to_string())?;
    Ok(decide(
        p,
        &observed,
        &metrics,
        Utc::now(),
        store::last_applied(&hist),
    ))
}

/// Carry the decision out. `Ok` carries a short note for the history.
pub async fn apply(
    kube_client: &crate::kube::KubeClient,
    p: &Policy,
    action: &Action,
) -> Result<String, String> {
    let t = &p.target;
    match action {
        Action::None => Ok(String::new()),
        Action::Scale { from, to } => {
            let sets: Api<DynamicObject> =
                Api::namespaced_with(kube_client.client(), &t.namespace, &machineset_resource());
            sets.patch(
                &t.name,
                &PatchParams::default(),
                &Patch::Merge(serde_json::json!({"spec": {"replicas": to}})),
            )
            .await
            .map(|_| {
                format!(
                    "MachineSet {}/{} replicas {from} to {to}",
                    t.namespace, t.name
                )
            })
            .map_err(|e| format!("could not scale the MachineSet: {e}"))
        }
        Action::Resize {
            from_cpus,
            to_cpus,
            from_memory,
            to_memory,
        } => {
            let backend = crate::api::vm_backend::VmBackend::for_client(kube_client);
            let cpus = (to_cpus != from_cpus).then_some(*to_cpus);
            let mem = (to_memory != from_memory).then_some(to_memory.as_str());
            backend
                .hotplug(&t.namespace, &t.name, cpus, mem)
                .await
                .map(|()| {
                    format!(
                        "hot-plugged {}/{}: {from_cpus} to {to_cpus} vCPUs, {from_memory} to {to_memory}",
                        t.namespace, t.name
                    )
                })
                .map_err(|e| format!("{e:#}"))
        }
    }
}

fn action_summary(a: &Action) -> String {
    match a {
        Action::None => "no change".into(),
        Action::Scale { from, to } => format!("replicas {from} to {to}"),
        Action::Resize {
            from_cpus,
            to_cpus,
            from_memory,
            to_memory,
        } => format!("{from_cpus} to {to_cpus} vCPUs, {from_memory} to {to_memory}"),
    }
}

/// The SOC audit event for an action the autoscaler took (or failed to take).
pub fn audit_event(
    p: &Policy,
    d: &Decision,
    ok: bool,
    detail: &str,
) -> crate::soc::event::SecurityEvent {
    let verb = match d.action {
        Action::Scale { .. } => "scale",
        _ => "resize",
    };
    let target = format!("{}/{}", p.target.namespace, p.target.name);
    let mut ev = crate::soc::event::SecurityEvent::new(
        "audit",
        if ok { "low" } else { "medium" },
        "veyron-autoscaler",
        format!(
            "autoscaler {verb} {target}: {} - {}",
            action_summary(&d.action),
            if ok { "applied" } else { "failed" }
        ),
    )
    .with_actor(format!("autoscaler/{}", p.name))
    .with_action(format!("autoscaler.{verb}"))
    .with_target(target)
    .with_namespace(p.target.namespace.clone())
    .with_outcome(if ok { "success" } else { "failure" })
    .label("policy", p.name.clone())
    .label("reason", d.reason.chars().take(200).collect::<String>())
    .label("detail", detail.chars().take(200).collect::<String>());
    if p.target.kind == TargetKind::Machine {
        ev = ev.with_vm(p.target.name.clone());
    }
    ev
}

fn notify_event(p: &Policy, d: &Decision, headline: &str, severity: &str) -> Event {
    Event {
        id: format!("autoscaler-{}-{}", p.name, d.at),
        name: headline.to_string(),
        severity: severity.to_string(),
        message: d.reason.clone(),
        object_kind: format!("{:?}", p.target.kind),
        object_name: p.target.name.clone(),
        namespace: p.target.namespace.clone(),
        source: "autoscaler".into(),
        fired_at: d.at.clone(),
    }
}

/// What one pass over one policy did, for tests and logs.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Skipped,
    Recorded(String),
    Quiet,
}

/// Evaluate one policy as the worker does: record, and in enforce mode apply, audit and notify.
pub async fn run_policy(
    kube_client: &crate::kube::KubeClient,
    ns: &str,
    p: &Policy,
    cache: &mut UsageCache,
    net: NetPolicy,
) -> Outcome {
    if p.paused {
        return Outcome::Skipped;
    }
    let client = kube_client.client();
    let d = match evaluate(&client, ns, p, cache).await {
        Ok(d) => d,
        Err(why) => {
            log::warn!("autoscaler {}: {why}", p.name);
            return Outcome::Quiet;
        }
    };
    let (outcome, detail, notify_headline) = match (&d.action, &d.blocked) {
        (Action::None, None) => return Outcome::Quiet,
        (Action::None, Some(b)) if b.kind == BlockKind::Cooldown => return Outcome::Quiet,
        (Action::None, Some(b)) => (
            "blocked",
            b.message.clone(),
            Some((format!("Autoscaler blocked on {}", p.name), "warning")),
        ),
        (act, _) if p.mode == Mode::DryRun => (
            "would-apply",
            format!("dry-run: would change {}", action_summary(act)),
            None,
        ),
        (act, _) => match apply(kube_client, p, act).await {
            Ok(note) => (
                "applied",
                note,
                Some((
                    format!("Autoscaler changed {}: {}", p.name, action_summary(act)),
                    "info",
                )),
            ),
            Err(e) => (
                "failed",
                e,
                Some((format!("Autoscaler could not change {}", p.name), "warning")),
            ),
        },
    };
    let entry = HistoryEntry::new(&d, outcome, detail.clone());
    let previous = store::history(client.clone(), ns, Some(&p.name))
        .await
        .ok()
        .and_then(|h| h.into_iter().next());
    if previous.as_ref().is_some_and(|prev| prev.repeats(&entry)) {
        return Outcome::Quiet;
    }
    if let Err(e) = store::append_history(client.clone(), ns, &entry).await {
        log::warn!("autoscaler {}: {e}", p.name);
    }
    if p.mode == Mode::Enforce {
        if matches!(outcome, "applied" | "failed") {
            crate::soc::store::append_events(
                &client,
                ns,
                vec![audit_event(p, &d, outcome == "applied", &detail)],
            )
            .await;
        }
        if let Some((headline, sev)) = notify_headline {
            let records = notify::recipients(&client, ns).await;
            let ev = notify_event(p, &d, &headline, sev);
            notify::dispatch(&client, ns, &records, &Transition::Triggered(ev), net).await;
        }
    }
    log::info!("autoscaler {}: {outcome}: {detail}", p.name);
    Outcome::Recorded(outcome.to_string())
}

/// One pass over every policy.
pub async fn tick(kube_client: &crate::kube::KubeClient, ns: &str, net: NetPolicy) {
    let policies = match store::list(kube_client.client(), ns).await {
        Ok(p) => p,
        Err(e) => {
            log::warn!("autoscaler: {e}");
            return;
        }
    };
    let mut cache = UsageCache::new();
    for p in &policies {
        run_policy(kube_client, ns, p, &mut cache, net).await;
    }
}

/// Every `VEYRON_AUTOSCALER_INTERVAL_SECS` (default 60; `0` turns the worker off).
pub fn spawn(kube_client: crate::kube::KubeClient, namespace: String) {
    let secs: u64 = std::env::var("VEYRON_AUTOSCALER_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    if secs == 0 {
        log::info!("autoscaler worker disabled (VEYRON_AUTOSCALER_INTERVAL_SECS=0)");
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
    use crate::finops::utilisation::Unavailable;

    struct Down;
    impl UtilisationSource for Down {
        fn name(&self) -> &str {
            "down"
        }
        async fn usage(&self, _h: u32) -> Result<Vec<MachineUsage>, Unavailable> {
            Err(Unavailable {
                reason: "Prometheus is unreachable".into(),
                missing: vec![],
            })
        }
    }

    #[tokio::test]
    async fn a_failing_source_becomes_the_reason_not_numbers() {
        let r = fetch_usage(&Down, 1).await;
        assert_eq!(r.unwrap_err(), "Prometheus is unreachable");
        let p: Policy = serde_json::from_value(serde_json::json!({
            "name": "w", "target": {"kind": "MachineSet", "namespace": "d", "name": "w"},
            "min_replicas": 1, "max_replicas": 2, "cpu": {"up_above": 70.0, "down_below": 20.0}
        }))
        .unwrap();
        let obs = Observed::Set {
            replicas: 1,
            members: vec![],
        };
        let m = metrics_for(&p, &obs, &Err("Prometheus is unreachable".into()));
        let d = decide(&p, &obs, &m, Utc::now(), None);
        assert_eq!(d.action, Action::None);
        assert_eq!(d.blocked.unwrap().kind, BlockKind::NoMetrics);
    }

    #[test]
    fn the_audit_event_names_the_policy_and_target() {
        let p: Policy = serde_json::from_value(serde_json::json!({
            "name": "w", "mode": "enforce",
            "target": {"kind": "Machine", "namespace": "d", "name": "db"},
            "max_cpus": 4, "cpu": {"up_above": 70.0, "down_below": 20.0}
        }))
        .unwrap();
        let d = Decision {
            policy: "w".into(),
            mode: Mode::Enforce,
            at: "t".into(),
            action: Action::Resize {
                from_cpus: 2,
                to_cpus: 3,
                from_memory: "4Gi".into(),
                to_memory: "4Gi".into(),
            },
            reason: "hot".into(),
            blocked: None,
            inputs: super::super::Inputs {
                current_replicas: None,
                current_cpus: Some(2),
                current_memory: None,
                utilisation: None,
                cpu_thresholds: None,
                memory_thresholds: None,
                effective_min: None,
                effective_max: None,
                active_windows: vec![],
                last_action_at: None,
                cooldown_remaining_secs: 0,
            },
        };
        let ev = audit_event(&p, &d, true, "ok");
        assert_eq!(ev.actor, "autoscaler/w");
        assert_eq!(ev.action, "autoscaler.resize");
        assert_eq!(ev.target, "d/db");
        assert_eq!(ev.outcome, "success");
        assert_eq!(ev.vm_name.as_deref(), Some("db"));
        assert_eq!(ev.labels["policy"], "w");
    }
}
