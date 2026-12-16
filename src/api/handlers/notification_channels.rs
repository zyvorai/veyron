// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Notification channels (SMTP, Slack, Teams, PagerDuty, webhook) and the stored alert rules.
//! Admin only for channels (see `min_role_for_route`). Secrets are write-only: they go into a
//! Kubernetes Secret and are never returned.

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;
use crate::notifications::channel_store::{self, StoreError};
use crate::notifications::channels::{self, ChannelInput, Event, EventKind, NetPolicy};

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route(
            "/notification-channels",
            get(list_channels).post(create_channel),
        )
        .route(
            "/notification-channels/:name",
            axum::routing::put(update_channel).delete(delete_channel),
        )
        .route("/notification-channels/:name/test", post(test_channel))
        .route("/alert-rules", get(list_rules))
        .route("/alert-rules/:name", axum::routing::delete(delete_rule))
        .with_state(state)
}

fn status_of(e: &StoreError) -> StatusCode {
    match e {
        StoreError::NotFound(_) => StatusCode::NOT_FOUND,
        StoreError::Conflict(_) => StatusCode::CONFLICT,
        StoreError::Other(_) => StatusCode::BAD_GATEWAY,
    }
}

fn err(
    code: StatusCode,
    tag: &str,
    message: impl Into<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    (
        code,
        Json(serde_json::json!({ "error": tag, "message": message.into() })),
    )
}

#[cfg(feature = "web")]
async fn ctx(state: &SharedState) -> (kube::Client, String) {
    let s = state.read().await;
    (s.kube_client.client(), s.namespace.clone())
}

#[cfg(feature = "web")]
async fn list_channels(
    State(state): State<SharedState>,
) -> Result<Json<Vec<channels::ChannelView>>, (StatusCode, Json<serde_json::Value>)> {
    let (client, ns) = ctx(&state).await;
    let recs = channel_store::list(client, &ns)
        .await
        .map_err(|e| err(status_of(&e), "CHANNEL_LIST_FAILED", e.to_string()))?;
    Ok(Json(recs.iter().map(|r| r.view()).collect()))
}

#[cfg(feature = "web")]
async fn create_channel(
    State(state): State<SharedState>,
    Json(input): Json<ChannelInput>,
) -> Result<(StatusCode, Json<channels::ChannelView>), (StatusCode, Json<serde_json::Value>)> {
    let (client, ns) = ctx(&state).await;
    let policy = NetPolicy::from_env();
    let rec = input
        .into_record(policy, &chrono::Utc::now().to_rfc3339())
        .map_err(|e| err(StatusCode::BAD_REQUEST, "INVALID_CHANNEL", e.to_string()))?;
    channels::check_target(&rec, policy)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, "TARGET_REFUSED", e.to_string()))?;
    channel_store::create(client, &ns, &rec)
        .await
        .map_err(|e| err(status_of(&e), "CHANNEL_CREATE_FAILED", e.to_string()))?;
    Ok((StatusCode::CREATED, Json(rec.view())))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateChannel {
    pub enabled: Option<bool>,
    pub min_severity: Option<String>,
}

#[cfg(feature = "web")]
async fn update_channel(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(req): Json<UpdateChannel>,
) -> Result<Json<channels::ChannelView>, (StatusCode, Json<serde_json::Value>)> {
    let (client, ns) = ctx(&state).await;
    if let Some(s) = &req.min_severity
        && !["info", "warning", "critical"].contains(&s.as_str())
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_CHANNEL",
            "min_severity must be info, warning or critical",
        ));
    }
    channel_store::update(
        client.clone(),
        &ns,
        &name,
        req.enabled,
        req.min_severity.as_deref(),
    )
    .await
    .map_err(|e| err(status_of(&e), "CHANNEL_UPDATE_FAILED", e.to_string()))?;
    let rec = channel_store::get(client, &ns, &name)
        .await
        .map_err(|e| err(status_of(&e), "CHANNEL_UPDATE_FAILED", e.to_string()))?;
    Ok(Json(rec.view()))
}

