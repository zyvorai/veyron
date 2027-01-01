// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, put},
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

#[cfg(feature = "web")]
use super::namespace_scope;

/// Alert response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertResponse {
    pub id: String,
    pub name: String,
    pub severity: String,
    pub status: String,
    pub message: String,
    pub source: String,
    pub fired_at: String,
    pub resolved_at: Option<String>,
    /// The Kubernetes object the warning is about.
    pub object_kind: String,
    pub object_name: String,
    pub namespace: String,
    /// True only while the Machine's control connection is lost.
    pub needs_power_cycle: bool,
}

/// Create alert request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAlertRequest {
    pub name: String,
    pub severity: String,
    pub metric: String,
    pub operator: String,
    pub threshold: f64,
    pub duration: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AlertQuery {
    pub namespace: Option<String>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/alerts", get(list_alerts).post(create_alert))
        .route("/alerts/:id/resolve", put(resolve_alert))
        .with_state(state)
}

/// `(namespace, name)` of every existing pod, mapped to whether it is Ready.
pub fn pod_readiness(
    pods: &[k8s_openapi::api::core::v1::Pod],
) -> std::collections::HashMap<(String, String), bool> {
    pods.iter()
        .map(|p| {
            let ready = p
                .status
                .as_ref()
                .and_then(|s| s.conditions.as_ref())
                .is_some_and(|c| c.iter().any(|c| c.type_ == "Ready" && c.status == "True"));
            (
                (
                    p.metadata.namespace.clone().unwrap_or_default(),
                    p.metadata.name.clone().unwrap_or_default(),
                ),
                ready,
            )
        })
        .collect()
}

/// A Warning event about a Pod counts only while that pod still exists and is not Ready.
/// Events about other kinds are kept (their existence is not checked here).
pub fn is_live_warning(
    ev: &k8s_openapi::api::core::v1::Event,
    pods: &std::collections::HashMap<(String, String), bool>,
) -> bool {
    let o = &ev.involved_object;
    if o.kind.as_deref() != Some("Pod") {
        return true;
    }
    let ns = o
        .namespace
        .clone()
        .or_else(|| ev.metadata.namespace.clone())
        .unwrap_or_default();
    match pods.get(&(ns, o.name.clone().unwrap_or_default())) {
        Some(ready) => !ready,
        None => false,
    }
}

/// Kairon kinds whose current state decides whether their warnings still hold.
const KAIRON_KINDS: [&str; 3] = ["Machine", "MachineSet", "MachineSnapshotSchedule"];

/// The object a warning is about, as it is now.
#[derive(Debug, Clone, Default)]
pub struct Subject {
    pub uid: String,
    pub status: serde_json::Value,
    /// For a Machine without the condition: what its message says.
    pub control_lost: bool,
}

/// `(kind, namespace, name)` to the live object, plus the kinds that could be listed.
#[derive(Debug, Default)]
pub struct Subjects {
    pub objects: std::collections::HashMap<(String, String, String), Subject>,
    pub listed: std::collections::HashSet<String>,
}

fn subject_key(ev: &k8s_openapi::api::core::v1::Event) -> (String, String, String) {
    let o = &ev.involved_object;
    (
        o.kind.clone().unwrap_or_default(),
        o.namespace
            .clone()
            .or_else(|| ev.metadata.namespace.clone())
            .unwrap_or_default(),
        o.name.clone().unwrap_or_default(),
    )
}

/// A warning about a deleted object (or an earlier one of the same name) is not an alert.
pub fn about_a_gone_object(ev: &k8s_openapi::api::core::v1::Event, subjects: &Subjects) -> bool {
    let key = subject_key(ev);
    if !subjects.listed.contains(&key.0) {
        return false;
    }
    match subjects.objects.get(&key) {
        Some(s) => ev
            .involved_object
            .uid
            .as_ref()
            .is_some_and(|u| !u.is_empty() && u != &s.uid),
        None => true,
    }
}

fn condition<'a>(status: &'a serde_json::Value, type_: &str) -> Option<&'a serde_json::Value> {
    status["conditions"]
        .as_array()?
        .iter()
        .find(|c| c["type"] == type_)
}

