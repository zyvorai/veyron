// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The bearer token an identity provider uses to call `/scim/v2`.
//!
//! Only the SHA-256 of the token is stored (Secret `veyron-scim-token`). The token itself is
//! shown once, when it is created or rotated. It is accepted on `/scim/v2` and nowhere else: the
//! auth middleware answers 403 for it on every other path, and it is never offered to the API
//! key, session or OIDC checks. The token has 256 random bits, so an unsalted hash is enough.

use k8s_openapi::api::core::v1::Secret;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, DeleteParams, PostParams};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const TOKEN_SECRET: &str = "veyron-scim-token";
const FIELD: &str = "token.json";
pub const PREFIX: &str = "vscim_";
const CACHE_TTL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredToken {
    /// Hex SHA-256 of the token.
    pub hash: String,
    pub created_at: String,
    pub created_by: String,
}

impl StoredToken {
    /// A short non-secret handle (first 8 hash chars) to tell tokens apart.
    pub fn id(&self) -> String {
        self.hash.chars().take(8).collect()
    }
}

pub fn is_scim_token(s: &str) -> bool {
    s.starts_with(PREFIX)
}

/// Whether a request path belongs to the SCIM API (and only then may a SCIM token act).
pub fn is_scim_path(path: &str) -> bool {
    path == "/scim/v2" || path.starts_with("/scim/v2/")
}

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// A fresh token: `vscim_` plus 256 random bits, URL-safe.
pub fn generate() -> String {
    use base64::Engine;
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    format!(
        "{PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
    )
}

/// Constant-time equality (length is public: both sides are 64 hex chars).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Whether `token` matches the stored one.
pub fn matches(stored: &StoredToken, token: &str) -> bool {
    ct_eq(hash_token(token).as_bytes(), stored.hash.as_bytes())
}

static CACHE: Mutex<Option<(Instant, Option<StoredToken>)>> = Mutex::new(None);

fn clear_cache() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn api(client: &kube::Client, ns: &str) -> Api<Secret> {
    Api::namespaced(client.clone(), ns)
}

async fn read(client: &kube::Client, ns: &str) -> Result<Option<StoredToken>, String> {
    match api(client, ns).get_opt(TOKEN_SECRET).await {
        Ok(Some(s)) => {
            let raw = s
                .data
                .as_ref()
                .and_then(|d| d.get(FIELD))
                .map(|b| b.0.clone())
                .or_else(|| {
                    s.string_data
                        .as_ref()
                        .and_then(|d| d.get(FIELD))
                        .map(|v| v.clone().into_bytes())
                })
                .ok_or_else(|| "SCIM token record is empty".to_string())?;
            serde_json::from_slice(&raw)
                .map(Some)
                .map_err(|_| "SCIM token record is unreadable".to_string())
        }
        Ok(None) => Ok(None),
        Err(e) => Err(format!("could not read the SCIM token record: {e}")),
    }
}

/// Metadata of the current token (never the token or its hash).
pub async fn status(client: &kube::Client, ns: &str) -> Result<Option<StoredToken>, String> {
    read(client, ns).await
}

/// Creates or replaces the token. The previous token stops working at once on this replica and
/// within the cache TTL on others. Returns the plaintext token: the only time it exists.
pub async fn rotate(
    client: &kube::Client,
    ns: &str,
    actor: &str,
) -> Result<(String, StoredToken), String> {
    let token = generate();
    let stored = StoredToken {
        hash: hash_token(&token),
        created_at: chrono::Utc::now().to_rfc3339(),
        created_by: actor.to_string(),
    };
    let body = serde_json::to_string(&stored).map_err(|e| e.to_string())?;
    let a = api(client, ns);
    let secret = Secret {
        metadata: ObjectMeta {
            name: Some(TOKEN_SECRET.to_string()),
            namespace: Some(ns.to_string()),
            labels: Some(BTreeMap::from([(
                "veyron.io/managed-by".to_string(),
                "veyron".to_string(),
            )])),
            ..Default::default()
        },
        string_data: Some(BTreeMap::from([(FIELD.to_string(), body)])),
        ..Default::default()
    };
    let res = match a.create(&PostParams::default(), &secret).await {
        Err(kube::Error::Api(e)) if e.code == 409 => {
            a.replace(
                TOKEN_SECRET,
                &PostParams::default(),
                &Secret {
                    metadata: ObjectMeta {
                        resource_version: a
                            .get(TOKEN_SECRET)
                            .await
                            .map_err(|e| format!("could not replace the SCIM token: {e}"))?
                            .metadata
                            .resource_version,
                        ..secret.metadata.clone()
                    },
                    ..secret
                },
            )
            .await
        }
        other => other,
    };
    clear_cache();
    res.map_err(|e| format!("could not store the SCIM token: {e}"))?;
    Ok((token, stored))
}

/// Deletes the token. Returns false when there was none.
pub async fn revoke(client: &kube::Client, ns: &str) -> Result<bool, String> {
    let res = api(client, ns)
        .delete(TOKEN_SECRET, &DeleteParams::default())
        .await;
    clear_cache();
    match res {
        Ok(_) => Ok(true),
        Err(kube::Error::Api(e)) if e.code == 404 => Ok(false),
        Err(e) => Err(format!("could not revoke the SCIM token: {e}")),
    }
}

/// Whether `token` is the current SCIM token. Fails closed on any read error.
pub async fn authenticate(client: &kube::Client, ns: &str, token: &str) -> bool {
    let cached = {
        let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        c.as_ref()
            .filter(|(at, _)| at.elapsed() < CACHE_TTL)
            .map(|(_, t)| t.clone())
    };
    let stored = match cached {
        Some(t) => t,
        None => match read(client, ns).await {
            Ok(t) => {
                *CACHE.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((Instant::now(), t.clone()));
                t
            }
            Err(e) => {
                log::warn!("scim token check: {e}");
                return false;
            }
        },
    };
    stored.is_some_and(|s| matches(&s, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_prefixed_long_and_unique() {
        let (a, b) = (generate(), generate());
        assert!(is_scim_token(&a) && a.len() >= 49);
        assert_ne!(a, b);
        assert!(!is_scim_token("vk_abc"));
    }

    #[test]
    fn only_the_hash_matches() {
        let t = generate();
        let s = StoredToken {
            hash: hash_token(&t),
            created_at: String::new(),
            created_by: String::new(),
        };
        assert!(matches(&s, &t));
        assert!(!matches(&s, &generate()));
        assert!(!matches(&s, &s.hash), "the hash itself is not a credential");
        assert!(!matches(&s, ""));
        assert!(!serde_json::to_string(&s).unwrap().contains(&t));
        assert_eq!(s.id().len(), 8);
    }

    #[test]
    fn scim_paths_are_exact() {
        assert!(is_scim_path("/scim/v2"));
        assert!(is_scim_path("/scim/v2/Users"));
        assert!(is_scim_path(
            "/scim/v2/Users/abc?filter=x".split('?').next().unwrap()
        ));
        for p in [
            "/scim/v2x",
            "/scim",
            "/api/v1/scim/v2/Users",
            "/scim/v20/Users",
            "//scim/v2/Users",
            "/api/v1/vms",
        ] {
            assert!(!is_scim_path(p), "{p}");
        }
    }

    #[test]
    fn ct_eq_behaves() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }
}
