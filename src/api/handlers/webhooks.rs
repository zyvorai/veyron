// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{delete, get},
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

/// Webhook response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookResponse {
    pub id: String,
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub active: bool,
    pub secret_configured: bool,
    pub last_triggered: Option<String>,
    pub failure_count: u32,
    pub created_at: String,
}

/// Create webhook request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWebhookRequest {
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub secret: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WebhookQuery {
    pub namespace: Option<String>,
}

/// Event names a webhook may subscribe to: every known event, `*`, or a group wildcard such as
/// `vm.*`. Anything else is rejected, so a typo cannot register a webhook that never fires.
pub fn validate_events(events: &[String]) -> anyhow::Result<Vec<String>> {
    let known = crate::api::webhooks::WebhookEvent::known_names();
    let mut out: Vec<String> = Vec::new();
    for raw in events {
        let e = raw.trim();
        if e.is_empty() {
            continue;
        }
        let ok = e == "*"
            || known.iter().any(|k| k == e)
            || e.strip_suffix(".*")
                .is_some_and(|g| known.iter().any(|k| k.starts_with(&format!("{g}."))));
        if !ok {
            anyhow::bail!(
                "unknown webhook event '{e}'. Valid events: {}, or `*` / `<group>.*` (e.g. vm.*)",
                known.join(", ")
            );
        }
        if !out.iter().any(|x| x == e) {
            out.push(e.to_string());
        }
    }
    if out.is_empty() {
        anyhow::bail!(
            "no events given. Valid events: {}, or `*` / `<group>.*`",
            known.join(", ")
        );
    }
    Ok(out)
}

/// ConfigMap name for a webhook. Names are lower-cased with spaces turned into dashes, and the
/// result has to be a valid Kubernetes name.
pub fn webhook_cm_name(name: &str) -> anyhow::Result<String> {
    let cm = format!("webhook-{}", name.trim().to_lowercase().replace(' ', "-"));
    let valid = cm.len() <= 240
        && cm.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        });
    if name.trim().is_empty() || !valid {
        anyhow::bail!(
            "invalid webhook name '{name}': use letters, digits, '-' and '.' (it becomes the object name {cm})"
        );
    }
    Ok(cm)
}

