// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Persistence for the second factor: one Secret (`veyron-mfa`, key `mfa.json`) holding the MFA
//! policy and every user's TOTP seed, recovery-code hashes and attempt counters.
//!
//! Writes are optimistic (`resourceVersion`), so two API replicas or a burst of parallel code
//! guesses cannot overwrite each other's failure counters: a conflicting write is re-read and
//! the change re-applied.

use super::KubeClient;
use crate::api::mfa_core::{MfaDoc, SEALED_PREFIX, open_seed, seal_seed};
use anyhow::{Context, Result};
use k8s_openapi::ByteString;
use k8s_openapi::api::core::v1::Secret;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::PostParams;
use std::collections::BTreeMap;

pub const MFA_SECRET_NAME: &str = "veyron-mfa";
const MFA_KEY: &str = "mfa.json";
const MAX_RETRIES: usize = 6;

pub const MFA_KEY_SECRET_NAME: &str = "veyron-mfa-key";
const MFA_KEY_FIELD: &str = "key";

/// Parses the stored document. A missing Secret or key is an empty document, but a value that
/// is present and unreadable is an ERROR: treating it as empty would switch every second factor
/// off (fail open).
fn parse(secret: &Secret) -> Result<MfaDoc> {
    match secret.data.as_ref().and_then(|d| d.get(MFA_KEY)) {
        None => Ok(MfaDoc::default()),
        Some(b) => serde_json::from_slice(&b.0)
            .context("veyron-mfa is not readable; refusing to treat it as empty"),
    }
}

fn key_from_hex(h: &str) -> Option<[u8; 32]> {
    let b = hex::decode(h.trim()).ok()?;
    <[u8; 32]>::try_from(b.as_slice()).ok()
}

/// Opens every sealed seed (legacy plaintext seeds pass through). A seed that does not open is
/// an error, never an empty value.
fn open_all(doc: &mut MfaDoc, key: Option<&[u8; 32]>) -> Result<()> {
    for (name, u) in doc.users.iter_mut() {
        if u.totp_secret.starts_with(SEALED_PREFIX) {
            let key =
                key.context("veyron-mfa holds sealed seeds but the MFA key is unavailable")?;
            u.totp_secret = open_seed(key, name, &u.totp_secret).with_context(|| {
                format!("TOTP seed of '{name}' does not open (wrong key or tampered)")
            })?;
        }
    }
    Ok(())
}

fn seal_all(doc: &MfaDoc, key: Option<&[u8; 32]>) -> Result<MfaDoc> {
    let mut out = doc.clone();
    for (name, u) in out.users.iter_mut() {
        if u.totp_secret.is_empty() || u.totp_secret.starts_with(SEALED_PREFIX) {
            continue;
        }
        let key =
            key.context("the MFA key is unavailable; refusing to store a seed in plaintext")?;
        u.totp_secret = seal_seed(key, name, &u.totp_secret).context("seal TOTP seed")?;
    }
    Ok(out)
}

fn key_of(s: &Secret) -> Option<[u8; 32]> {
    let h = s
        .data
        .as_ref()
        .and_then(|d| d.get(MFA_KEY_FIELD))
        .map(|b| String::from_utf8_lossy(&b.0).to_string())
        .unwrap_or_default();
    key_from_hex(&h)
}

impl KubeClient {
    async fn mfa_api(&self, ns: &str) -> kube::Api<Secret> {
        kube::Api::namespaced(self.home_or_self().await.client.clone(), ns)
    }