#[cfg(feature = "web")]
async fn delete_channel(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let (client, ns) = ctx(&state).await;
    channel_store::delete(client, &ns, &name)
        .await
        .map_err(|e| err(status_of(&e), "CHANNEL_DELETE_FAILED", e.to_string()))?;
    Ok(Json(serde_json::json!({ "deleted": name })))
}

/// Result of a test send.
#[derive(Debug, Serialize)]
pub struct TestResult {
    pub channel: String,
    pub kind: String,
    #[serde(flatten)]
    pub outcome: channels::Outcome,
}

/// Send a test notification through `rec` and record the result on the channel.
pub async fn run_test(
    client: kube::Client,
    ns: &str,
    rec: &channels::Record,
    policy: NetPolicy,
) -> TestResult {
    let outcome = channels::deliver_once(rec, &Event::test(), EventKind::Test, policy).await;
    if rec.channel.config.get("origin").map(String::as_str) != Some("webhook") {
        let _ = channel_store::record_delivery(
            client,
            ns,
            &rec.channel.name,
            outcome.success,
            &outcome.detail,
        )
        .await;
    }
    TestResult {
        channel: rec.channel.name.clone(),
        kind: rec.channel.kind.clone(),
        outcome,
    }
}

#[cfg(feature = "web")]
async fn test_channel(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<TestResult>, (StatusCode, Json<serde_json::Value>)> {
    let (client, ns) = ctx(&state).await;
    let rec = channel_store::get(client.clone(), &ns, &name)
        .await
        .map_err(|e| err(status_of(&e), "CHANNEL_NOT_FOUND", e.to_string()))?;
    Ok(Json(
        run_test(client, &ns, &rec, NetPolicy::from_env()).await,
    ))
}

// ------------------------------------------------------------------ stored alert rules

/// A stored alert rule, as `POST /alerts` and `veyron alerts-create` write it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuleView {
    pub name: String,
    pub severity: String,
    pub metric: String,
    pub operator: String,
    pub threshold: String,
    pub duration: String,
    pub created_at: String,
    /// Always false today: rules are stored, nothing evaluates a metric against them.
    pub evaluated: bool,
}

pub const RULE_LABEL: &str = "veyron.io/type=alert-rule";

pub fn rule_cm_name(name: &str) -> String {
    format!("veyron-alert-{}", name.to_lowercase().replace(' ', "-"))
}

pub fn rule_from_configmap(cm: &k8s_openapi::api::core::v1::ConfigMap) -> Option<RuleView> {
    let d = cm.data.as_ref()?;
    let g = |k: &str| d.get(k).cloned().unwrap_or_default();
    Some(RuleView {
        name: g("name"),
        severity: g("severity"),
        metric: g("metric"),
        operator: g("operator"),
        threshold: g("threshold"),
        duration: g("duration"),
        created_at: g("created_at"),
        evaluated: false,
    })
}

pub async fn list_rule_views(client: kube::Client, ns: &str) -> Result<Vec<RuleView>, StoreError> {
    use k8s_openapi::api::core::v1::ConfigMap;
    let api: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(client, ns);
    let list = api
        .list(&kube::api::ListParams::default().labels(RULE_LABEL))
        .await
        .map_err(|e| StoreError::Other(format!("could not list alert rules: {e}")))?;
    let mut rules: Vec<RuleView> = list.items.iter().filter_map(rule_from_configmap).collect();
    rules.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rules)
}