/// The ConfigMap (and, with a secret, the Secret holding the HMAC signing key) that represent a
/// webhook. The secret never appears in the ConfigMap.
pub fn build_webhook_objects(
    name: &str,
    url: &str,
    events: &[String],
    secret: Option<&str>,
    namespace: &str,
) -> anyhow::Result<(
    k8s_openapi::api::core::v1::ConfigMap,
    Option<k8s_openapi::api::core::v1::Secret>,
)> {
    use k8s_openapi::ByteString;
    use k8s_openapi::api::core::v1::{ConfigMap, Secret};
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

    #[cfg(feature = "web")]
    crate::notifications::channels::parse_target_url(
        url,
        crate::notifications::channels::NetPolicy::from_env(),
    )?;
    #[cfg(not(feature = "web"))]
    if !url.starts_with("https://") {
        anyhow::bail!("webhook URL must use https:// (plain http is rejected)");
    }
    let events = validate_events(events)?;
    let cm_name = webhook_cm_name(name)?;

    let mut data = std::collections::BTreeMap::new();
    data.insert("name".to_string(), name.to_string());
    data.insert("url".to_string(), url.to_string());
    data.insert("events".to_string(), events.join(","));
    data.insert("active".to_string(), "true".to_string());

    let secret_obj = secret.filter(|s| !s.is_empty()).map(|s| {
        let secret_name = format!("{cm_name}-hmac");
        data.insert("secret_configured".to_string(), "true".to_string());
        data.insert("secret_ref".to_string(), secret_name.clone());
        Secret {
            metadata: ObjectMeta {
                name: Some(secret_name),
                namespace: Some(namespace.to_string()),
                labels: Some(
                    [("veyron.io/type".to_string(), "webhook-secret".to_string())]
                        .into_iter()
                        .collect(),
                ),
                ..Default::default()
            },
            data: Some(
                [("secret".to_string(), ByteString(s.as_bytes().to_vec()))]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        }
    });

    let cm = ConfigMap {
        metadata: ObjectMeta {
            name: Some(cm_name),
            namespace: Some(namespace.to_string()),
            labels: Some(
                [("veyron.io/type".to_string(), "webhook".to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };
    Ok((cm, secret_obj))
}

/// Create the webhook objects. The Secret goes first; if the ConfigMap then fails the Secret is
/// removed again so nothing half-registered is left behind.
pub async fn create_webhook_objects(
    client: kube::Client,
    namespace: &str,
    cm: &k8s_openapi::api::core::v1::ConfigMap,
    secret: Option<&k8s_openapi::api::core::v1::Secret>,
) -> anyhow::Result<k8s_openapi::api::core::v1::ConfigMap> {
    use k8s_openapi::api::core::v1::{ConfigMap, Secret};
    let cms: kube::api::Api<ConfigMap> = kube::api::Api::namespaced(client.clone(), namespace);
    let secrets: kube::api::Api<Secret> = kube::api::Api::namespaced(client, namespace);
    let cm_name = cm.metadata.name.clone().unwrap_or_default();
    let pp = kube::api::PostParams::default();
    if let Some(sec) = secret {
        secrets
            .create(&pp, sec)
            .await
            .map_err(|e| anyhow::anyhow!("could not store the webhook secret: {e}"))?;
    }
    match cms.create(&pp, cm).await {
        Ok(created) => Ok(created),
        Err(e) => {
            if let Some(sec) = secret {
                let _ = secrets
                    .delete(
                        sec.metadata.name.as_deref().unwrap_or_default(),
                        &kube::api::DeleteParams::default(),
                    )
                    .await;
            }
            anyhow::bail!("could not create webhook {cm_name}: {e}");
        }
    }
}

/// A webhook as listed, read back from its ConfigMap. `None` when the ConfigMap has no data.
pub fn response_from_configmap(
    cm: &k8s_openapi::api::core::v1::ConfigMap,
) -> Option<WebhookResponse> {
    let data = cm.data.as_ref()?;
    Some(WebhookResponse {
        id: cm.metadata.uid.clone().unwrap_or_default(),
        name: data.get("name").cloned().unwrap_or_default(),
        url: data.get("url").cloned().unwrap_or_default(),
        events: data
            .get("events")
            .map(|e| e.split(',').map(|s| s.trim().to_string()).collect())
            .unwrap_or_default(),
        active: data.get("active").map(|v| v == "true").unwrap_or(true),
        secret_configured: data
            .get("secret_configured")
            .map(|v| v == "true")
            .unwrap_or_else(|| data.get("secret").is_some()),
        last_triggered: data.get("last_triggered").cloned(),
        failure_count: data
            .get("failure_count")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        created_at: cm
            .metadata
            .creation_timestamp
            .as_ref()
            .map(|t| t.0.to_rfc3339())
            .unwrap_or_default(),
    })
}

/// Pick the one webhook ConfigMap that `key` (id, webhook name or object name) refers to.
pub fn select_webhook<'a>(
    cms: &'a [k8s_openapi::api::core::v1::ConfigMap],
    key: &str,
) -> anyhow::Result<&'a k8s_openapi::api::core::v1::ConfigMap> {
    let matches: Vec<_> = cms
        .iter()
        .filter(|cm| {
            cm.metadata.uid.as_deref() == Some(key)
                || cm.metadata.name.as_deref() == Some(key)
                || cm
                    .data
                    .as_ref()
                    .and_then(|d| d.get("name"))
                    .map(String::as_str)
                    == Some(key)
        })
        .collect();
    match matches.as_slice() {
        [] => anyhow::bail!("no webhook named {key}"),
        [one] => Ok(one),
        many => anyhow::bail!(
            "'{key}' matches {} webhooks ({}); use the id from webhook-list",
            many.len(),
            many.iter()
                .map(|c| c.metadata.uid.as_deref().unwrap_or("?"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/webhooks", get(list_webhooks).post(create_webhook))
        .route("/webhooks/:id", delete(delete_webhook))
        .route("/webhooks/:id/test", axum::routing::post(test_webhook))
        .with_state(state)
}

/// List configured webhooks from ConfigMaps labeled `veyron.io/type=webhook`.
#[cfg(feature = "web")]
async fn list_webhooks(
    State(state): State<SharedState>,
    Query(query): Query<WebhookQuery>,
) -> Json<Vec<WebhookResponse>> {
    use k8s_openapi::api::core::v1::ConfigMap;

    let s = state.read().await;
    let namespace = query.namespace.unwrap_or_else(|| s.namespace.clone());
    let api: kube::api::Api<ConfigMap> =
        kube::api::Api::namespaced(s.client().client(), &namespace);
    let params = kube::api::ListParams::default().labels("veyron.io/type=webhook");

    let cms = match api.list(&params).await {
        Ok(list) => list,
        Err(_) => return Json(vec![]),
    };

    let results: Vec<WebhookResponse> = cms
        .items
        .iter()
        .filter_map(response_from_configmap)
        .collect();

    Json(results)
}

/// The HMAC Secret to remove along with a webhook ConfigMap. It is only ever the one
/// `create_webhook` derives from the ConfigMap's own name, never a name read from the data, so a
/// ConfigMap edited to point at another Secret cannot make a delete remove it.
pub fn secret_to_delete(
    cm_name: &str,
    data: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let derived = format!("{cm_name}-hmac");
    (data.get("secret_ref").map(String::as_str) == Some(derived.as_str())).then_some(derived)
}

/// The registered webhook that `key` (id, webhook name or object name) refers to.
#[cfg(feature = "web")]
pub fn find_webhook<'a>(
    hooks: &'a [crate::notifications::channels::Record],
    key: &str,
) -> anyhow::Result<&'a crate::notifications::channels::Record> {
    let matches: Vec<_> = hooks
        .iter()
        .filter(|h| {
            let c = &h.channel.config;
            c.get("id").map(String::as_str) == Some(key)
                || c.get("object").map(String::as_str) == Some(key)
                || h.channel.name == key
        })
        .collect();
    match matches.as_slice() {
        [] => anyhow::bail!("no webhook named {key}"),
        [one] => Ok(one),
        many => anyhow::bail!(
            "'{key}' matches {} webhooks; use the id from webhook-list",
            many.len()
        ),
    }
}

/// Send a signed test event to a registered webhook, from this server.
#[cfg(feature = "web")]
async fn test_webhook(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(query): Query<WebhookQuery>,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    use axum::http::StatusCode;
    let (client, namespace) = {
        let s = state.read().await;
        (
            s.client().client(),
            query.namespace.unwrap_or_else(|| s.namespace.clone()),
        )
    };
    let hooks = match crate::notifications::channel_store::list_webhooks(client.clone(), &namespace)
        .await
    {
        Ok(h) => h,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"error": "WEBHOOK_LIST_FAILED", "message": e.to_string()})),
            );
        }
    };
    let rec = match find_webhook(&hooks, &id) {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({"error": "WEBHOOK_NOT_FOUND", "message": e.to_string()})),
            );
        }
    };
    let r = super::notification_channels::run_test(
        client,
        &namespace,
        rec,
        crate::notifications::channels::NetPolicy::from_env(),
    )
    .await;
    (
        StatusCode::OK,
        Json(serde_json::to_value(r).unwrap_or_default()),
    )
}

