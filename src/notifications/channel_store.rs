// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Kubernetes storage for notification channels: one ConfigMap (settings, delivery status) and,
//! when the channel has secrets, one Secret. Shared by the API, the CLI and the alert worker.

use std::collections::BTreeMap;

use k8s_openapi::ByteString;
use k8s_openapi::api::core::v1::{ConfigMap, Secret};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};

use super::channels::{Channel, Record};

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const CHANNEL_TYPE: &str = "notification-channel";
pub const SECRET_TYPE: &str = "notification-channel-secret";

#[derive(Debug)]
pub enum StoreError {
    NotFound(String),
    Conflict(String),
    Other(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound(m) | StoreError::Conflict(m) | StoreError::Other(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for StoreError {}

pub fn cm_name(channel: &str) -> String {
    format!("notify-channel-{channel}")
}

pub fn secret_name(channel: &str) -> String {
    format!("notify-channel-{channel}-secret")
}

fn labels(kind: &str) -> BTreeMap<String, String> {
    [(TYPE_LABEL.to_string(), kind.to_string())]
        .into_iter()
        .collect()
}

/// The objects that represent `rec`. Secret values only ever go into the Secret.
pub fn to_objects(rec: &Record, namespace: &str) -> (ConfigMap, Option<Secret>) {
    let c = &rec.channel;
    let mut data = BTreeMap::new();
    data.insert("name".to_string(), c.name.clone());
    data.insert("kind".to_string(), c.kind.clone());
    data.insert("enabled".to_string(), c.enabled.to_string());
    data.insert("min_severity".to_string(), c.min_severity.clone());
    data.insert("events".to_string(), c.events.join(","));
    data.insert(
        "config".to_string(),
        serde_json::to_string(&c.config).unwrap_or_else(|_| "{}".into()),
    );
    data.insert("created_at".to_string(), c.created_at.clone());
    let cm = ConfigMap {
        metadata: ObjectMeta {
            name: Some(cm_name(&c.name)),
            namespace: Some(namespace.to_string()),
            labels: Some(labels(CHANNEL_TYPE)),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };
    let secret = (!rec.secrets.is_empty()).then(|| Secret {
        metadata: ObjectMeta {
            name: Some(secret_name(&c.name)),
            namespace: Some(namespace.to_string()),
            labels: Some(labels(SECRET_TYPE)),
            ..Default::default()
        },
        data: Some(
            rec.secrets
                .iter()
                .map(|(k, v)| (k.clone(), ByteString(v.as_bytes().to_vec())))
                .collect(),
        ),
        ..Default::default()
    });
    (cm, secret)
}

/// Read a record back. `None` when the ConfigMap is not a channel (no data or no name).
pub fn from_objects(cm: &ConfigMap, secret: Option<&Secret>) -> Option<Record> {
    let d = cm.data.as_ref()?;
    let name = d.get("name").filter(|n| !n.is_empty())?.clone();
    let channel = Channel {
        name,
        kind: d.get("kind").cloned().unwrap_or_default(),
        enabled: d.get("enabled").map(|v| v == "true").unwrap_or(true),
        min_severity: d
            .get("min_severity")
            .cloned()
            .unwrap_or_else(|| "info".into()),
        events: d
            .get("events")
            .map(|e| {
                e.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        config: d
            .get("config")
            .and_then(|c| serde_json::from_str(c).ok())
            .unwrap_or_default(),
        created_at: d.get("created_at").cloned().unwrap_or_default(),
        last_delivery_at: d.get("last_delivery_at").cloned(),
        last_delivery_ok: d.get("last_delivery_ok").map(|v| v == "true"),
        last_error: d.get("last_error").filter(|e| !e.is_empty()).cloned(),
    };
    let secrets = secret
        .and_then(|s| s.data.as_ref())
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), String::from_utf8_lossy(&v.0).to_string()))
                .collect()
        })
        .unwrap_or_default();
    Some(Record { channel, secrets })
}

fn other(e: impl std::fmt::Display) -> StoreError {
    StoreError::Other(e.to_string())
}

/// Every channel in `namespace`, sorted by name.
pub async fn list(client: kube::Client, namespace: &str) -> Result<Vec<Record>, StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    let secrets: Api<Secret> = Api::namespaced(client, namespace);
    let cm_list = cms
        .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={CHANNEL_TYPE}")))
        .await
        .map_err(|e| other(format!("could not list notification channels: {e}")))?;
    let by_name: BTreeMap<String, Secret> = secrets
        .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={SECRET_TYPE}")))
        .await
        .map_err(|e| other(format!("could not read notification channel secrets: {e}")))?
        .items
        .into_iter()
        .filter_map(|s| Some((s.metadata.name.clone()?, s)))
        .collect();
    let mut out: Vec<Record> = cm_list
        .items
        .iter()
        .filter_map(|cm| {
            let name = cm.data.as_ref()?.get("name")?;
            from_objects(cm, by_name.get(&secret_name(name)))
        })
        .collect();
    out.sort_by(|a, b| a.channel.name.cmp(&b.channel.name));
    Ok(out)
}

