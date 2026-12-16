// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Export and restore of Veyron's own configuration (not VM data).
//!
//! A bundle is one JSON document: a manifest (Veyron version, time, the object list with a SHA-256
//! per object, whether it is encrypted) and the objects. The objects are the ConfigMaps (and, only
//! when asked for with a passphrase, the Secrets) on an explicit allow-list in the Veyron
//! namespace; see [`ALLOWED_CONFIGMAP_TYPES`] and friends, and `docs/state-backup.md`.
//!
//! Encryption: AES-256-GCM (ring) with a key derived from the passphrase by Argon2id. The whole
//! object list is sealed as one blob and the manifest is bound to it as associated data, so a
//! changed manifest, a changed object or a wrong passphrase all fail to open. Secrets are never
//! written to a plain bundle, and neither the passphrase nor any value is logged or put in an error.
//!
//! Restore is create-or-update only. It never deletes, skips objects changed after the bundle was
//! taken unless `overwrite`, and never touches an API key record that already exists.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use k8s_openapi::ByteString;
use k8s_openapi::api::core::v1::{ConfigMap, Secret};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, ListParams, PostParams};
use ring::aead;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const FORMAT: &str = "veyron-state-backup/v1";
pub const TYPE_LABEL: &str = "veyron.io/type";
pub const MIN_PASSPHRASE_LEN: usize = 12;
pub const KIND_CM: &str = "ConfigMap";
pub const KIND_SECRET: &str = "Secret";
const ALG: &str = "AES-256-GCM";
const KDF: &str = "argon2id";
const M_COST: u32 = 19 * 1024;
const T_COST: u32 = 2;
const P_COST: u32 = 1;
/// A bundle may name its own KDF cost; refuse absurd values so a crafted file cannot exhaust memory.
const MAX_M_COST: u32 = 256 * 1024;
const MAX_T_COST: u32 = 10;
const MAX_P_COST: u32 = 8;