/// Delete a webhook by the `id` that `GET /webhooks` returned, with its signing Secret.
#[cfg(feature = "web")]
async fn delete_webhook(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(query): Query<WebhookQuery>,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    use axum::http::StatusCode;
    use k8s_openapi::api::core::v1::{ConfigMap, Secret};

    let s = state.read().await;
    let namespace = query.namespace.unwrap_or_else(|| s.namespace.clone());
    let api: kube::api::Api<ConfigMap> =
        kube::api::Api::namespaced(s.client().client(), &namespace);
    let params = kube::api::ListParams::default().labels("veyron.io/type=webhook");
    let list = match api.list(&params).await {
        Ok(l) => l,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "error": "WEBHOOK_LIST_FAILED",
                    "message": format!("Could not list webhooks: {e}"),
                })),
            );
        }
    };
    let Some(cm) = list
        .items
        .into_iter()
        .find(|cm| cm.metadata.uid.as_deref() == Some(id.as_str()))
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "WEBHOOK_NOT_FOUND",
                "message": format!("No webhook with id {id} in {namespace}."),
            })),
        );
    };
    let cm_name = cm.metadata.name.clone().unwrap_or_default();
    let secret_name = cm.data.as_ref().and_then(|d| secret_to_delete(&cm_name, d));
    if let Err(e) = api
        .delete(&cm_name, &kube::api::DeleteParams::default())
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "WEBHOOK_DELETE_FAILED",
                "message": format!("Could not delete webhook {cm_name}: {e}"),
            })),
        );
    }
    let mut secret_deleted = false;
    if let Some(name) = secret_name {
        let secret_api: kube::api::Api<Secret> =
            kube::api::Api::namespaced(s.client().client(), &namespace);
        secret_deleted = secret_api
            .delete(&name, &kube::api::DeleteParams::default())
            .await
            .is_ok();
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({"deleted": cm_name, "secret_deleted": secret_deleted})),
    )
}

