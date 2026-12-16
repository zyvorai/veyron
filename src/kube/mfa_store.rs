// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Persistence for the second factor: one Secret (`veyron-mfa`, key `mfa.json`) holding the MFA
//! policy and every user's TOTP seed, recovery-code hashes and attempt counters.
//!
//! Writes are optimistic (`resourceVersion`), so two API replicas or a burst of parallel code
//! guesses cannot overwrite each other's failure counters: a conflicting write is re-read and
//! the change re-applied.

use super::KubeClient;
use crate::api::mfa_core::MfaDoc;
use anyhow::{Context, Result};
use k8s_openapi::ByteString;
use k8s_openapi::api::core::v1::Secret;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::PostParams;
use std::collections::BTreeMap;

pub const MFA_SECRET_NAME: &str = "veyron-mfa";
const MFA_KEY: &str = "mfa.json";
const MAX_RETRIES: usize = 6;

fn decode(secret: &Secret) -> MfaDoc {
    secret
        .data
        .as_ref()
        .and_then(|d| d.get(MFA_KEY))
        .and_then(|b| serde_json::from_slice(&b.0).ok())
        .unwrap_or_default()
}

impl KubeClient {
    async fn mfa_api(&self, ns: &str) -> kube::Api<Secret> {
        kube::Api::namespaced(self.home_or_self().await.client.clone(), ns)
    }

    /// The current MFA document (empty when nothing was ever enrolled).
    pub async fn mfa_load(&self, ns: &str) -> Result<MfaDoc> {
        match self.mfa_api(ns).await.get(MFA_SECRET_NAME).await {
            Ok(s) => Ok(decode(&s)),
            Err(kube::Error::Api(e)) if e.code == 404 => Ok(MfaDoc::default()),
            Err(e) => Err(e).context("read veyron-mfa secret"),
        }
    }

    /// Applies `f` to the document and writes it back if it changed, retrying on a write
    /// conflict. `f` may run more than once, so it must be a pure function of the document.
    pub async fn mfa_update<T>(&self, ns: &str, mut f: impl FnMut(&mut MfaDoc) -> T) -> Result<T> {
        let api = self.mfa_api(ns).await;
        for _ in 0..MAX_RETRIES {
            let existing = match api.get(MFA_SECRET_NAME).await {
                Ok(s) => Some(s),
                Err(kube::Error::Api(e)) if e.code == 404 => None,
                Err(e) => return Err(e).context("read veyron-mfa secret"),
            };
            let before = existing.as_ref().map(decode).unwrap_or_default();
            let mut doc = before.clone();
            let out = f(&mut doc);
            if doc == before && existing.is_some() {
                return Ok(out);
            }
            let body = serde_json::to_vec(&doc).context("serialize veyron-mfa")?;
            let res = match existing {
                Some(mut s) => {
                    s.data = Some(BTreeMap::from([(MFA_KEY.to_string(), ByteString(body))]));
                    api.replace(MFA_SECRET_NAME, &PostParams::default(), &s)
                        .await
                }
                None => {
                    let s = Secret {
                        metadata: ObjectMeta {
                            name: Some(MFA_SECRET_NAME.to_string()),
                            namespace: Some(ns.to_string()),
                            labels: Some(BTreeMap::from([(
                                "veyron.io/managed-by".to_string(),
                                "veyron".to_string(),
                            )])),
                            ..Default::default()
                        },
                        data: Some(BTreeMap::from([(MFA_KEY.to_string(), ByteString(body))])),
                        ..Default::default()
                    };
                    api.create(&PostParams::default(), &s).await
                }
            };
            match res {
                Ok(_) => return Ok(out),
                Err(kube::Error::Api(e)) if e.code == 409 => continue,
                Err(e) => return Err(e).context("write veyron-mfa secret"),
            }
        }
        anyhow::bail!("veyron-mfa secret is being updated concurrently; try again")
    }
}
