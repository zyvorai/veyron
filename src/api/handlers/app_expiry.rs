// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Expiring apps: an app deployed with "keep for N hours" carries `veyron.io/expires-at` on its Deployment,
//! and the leader's loop removes it once that time has passed.
//!
//! The safety model is the machine lease one ([`super::machine_leases`]), and its rules are reused:
//!
//! * Setting an expiry is Admin only and needs `confirm_expiry: true`. Extending or clearing one is Write.
//! * The app is only removed when the operator has set `VEYRON_LEASE_ALLOW_DELETE=true` on veyron-api.
//!   Otherwise it is stopped (scaled to 0) and the list, the audit log and the notification say so.
//! * Protected apps (`veyron.io/protected`), system namespaces and `VEYRON_LEASE_SKIP_NAMESPACES` are left
//!   alone, and `VEYRON_LEASE_REAP_INTERVAL_SECS=0` turns the reaper off.
//!
//! Only objects Veyron deployed are touched. The Deployment is read again right before it is deleted and the
//! delete carries that read's uid and resourceVersion, so an extension made meanwhile wins. Removal is what
//! `DELETE /apps/:ns/:name` does: Deployment, Service and credentials Secret; the volume is kept.

use super::apps::{app_selector, is_managed};
use super::machine_leases::{
    ACTION_ANNOTATION, Config, Decision, EXPIRES_ANNOTATION, LeaseAction, LeaseRequest,
    MachineView, REAPED_ANNOTATION, Reaped, decide, expiry_of, new_expiry, reap_interval_secs,
};
use super::workload_actions::{stop_patch, with_record};
use crate::apps::{KIND_APP, LABEL_KIND, LABEL_MANAGED_BY};
use crate::kube::KubeClient;
use chrono::{DateTime, Utc};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Secret, Service};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, Preconditions};
use serde_json::{Value, json};

pub fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// The machine lease settings, plus the platform's own namespaces.
pub fn config(api_namespace: &str) -> Config {
    with_platform_namespaces(Config::from_env(api_namespace))
}

fn with_platform_namespaces(mut cfg: Config) -> Config {
    for ns in ["veyron-system", "kairon-system"] {
        cfg.skip_namespaces.insert(ns.to_string());
    }
    cfg
}

fn interval() -> u64 {
    reap_interval_secs(
        std::env::var("VEYRON_LEASE_REAP_INTERVAL_SECS")
            .ok()
            .as_deref(),
    )
}

pub fn reaper_on() -> bool {
    interval() != 0
}

/// An app as the lease rules see it: an expiry on an app always asks for removal.
fn view_of(d: &Deployment) -> MachineView {
    let mut annotations = d.metadata.annotations.clone().unwrap_or_default();
    annotations.insert(ACTION_ANNOTATION.into(), "delete".into());
    MachineView {
        namespace: d.metadata.namespace.clone().unwrap_or_default(),
        name: d.metadata.name.clone().unwrap_or_default(),
        labels: d.metadata.labels.clone().unwrap_or_default(),
        annotations,
        off: d.spec.as_ref().and_then(|s| s.replicas) == Some(0),
    }
}

/// The expiry of one app as the list shows it, or `None` when it has none.
pub fn expiry_view(
    now: DateTime<Utc>,
    d: &Deployment,
    cfg: &Config,
    reaper_on: bool,
) -> Option<Value> {
    let view = view_of(d);
    let raw = view.annotations.get(EXPIRES_ANNOTATION)?;
    let at = match expiry_of(&view.annotations) {
        Ok(Some(t)) => t,
        Ok(None) => return None,
        Err(e) => {
            return Some(
                json!({"expires_at": raw, "seconds_left": null, "on_expiry": "none", "note": e}),
            );
        }
    };
    let (on_expiry, note) = if !reaper_on {
        (
            "none",
            Some("The reaper is off (VEYRON_LEASE_REAP_INTERVAL_SECS=0)".to_string()),
        )
    } else if super::machine_leases::is_protected(&view.labels) {
        (
            "none",
            Some("Protected, so it is left as it is".to_string()),
        )
    } else if cfg.skip_namespaces.contains(&view.namespace) {
        (
            "none",
            Some(format!("Namespace {} is not reaped", view.namespace)),
        )
    } else if cfg.allow_delete {
        ("remove", None)
    } else {
        (
            "stop",
            Some(
                "Removing is not enabled on this server (VEYRON_LEASE_ALLOW_DELETE), so it is stopped"
                    .to_string(),
            ),
        )
    };
    Some(json!({
        "expires_at": raw,
        "seconds_left": (at - now).num_seconds().max(0),
        "on_expiry": on_expiry,
        "note": note,
    }))
}

