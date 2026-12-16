// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! One JSON document per ConfigMap, edited with optimistic concurrency.
//!
//! Sessions and the SCIM directory are each a single document so that "revoke everything" and
//! "deprovision a user" are atomic. Every write carries the resourceVersion that was read; a
//! concurrent writer makes the write fail with 409 and the edit is re-applied to the fresh copy.

use k8s_openapi::api::core::v1::ConfigMap;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, PostParams};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;

const DATA_KEY: &str = "doc.json";
const RETRIES: usize = 6;

/// Failure of a read-modify-write: either the edit itself said no, or the cluster did.
#[derive(Debug)]
pub enum ModifyError<E> {
    Edit(E),
    Store(String),
}

fn api(client: &kube::Client, ns: &str) -> Api<ConfigMap> {
    Api::namespaced(client.clone(), ns)
}

/// The stored document, or its default when the ConfigMap does not exist yet.
pub async fn read_doc<T: DeserializeOwned + Default>(
    client: &kube::Client,
    ns: &str,
    name: &str,
) -> Result<T, String> {
    match api(client, ns).get_opt(name).await {
        Ok(Some(cm)) => parse(&cm).map(|(d, _)| d),
        Ok(None) => Ok(T::default()),
        Err(e) => Err(format!("could not read {name}: {e}")),
    }
}

fn parse<T: DeserializeOwned + Default>(cm: &ConfigMap) -> Result<(T, Option<String>), String> {
    let rv = cm.metadata.resource_version.clone();
    match cm.data.as_ref().and_then(|d| d.get(DATA_KEY)) {
        Some(raw) => serde_json::from_str(raw)
            .map(|d| (d, rv))
            .map_err(|e| format!("stored document is unreadable: {e}")),
        None => Ok((T::default(), rv)),
    }
}

/// Read, edit, write. `edit` may run more than once (on a write conflict), so it must derive
/// everything from the document it is given.
pub async fn modify_doc<T, R, E>(
    client: &kube::Client,
    ns: &str,
    name: &str,
    mut edit: impl FnMut(&mut T) -> Result<R, E>,
) -> Result<R, ModifyError<E>>
where
    T: DeserializeOwned + Default + Serialize,
{
    let a = api(client, ns);
    for _ in 0..RETRIES {
        let existing = a
            .get_opt(name)
            .await
            .map_err(|e| ModifyError::Store(format!("could not read {name}: {e}")))?;
        let (mut doc, rv, exists) = match &existing {
            Some(cm) => {
                let (d, rv) = parse::<T>(cm).map_err(ModifyError::Store)?;
                (d, rv, true)
            }
            None => (T::default(), None, false),
        };
        let out = edit(&mut doc).map_err(ModifyError::Edit)?;
        let body = serde_json::to_string(&doc)
            .map_err(|e| ModifyError::Store(format!("could not serialize {name}: {e}")))?;
        let result = if exists {
            let mut cm = existing.unwrap_or_default();
            cm.metadata.resource_version = rv;
            cm.data = Some(BTreeMap::from([(DATA_KEY.to_string(), body)]));
            a.replace(name, &PostParams::default(), &cm).await
        } else {
            let cm = ConfigMap {
                metadata: ObjectMeta {
                    name: Some(name.to_string()),
                    namespace: Some(ns.to_string()),
                    labels: Some(BTreeMap::from([(
                        "veyron.io/managed-by".to_string(),
                        "veyron".to_string(),
                    )])),
                    ..Default::default()
                },
                data: Some(BTreeMap::from([(DATA_KEY.to_string(), body)])),
                ..Default::default()
            };
            a.create(&PostParams::default(), &cm).await
        };
        match result {
            Ok(_) => return Ok(out),
            Err(kube::Error::Api(e)) if e.code == 409 => continue,
            Err(e) => return Err(ModifyError::Store(format!("could not write {name}: {e}"))),
        }
    }
    Err(ModifyError::Store(format!(
        "{name} is being changed by someone else; try again"
    )))
}