/// Whether what a Kairon warning reported is still the case. Only warnings backed by a condition
/// (or the phase) can be cleared; without that evidence the warning stands.
pub fn still_true(reason: &str, subject: &Subject) -> bool {
    let status = &subject.status;
    let holds = |type_: &str, value: &str, why: Option<&str>| {
        condition(status, type_)
            .is_none_or(|c| c["status"] == value && why.is_none_or(|r| c["reason"] == r))
    };
    match reason {
        "ControlSocketMissing" | "RuntimeError" => {
            holds("RuntimeControllable", "False", Some(reason))
        }
        "RuntimeConfigFailed" => holds("RuntimeConfigReady", "False", None),
        "QuotaBlocked" => holds("Scheduled", "False", Some("QuotaBlocked")),
        "ScaleDownBlocked" => holds("ScaleDownBlocked", "True", None),
        "NoSnapshottableVolumes" => holds("MachinesSkipped", "True", None),
        "PhaseFailed" => status["phase"].as_str().is_none_or(|p| p == "Failed"),
        _ => true,
    }
}

/// Whether the Machine behind this warning needs a power cycle right now.
pub fn needs_power_cycle(reason: &str, subject: &Subject) -> bool {
    reason == "ControlSocketMissing"
        && match condition(&subject.status, "RuntimeControllable") {
            Some(c) => c["status"] == "False" && c["reason"] == reason,
            None => subject.control_lost,
        }
}

/// One alert per Machine whose egress policy has stayed in Learn or Open mode past its limit. The
/// time it fired is when it became overdue, so the alert is stable and is announced once.
#[cfg(feature = "web")]
pub fn stale_egress_alerts(
    machines: &[crate::kairon::Machine],
    scope: &str,
    now: chrono::DateTime<chrono::Utc>,
    limits: (u64, u64),
) -> Vec<AlertResponse> {
    use crate::kairon::egress::{ANN_CHANGED_AT, stale_egress, stale_message};
    machines
        .iter()
        .filter_map(|m| {
            let ns = m.metadata.namespace.clone().unwrap_or_default();
            let name = m.metadata.name.clone()?;
            if scope != "all" && ns != scope {
                return None;
            }
            let policy = m.spec.network.as_ref()?.egress.as_ref()?;
            let changed = m
                .metadata
                .annotations
                .as_ref()
                .and_then(|a| a.get(ANN_CHANGED_AT))
                .map(String::as_str);
            let created = m.metadata.creation_timestamp.as_ref().map(|t| t.0);
            let stale = stale_egress(policy.mode, changed, created, now, limits)?;
            let mode = format!("{:?}", stale.mode).to_lowercase();
            Some(AlertResponse {
                id: format!("egress-stale/{ns}/{name}/{mode}"),
                name: "EgressPolicyStale".to_string(),
                severity: "warning".to_string(),
                status: "firing".to_string(),
                message: stale_message(&name, &stale),
                source: "veyron".to_string(),
                fired_at: stale.stale_at.to_rfc3339(),
                resolved_at: None,
                object_kind: "Machine".to_string(),
                object_name: name,
                namespace: ns,
                needs_power_cycle: false,
            })
        })
        .collect()
}

#[cfg(feature = "web")]
async fn list_subjects<K>(client: kube::Client, kind: &str, out: &mut Subjects)
where
    K: kube::Resource<DynamicType = ()> + Clone + std::fmt::Debug + Serialize,
    K: serde::de::DeserializeOwned,
{
    let Ok(list) = kube::api::Api::<K>::all(client)
        .list(&kube::api::ListParams::default())
        .await
    else {
        return;
    };
    out.listed.insert(kind.to_string());
    for item in list.items {
        let value = serde_json::to_value(&item).unwrap_or_default();
        let meta = item.meta();
        out.objects.insert(
            (
                kind.to_string(),
                meta.namespace.clone().unwrap_or_default(),
                meta.name.clone().unwrap_or_default(),
            ),
            Subject {
                uid: meta.uid.clone().unwrap_or_default(),
                status: value["status"].clone(),
                control_lost: serde_json::from_value::<crate::kairon::Machine>(value.clone())
                    .is_ok_and(|m| kind == "Machine" && m.control_lost()),
            },
        );
    }
}

const RESOLVED_LABEL: &str = "veyron.io/type=alert-resolved";

/// A resolved alert stays hidden until its event fires again after the resolve.
pub fn still_resolved(resolved_at: Option<&String>, fired_at: &str) -> bool {
    let parse = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
    match resolved_at.and_then(|r| parse(r)) {
        Some(resolved) => parse(fired_at).is_none_or(|fired| fired <= resolved),
        None => false,
    }
}

