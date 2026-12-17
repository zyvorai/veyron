// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Source registry in the cluster: one ConfigMap per source (settings, never credentials) and one
//! Secret (credentials, referenced by name from the ConfigMap).

use std::collections::BTreeMap;
use std::future::Future;

use k8s_openapi::ByteString;
use k8s_openapi::api::core::v1::{ConfigMap, Secret};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};

use super::model::{Record, Source};
use super::transport::DiscError;

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const SOURCE_TYPE: &str = "discovery-source";
pub const SECRET_TYPE: &str = "discovery-source-secret";

pub fn cm_name(name: &str) -> String {
    format!("discovery-source-{name}")
}

pub fn secret_name(name: &str) -> String {
    format!("discovery-source-{name}-secret")
}

fn labels(kind: &str) -> BTreeMap<String, String> {
    [(TYPE_LABEL.to_string(), kind.to_string())]
        .into_iter()
        .collect()
}

/// The objects for `rec`. Credentials only ever go into the Secret.
pub fn to_objects(rec: &Record, namespace: &str) -> (ConfigMap, Secret) {
    let s = &rec.source;
    let mut data = BTreeMap::new();
    data.insert("name".to_string(), s.name.clone());
    data.insert("kind".to_string(), s.kind.clone());
    data.insert("url".to_string(), s.url.clone());
    data.insert("insecure".to_string(), s.insecure.to_string());
    data.insert("allow_private".to_string(), s.allow_private.to_string());
    data.insert("created_at".to_string(), s.created_at.clone());
    data.insert("created_by".to_string(), s.created_by.clone());
    data.insert(
        "secret_ref".to_string(),
        s.secret_ref.clone().unwrap_or_else(|| secret_name(&s.name)),
    );
    if let Some(ca) = &s.ca_pem {
        data.insert("ca_pem".to_string(), ca.clone());
    }
    let cm = ConfigMap {
        metadata: ObjectMeta {
            name: Some(cm_name(&s.name)),
            namespace: Some(namespace.to_string()),
            labels: Some(labels(SOURCE_TYPE)),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };
    let secret = Secret {
        metadata: ObjectMeta {
            name: Some(secret_name(&s.name)),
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
    };
    (cm, secret)
}

pub fn from_objects(cm: &ConfigMap, secret: Option<&Secret>) -> Option<Record> {
    let d = cm.data.as_ref()?;
    let name = d.get("name").filter(|n| !n.is_empty())?.clone();
    let source = Source {
        name,
        kind: d.get("kind").cloned().unwrap_or_default(),
        url: d.get("url").cloned().unwrap_or_default(),
        ca_pem: d.get("ca_pem").filter(|c| !c.is_empty()).cloned(),
        insecure: d.get("insecure").is_some_and(|v| v == "true"),
        allow_private: d.get("allow_private").is_some_and(|v| v == "true"),
        secret_ref: d.get("secret_ref").cloned(),
        created_at: d.get("created_at").cloned().unwrap_or_default(),
        created_by: d.get("created_by").cloned().unwrap_or_default(),
        last_test_at: d.get("last_test_at").cloned(),
        last_test_ok: d.get("last_test_ok").map(|v| v == "true"),
        last_test_message: d
            .get("last_test_message")
            .filter(|m| !m.is_empty())
            .cloned(),
    };
    let secrets = secret
        .and_then(|s| s.data.as_ref())
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), String::from_utf8_lossy(&v.0).to_string()))
                .collect()
        })
        .unwrap_or_default();
    Some(Record { source, secrets })
}

/// Where sources live. The Kubernetes implementation is [`KubeSources`]; tests use a map.
pub trait SourceStore: Send + Sync {
    fn list(&self) -> impl Future<Output = Result<Vec<Record>, DiscError>> + Send;
    fn get(&self, name: &str) -> impl Future<Output = Result<Record, DiscError>> + Send;
    fn create(&self, rec: &Record) -> impl Future<Output = Result<(), DiscError>> + Send;
    fn delete(&self, name: &str) -> impl Future<Output = Result<(), DiscError>> + Send;
    fn record_test(
        &self,
        name: &str,
        ok: bool,
        message: &str,
    ) -> impl Future<Output = Result<(), DiscError>> + Send;
}