    /// The 256-bit key that seals TOTP seeds: `VEYRON_MFA_KEY` (64 hex chars) when set, else
    /// the `veyron-mfa-key` Secret (created on first use when `create`). Separate from the
    /// session signing key so rotating sessions never strands the seeds.
    async fn mfa_key(&self, ns: &str, create: bool) -> Result<Option<[u8; 32]>> {
        if let Ok(v) = std::env::var("VEYRON_MFA_KEY") {
            if !v.trim().is_empty() {
                return key_from_hex(&v)
                    .map(Some)
                    .context("VEYRON_MFA_KEY must be 64 hex characters");
            }
        }
        let api = self.mfa_api(ns).await;
        match api.get(MFA_KEY_SECRET_NAME).await {
            Ok(s) => {
                return key_of(&s)
                    .map(Some)
                    .context("veyron-mfa-key is not a 64 hex character key");
            }
            Err(kube::Error::Api(e)) if e.code == 404 => {}
            Err(e) => return Err(e).context("read veyron-mfa-key secret"),
        }
        if !create {
            return Ok(None);
        }
        let hexkey = hex::encode(crate::api::mfa_core::random_key());
        let s = Secret {
            metadata: ObjectMeta {
                name: Some(MFA_KEY_SECRET_NAME.to_string()),
                namespace: Some(ns.to_string()),
                labels: Some(BTreeMap::from([(
                    "veyron.io/managed-by".to_string(),
                    "veyron".to_string(),
                )])),
                ..Default::default()
            },
            data: Some(BTreeMap::from([(
                MFA_KEY_FIELD.to_string(),
                ByteString(hexkey.into_bytes()),
            )])),
            ..Default::default()
        };
        match api.create(&PostParams::default(), &s).await {
            Ok(_) => {}
            // Another replica won the race: use its key.
            Err(kube::Error::Api(e)) if e.code == 409 => {}
            Err(e) => return Err(e).context("create veyron-mfa-key secret"),
        }
        let got = api
            .get(MFA_KEY_SECRET_NAME)
            .await
            .context("read veyron-mfa-key secret")?;
        key_of(&got)
            .map(Some)
            .context("veyron-mfa-key is not a 64 hex character key")
    }

    async fn decode_doc(&self, ns: &str, secret: &Secret) -> Result<MfaDoc> {
        let mut doc = parse(secret)?;
        if doc
            .users
            .values()
            .any(|u| u.totp_secret.starts_with(SEALED_PREFIX))
        {
            let key = self.mfa_key(ns, false).await?;
            open_all(&mut doc, key.as_ref())?;
        }
        Ok(doc)
    }

    /// The current MFA document (empty when nothing was ever enrolled). An error, never an
    /// empty document, when the stored one cannot be read.
    pub async fn mfa_load(&self, ns: &str) -> Result<MfaDoc> {
        match self.mfa_api(ns).await.get(MFA_SECRET_NAME).await {
            Ok(s) => self.decode_doc(ns, &s).await,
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
            let before = match existing.as_ref() {
                Some(s) => self.decode_doc(ns, s).await?,
                None => MfaDoc::default(),
            };
            let mut doc = before.clone();
            let out = f(&mut doc);
            if doc == before && existing.is_some() {
                return Ok(out);
            }
            let key = if doc.users.values().any(|u| !u.totp_secret.is_empty()) {
                self.mfa_key(ns, true).await?
            } else {
                None
            };
            let body = serde_json::to_vec(&seal_all(&doc, key.as_ref())?)
                .context("serialize veyron-mfa")?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::mfa_core::{UserMfa, random_key};

    fn secret_with(bytes: &[u8]) -> Secret {
        Secret {
            data: Some(BTreeMap::from([(
                MFA_KEY.to_string(),
                ByteString(bytes.to_vec()),
            )])),
            ..Default::default()
        }
    }

    #[test]
    fn unreadable_document_is_an_error_not_an_empty_one() {
        assert!(parse(&secret_with(b"{not json")).is_err());
        assert!(parse(&secret_with(b"")).is_err());
        assert_eq!(parse(&Secret::default()).unwrap(), MfaDoc::default());
        assert!(parse(&secret_with(br#"{"users":{}}"#)).is_ok());
    }

    #[test]
    fn seeds_are_sealed_on_write_and_open_on_read() {
        let key = random_key();
        let mut doc = MfaDoc::default();
        doc.users.insert(
            "alice".into(),
            UserMfa {
                totp_secret: "JBSWY3DPEHPK3PXP".into(),
                enabled: true,
                ..Default::default()
            },
        );
        let sealed = seal_all(&doc, Some(&key)).unwrap();
        let json = serde_json::to_string(&sealed).unwrap();
        assert!(!json.contains("JBSWY3DPEHPK3PXP"), "{json}");
        let mut back: MfaDoc = serde_json::from_str(&json).unwrap();
        open_all(&mut back, Some(&key)).unwrap();
        assert_eq!(back, doc);
        // no key: neither sealing a plaintext seed nor opening a sealed one is allowed
        assert!(seal_all(&doc, None).is_err());
        assert!(open_all(&mut sealed.clone(), None).is_err());
        // wrong key
        assert!(open_all(&mut sealed.clone(), Some(&random_key())).is_err());
        // a legacy plaintext seed still reads
        let mut legacy = doc.clone();
        open_all(&mut legacy, None).unwrap();
        assert_eq!(legacy, doc);
    }
}
