// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Persistent signing key for console session tokens.
//!
//! When `VEYRON_JWT_SECRET` is not provided, the key lives in one Secret
//! (`veyron-session-key`, key `signing-key`) in the Veyron namespace so admin sessions survive an
//! API restart. It is created from the OS CSPRNG when absent. If the Secret cannot be read or
//! created (for example RBAC), startup continues with a per-process random key and a warning:
//! sessions then end on restart, exactly as before. The key is never logged.
//! Rotate by deleting the Secret and restarting the API.

use super::KubeClient;
use k8s_openapi::ByteString;
use k8s_openapi::api::core::v1::Secret;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::PostParams;
use rand::RngCore;
use rand::rngs::OsRng;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub const SESSION_KEY_SECRET_NAME: &str = "veyron-session-key";
pub const SESSION_KEY_FIELD: &str = "signing-key";
/// Minimum accepted key length in bytes.
pub const MIN_KEY_LEN: usize = 32;

static SESSION_KEY: OnceLock<String> = OnceLock::new();

/// The secret session tokens are signed with: an explicit `VEYRON_JWT_SECRET` wins, otherwise the
/// key resolved at startup by [`init`].
pub fn signing_secret() -> Option<String> {
    std::env::var("VEYRON_JWT_SECRET")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| SESSION_KEY.get().cloned())
}

/// Where the key is kept. Injectable so the load-or-create logic is testable without a cluster.
// Only implemented and awaited inside this crate, so no `Send` bound needs to be named on the futures.
#[allow(async_fn_in_trait)]
pub trait SessionKeyStore {
    /// `Ok(None)` when the Secret (or its field) does not exist.
    async fn get(&self) -> Result<Option<String>, String>;
    /// Create the Secret. `Ok(false)` when it already exists (lost a race with another replica).
    async fn create(&self, key: &str) -> Result<bool, String>;
}