pub struct KubeSources {
    pub client: kube::Client,
    pub namespace: String,
}

fn other(e: impl std::fmt::Display) -> DiscError {
    DiscError::Store(e.to_string())
}

fn is_code(e: &kube::Error, code: u16) -> bool {
    matches!(e, kube::Error::Api(a) if a.code == code)
}

impl SourceStore for KubeSources {
    async fn list(&self) -> Result<Vec<Record>, DiscError> {
        let cms: Api<ConfigMap> = Api::namespaced(self.client.clone(), &self.namespace);
        let secrets: Api<Secret> = Api::namespaced(self.client.clone(), &self.namespace);
        let cm_list = cms
            .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={SOURCE_TYPE}")))
            .await
            .map_err(|e| other(format!("could not list discovery sources: {e}")))?;
        let by_name: BTreeMap<String, Secret> = secrets
            .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={SECRET_TYPE}")))
            .await
            .map_err(|e| other(format!("could not read discovery source credentials: {e}")))?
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
        out.sort_by(|a, b| a.source.name.cmp(&b.source.name));
        Ok(out)
    }

    async fn get(&self, name: &str) -> Result<Record, DiscError> {
        self.list()
            .await?
            .into_iter()
            .find(|r| r.source.name == name)
            .ok_or_else(|| DiscError::NotFound(format!("no discovery source named '{name}'")))
    }

    /// Secret first, then the ConfigMap; if the second fails the first is removed.
    async fn create(&self, rec: &Record) -> Result<(), DiscError> {
        let (cm, secret) = to_objects(rec, &self.namespace);
        let cms: Api<ConfigMap> = Api::namespaced(self.client.clone(), &self.namespace);
        let secrets: Api<Secret> = Api::namespaced(self.client.clone(), &self.namespace);
        let pp = PostParams::default();
        let exists = || {
            DiscError::Conflict(format!(
                "discovery source '{}' already exists",
                rec.source.name
            ))
        };
        if let Err(e) = secrets.create(&pp, &secret).await {
            return Err(if is_code(&e, 409) {
                exists()
            } else {
                other(format!("could not store the credentials: {e}"))
            });
        }
        if let Err(e) = cms.create(&pp, &cm).await {
            let dup = is_code(&e, 409);
            if !dup {
                let _ = secrets
                    .delete(&secret_name(&rec.source.name), &DeleteParams::default())
                    .await;
            }
            return Err(if dup {
                exists()
            } else {
                other(format!("could not create the source: {e}"))
            });
        }
        Ok(())
    }

    async fn delete(&self, name: &str) -> Result<(), DiscError> {
        let cms: Api<ConfigMap> = Api::namespaced(self.client.clone(), &self.namespace);
        let secrets: Api<Secret> = Api::namespaced(self.client.clone(), &self.namespace);
        match cms.delete(&cm_name(name), &DeleteParams::default()).await {
            Ok(_) => {}
            Err(e) if is_code(&e, 404) => {
                return Err(DiscError::NotFound(format!(
                    "no discovery source named '{name}'"
                )));
            }
            Err(e) => return Err(other(format!("could not delete '{name}': {e}"))),
        }
        match secrets
            .delete(&secret_name(name), &DeleteParams::default())
            .await
        {
            Ok(_) => Ok(()),
            Err(e) if is_code(&e, 404) => Ok(()),
            Err(e) => Err(other(format!(
                "'{name}' was deleted but its credentials could not be removed: {e}"
            ))),
        }
    }