/// Check and store a rule. Duplicate names are a conflict.
#[allow(clippy::too_many_arguments)]
pub async fn create_rule(
    client: kube::Client,
    ns: &str,
    name: &str,
    severity: &str,
    metric: &str,
    operator: &str,
    threshold: f64,
    duration_minutes: i64,
) -> Result<RuleView, StoreError> {
    use k8s_openapi::api::core::v1::ConfigMap;
    let bad = |m: &str| StoreError::Other(m.to_string());
    if name.trim().is_empty() || name.len() > 100 {
        return Err(bad("the rule name must be 1-100 characters"));
    }
    if !["info", "warning", "critical"].contains(&severity) {
        return Err(bad("severity must be info, warning or critical"));
    }
    if metric.trim().is_empty() {
        return Err(bad("metric must not be empty"));
    }
    if !["gt", "lt", "eq", "gte", "lte"].contains(&operator) {
        return Err(bad("operator must be gt, lt, eq, gte or lte"));
    }
    if !threshold.is_finite() {
        return Err(bad("threshold must be a finite number"));
    }
    if duration_minutes < 1 {
        return Err(bad("duration must be at least 1 minute"));
    }
    let cm_name = rule_cm_name(name);
    let valid_k8s = cm_name.len() <= 240
        && cm_name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        && !cm_name.ends_with('-');
    if !valid_k8s {
        return Err(bad(
            "the rule name may use letters, digits, spaces, '-' and '.' only",
        ));
    }
    let mut data = std::collections::BTreeMap::new();
    data.insert("name".to_string(), name.to_string());
    data.insert("severity".to_string(), severity.to_string());
    data.insert("metric".to_string(), metric.to_string());
    data.insert("operator".to_string(), operator.to_string());
    data.insert("threshold".to_string(), threshold.to_string());
    data.insert("duration".to_string(), format!("{duration_minutes}m"));
    data.insert("status".to_string(), "active".to_string());
    data.insert("created_at".to_string(), chrono::Utc::now().to_rfc3339());
    let cm = ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(cm_name),
            namespace: Some(ns.to_string()),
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
    let api: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(client, ns);
    match api.create(&kube::api::PostParams::default(), &cm).await {
        Ok(created) => rule_from_configmap(&created)
            .ok_or_else(|| StoreError::Other("the rule was stored without data".into())),
        Err(kube::Error::Api(a)) if a.code == 409 => Err(StoreError::Conflict(format!(
            "an alert rule named '{name}' already exists"
        ))),
        Err(e) => Err(StoreError::Other(format!("could not store the rule: {e}"))),
    }
}

pub async fn delete_rule_by_name(
    client: kube::Client,
    ns: &str,
    name: &str,
) -> Result<(), StoreError> {
    use k8s_openapi::api::core::v1::ConfigMap;
    let api: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(client, ns);
    match api
        .delete(&rule_cm_name(name), &kube::api::DeleteParams::default())
        .await
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(a)) if a.code == 404 => Err(StoreError::NotFound(format!(
            "no alert rule named '{name}'"
        ))),
        Err(e) => Err(StoreError::Other(format!("could not delete the rule: {e}"))),
    }
}

#[cfg(feature = "web")]
async fn list_rules(
    State(state): State<SharedState>,
) -> Result<Json<Vec<RuleView>>, (StatusCode, Json<serde_json::Value>)> {
    let (client, ns) = ctx(&state).await;
    list_rule_views(client, &ns)
        .await
        .map(Json)
        .map_err(|e| err(status_of(&e), "RULE_LIST_FAILED", e.to_string()))
}

#[cfg(feature = "web")]
async fn delete_rule(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let (client, ns) = ctx(&state).await;
    delete_rule_by_name(client, &ns, &name)
        .await
        .map_err(|e| err(status_of(&e), "RULE_DELETE_FAILED", e.to_string()))?;
    Ok(Json(serde_json::json!({ "deleted": name })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_names_map_to_object_names_like_post_alerts() {
        assert_eq!(rule_cm_name("High CPU"), "veyron-alert-high-cpu");
    }

    #[test]
    fn a_rule_reads_back_as_stored_and_not_evaluated() {
        let cm = k8s_openapi::api::core::v1::ConfigMap {
            data: Some(
                [
                    ("name", "high-cpu"),
                    ("severity", "warning"),
                    ("metric", "cpu"),
                    ("operator", "gt"),
                    ("threshold", "90"),
                    ("duration", "5m"),
                ]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ),
            ..Default::default()
        };
        let r = rule_from_configmap(&cm).unwrap();
        assert_eq!(r.metric, "cpu");
        assert!(!r.evaluated);
    }

    #[test]
    fn only_not_found_maps_to_404() {
        assert_eq!(
            status_of(&StoreError::NotFound("x".into())),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            status_of(&StoreError::Conflict("x".into())),
            StatusCode::CONFLICT
        );
    }
}