#[cfg(feature = "web")]
async fn create_webhook(
    State(state): State<SharedState>,
    Query(query): Query<WebhookQuery>,
    Json(req): Json<CreateWebhookRequest>,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    use axum::http::StatusCode;

    let s = state.read().await;
    let namespace = query.namespace.unwrap_or_else(|| s.namespace.clone());
    let (cm, secret) = match build_webhook_objects(
        &req.name,
        &req.url,
        &req.events,
        req.secret.as_deref(),
        &namespace,
    ) {
        Ok(objs) => objs,
        Err(e) => {
            let code = if req.url.starts_with("https://") {
                "INVALID_WEBHOOK"
            } else {
                "INVALID_URL"
            };
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": code, "message": e.to_string()})),
            );
        }
    };
    match create_webhook_objects(s.client().client(), &namespace, &cm, secret.as_ref()).await {
        Ok(_) => (
            StatusCode::CREATED,
            Json(serde_json::json!({
                "status": "created",
                "name": req.name,
                "url": req.url
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "CREATE_FAILED",
                "message": e.to_string()
            })),
        ),
    }
}

#[cfg(test)]
mod delete_tests {
    use super::secret_to_delete;
    use std::collections::BTreeMap;

    fn data(secret_ref: Option<&str>) -> BTreeMap<String, String> {
        let mut d = BTreeMap::new();
        if let Some(r) = secret_ref {
            d.insert("secret_ref".to_string(), r.to_string());
        }
        d
    }

    #[test]
    fn removes_the_hmac_secret_created_with_the_webhook() {
        assert_eq!(
            secret_to_delete("webhook-ci", &data(Some("webhook-ci-hmac"))).as_deref(),
            Some("webhook-ci-hmac")
        );
    }

    #[test]
    fn never_removes_a_secret_the_data_merely_names() {
        assert_eq!(
            secret_to_delete("webhook-ci", &data(Some("veyron-api-key"))),
            None
        );
        assert_eq!(
            secret_to_delete("webhook-ci", &data(Some("webhook-other-hmac"))),
            None
        );
    }

    #[test]
    fn a_webhook_without_a_secret_has_nothing_extra_to_remove() {
        assert_eq!(secret_to_delete("webhook-ci", &data(None)), None);
    }
}

#[cfg(all(test, feature = "web"))]
mod channel_test_tests {
    use super::*;
    use crate::notifications::channels::{Channel, Record};

    fn hook(name: &str, id: &str, object: &str) -> Record {
        let mut c = Channel {
            name: name.into(),
            kind: "webhook".into(),
            enabled: true,
            ..Default::default()
        };
        c.config.insert("id".into(), id.into());
        c.config.insert("object".into(), object.into());
        Record {
            channel: c,
            secrets: Default::default(),
        }
    }