    async fn record_test(&self, name: &str, ok: bool, message: &str) -> Result<(), DiscError> {
        let cms: Api<ConfigMap> = Api::namespaced(self.client.clone(), &self.namespace);
        let message: String = message.chars().take(300).collect();
        cms.patch(
            &cm_name(name),
            &PatchParams::default(),
            &Patch::Merge(serde_json::json!({ "data": {
                "last_test_at": chrono::Utc::now().to_rfc3339(),
                "last_test_ok": ok.to_string(),
                "last_test_message": message,
            }})),
        )
        .await
        .map(|_| ())
        .map_err(|e| {
            if is_code(&e, 404) {
                DiscError::NotFound(format!("no discovery source named '{name}'"))
            } else {
                other(format!("could not record the test result: {e}"))
            }
        })
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    type Entry = (Source, BTreeMap<String, String>);

    #[derive(Default)]
    pub struct MemSources(pub Mutex<BTreeMap<String, Entry>>);

    impl MemSources {
        pub fn with(rec: Record) -> Self {
            let m = Self::default();
            m.0.lock()
                .unwrap()
                .insert(rec.source.name.clone(), (rec.source, rec.secrets));
            m
        }
    }

    impl SourceStore for MemSources {
        async fn list(&self) -> Result<Vec<Record>, DiscError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .values()
                .map(|(s, k)| Record {
                    source: s.clone(),
                    secrets: k.clone(),
                })
                .collect())
        }
        async fn get(&self, name: &str) -> Result<Record, DiscError> {
            self.list()
                .await?
                .into_iter()
                .find(|r| r.source.name == name)
                .ok_or_else(|| DiscError::NotFound(format!("no discovery source named '{name}'")))
        }
        async fn create(&self, rec: &Record) -> Result<(), DiscError> {
            let mut m = self.0.lock().unwrap();
            if m.contains_key(&rec.source.name) {
                return Err(DiscError::Conflict("exists".into()));
            }
            m.insert(
                rec.source.name.clone(),
                (rec.source.clone(), rec.secrets.clone()),
            );
            Ok(())
        }
        async fn delete(&self, name: &str) -> Result<(), DiscError> {
            self.0
                .lock()
                .unwrap()
                .remove(name)
                .map(|_| ())
                .ok_or_else(|| DiscError::NotFound("none".into()))
        }
        async fn record_test(&self, name: &str, ok: bool, message: &str) -> Result<(), DiscError> {
            let mut m = self.0.lock().unwrap();
            let (s, _) = m
                .get_mut(name)
                .ok_or_else(|| DiscError::NotFound("none".into()))?;
            s.last_test_ok = Some(ok);
            s.last_test_message = Some(message.to_string());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::model::SourceInput;
    use crate::discovery::policy::into_record;

    fn rec() -> Record {
        into_record(
            SourceInput {
                name: "dc1".into(),
                kind: "vcenter".into(),
                url: "https://vc.example.com".into(),
                username: Some("svc-veyron@vsphere.local".into()),
                password: Some("hunter2-hunter2".into()),
                ..Default::default()
            },
            "2026-01-01T00:00:00Z",
            "admin",
        )
        .unwrap()
    }

    #[test]
    fn credentials_are_only_in_the_secret_never_in_the_configmap() {
        let (cm, secret) = to_objects(&rec(), "veyron-system");
        let cm_text = serde_json::to_string(&cm).unwrap();
        assert!(!cm_text.contains("hunter2"));
        assert!(!cm_text.contains("svc-veyron"));
        assert_eq!(
            cm.data.as_ref().unwrap()["secret_ref"],
            "discovery-source-dc1-secret"
        );
        let sec = secret.data.unwrap();
        assert_eq!(
            String::from_utf8_lossy(&sec["password"].0),
            "hunter2-hunter2"
        );
    }

    #[test]
    fn a_record_reads_back_as_stored() {
        let (cm, secret) = to_objects(&rec(), "veyron-system");
        let back = from_objects(&cm, Some(&secret)).unwrap();
        assert_eq!(back.source, rec().source);
        assert_eq!(back.secrets.len(), 2);
        assert!(back.view().has_credentials);
        let no_secret = from_objects(&cm, None).unwrap();
        assert!(!no_secret.view().has_credentials);
    }

    #[test]
    fn the_flags_survive_a_round_trip() {
        let mut r = rec();
        r.source.insecure = true;
        r.source.allow_private = true;
        let (cm, secret) = to_objects(&r, "ns");
        let back = from_objects(&cm, Some(&secret)).unwrap();
        assert!(back.source.insecure && back.source.allow_private);
        assert_eq!(back.view().tls, "INSECURE");
    }
}