/// Event UIDs only: the id becomes part of a ConfigMap name.
pub fn valid_alert_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// List alerts derived from Warning events in the namespace.
#[cfg(feature = "web")]
async fn list_alerts(
    State(state): State<SharedState>,
    Query(query): Query<AlertQuery>,
) -> Json<Vec<AlertResponse>> {
    let (kube_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let scope = namespace_scope::resolve_opt(query.namespace.clone(), &default_ns);
    Json(collect_alerts(&kube_client, &default_ns, &scope).await)
}

/// The alerts `GET /alerts` returns: live Warning events, minus resolved ones. Shared with the
/// notification worker and `veyron alerts-active`. `scope` is a namespace or `all`;
/// `default_ns` is where resolved markers are kept.
pub async fn collect_alerts(
    kube_client: &crate::kube::KubeClient,
    default_ns: &str,
    scope: &str,
) -> Vec<AlertResponse> {
    let default_ns = default_ns.to_string();
    let scope = scope.to_string();
    let events = kube_client.list_events_for_scope(&scope).await;
    // Events linger about an hour after their pod is gone; only count the ones still true. When
    // pods cannot be listed, keep every event rather than hide real alerts.
    let pods = kube_client
        .list_all_pods()
        .await
        .ok()
        .map(|p| pod_readiness(&p));

    // The same for Kairon objects: a deleted one cannot still be failing, and one that has
    // recovered is resolved. A kind is only looked up when some warning is about it.
    let mut subjects = Subjects::default();
    let about = |kind: &str| {
        events.iter().any(|e| {
            e.type_.as_deref() == Some("Warning") && e.involved_object.kind.as_deref() == Some(kind)
        })
    };
    for kind in KAIRON_KINDS.into_iter().filter(|k| about(k)) {
        let client = kube_client.client();
        match kind {
            "Machine" => list_subjects::<crate::kairon::Machine>(client, kind, &mut subjects).await,
            "MachineSet" => {
                list_subjects::<crate::kairon::MachineSet>(client, kind, &mut subjects).await
            }
            _ => {
                list_subjects::<crate::kairon::MachineSnapshotSchedule>(client, kind, &mut subjects)
                    .await
            }
        }
    }

    // Alerts someone resolved. If they cannot be read, show everything.
    let resolved: std::collections::HashMap<String, String> = {
        use k8s_openapi::api::core::v1::ConfigMap;
        let api: kube::api::Api<ConfigMap> =
            kube::api::Api::namespaced(kube_client.client(), &default_ns);
        api.list(&kube::api::ListParams::default().labels(RESOLVED_LABEL))
            .await
            .map(|l| {
                l.items
                    .into_iter()
                    .filter_map(|cm| {
                        let d = cm.data?;
                        Some((d.get("alert_id")?.clone(), d.get("resolved_at")?.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut results: Vec<AlertResponse> = events
        .iter()
        .filter(|e| e.type_.as_deref() == Some("Warning"))
        .filter(|e| pods.as_ref().is_none_or(|p| is_live_warning(e, p)))
        .filter(|e| !about_a_gone_object(e, &subjects))
        .map(|event| {
            let meta = &event.metadata;
            let reason = event.reason.clone().unwrap_or_default();
            let key = subject_key(event);
            let subject = subjects.objects.get(&key);
            let standing = subject.is_none_or(|s| still_true(&reason, s));
            let (object_kind, namespace, object_name) = key;
            AlertResponse {
                object_kind,
                object_name,
                namespace,
                needs_power_cycle: subject.is_some_and(|s| needs_power_cycle(&reason, s)),
                id: meta.uid.clone().unwrap_or_default(),
                name: reason,
                severity: "warning".to_string(),
                status: if standing { "firing" } else { "resolved" }.to_string(),
                message: event.message.clone().unwrap_or_default(),
                source: [
                    event.reporting_component.clone(),
                    event.source.as_ref().and_then(|s| s.component.clone()),
                ]
                .into_iter()
                .flatten()
                .find(|s| !s.is_empty())
                .unwrap_or_else(|| "kubernetes".to_string()),
                fired_at: event
                    .last_timestamp
                    .as_ref()
                    .or(meta.creation_timestamp.as_ref())
                    .map(|t| t.0.to_rfc3339())
                    .unwrap_or_default(),
                resolved_at: None,
            }
        })
        .collect();
    // Policies left in Learn or Open mode. A failed read adds nothing rather than failing the page.
    let limits = crate::kairon::egress::stale_limits(&|k| std::env::var(k).ok());
    if limits.0 > 0 || limits.1 > 0 {
        match kube::api::Api::<crate::kairon::Machine>::all(kube_client.client())
            .list(&kube::api::ListParams::default())
            .await
        {
            Ok(list) => results.extend(stale_egress_alerts(
                &list.items,
                &scope,
                chrono::Utc::now(),
                limits,
            )),
            Err(e) => log::debug!("alerts: could not list Machines for stale egress: {e}"),
        }
    }
    results.retain(|a| !still_resolved(resolved.get(&a.id), &a.fired_at));

    results
}

#[cfg(feature = "web")]
async fn create_alert(
    State(state): State<SharedState>,
    Json(req): Json<CreateAlertRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    use k8s_openapi::api::core::v1::ConfigMap;

    let (raw_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    };
    let api: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(raw_client, &default_ns);

    let cm_name = format!("veyron-alert-{}", req.name.to_lowercase().replace(' ', "-"));
    let mut data = std::collections::BTreeMap::new();
    data.insert("name".to_string(), req.name.clone());
    data.insert("severity".to_string(), req.severity.clone());
    data.insert("metric".to_string(), req.metric.clone());
    data.insert("operator".to_string(), req.operator.clone());
    data.insert("threshold".to_string(), req.threshold.to_string());
    if let Some(ref dur) = req.duration {
        data.insert("duration".to_string(), dur.clone());
    }
    data.insert("status".to_string(), "active".to_string());
    data.insert("created_at".to_string(), chrono::Utc::now().to_rfc3339());

    let cm = ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(cm_name),
            namespace: Some(default_ns.clone()),
            labels: Some(
                [("veyron.io/type".to_string(), "alert-rule".to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };

    match api.create(&kube::api::PostParams::default(), &cm).await {
        Ok(_) => (
            StatusCode::CREATED,
            Json(serde_json::json!({
                "status": "created",
                "name": req.name,
                "severity": req.severity,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "CREATE_FAILED",
                "message": format!("Failed to persist alert rule: {}", e)
            })),
        ),
    }
}

/// Whether `id` names an alert: a Warning event's UID, or an alert already resolved in `ns`.
/// Events are listed cluster-wide, or in `ns` alone when that is forbidden.
pub async fn alert_exists(client: kube::Client, ns: &str, id: &str) -> Result<bool, kube::Error> {
    use k8s_openapi::api::core::v1::{ConfigMap, Event};

    let markers: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(client.clone(), ns);
    if markers
        .get_opt(&format!("veyron-resolved-{id}"))
        .await?
        .is_some()
    {
        return Ok(true);
    }
    let lp = kube::api::ListParams::default().fields("type=Warning");
    let events = match kube::api::Api::<Event>::all(client.clone()).list(&lp).await {
        Err(kube::Error::Api(e)) if e.code == 403 => {
            kube::api::Api::<Event>::namespaced(client, ns)
                .list(&lp)
                .await?
        }
        other => other?,
    };
    Ok(events
        .items
        .iter()
        .any(|e| e.metadata.uid.as_deref() == Some(id)))
}

/// Record alert `id` as resolved in a ConfigMap in `ns`; returns the resolve time. `id` must
/// pass `valid_alert_id`. Shared by `PUT /alerts/:id/resolve` and `veyron alerts-resolve`.
pub async fn mark_resolved(
    client: kube::Client,
    ns: &str,
    id: &str,
) -> Result<String, kube::Error> {
    use k8s_openapi::api::core::v1::ConfigMap;

    let now = chrono::Utc::now().to_rfc3339();
    let cm_name = format!("veyron-resolved-{}", id);
    let mut data = std::collections::BTreeMap::new();
    data.insert("alert_id".to_string(), id.to_string());
    data.insert("resolved_at".to_string(), now.clone());
    data.insert("status".to_string(), "resolved".to_string());

    let cm = ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(cm_name),
            namespace: Some(ns.to_string()),
            labels: Some(
                [("veyron.io/type".to_string(), "alert-resolved".to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };

    let api: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(client, ns);
    match api.create(&kube::api::PostParams::default(), &cm).await {
        // Resolved before and fired again: move the resolve time forward.
        Err(kube::Error::Api(e)) if e.code == 409 => api
            .patch(
                cm.metadata.name.as_deref().unwrap_or_default(),
                &kube::api::PatchParams::default(),
                &kube::api::Patch::Merge(serde_json::json!({ "data": { "resolved_at": now } })),
            )
            .await
            .map(|_| ()),
        other => other.map(|_| ()),
    }?;
    Ok(now)
}

#[cfg(feature = "web")]
async fn resolve_alert(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    let (raw_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    };
    if !valid_alert_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "That is not an alert id." })),
        );
    }
    match alert_exists(raw_client.clone(), &default_ns, &id).await {
        Ok(true) => {}
        Ok(false) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "There is no alert with that id." })),
            );
        }
        Err(e) => {
            log::error!("could not look up alert {id}: {e}");
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": "The alert could not be looked up." })),
            );
        }
    }
    let now = match mark_resolved(raw_client, &default_ns, &id).await {
        Ok(now) => now,
        Err(e) => {
            log::error!("could not record alert {id} as resolved: {e}");
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": "The alert could not be marked resolved." })),
            );
        }
    };

    log::info!("Alert resolved: id={}", id);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "resolved",
            "id": id,
            "resolved_at": now,
        })),
    )
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    fn machine(
        ns: &str,
        name: &str,
        mode: Option<crate::kairon::egress::EgressMode>,
        changed: Option<&str>,
        created: &str,
    ) -> crate::kairon::Machine {
        let mut m = crate::kairon::Machine::new(name, crate::kairon::MachineSpec::default());
        m.metadata.namespace = Some(ns.to_string());
        m.metadata.creation_timestamp = Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(
            chrono::DateTime::parse_from_rfc3339(created)
                .unwrap()
                .with_timezone(&chrono::Utc),
        ));
        if let Some(c) = changed {
            m.metadata.annotations = Some(
                [(
                    crate::kairon::egress::ANN_CHANGED_AT.to_string(),
                    c.to_string(),
                )]
                .into(),
            );
        }
        if let Some(mode) = mode {
            m.spec.network.get_or_insert_with(Default::default).egress =
                Some(crate::kairon::egress::EgressPolicy {
                    mode,
                    rules: vec![],
                });
        }
        m
    }

    #[test]
    fn forgotten_learn_and_open_policies_become_stable_warnings() {
        use crate::kairon::egress::EgressMode::*;
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-24T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let old = "2026-12-01T00:00:00Z";
        let ms = vec![
            machine("a", "learning", Some(Audit), Some(old), old),
            machine("a", "wide-open", Some(Open), Some(old), old),
            machine("a", "locked", Some(Allowlist), Some(old), old),
            machine(
                "a",
                "fresh-learn",
                Some(Audit),
                Some("2026-12-23T00:00:00Z"),
                old,
            ),
            machine("a", "no-policy", None, None, old),
            machine("b", "other-ns", Some(Open), Some(old), old),
        ];
        let al = stale_egress_alerts(&ms, "all", now, (7, 14));
        let ids: Vec<&str> = al.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "egress-stale/a/learning/audit",
                "egress-stale/a/wide-open/open",
                "egress-stale/b/other-ns/open"
            ]
        );
        let a = &al[0];
        assert_eq!(
            (
                a.severity.as_str(),
                a.status.as_str(),
                a.object_kind.as_str()
            ),
            ("warning", "firing", "Machine")
        );
        assert_eq!(
            a.fired_at, "2026-12-08T00:00:00+00:00",
            "fires when it became overdue, not now"
        );
        assert!(
            a.message.contains("learning") && a.message.contains("Learn mode"),
            "{}",
            a.message
        );
        // The same input later gives the same id and fired_at, so the notifier does not repeat it.
        let later = stale_egress_alerts(&ms, "all", now + chrono::Duration::days(5), (7, 14));
        assert_eq!(
            (&later[0].id, &later[0].fired_at),
            (&al[0].id, &al[0].fired_at)
        );
    }

    #[test]
    fn stale_egress_alerts_respect_the_scope_and_the_off_switch() {
        use crate::kairon::egress::EgressMode::*;
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-24T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let old = "2026-12-01T00:00:00Z";
        let ms = vec![
            machine("a", "x", Some(Open), Some(old), old),
            machine("b", "y", Some(Open), Some(old), old),
        ];
        let in_a = stale_egress_alerts(&ms, "a", now, (7, 14));
        assert_eq!(in_a.len(), 1);
        assert_eq!(in_a[0].namespace, "a");
        assert!(stale_egress_alerts(&ms, "all", now, (0, 0)).is_empty());
        // Learn off, Open on.
        assert_eq!(stale_egress_alerts(&ms, "all", now, (0, 14)).len(), 2);
    }

    #[test]
    fn a_machine_never_stamped_is_dated_from_its_creation_and_says_so() {
        use crate::kairon::egress::EgressMode::*;
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-24T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let ms = vec![machine(
            "a",
            "legacy",
            Some(Open),
            None,
            "2026-11-01T00:00:00Z",
        )];
        let al = stale_egress_alerts(&ms, "all", now, (7, 14));
        assert_eq!(al.len(), 1);
        assert!(
            al[0].message.contains("since it was created"),
            "{}",
            al[0].message
        );
    }

    #[test]
    fn resolved_until_it_fires_again() {
        let at = "2026-12-08T10:00:00Z".to_string();
        assert!(still_resolved(Some(&at), "2026-12-08T09:59:00+00:00"));
        assert!(!still_resolved(Some(&at), "2026-12-08T10:05:00+00:00"));
        assert!(!still_resolved(None, "2026-12-08T09:00:00Z"));
        assert!(still_resolved(Some(&at), ""));
    }

    #[test]
    fn events_about_deleted_objects_are_not_alerts() {
        let ev = |name: &str, uid: &str| -> k8s_openapi::api::core::v1::Event {
            serde_json::from_value(serde_json::json!({
                "metadata": {"namespace": "default"},
                "involvedObject": {"kind": "Machine", "name": name, "uid": uid}
            }))
            .unwrap()
        };
        let mut live = Subjects::default();
        assert!(!about_a_gone_object(&ev("gone", "u1"), &live), "not listed");
        live.listed.insert("Machine".into());
        live.objects.insert(
            ("Machine".into(), "default".into(), "web".into()),
            Subject {
                uid: "u1".into(),
                ..Default::default()
            },
        );
        assert!(!about_a_gone_object(&ev("web", "u1"), &live));
        assert!(about_a_gone_object(&ev("web", "u0"), &live));
        assert!(about_a_gone_object(&ev("gone", "u1"), &live));
    }

    #[test]
    fn a_recovered_object_resolves_its_warning() {
        let with = |status: &str, reason: &str| Subject {
            status: serde_json::json!({"conditions": [
                {"type": "RuntimeControllable", "status": status, "reason": reason}
            ]}),
            control_lost: true,
            ..Default::default()
        };
        let broken = with("False", "ControlSocketMissing");
        let fixed = with("True", "Controllable");
        assert!(still_true("ControlSocketMissing", &broken));
        assert!(needs_power_cycle("ControlSocketMissing", &broken));
        assert!(!still_true("ControlSocketMissing", &fixed));
        assert!(!needs_power_cycle("ControlSocketMissing", &fixed));
        // No condition to judge by: the warning stands.
        assert!(still_true("RuntimeConfigFailed", &fixed));
        assert!(still_true("SomethingElse", &fixed));
    }

    #[test]
    fn alert_ids_are_uids() {
        assert!(valid_alert_id("3f2a91bc-0000-4000-8000-abcdefabcdef"));
        assert!(!valid_alert_id("../x"));
        assert!(!valid_alert_id(""));
    }
}

#[cfg(test)]
mod live_warning_tests {
    use super::*;
    use k8s_openapi::api::core::v1::{Event, ObjectReference, Pod, PodCondition, PodStatus};

    fn ev(kind: &str, name: &str) -> Event {
        Event {
            involved_object: ObjectReference {
                kind: Some(kind.into()),
                name: Some(name.into()),
                namespace: Some("ns".into()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn pod(name: &str, ready: bool) -> Pod {
        Pod {
            metadata: kube::api::ObjectMeta {
                name: Some(name.into()),
                namespace: Some("ns".into()),
                ..Default::default()
            },
            status: Some(PodStatus {
                conditions: Some(vec![PodCondition {
                    type_: "Ready".into(),
                    status: if ready { "True" } else { "False" }.into(),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn pod_warnings_need_a_live_unready_pod() {
        let pods = pod_readiness(&[pod("sick", false), pod("fine", true)]);
        assert!(is_live_warning(&ev("Pod", "sick"), &pods));
        assert!(!is_live_warning(&ev("Pod", "fine"), &pods), "healthy now");
        assert!(!is_live_warning(&ev("Pod", "gone"), &pods), "deleted pod");
        assert!(is_live_warning(&ev("Node", "n1"), &pods), "non-pod kept");
    }
}