/// 256 random bits from the OS CSPRNG, hex encoded.
pub fn generate_key() -> String {
    let mut b = [0u8; 32];
    OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

fn valid(key: &str) -> bool {
    key.trim().len() >= MIN_KEY_LEN
}

/// Read the stored key, creating it when absent. A stored key that is too short is an error and
/// is left untouched rather than overwritten.
pub async fn load_or_create<S: SessionKeyStore>(
    store: &S,
    generate: impl Fn() -> String,
) -> Result<String, String> {
    if let Some(k) = store.get().await? {
        return if valid(&k) {
            Ok(k.trim().to_string())
        } else {
            Err(format!(
                "{SESSION_KEY_SECRET_NAME}/{SESSION_KEY_FIELD} is shorter than {MIN_KEY_LEN} bytes"
            ))
        };
    }
    let fresh = generate();
    if !valid(&fresh) {
        return Err("generated key too short".into());
    }
    if store.create(&fresh).await? {
        return Ok(fresh);
    }
    // Another replica created it first: use theirs so every replica signs with the same key.
    match store.get().await? {
        Some(k) if valid(&k) => Ok(k.trim().to_string()),
        _ => Err("session key Secret exists but holds no usable key".into()),
    }
}

/// Never fails: falls back to a per-process random key (warning) when the store is unusable.
pub async fn resolve<S: SessionKeyStore>(store: &S, generate: impl Fn() -> String) -> String {
    match load_or_create(store, &generate).await {
        Ok(k) => k,
        Err(e) => {
            log::warn!(
                "session signing key not persisted ({e}); using an in-memory key, sessions will end when the API restarts. Grant get/create on Secret {SESSION_KEY_SECRET_NAME} to fix"
            );
            generate()
        }
    }
}

/// Startup hook. Does nothing when `VEYRON_JWT_SECRET` is set (the operator owns that key).
pub async fn init(client: &KubeClient, namespace: &str) {
    if std::env::var("VEYRON_JWT_SECRET").is_ok_and(|v| !v.trim().is_empty()) {
        return;
    }
    let store = KubeSessionKeyStore {
        client: client.client(),
        namespace: namespace.to_string(),
    };
    let key = resolve(&store, generate_key).await;
    let _ = SESSION_KEY.set(key);
}

pub struct KubeSessionKeyStore {
    client: kube::Client,
    namespace: String,
}

impl SessionKeyStore for KubeSessionKeyStore {
    async fn get(&self) -> Result<Option<String>, String> {
        let api: kube::Api<Secret> = kube::Api::namespaced(self.client.clone(), &self.namespace);
        match api.get(SESSION_KEY_SECRET_NAME).await {
            Ok(s) => Ok(s
                .data
                .and_then(|d| d.get(SESSION_KEY_FIELD).cloned())
                .and_then(|b| String::from_utf8(b.0).ok())),
            Err(kube::Error::Api(e)) if e.code == 404 => Ok(None),
            Err(e) => Err(format!("read secret: {e}")),
        }
    }

    async fn create(&self, key: &str) -> Result<bool, String> {
        let api: kube::Api<Secret> = kube::Api::namespaced(self.client.clone(), &self.namespace);
        let secret = Secret {
            metadata: ObjectMeta {
                name: Some(SESSION_KEY_SECRET_NAME.to_string()),
                namespace: Some(self.namespace.clone()),
                labels: Some(BTreeMap::from([(
                    "veyron.io/managed-by".to_string(),
                    "veyron".to_string(),
                )])),
                ..Default::default()
            },
            data: Some(BTreeMap::from([(
                SESSION_KEY_FIELD.to_string(),
                ByteString(key.as_bytes().to_vec()),
            )])),
            type_: Some("Opaque".to_string()),
            ..Default::default()
        };
        match api.create(&PostParams::default(), &secret).await {
            Ok(_) => Ok(true),
            Err(kube::Error::Api(e)) if e.code == 409 => Ok(false),
            Err(e) => Err(format!("create secret: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        stored: Mutex<Option<String>>,
        /// Value another replica writes between our get and create.
        race: Option<String>,
        fail_get: bool,
        fail_create: bool,
        creates: Mutex<u32>,
    }

    impl SessionKeyStore for Fake {
        async fn get(&self) -> Result<Option<String>, String> {
            if self.fail_get {
                return Err("forbidden".into());
            }
            Ok(self.stored.lock().unwrap().clone())
        }
        async fn create(&self, key: &str) -> Result<bool, String> {
            *self.creates.lock().unwrap() += 1;
            if self.fail_create {
                return Err("forbidden".into());
            }
            let mut s = self.stored.lock().unwrap();
            if let Some(r) = &self.race {
                *s = Some(r.clone());
                return Ok(false);
            }
            *s = Some(key.to_string());
            Ok(true)
        }
    }

    const K: &str = "0123456789abcdef0123456789abcdef";

    #[tokio::test]
    async fn creates_once_then_reuses() {
        let f = Fake::default();
        let a = load_or_create(&f, generate_key).await.unwrap();
        let b = load_or_create(&f, generate_key).await.unwrap();
        assert_eq!(a, b);
        assert!(a.len() >= MIN_KEY_LEN);
        assert_eq!(*f.creates.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn existing_key_is_used_without_creating() {
        let f = Fake {
            stored: Mutex::new(Some(format!("{K}\n"))),
            ..Default::default()
        };
        assert_eq!(load_or_create(&f, generate_key).await.unwrap(), K);
        assert_eq!(*f.creates.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn short_stored_key_is_an_error_and_not_overwritten() {
        let f = Fake {
            stored: Mutex::new(Some("short".into())),
            ..Default::default()
        };
        assert!(load_or_create(&f, generate_key).await.is_err());
        assert_eq!(f.stored.lock().unwrap().as_deref(), Some("short"));
        assert_eq!(*f.creates.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn losing_a_create_race_adopts_the_winner() {
        let f = Fake {
            race: Some(K.into()),
            ..Default::default()
        };
        assert_eq!(load_or_create(&f, generate_key).await.unwrap(), K);
    }

    #[tokio::test]
    async fn resolve_falls_back_instead_of_failing() {
        for f in [
            Fake {
                fail_get: true,
                ..Default::default()
            },
            Fake {
                fail_create: true,
                ..Default::default()
            },
        ] {
            let k = resolve(&f, generate_key).await;
            assert!(k.len() >= MIN_KEY_LEN);
        }
    }

    #[test]
    fn generated_keys_are_long_and_distinct() {
        let (a, b) = (generate_key(), generate_key());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }
}