    #[test]
    fn a_webhook_is_found_by_id_name_or_object_and_unknown_ones_are_not_found() {
        let hooks = vec![hook("a", "u1", "webhook-a"), hook("b", "u2", "webhook-b")];
        assert_eq!(find_webhook(&hooks, "u2").unwrap().channel.name, "b");
        assert_eq!(find_webhook(&hooks, "a").unwrap().channel.name, "a");
        assert_eq!(find_webhook(&hooks, "webhook-b").unwrap().channel.name, "b");
        let e = find_webhook(&hooks, "zzz").unwrap_err().to_string();
        assert_eq!(e, "no webhook named zzz");
        let dup = vec![hook("x", "u1", "webhook-x"), hook("x", "u2", "webhook-x2")];
        assert!(
            find_webhook(&dup, "x")
                .unwrap_err()
                .to_string()
                .contains("matches 2")
        );
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;
    use k8s_openapi::api::core::v1::ConfigMap;

    fn evs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn secret_round_trips_into_the_secret_and_never_the_configmap() {
        let (cm, sec) = build_webhook_objects(
            "ci hook",
            "https://example.com/hook",
            &evs(&["vm.created", "backup.failed"]),
            Some("s3cr3t-value"),
            "veyron-system",
        )
        .unwrap();
        let sec = sec.expect("a secret object");
        assert_eq!(sec.metadata.name.as_deref(), Some("webhook-ci-hook-hmac"));
        let stored = sec.data.as_ref().unwrap().get("secret").unwrap();
        assert_eq!(stored.0, b"s3cr3t-value");
        let data = cm.data.as_ref().unwrap();
        assert_eq!(data.get("secret_ref").unwrap(), "webhook-ci-hook-hmac");
        assert_eq!(data.get("secret_configured").unwrap(), "true");
        assert!(
            !data.values().any(|v| v.contains("s3cr3t-value")),
            "secret leaked into the ConfigMap"
        );
        // What the API lists is the same thing the CLI wrote.
        let row = response_from_configmap(&cm).unwrap();
        assert_eq!(row.name, "ci hook");
        assert_eq!(row.events, vec!["vm.created", "backup.failed"]);
        assert!(row.secret_configured && row.active);
    }

    #[test]
    fn no_secret_means_no_secret_object() {
        let (cm, sec) =
            build_webhook_objects("a", "https://example.com/h", &evs(&["*"]), None, "default")
                .unwrap();
        assert!(sec.is_none());
        assert!(!cm.data.unwrap().contains_key("secret_ref"));
    }

    #[test]
    fn unknown_events_and_http_urls_are_rejected() {
        let err = validate_events(&evs(&["vm.creatd"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown webhook event 'vm.creatd'"), "{err}");
        assert!(err.contains("vm.created"), "lists valid events: {err}");
        assert!(validate_events(&evs(&["vm.*", "import.*", "*"])).is_ok());
        assert!(validate_events(&evs(&["nope.*"])).is_err());
        assert!(validate_events(&evs(&[" ", ""])).is_err());
        let e = build_webhook_objects("a", "http://example.com", &evs(&["vm.created"]), None, "d")
            .unwrap_err()
            .to_string();
        assert!(e.contains("https://"), "{e}");
    }

    #[test]
    fn invalid_names_are_rejected() {
        assert!(webhook_cm_name("Good Name").is_ok());
        assert!(webhook_cm_name("bad/name").is_err());
        assert!(webhook_cm_name("  ").is_err());
        assert!(webhook_cm_name("-x-").is_err());
    }

    fn cm(name: &str, uid: &str, wh: &str) -> ConfigMap {
        let mut c = ConfigMap::default();
        c.metadata.name = Some(name.into());
        c.metadata.uid = Some(uid.into());
        c.data = Some([("name".to_string(), wh.to_string())].into_iter().collect());
        c
    }

    #[test]
    fn select_matches_id_or_name_and_fails_when_nothing_matches() {
        let cms = vec![cm("webhook-a", "u1", "a"), cm("webhook-b", "u2", "b")];
        assert_eq!(
            select_webhook(&cms, "u2").unwrap().metadata.name.as_deref(),
            Some("webhook-b")
        );
        assert_eq!(
            select_webhook(&cms, "a").unwrap().metadata.name.as_deref(),
            Some("webhook-a")
        );
        let e = select_webhook(&cms, "zzz").unwrap_err().to_string();
        assert_eq!(e, "no webhook named zzz");
        let dup = vec![cm("webhook-a", "u1", "x"), cm("webhook-b", "u2", "x")];
        assert!(
            select_webhook(&dup, "x")
                .unwrap_err()
                .to_string()
                .contains("matches 2")
        );
    }
}