/// ConfigMaps with one of these `veyron.io/type` labels are backed up.
pub const ALLOWED_CONFIGMAP_TYPES: &[&str] = &[
    "alert-rule",
    "autoscaler-policy",
    "balancer",
    "budget",
    "dashboard",
    "gitops",
    "group",
    "import-mapping",
    "machine-group",
    "notification-channel",
    "power-schedule",
    "snapshot-schedule",
    "tenant",
    "webhook",
    "workflow",
    "automation-rule",
    "ai-mcp-servers",
];
/// ConfigMaps backed up by name (single-object settings), whatever their labels.
pub const ALLOWED_CONFIGMAP_NAMES: &[&str] = &[
    "veyron-self-healing-policy",
    "veyron-balancer",
    "veyron-ai-llm",
    "veyron-ai-mcp-servers",
    "veyron-sla-targets",
    "veyron-status-page",
];
/// Never backed up even when a label would match: runtime state, not configuration.
pub const EXCLUDED_NAMES: &[&str] = &["veyron-balancer-state"];
/// Secrets with this `veyron.io/type` label are backed up (only with a passphrase).
pub const ALLOWED_SECRET_TYPES: &[&str] = &["notification-channel-secret", "ai-mcp-servers"];
/// Secrets backed up by name (only with a passphrase).
pub const ALLOWED_SECRET_NAMES: &[&str] = &[
    "veyron-api-keys",
    "veyron-users",
    "veyron-ai-llm",
    "veyron-ai-mcp-tokens",
];
const API_KEYS: &str = "veyron-api-keys";
const USERS: &str = "veyron-users";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupError {
    /// The request is wrong (400).
    Invalid(String),
    /// The passphrase is missing, too short, or does not open the bundle (400/403 by caller).
    Passphrase(String),
    /// The bundle does not match its manifest (400).
    Tampered(String),
    /// The cluster could not be read or written (502).
    Cluster(String),
    /// The cluster changed since the preview (409).
    Changed(String),
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackupError::Invalid(m)
            | BackupError::Passphrase(m)
            | BackupError::Tampered(m)
            | BackupError::Cluster(m)
            | BackupError::Changed(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for BackupError {}

/// One stored object. For a Secret every data value is base64 (as Kubernetes holds it); for a
/// ConfigMap it is the text itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Object {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub data: BTreeMap<String, String>,
    /// When the live object was last written (RFC 3339), if the cluster says. Not compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

impl Object {
    fn key(&self) -> (String, String) {
        (self.kind.clone(), self.name.clone())
    }

    fn same_content(&self, other: &Object) -> bool {
        self.labels == other.labels && self.data == other.data
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestObject {
    pub kind: String,
    pub name: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cipher {
    pub alg: String,
    pub kdf: String,
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    pub salt: String,
    pub nonce: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub veyron_version: String,
    pub created_at: String,
    pub namespace: String,
    pub encrypted: bool,
    pub includes_secrets: bool,
    pub objects: Vec<ManifestObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cipher: Option<Cipher>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    pub manifest: Manifest,
    /// Present in a plain bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objects: Option<Vec<Object>>,
    /// Present in an encrypted bundle: base64 of the sealed object list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ciphertext: Option<String>,
}

// ---------------------------------------------------------------- allow-list

/// Whether this object is on the allow-list of things a backup holds and a restore may write.
pub fn allowed(kind: &str, name: &str, labels: &BTreeMap<String, String>) -> bool {
    let ty = labels.get(TYPE_LABEL).map(String::as_str).unwrap_or("");
    match kind {
        KIND_CM => {
            !EXCLUDED_NAMES.contains(&name)
                && (ALLOWED_CONFIGMAP_NAMES.contains(&name)
                    || ALLOWED_CONFIGMAP_TYPES.contains(&ty))
        }
        KIND_SECRET => ALLOWED_SECRET_NAMES.contains(&name) || ALLOWED_SECRET_TYPES.contains(&ty),
        _ => false,
    }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 253
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
}

/// The objects a backup holds: the allow-listed ones of `found`, sorted. Secrets only if asked.
pub fn select(found: Vec<Object>, include_secrets: bool) -> Vec<Object> {
    let mut out: Vec<Object> = found
        .into_iter()
        .filter(|o| {
            (include_secrets || o.kind != KIND_SECRET) && allowed(&o.kind, &o.name, &o.labels)
        })
        .collect();
    out.sort_by_key(Object::key);
    out
}

// ---------------------------------------------------------------- hashing and sealing

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn object_hash(o: &Object) -> String {
    sha256_hex(&serde_json::to_vec(o).unwrap_or_default())
}

fn manifest_bytes(m: &Manifest) -> Vec<u8> {
    serde_json::to_vec(m).unwrap_or_default()
}

/// Hash of the manifest: what a preview hash is tied to.
pub fn manifest_hash(m: &Manifest) -> String {
    sha256_hex(&manifest_bytes(m))
}

fn derive_key(passphrase: &str, c: &Cipher) -> Result<[u8; 32], BackupError> {
    if c.alg != ALG || c.kdf != KDF {
        return Err(BackupError::Invalid(format!(
            "unsupported cipher {}/{}",
            c.alg, c.kdf
        )));
    }
    if c.m_cost > MAX_M_COST || c.t_cost > MAX_T_COST || c.p_cost > MAX_P_COST {
        return Err(BackupError::Invalid(
            "the bundle asks for key-derivation settings that are too expensive".into(),
        ));
    }
    let salt = hex::decode(&c.salt).map_err(|_| BackupError::Invalid("bad salt".into()))?;
    let params = argon2::Params::new(c.m_cost, c.t_cost, c.p_cost, Some(32))
        .map_err(|_| BackupError::Invalid("bad key-derivation settings".into()))?;
    let mut key = [0u8; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), &salt, &mut key)
        .map_err(|_| BackupError::Invalid("key derivation failed".into()))?;
    Ok(key)
}

fn check_passphrase(p: &str) -> Result<(), BackupError> {
    if p.chars().count() < MIN_PASSPHRASE_LEN {
        return Err(BackupError::Passphrase(format!(
            "the passphrase must be at least {MIN_PASSPHRASE_LEN} characters"
        )));
    }
    Ok(())
}

fn random(n: usize) -> Result<Vec<u8>, BackupError> {
    use ring::rand::SecureRandom;
    let mut b = vec![0u8; n];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| BackupError::Invalid("no random source".into()))?;
    Ok(b)
}

fn seal(key: &[u8; 32], nonce: &[u8], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, BackupError> {
    let k = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, key)
            .map_err(|_| BackupError::Invalid("bad key".into()))?,
    );
    let n = aead::Nonce::try_assume_unique_for_key(nonce)
        .map_err(|_| BackupError::Invalid("bad nonce".into()))?;
    let mut buf = plain.to_vec();
    k.seal_in_place_append_tag(n, aead::Aad::from(aad), &mut buf)
        .map_err(|_| BackupError::Invalid("encryption failed".into()))?;
    Ok(buf)
}

fn open_sealed(key: &[u8; 32], nonce: &[u8], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let k = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).ok()?);
    let n = aead::Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut buf = sealed.to_vec();
    let plain = k.open_in_place(n, aead::Aad::from(aad), &mut buf).ok()?;
    Some(plain.to_vec())
}