pub async fn get(client: kube::Client, namespace: &str, name: &str) -> Result<Record, StoreError> {
    list(client, namespace)
        .await?
        .into_iter()
        .find(|r| r.channel.name == name)
        .ok_or_else(|| StoreError::NotFound(format!("no notification channel named '{name}'")))
}

/// Create the Secret first, then the ConfigMap; if the second fails the first is removed.
pub async fn create(client: kube::Client, namespace: &str, rec: &Record) -> Result<(), StoreError> {
    let (cm, secret) = to_objects(rec, namespace);
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    let secrets: Api<Secret> = Api::namespaced(client, namespace);
    let conflict = |e: &kube::Error| matches!(e, kube::Error::Api(a) if a.code == 409);
    let pp = PostParams::default();
    if let Some(s) = &secret
        && let Err(e) = secrets.create(&pp, s).await
    {
        return Err(if conflict(&e) {
            StoreError::Conflict(format!(
                "notification channel '{}' already exists",
                rec.channel.name
            ))
        } else {
            other(format!("could not store the channel secret: {e}"))
        });
    }
    if let Err(e) = cms.create(&pp, &cm).await {
        let existed = conflict(&e);
        if secret.is_some() && !existed {
            let _ = secrets
                .delete(&secret_name(&rec.channel.name), &DeleteParams::default())
                .await;
        }
        return Err(if existed {
            StoreError::Conflict(format!(
                "notification channel '{}' already exists",
                rec.channel.name
            ))
        } else {
            other(format!("could not create the channel: {e}"))
        });
    }
    Ok(())
}

pub async fn delete(client: kube::Client, namespace: &str, name: &str) -> Result<(), StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    let secrets: Api<Secret> = Api::namespaced(client, namespace);
    match cms.delete(&cm_name(name), &DeleteParams::default()).await {
        Ok(_) => {}
        Err(kube::Error::Api(a)) if a.code == 404 => {
            return Err(StoreError::NotFound(format!(
                "no notification channel named '{name}'"
            )));
        }
        Err(e) => return Err(other(format!("could not delete channel '{name}': {e}"))),
    }
    match secrets
        .delete(&secret_name(name), &DeleteParams::default())
        .await
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(a)) if a.code == 404 => Ok(()),
        Err(e) => Err(other(format!(
            "channel '{name}' was deleted but its secret could not be removed: {e}"
        ))),
    }
}

/// Change `enabled` and/or `min_severity`.
pub async fn update(
    client: kube::Client,
    namespace: &str,
    name: &str,
    enabled: Option<bool>,
    min_severity: Option<&str>,
) -> Result<(), StoreError> {
    let mut data = serde_json::Map::new();
    if let Some(e) = enabled {
        data.insert("enabled".into(), e.to_string().into());
    }
    if let Some(s) = min_severity {
        data.insert("min_severity".into(), s.into());
    }
    patch_data(client, namespace, name, serde_json::Value::Object(data)).await
}

/// Record the outcome of the latest delivery on the channel (what the console shows).
pub async fn record_delivery(
    client: kube::Client,
    namespace: &str,
    name: &str,
    ok: bool,
    error: &str,
) -> Result<(), StoreError> {
    let error: String = error.chars().take(300).collect();
    patch_data(
        client,
        namespace,
        name,
        serde_json::json!({
            "last_delivery_at": chrono::Utc::now().to_rfc3339(),
            "last_delivery_ok": ok.to_string(),
            "last_error": if ok { String::new() } else { error },
        }),
    )
    .await
}

async fn patch_data(
    client: kube::Client,
    namespace: &str,
    name: &str,
    data: serde_json::Value,
) -> Result<(), StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client, namespace);
    match cms
        .patch(
            &cm_name(name),
            &PatchParams::default(),
            &Patch::Merge(serde_json::json!({ "data": data })),
        )
        .await
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(a)) if a.code == 404 => Err(StoreError::NotFound(format!(
            "no notification channel named '{name}'"
        ))),
        Err(e) => Err(other(format!("could not update channel '{name}': {e}"))),
    }
}