/// The new expiry when `hours` are added to the one `d` has (or to now, if that has passed).
pub fn extended(now: DateTime<Utc>, d: &Deployment, hours: f64) -> Result<DateTime<Utc>, String> {
    let annotations = d.metadata.annotations.clone().unwrap_or_default();
    let Some(old) = expiry_of(&annotations)? else {
        return Err("This app has no expiry to extend".into());
    };
    let req = LeaseRequest {
        hours: Some(hours),
        ..Default::default()
    };
    new_expiry(&req, now, old.max(now))
}

/// Set (`Some`) or clear (`None`) the expiry. Either way an earlier reaper claim is dropped.
pub fn expiry_patch(at: Option<&str>) -> Value {
    json!({"metadata": {"annotations": {EXPIRES_ANNOTATION: at, REAPED_ANNOTATION: null}}})
}

fn is_conflict(e: &kube::Error) -> bool {
    matches!(e, kube::Error::Api(a) if a.code == 409)
}

fn preconditions(meta: &ObjectMeta, with_version: bool) -> DeleteParams {
    DeleteParams {
        preconditions: Some(Preconditions {
            uid: meta.uid.clone(),
            resource_version: meta.resource_version.clone().filter(|_| with_version),
        }),
        ..Default::default()
    }
}

fn owned_by_veyron(meta: &ObjectMeta) -> bool {
    meta.labels.as_ref().is_some_and(|l| {
        l.get(LABEL_KIND).map(String::as_str) == Some(KIND_APP)
            && l.get(LABEL_MANAGED_BY).map(String::as_str) == Some("veyron")
    })
}

/// A fresh read of the app, if it is still Veyron's and still due for `action`. The reaper's own claim is
/// ignored. Retrying on a conflict matters: the deployment controller updates status right after our claim.
async fn still_due(
    deps: &Api<Deployment>,
    name: &str,
    cfg: &Config,
    action: LeaseAction,
) -> kube::Result<Option<Deployment>> {
    Ok(deps.get_opt(name).await?.filter(|d| {
        let mut view = view_of(d);
        view.annotations.remove(REAPED_ANNOTATION);
        is_managed(d)
            && matches!(decide(Utc::now(), &view, cfg), Decision::Act { action: a, .. } if a == action)
    }))
}