// ---------------------------------------------------------------- build and open

/// Build a bundle from the allow-listed `objects`. A passphrase encrypts it; Secrets in `objects`
/// are refused without one.
pub fn build(
    objects: Vec<Object>,
    namespace: &str,
    passphrase: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Bundle, BackupError> {
    let has_secrets = objects.iter().any(|o| o.kind == KIND_SECRET);
    if has_secrets && passphrase.is_none_or(str::is_empty) {
        return Err(BackupError::Passphrase(
            "Secrets are only exported with a passphrase".into(),
        ));
    }
    if let Some(p) = passphrase.filter(|p| !p.is_empty()) {
        check_passphrase(p)?;
    }
    let mut objects = objects;
    objects.sort_by_key(Object::key);
    let mut manifest = Manifest {
        format: FORMAT.into(),
        veyron_version: env!("CARGO_PKG_VERSION").into(),
        created_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        namespace: namespace.into(),
        encrypted: false,
        includes_secrets: has_secrets,
        objects: objects
            .iter()
            .map(|o| ManifestObject {
                kind: o.kind.clone(),
                name: o.name.clone(),
                sha256: object_hash(o),
            })
            .collect(),
        cipher: None,
    };
    match passphrase.filter(|p| !p.is_empty()) {
        None => Ok(Bundle {
            manifest,
            objects: Some(objects),
            ciphertext: None,
        }),
        Some(p) => {
            let cipher = Cipher {
                alg: ALG.into(),
                kdf: KDF.into(),
                m_cost: M_COST,
                t_cost: T_COST,
                p_cost: P_COST,
                salt: hex::encode(random(16)?),
                nonce: hex::encode(random(12)?),
            };
            let key = derive_key(p, &cipher)?;
            manifest.encrypted = true;
            manifest.cipher = Some(cipher.clone());
            let plain = serde_json::to_vec(&objects)
                .map_err(|_| BackupError::Invalid("could not encode the objects".into()))?;
            let nonce = hex::decode(&cipher.nonce).unwrap_or_default();
            let sealed = seal(&key, &nonce, &manifest_bytes(&manifest), &plain)?;
            Ok(Bundle {
                manifest,
                objects: None,
                ciphertext: Some(B64.encode(sealed)),
            })
        }
    }
}

/// The verified objects in a bundle: decrypted if needed, every hash checked against the manifest,
/// every object on the allow-list. Refuses a bundle that was changed.
pub fn open(b: &Bundle, passphrase: Option<&str>) -> Result<Vec<Object>, BackupError> {
    let m = &b.manifest;
    if m.format != FORMAT {
        return Err(BackupError::Invalid(format!(
            "unsupported bundle format '{}'",
            m.format.chars().take(40).collect::<String>()
        )));
    }
    let objects: Vec<Object> = if m.encrypted {
        let cipher = m.cipher.as_ref().ok_or_else(|| {
            BackupError::Tampered("an encrypted bundle without cipher settings".into())
        })?;
        if b.objects.is_some() {
            return Err(BackupError::Tampered(
                "an encrypted bundle must not carry plain objects".into(),
            ));
        }
        let p = passphrase.filter(|p| !p.is_empty()).ok_or_else(|| {
            BackupError::Passphrase("this bundle is encrypted: a passphrase is required".into())
        })?;
        let key = derive_key(p, cipher)?;
        let nonce =
            hex::decode(&cipher.nonce).map_err(|_| BackupError::Invalid("bad nonce".into()))?;
        let sealed = B64
            .decode(b.ciphertext.as_deref().unwrap_or_default())
            .map_err(|_| BackupError::Invalid("the ciphertext is not valid base64".into()))?;
        let plain = open_sealed(&key, &nonce, &manifest_bytes(m), &sealed).ok_or_else(|| {
            BackupError::Passphrase(
                "wrong passphrase, or the bundle was changed after it was written".into(),
            )
        })?;
        serde_json::from_slice(&plain)
            .map_err(|_| BackupError::Tampered("the decrypted objects are not valid".into()))?
    } else {
        if b.ciphertext.is_some() || m.cipher.is_some() {
            return Err(BackupError::Tampered(
                "a plain bundle must not carry ciphertext".into(),
            ));
        }
        b.objects
            .clone()
            .ok_or_else(|| BackupError::Invalid("the bundle has no objects".into()))?
    };
    verify(m, &objects)?;
    Ok(objects)
}

fn verify(m: &Manifest, objects: &[Object]) -> Result<(), BackupError> {
    if objects.len() != m.objects.len() {
        return Err(BackupError::Tampered(
            "the objects do not match the manifest (different count)".into(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for o in objects {
        if !seen.insert(o.key()) {
            return Err(BackupError::Tampered(format!(
                "{} {} appears twice",
                o.kind, o.name
            )));
        }
        let Some(entry) = m
            .objects
            .iter()
            .find(|e| e.kind == o.kind && e.name == o.name)
        else {
            return Err(BackupError::Tampered(format!(
                "{} {} is not in the manifest",
                o.kind, o.name
            )));
        };
        if entry.sha256 != object_hash(o) {
            return Err(BackupError::Tampered(format!(
                "{} {} does not match its manifest hash",
                o.kind, o.name
            )));
        }
        if !valid_name(&o.name) || !allowed(&o.kind, &o.name, &o.labels) {
            return Err(BackupError::Invalid(format!(
                "{} {} is not something a state backup may hold",
                o.kind,
                o.name.chars().take(80).collect::<String>()
            )));
        }
        if o.kind == KIND_SECRET && !m.encrypted {
            return Err(BackupError::Tampered(
                "a plain bundle must not hold Secrets".into(),
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- store

/// The cluster as a backup sees it. Tests use an in-memory one.
#[allow(async_fn_in_trait)]
pub trait Store {
    /// Every ConfigMap (and, when asked, Opaque Secret) in the namespace. Unfiltered.
    async fn list(&self, secrets: bool) -> Result<Vec<Object>, String>;
    async fn get(&self, kind: &str, name: &str) -> Result<Option<Object>, String>;
    /// Create, or update the existing object's labels and data in place.
    async fn put(&self, obj: &Object) -> Result<(), String>;
}

pub struct KubeStore {
    client: kube::Client,
    ns: String,
}

impl KubeStore {
    pub fn new(client: kube::Client, ns: &str) -> Self {
        Self {
            client,
            ns: ns.to_string(),
        }
    }
}

fn modified_of(m: &ObjectMeta) -> Option<String> {
    let created = m.creation_timestamp.as_ref().map(|t| t.0);
    let written = m
        .managed_fields
        .iter()
        .flatten()
        .filter_map(|f| f.time.as_ref().map(|t| t.0))
        .max();
    created
        .into_iter()
        .chain(written)
        .max()
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

fn from_cm(cm: ConfigMap) -> Object {
    Object {
        kind: KIND_CM.into(),
        name: cm.metadata.name.clone().unwrap_or_default(),
        labels: cm.metadata.labels.clone().unwrap_or_default(),
        data: cm.data.unwrap_or_default(),
        modified: modified_of(&cm.metadata),
    }
}

fn from_secret(s: Secret) -> Object {
    Object {
        kind: KIND_SECRET.into(),
        name: s.metadata.name.clone().unwrap_or_default(),
        labels: s.metadata.labels.clone().unwrap_or_default(),
        data: s
            .data
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k, B64.encode(v.0)))
            .collect(),
        modified: modified_of(&s.metadata),
    }
}

fn is_opaque(s: &Secret) -> bool {
    s.type_.as_deref().is_none_or(|t| t == "Opaque")
}

fn kube_err(what: &str, e: kube::Error) -> String {
    match e {
        kube::Error::Api(a) => format!("{what}: {} ({})", a.reason, a.code),
        other => format!("{what}: {other}"),
    }
}

impl Store for KubeStore {
    async fn list(&self, secrets: bool) -> Result<Vec<Object>, String> {
        let mut out: Vec<Object> = Api::<ConfigMap>::namespaced(self.client.clone(), &self.ns)
            .list(&ListParams::default())
            .await
            .map_err(|e| kube_err("could not list ConfigMaps", e))?
            .items
            .into_iter()
            .map(from_cm)
            .collect();
        if secrets {
            out.extend(
                Api::<Secret>::namespaced(self.client.clone(), &self.ns)
                    .list(&ListParams::default())
                    .await
                    .map_err(|e| kube_err("could not list Secrets", e))?
                    .items
                    .into_iter()
                    .filter(is_opaque)
                    .map(from_secret),
            );
        }
        Ok(out)
    }

    async fn get(&self, kind: &str, name: &str) -> Result<Option<Object>, String> {
        let c = self.client.clone();
        match kind {
            KIND_CM => Api::<ConfigMap>::namespaced(c, &self.ns)
                .get_opt(name)
                .await
                .map(|o| o.map(from_cm))
                .map_err(|e| kube_err("could not read a ConfigMap", e)),
            KIND_SECRET => Api::<Secret>::namespaced(c, &self.ns)
                .get_opt(name)
                .await
                .map(|o| o.filter(is_opaque).map(from_secret))
                .map_err(|e| kube_err("could not read a Secret", e)),
            _ => Err("unsupported kind".into()),
        }
    }

    async fn put(&self, obj: &Object) -> Result<(), String> {
        let c = self.client.clone();
        let pp = PostParams::default();
        let meta = |rv: Option<String>, mut labels: BTreeMap<String, String>| {
            labels.extend(obj.labels.clone());
            ObjectMeta {
                name: Some(obj.name.clone()),
                namespace: Some(self.ns.clone()),
                labels: Some(labels),
                resource_version: rv,
                ..Default::default()
            }
        };
        match obj.kind.as_str() {
            KIND_CM => {
                let api = Api::<ConfigMap>::namespaced(c, &self.ns);
                match api
                    .get_opt(&obj.name)
                    .await
                    .map_err(|e| kube_err("read", e))?
                {
                    Some(live) => {
                        let mut cm = live.clone();
                        cm.metadata = meta(
                            live.metadata.resource_version.clone(),
                            live.metadata.labels.clone().unwrap_or_default(),
                        );
                        cm.data = Some(obj.data.clone());
                        api.replace(&obj.name, &pp, &cm)
                            .await
                            .map_err(|e| kube_err("could not update a ConfigMap", e))?;
                    }
                    None => {
                        let cm = ConfigMap {
                            metadata: meta(None, BTreeMap::new()),
                            data: Some(obj.data.clone()),
                            ..Default::default()
                        };
                        api.create(&pp, &cm)
                            .await
                            .map_err(|e| kube_err("could not create a ConfigMap", e))?;
                    }
                }
            }
            KIND_SECRET => {
                let mut data = BTreeMap::new();
                for (k, v) in &obj.data {
                    let raw = B64
                        .decode(v)
                        .map_err(|_| "a Secret value is not base64".to_string())?;
                    data.insert(k.clone(), ByteString(raw));
                }
                let api = Api::<Secret>::namespaced(c, &self.ns);
                match api
                    .get_opt(&obj.name)
                    .await
                    .map_err(|e| kube_err("read", e))?
                {
                    Some(live) => {
                        let mut s = live.clone();
                        s.metadata = meta(
                            live.metadata.resource_version.clone(),
                            live.metadata.labels.clone().unwrap_or_default(),
                        );
                        s.data = Some(data);
                        api.replace(&obj.name, &pp, &s)
                            .await
                            .map_err(|e| kube_err("could not update a Secret", e))?;
                    }
                    None => {
                        let s = Secret {
                            metadata: meta(None, BTreeMap::new()),
                            data: Some(data),
                            ..Default::default()
                        };
                        api.create(&pp, &s)
                            .await
                            .map_err(|e| kube_err("could not create a Secret", e))?;
                    }
                }
            }
            _ => return Err("unsupported kind".into()),
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- export

/// What a backup would hold, without any values.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Listing {
    pub kind: String,
    pub name: String,
}

pub async fn listing(
    store: &impl Store,
    include_secrets: bool,
) -> Result<Vec<Listing>, BackupError> {
    let found = store
        .list(include_secrets)
        .await
        .map_err(BackupError::Cluster)?;
    Ok(select(found, include_secrets)
        .into_iter()
        .map(|o| Listing {
            kind: o.kind,
            name: o.name,
        })
        .collect())
}

pub async fn export(
    store: &impl Store,
    namespace: &str,
    include_secrets: bool,
    passphrase: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Bundle, BackupError> {
    if include_secrets && passphrase.is_none_or(str::is_empty) {
        return Err(BackupError::Passphrase(
            "include_secrets needs a passphrase: Secrets are only exported encrypted".into(),
        ));
    }
    let found = store
        .list(include_secrets)
        .await
        .map_err(BackupError::Cluster)?;
    build(select(found, include_secrets), namespace, passphrase, now)
}

// ---------------------------------------------------------------- preview and restore

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub kind: String,
    pub name: String,
    /// create | update | merge | unchanged | skip-newer | skip-protected
    pub action: String,
    /// For `merge`: records the bundle adds.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub added: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub create: usize,
    pub update: usize,
    pub merge: usize,
    pub unchanged: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub items: Vec<Item>,
    pub counts: Counts,
    pub overwrite: bool,
    pub encrypted: bool,
    pub created_at: String,
    pub veyron_version: String,
    pub preview_hash: String,
}

/// Records of a Secret that holds a JSON list: (data key, field that identifies a record).
fn record_list(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        API_KEYS => Some(("keys.json", "id")),
        USERS => Some(("users.json", "username")),
        _ => None,
    }
}

fn decode_records(o: &Object, key: &str) -> Vec<serde_json::Value> {
    o.data
        .get(key)
        .and_then(|v| B64.decode(v).ok())
        .and_then(|raw| serde_json::from_slice::<Vec<serde_json::Value>>(&raw).ok())
        .unwrap_or_default()
}

/// Merge the bundle's records of an API-key or user Secret into the live ones. An existing API
/// key is never replaced (its hash material stays as it is); an existing user is replaced only
/// with `overwrite`. Returns the merged object and how many records it adds or replaces.
fn merge_records(live: &Object, bundle: &Object, overwrite: bool) -> (Object, usize) {
    let Some((key, id)) = record_list(&bundle.name) else {
        return (live.clone(), 0);
    };
    let mut records = decode_records(live, key);
    let mut changed = 0;
    for rec in decode_records(bundle, key) {
        let Some(rid) = rec.get(id).and_then(|v| v.as_str()).map(str::to_string) else {
            continue;
        };
        match records
            .iter()
            .position(|r| r.get(id).and_then(|v| v.as_str()) == Some(rid.as_str()))
        {
            None => {
                records.push(rec);
                changed += 1;
            }
            Some(i) if overwrite && bundle.name == USERS && records[i] != rec => {
                records[i] = rec;
                changed += 1;
            }
            Some(_) => {}
        }
    }
    let mut merged = live.clone();
    if changed > 0 {
        merged.data.insert(
            key.to_string(),
            B64.encode(serde_json::to_vec(&records).unwrap_or_default()),
        );
    }
    (merged, changed)
}

fn newer_than(live: &Object, created_at: &str) -> bool {
    match (
        live.modified
            .as_deref()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()),
        chrono::DateTime::parse_from_rfc3339(created_at).ok(),
    ) {
        (Some(l), Some(b)) => l > b,
        _ => false,
    }
}

/// The object to write for one bundle object, or why it is skipped.
fn decide(
    bundle: &Object,
    live: Option<&Object>,
    created_at: &str,
    overwrite: bool,
) -> (Item, Option<Object>) {
    let item = |action: &str, added: usize, reason: &str| Item {
        kind: bundle.kind.clone(),
        name: bundle.name.clone(),
        action: action.into(),
        added,
        reason: reason.into(),
    };
    let Some(live) = live else {
        return (item("create", 0, ""), Some(bundle.clone()));
    };
    if !allowed(&live.kind, &live.name, &live.labels) {
        return (
            item(
                "skip-protected",
                0,
                "a live object of this name is not part of Veyron's configuration",
            ),
            None,
        );
    }
    if record_list(&bundle.name).is_some() && bundle.kind == KIND_SECRET {
        let (merged, n) = merge_records(live, bundle, overwrite);
        return if n == 0 {
            (item("unchanged", 0, "no record to add"), None)
        } else {
            (item("merge", n, ""), Some(merged))
        };
    }
    if live.same_content(bundle) {
        return (item("unchanged", 0, ""), None);
    }
    if !overwrite && newer_than(live, created_at) {
        return (
            item(
                "skip-newer",
                0,
                "changed in the cluster after the bundle was taken; use overwrite to replace it",
            ),
            None,
        );
    }
    let mut next = bundle.clone();
    // Keep labels the bundle does not know about; the bundle's win on conflict.
    let mut labels = live.labels.clone();
    labels.extend(bundle.labels.clone());
    next.labels = labels;
    (item("update", 0, ""), Some(next))
}

fn hash_preview(m: &Manifest, items: &[Item], overwrite: bool) -> String {
    let mut h = Sha256::new();
    h.update(manifest_hash(m).as_bytes());
    h.update([overwrite as u8]);
    for i in items {
        h.update(format!("|{}/{}={}+{}", i.kind, i.name, i.action, i.added));
    }
    hex::encode(h.finalize())
}

/// Diff the opened bundle against the live cluster. Writes nothing.
pub async fn preview(
    store: &impl Store,
    bundle: &Bundle,
    objects: &[Object],
    overwrite: bool,
) -> Result<(Preview, Vec<Object>), BackupError> {
    let mut items = Vec::new();
    let mut writes = Vec::new();
    for o in objects {
        let live = store
            .get(&o.kind, &o.name)
            .await
            .map_err(BackupError::Cluster)?;
        let (item, write) = decide(o, live.as_ref(), &bundle.manifest.created_at, overwrite);
        items.push(item);
        writes.extend(write);
    }
    let mut counts = Counts::default();
    for i in &items {
        match i.action.as_str() {
            "create" => counts.create += 1,
            "update" => counts.update += 1,
            "merge" => counts.merge += 1,
            "unchanged" => counts.unchanged += 1,
            _ => counts.skipped += 1,
        }
    }
    let m = &bundle.manifest;
    Ok((
        Preview {
            preview_hash: hash_preview(m, &items, overwrite),
            items,
            counts,
            overwrite,
            encrypted: m.encrypted,
            created_at: m.created_at.clone(),
            veyron_version: m.veyron_version.clone(),
        },
        writes,
    ))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub created: usize,
    pub updated: usize,
    pub merged: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Names only, never values.
    pub failures: Vec<String>,
}

/// Restore after a confirmed preview: refuses (409) if the cluster no longer gives the same hash.
/// Create or update only; nothing is deleted.
pub async fn restore(
    store: &impl Store,
    bundle: &Bundle,
    passphrase: Option<&str>,
    overwrite: bool,
    preview_hash: &str,
) -> Result<Outcome, BackupError> {
    let objects = open(bundle, passphrase)?;
    let (pv, writes) = preview(store, bundle, &objects, overwrite).await?;
    if pv.preview_hash != preview_hash {
        return Err(BackupError::Changed(
            "the cluster or the options changed since the preview: preview again and confirm the new hash"
                .into(),
        ));
    }
    let mut out = Outcome {
        unchanged: pv.counts.unchanged,
        skipped: pv.counts.skipped,
        ..Default::default()
    };
    for w in &writes {
        let action = pv
            .items
            .iter()
            .find(|i| i.kind == w.kind && i.name == w.name)
            .map(|i| i.action.as_str())
            .unwrap_or("");
        match store.put(w).await {
            Ok(()) => match action {
                "create" => out.created += 1,
                "merge" => out.merged += 1,
                _ => out.updated += 1,
            },
            Err(_) => {
                out.failed += 1;
                out.failures.push(format!("{} {}", w.kind, w.name));
            }
        }
    }
    Ok(out)
}

/// The passphrase from the environment variable `var`, or from a prompt on the terminal when
/// `var` is unset or empty and stdin is a terminal. Never from a command-line value.
pub fn passphrase_from(var: Option<&str>, confirm: bool) -> Result<String, BackupError> {
    if let Some(v) = var.filter(|v| !v.is_empty()) {
        if let Ok(p) = std::env::var(v)
            && !p.is_empty()
        {
            return Ok(p);
        }
    }
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        return Err(BackupError::Passphrase(match var {
            Some(v) => format!(
                "the environment variable {v} is empty or unset, and there is no terminal to ask on"
            ),
            None => "no terminal to ask for a passphrase; use --passphrase-env VAR".into(),
        }));
    }
    let mut p = dialoguer::Password::new().with_prompt("Passphrase");
    if confirm {
        p = p.with_confirmation("Confirm passphrase", "Passphrases did not match");
    }
    p.interact()
        .map_err(|e| BackupError::Passphrase(format!("could not read the passphrase: {e}")))
}

#[cfg(test)]
mod tests;