/// Existing `veyron webhook-create` / `POST /webhooks` registrations as channel records, so alert
/// events reach them too. The signing key is read from the webhook's `-hmac` Secret.
pub async fn list_webhooks(
    client: kube::Client,
    namespace: &str,
) -> Result<Vec<Record>, StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    let secrets: Api<Secret> = Api::namespaced(client, namespace);
    let list = cms
        .list(&ListParams::default().labels("veyron.io/type=webhook"))
        .await
        .map_err(|e| other(format!("could not list webhooks: {e}")))?;
    let mut out = Vec::new();
    for cm in list.items {
        let Some(d) = &cm.data else { continue };
        let cm_n = cm.metadata.name.clone().unwrap_or_default();
        let mut secs = BTreeMap::new();
        if d.get("secret_ref").map(String::as_str) == Some(format!("{cm_n}-hmac").as_str())
            && let Ok(s) = secrets.get(&format!("{cm_n}-hmac")).await
            && let Some(v) = s.data.as_ref().and_then(|m| m.get("secret"))
        {
            secs.insert(
                "hmac".to_string(),
                String::from_utf8_lossy(&v.0).to_string(),
            );
        }
        let mut config = BTreeMap::new();
        config.insert("url".to_string(), d.get("url").cloned().unwrap_or_default());
        config.insert("origin".to_string(), "webhook".to_string());
        config.insert(
            "id".to_string(),
            cm.metadata.uid.clone().unwrap_or_default(),
        );
        config.insert("object".to_string(), cm_n.clone());
        out.push(Record {
            channel: Channel {
                name: d.get("name").cloned().unwrap_or_else(|| cm_n.clone()),
                kind: "webhook".into(),
                enabled: d.get("active").map(|v| v == "true").unwrap_or(true),
                min_severity: "info".into(),
                events: d
                    .get("events")
                    .map(|e| e.split(',').map(|s| s.trim().to_string()).collect())
                    .unwrap_or_default(),
                config,
                created_at: cm
                    .metadata
                    .creation_timestamp
                    .as_ref()
                    .map(|t| t.0.to_rfc3339())
                    .unwrap_or_default(),
                ..Default::default()
            },
            secrets: secs,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::channels::{ChannelInput, NetPolicy};

    fn smtp_input() -> ChannelInput {
        ChannelInput {
            name: "ops-mail".into(),
            kind: "smtp".into(),
            host: Some("mail.example.com".into()),
            username: Some("alerts".into()),
            password: Some("hunter2-secret".into()),
            from: Some("veyron@example.com".into()),
            to: Some(vec!["oncall@example.com".into()]),
            ..Default::default()
        }
    }

    #[test]
    fn secrets_land_in_the_secret_and_never_the_configmap_or_the_view() {
        let rec = smtp_input()
            .into_record(NetPolicy::strict(), "2026-12-16T00:00:00Z")
            .unwrap();
        let (cm, sec) = to_objects(&rec, "veyron-system");
        let data = cm.data.as_ref().unwrap();
        assert!(!data.values().any(|v| v.contains("hunter2-secret")));
        let sec = sec.expect("a secret object");
        assert_eq!(
            sec.data.as_ref().unwrap().get("password").unwrap().0,
            b"hunter2-secret"
        );
        let back = from_objects(&cm, Some(&sec)).unwrap();
        assert_eq!(back.channel, rec.channel);
        assert_eq!(back.secrets, rec.secrets);
        let json = serde_json::to_string(&back.view()).unwrap();
        assert!(!json.contains("hunter2-secret"), "{json}");
        assert!(json.contains("\"secret_configured\":true"));
    }

    #[test]
    fn a_slack_url_is_a_secret_and_only_its_host_is_shown() {
        let rec = ChannelInput {
            name: "chat".into(),
            kind: "slack".into(),
            url: Some("https://hooks.slack.com/services/T000/B000/XXXXTOKEN".into()),
            ..Default::default()
        }
        .into_record(NetPolicy::strict(), "now")
        .unwrap();
        let json = serde_json::to_string(&rec.view()).unwrap();
        assert!(json.contains("hooks.slack.com"));
        assert!(!json.contains("XXXXTOKEN"), "{json}");
        let (cm, _) = to_objects(&rec, "ns");
        assert!(!format!("{:?}", cm.data).contains("XXXXTOKEN"));
    }

    #[test]
    fn no_secret_means_no_secret_object() {
        let rec = ChannelInput {
            name: "hook".into(),
            kind: "webhook".into(),
            url: Some("https://example.com/h".into()),
            ..Default::default()
        }
        .into_record(NetPolicy::strict(), "now")
        .unwrap();
        assert!(to_objects(&rec, "ns").1.is_none());
        assert!(!rec.view().secret_configured);
    }
}