/// Scales an expired app to 0. `Ok(false)`: it is no longer due, so it was left running.
async fn stop_expired(deps: &Api<Deployment>, name: &str, cfg: &Config) -> Result<bool, String> {
    for _ in 0..3 {
        let Some(d) = still_due(deps, name, cfg, LeaseAction::Stop)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(false);
        };
        let had = d.spec.as_ref().and_then(|s| s.replicas).unwrap_or(1);
        let mut patch = with_record(
            stop_patch(had),
            "workload.stop",
            had,
            "expiry",
            &Utc::now().to_rfc3339(),
        );
        patch["metadata"]["resourceVersion"] = json!(d.metadata.resource_version);
        match deps
            .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
            .await
        {
            Ok(_) => return Ok(true),
            Err(e) if is_conflict(&e) => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("the app kept changing; it will be tried again".into())
}

/// Removes an expired app. `Ok(false)`: a fresh read says it is no longer due, so nothing was deleted.
async fn remove_expired(
    client: &kube::Client,
    ns: &str,
    name: &str,
    cfg: &Config,
) -> Result<bool, String> {
    let deps: Api<Deployment> = Api::namespaced(client.clone(), ns);
    let services: Api<Service> = Api::namespaced(client.clone(), ns);
    let secrets: Api<Secret> = Api::namespaced(client.clone(), ns);
    let secret_name = format!("{name}-credentials");
    let fail = |e: kube::Error| e.to_string();
    for _ in 0..3 {
        // Read the others first: their uids pin the delete to the objects that belonged to this app.
        let service = services.get_opt(name).await.map_err(fail)?;
        let secret = secrets.get_opt(&secret_name).await.map_err(fail)?;
        let Some(d) = still_due(&deps, name, cfg, LeaseAction::Delete)
            .await
            .map_err(fail)?
        else {
            return Ok(false);
        };
        match deps.delete(name, &preconditions(&d.metadata, true)).await {
            Ok(_) => {}
            Err(e) if is_conflict(&e) => continue,
            Err(e) => return Err(fail(e)),
        }
        let mut left = Vec::new();
        if let Some(s) = service.filter(|s| owned_by_veyron(&s.metadata))
            && let Err(e) = services
                .delete(name, &preconditions(&s.metadata, false))
                .await
        {
            left.push(format!("Service {name}: {e}"));
        }
        if let Some(s) = secret.filter(|s| owned_by_veyron(&s.metadata))
            && let Err(e) = secrets
                .delete(&secret_name, &preconditions(&s.metadata, false))
                .await
        {
            left.push(format!("Secret {secret_name}: {e}"));
        }
        return if left.is_empty() {
            Ok(true)
        } else {
            Err(format!(
                "the Deployment is deleted but these were left behind; delete them by hand: {}",
                left.join("; ")
            ))
        };
    }
    Err("the app kept changing; it will be tried again".into())
}

/// Acts on one app if it is due. Everything is decided on a fresh read, not on the list that found it.
pub async fn reap_app(client: &kube::Client, ns: &str, name: &str, cfg: &Config) -> Option<Reaped> {
    let deps: Api<Deployment> = Api::namespaced(client.clone(), ns);
    let d = match deps.get_opt(name).await {
        Ok(d) => d?,
        Err(e) => {
            log::warn!("app expiry: could not read {ns}/{name}: {e}");
            return None;
        }
    };
    if !is_managed(&d) {
        return None;
    }
    let view = view_of(&d);
    let now = Utc::now();
    let Decision::Act { action, downgraded } = decide(now, &view, cfg) else {
        return None;
    };
    let reaped = |result| {
        Some(Reaped {
            namespace: ns.to_string(),
            name: name.to_string(),
            action,
            downgraded,
            expired_at: expiry_of(&view.annotations).ok().flatten().unwrap_or(now),
            result,
        })
    };
    // Claim it, so a failure or a change of leader does not repeat it at once. The resourceVersion makes
    // the claim fail if anything (an extension, say) changed the app since it was read.
    let claim = json!({"metadata": {
        "resourceVersion": d.metadata.resource_version,
        "annotations": {REAPED_ANNOTATION: format!("{}|{}", now.to_rfc3339(), action.word())},
    }});
    match deps
        .patch(name, &PatchParams::default(), &Patch::Merge(&claim))
        .await
    {
        Ok(_) => {}
        Err(e) if is_conflict(&e) => return None,
        Err(e) => return reaped(Err(format!("could not claim it: {e}"))),
    }
    let done = match action {
        LeaseAction::Stop => stop_expired(&deps, name, cfg).await,
        LeaseAction::Delete => remove_expired(client, ns, name, cfg).await,
    };
    match done {
        Ok(true) => reaped(Ok(())),
        Ok(false) => None,
        Err(e) => reaped(Err(e)),
    }
}

static LAST_RUN: std::sync::Mutex<Option<DateTime<Utc>>> = std::sync::Mutex::new(None);

/// One pass over the deployed apps, from the leader's 60 second loop.
pub async fn expiry_tick(kube: KubeClient, api_ns: String) -> anyhow::Result<()> {
    let secs = interval();
    if secs == 0 {
        return Ok(());
    }
    let now = Utc::now();
    {
        let mut last = LAST_RUN.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_some_and(|l| (now - l).num_seconds() + 2 < secs as i64) {
            return Ok(());
        }
        *last = Some(now);
    }
    let client = kube.client();
    let lp: ListParams = app_selector();
    let apps = Api::<Deployment>::all(client.clone()).list(&lp).await?;
    let cfg = config(&api_ns);
    for d in apps.items.iter().filter(|d| {
        d.metadata
            .annotations
            .as_ref()
            .is_some_and(|a| a.contains_key(EXPIRES_ANNOTATION))
    }) {
        let (Some(ns), Some(name)) = (&d.metadata.namespace, &d.metadata.name) else {
            continue;
        };
        if let Some(r) = reap_app(&client, ns, name, &cfg).await {
            announce(&client, &api_ns, &r).await;
        }
    }
    Ok(())
}

/// Audit the outcome and tell the notification channels.
async fn announce(client: &kube::Client, api_ns: &str, r: &Reaped) {
    use crate::notifications::{channels, worker};
    let why = match (&r.result, r.action) {
        (Err(e), _) => e.clone(),
        (Ok(()), LeaseAction::Delete) => format!(
            "expired {}; removed, any data volume kept",
            r.expired_at.to_rfc3339()
        ),
        (Ok(()), LeaseAction::Stop) => format!(
            "expired {}; removing is not enabled (VEYRON_LEASE_ALLOW_DELETE), so it was scaled to 0",
            r.expired_at.to_rfc3339()
        ),
    };
    let ok = r.result.is_ok();
    let outcome = if ok { "success" } else { "failure" };
    let action = format!("app.expiry-{}", r.action.word());
    let ev = crate::soc::SecurityEvent::new(
        "audit",
        "low",
        "veyron",
        format!("{action} {outcome}: {}/{}: {why}", r.namespace, r.name),
    )
    .with_actor("app-expiry".to_string())
    .with_action(action)
    .with_outcome(outcome.to_string());
    crate::soc::store::append_events(client, api_ns, vec![ev]).await;

    let ev = channels::Event {
        id: format!(
            "app-expiry/{}/{}/{}",
            r.namespace,
            r.name,
            r.expired_at.timestamp()
        ),
        name: match (ok, r.action) {
            (false, _) => "App expired: could not act on it",
            (true, LeaseAction::Stop) => "App expired: stopped",
            (true, LeaseAction::Delete) => "App expired: removed",
        }
        .into(),
        severity: if ok { "warning" } else { "critical" }.into(),
        message: format!("{}/{}: {why}", r.namespace, r.name),
        object_kind: "Deployment".into(),
        object_name: r.name.clone(),
        namespace: r.namespace.clone(),
        source: "veyron-app-expiry".into(),
        fired_at: Utc::now().to_rfc3339(),
    };
    let records = worker::recipients(client, api_ns).await;
    worker::dispatch(
        client,
        api_ns,
        &records,
        &worker::Transition::Triggered(ev),
        channels::NetPolicy::from_env(),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};
    use kube::client::Body;
    use std::sync::{Arc, Mutex};

    const PAST: &str = "2020-01-01T00:00:00Z";

    fn cfg(allow: bool) -> Config {
        with_platform_namespaces(Config::from_values(
            None,
            allow.then_some("true"),
            "veyron-system",
        ))
    }

    fn labels() -> Value {
        json!({LABEL_KIND: KIND_APP, LABEL_MANAGED_BY: "veyron"})
    }

    fn deployment(ns: &str, expires: Option<&str>, labels: Value, replicas: i32) -> Value {
        json!({"apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": {"name": "web", "namespace": ns, "uid": "u1", "resourceVersion": "7",
                "labels": labels,
                "annotations": expires.map(|e| json!({EXPIRES_ANNOTATION: e})).unwrap_or(json!({}))},
            "spec": {"replicas": replicas, "selector": {}, "template": {}}})
    }

    fn typed(v: Value) -> Deployment {
        serde_json::from_value(v).unwrap()
    }

    type Calls = Arc<Mutex<Vec<(String, String, String)>>>;

    /// A fake API server. Deployment reads are served from `reads` in turn (the last one repeats).
    fn fake(reads: Vec<Value>, service_labels: Value) -> (kube::Client, Calls) {
        fake_with_conflicts(reads, service_labels, 0)
    }

    /// `conflicts`: how many writes to the Deployment after the claim are answered 409.
    fn fake_with_conflicts(
        reads: Vec<Value>,
        service_labels: Value,
        conflicts: usize,
    ) -> (kube::Client, Calls) {
        let calls: Calls = Default::default();
        let (seen, reads, n) = (calls.clone(), Arc::new(reads), Arc::new(Mutex::new(0usize)));
        let service = tower::service_fn(move |req: http::Request<Body>| {
            let (seen, reads, n, service_labels) = (
                seen.clone(),
                reads.clone(),
                n.clone(),
                service_labels.clone(),
            );
            async move {
                let (method, path) = (req.method().to_string(), req.uri().path().to_string());
                let bytes = req.into_body().collect_bytes().await.unwrap();
                seen.lock().unwrap().push((
                    method.clone(),
                    path.clone(),
                    String::from_utf8_lossy(&bytes).into_owned(),
                ));
                let writes = seen
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|c| c.0 != "GET" && c.1.contains("/deployments/"))
                    .count();
                if method != "GET"
                    && path.contains("/deployments/")
                    && writes > 1
                    && writes <= 1 + conflicts
                {
                    let status = json!({"kind": "Status", "apiVersion": "v1", "status": "Failure",
                        "message": "modified", "reason": "Conflict", "code": 409});
                    let mut r =
                        http::Response::new(Body::from(serde_json::to_vec(&status).unwrap()));
                    *r.status_mut() = http::StatusCode::CONFLICT;
                    return Ok::<_, std::convert::Infallible>(r);
                }
                let body = if path.contains("/deployments/") {
                    let mut n = n.lock().unwrap();
                    let v = reads[(*n).min(reads.len() - 1)].clone();
                    if method == "GET" {
                        *n += 1;
                    }
                    v
                } else {
                    let kind = if path.contains("/services/") {
                        "Service"
                    } else {
                        "Secret"
                    };
                    json!({"apiVersion": "v1", "kind": kind,
                        "metadata": {"name": "web", "uid": "c1", "labels": service_labels}})
                };
                Ok::<_, std::convert::Infallible>(http::Response::new(Body::from(
                    serde_json::to_vec(&body).unwrap(),
                )))
            }
        });
        (kube::Client::new(service, "default"), calls)
    }

    fn deleted(calls: &Calls) -> Vec<String> {
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 == "DELETE")
            .map(|c| c.1.rsplit('/').nth(1).unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn an_expired_app_is_removed_only_when_the_operator_allows_it() {
        let d = deployment("shop", Some(PAST), labels(), 2);
        let (client, calls) = fake(vec![d.clone()], labels());
        let r = reap_app(&client, "shop", "web", &cfg(true)).await.unwrap();
        assert_eq!((r.action, r.result), (LeaseAction::Delete, Ok(())));
        assert_eq!(deleted(&calls), ["deployments", "services", "secrets"]);
        let body = calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.0 == "DELETE")
            .unwrap()
            .2
            .clone();
        assert!(body.contains("\"uid\":\"u1\"") && body.contains("\"resourceVersion\":\"7\""));

        // Default settings: scaled to 0, nothing deleted.
        let (client, calls) = fake(vec![d], labels());
        let r = reap_app(&client, "shop", "web", &cfg(false)).await.unwrap();
        assert!(r.downgraded);
        assert_eq!(r.action, LeaseAction::Stop);
        assert!(deleted(&calls).is_empty());
        let last = calls.lock().unwrap().last().unwrap().clone();
        assert_eq!(last.0, "PATCH");
        assert!(last.2.contains("\"replicas\":0"));
    }

    #[tokio::test]
    async fn an_extension_or_keep_forever_made_meanwhile_wins() {
        let due = deployment("shop", Some(PAST), labels(), 1);
        let later = rfc3339(Utc::now() + Duration::hours(2));
        for changed in [
            deployment("shop", Some(&later), labels(), 1),
            deployment("shop", None, labels(), 1),
        ] {
            let (client, calls) = fake(vec![due.clone(), changed], labels());
            assert!(reap_app(&client, "shop", "web", &cfg(true)).await.is_none());
            assert!(deleted(&calls).is_empty());
        }
    }

    #[tokio::test]
    async fn a_conflict_from_a_status_update_is_retried_on_a_fresh_read() {
        let d = deployment("shop", Some(PAST), labels(), 1);
        for allow in [false, true] {
            let (client, calls) = fake_with_conflicts(vec![d.clone()], labels(), 1);
            let r = reap_app(&client, "shop", "web", &cfg(allow)).await.unwrap();
            assert_eq!(r.result, Ok(()));
            let writes = calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| c.0 != "GET")
                .count();
            // claim, refused write, accepted write (then the Service and Secret)
            assert_eq!(writes, if allow { 5 } else { 3 });
        }
    }

    #[tokio::test]
    async fn what_veyron_did_not_deploy_is_never_removed() {
        let foreign = deployment("shop", Some(PAST), json!({}), 1);
        let (client, calls) = fake(vec![foreign], labels());
        assert!(reap_app(&client, "shop", "web", &cfg(true)).await.is_none());
        assert!(calls.lock().unwrap().iter().all(|c| c.0 == "GET"));

        // A Service or Secret of the same name that someone else made stays.
        let d = deployment("shop", Some(PAST), labels(), 1);
        let (client, calls) = fake(vec![d], json!({}));
        reap_app(&client, "shop", "web", &cfg(true)).await.unwrap();
        assert_eq!(deleted(&calls), ["deployments"]);
    }

    #[test]
    fn the_view_says_what_will_happen() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();
        let at = "2026-12-25T11:30:00Z";
        let d = typed(deployment("shop", Some(at), labels(), 1));
        let v = expiry_view(now, &d, &cfg(true), true).unwrap();
        assert_eq!(v["seconds_left"], 5400);
        assert_eq!(v["on_expiry"], "remove");
        assert_eq!(
            expiry_view(now, &d, &cfg(false), true).unwrap()["on_expiry"],
            "stop"
        );
        assert_eq!(
            expiry_view(now, &d, &cfg(true), false).unwrap()["on_expiry"],
            "none"
        );
        let system = typed(deployment("kairon-system", Some(at), labels(), 1));
        assert_eq!(
            expiry_view(now, &system, &cfg(true), true).unwrap()["on_expiry"],
            "none"
        );
        let none = typed(deployment("shop", None, labels(), 1));
        assert!(expiry_view(now, &none, &cfg(true), true).is_none());
    }

    #[test]
    fn extending_adds_to_the_expiry_and_never_creates_one() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();
        let d = typed(deployment(
            "shop",
            Some("2026-12-25T11:00:00Z"),
            labels(),
            1,
        ));
        assert_eq!(
            rfc3339(extended(now, &d, 2.0).unwrap()),
            "2026-12-25T13:00:00Z"
        );
        let old = typed(deployment("shop", Some(PAST), labels(), 0));
        assert_eq!(
            rfc3339(extended(now, &old, 2.0).unwrap()),
            "2026-12-25T12:00:00Z"
        );
        let none = typed(deployment("shop", None, labels(), 1));
        assert!(extended(now, &none, 2.0).is_err());
        assert!(extended(now, &d, 0.0).is_err());
    }
}
