// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Server-side state of the content library, in ConfigMaps in Veyron's namespace (one JSON document each):
//!
//! * `veyron-content-keys`: trusted ed25519 public keys (Admin manages them)
//! * `veyron-content-drafts`: imported templates and blueprints, never applied until promoted
//! * `veyron-blueprints`, `veyron-profiles`, `veyron-templates`: the cluster's own blueprints, profiles and templates (the built-in ones stay in the binary)
//! * `veyron-git-sources`: git repositories templates are pulled from, each pinned to a commit
//!
//! Every change writes a SOC audit event, including an import that is refused for lack of trust. All
//! writes go through one lock in this process (Veyron runs one API instance).

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::OnceLock;
use tokio::sync::Mutex;

use super::git::{FetchRequest, GitError, GitFetcher, is_sha, valid_ref};
use super::{Draft, Kind, TrustedKey, Verified, check_path, validate_content};
use crate::blueprints::Blueprint;
use crate::compliance_fw::store::Backend;
use crate::notifications::channels::{NetPolicy, guard_host, parse_target_url};
use crate::profiles::Profile;

pub const KEYS_CM: &str = "veyron-content-keys";
pub const DRAFTS_CM: &str = "veyron-content-drafts";
pub const GIT_CM: &str = "veyron-git-sources";
pub const MAX_KEYS: usize = 20;
pub const MAX_DRAFTS: usize = 100;
pub const MAX_ITEMS: usize = 200;
pub const MAX_SOURCES: usize = 20;
/// A ConfigMap holds at most 1 MiB; stay under it so a write is never rejected.
pub const MAX_BYTES: usize = 800_000;

#[derive(Debug, PartialEq, Eq)]
pub enum StoreError {
    BadRequest(String),
    NotFound(String),
    Conflict(String),
    /// Not available in this build or image: the API answers 501.
    Unavailable(String),
    /// The cluster (or the git server) could not be read or written.
    Cluster(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::BadRequest(m)
            | StoreError::NotFound(m)
            | StoreError::Conflict(m)
            | StoreError::Unavailable(m)
            | StoreError::Cluster(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for StoreError {}

fn bad(m: impl Into<String>) -> StoreError {
    StoreError::BadRequest(m.into())
}
fn cluster(e: impl std::fmt::Display) -> StoreError {
    StoreError::Cluster(e.to_string())
}

fn lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

async fn load<B: Backend, T: DeserializeOwned>(
    b: &B,
    cm: &str,
    key: &str,
) -> Result<Vec<T>, StoreError> {
    match b.get(cm, key).await.map_err(cluster)? {
        None => Ok(vec![]),
        // A corrupt record must not read as "empty" and then be overwritten.
        Some(t) => {
            serde_json::from_str(&t).map_err(|e| cluster(format!("stored {cm} is unreadable: {e}")))
        }
    }
}

async fn save<B: Backend, T: Serialize>(
    b: &B,
    cm: &str,
    label: &str,
    key: &str,
    items: &[T],
) -> Result<(), StoreError> {
    let text = serde_json::to_string(items).map_err(cluster)?;
    if text.len() > MAX_BYTES {
        return Err(bad(format!(
            "the stored {label} would be {} bytes; the limit is {MAX_BYTES}. Delete some first",
            text.len()
        )));
    }
    b.put(cm, label, key, &text).await.map_err(cluster)
}

fn stamp(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

// ------------------------------------------------------------------ trusted keys

pub async fn list_keys<B: Backend>(b: &B) -> Result<Vec<TrustedKey>, StoreError> {
    load(b, KEYS_CM, "keys.json").await
}

pub async fn add_key<B: Backend>(
    b: &B,
    public_key_b64: &str,
    label: &str,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<TrustedKey, StoreError> {
    use base64::Engine;
    let pk = base64::engine::general_purpose::STANDARD
        .decode(public_key_b64.trim().as_bytes())
        .map_err(|_| bad("public_key must be base64"))?;
    if pk.len() != 32 {
        return Err(bad(format!(
            "an ed25519 public key is 32 bytes; this one is {}",
            pk.len()
        )));
    }
    let label = label.trim();
    if label.is_empty() || label.len() > 60 {
        return Err(bad("label is required (up to 60 characters)"));
    }
    let _g = lock().lock().await;
    let mut keys = list_keys(b).await?;
    let id = super::key_id(&pk);
    if keys.iter().any(|k| k.id == id) {
        return Err(StoreError::Conflict(format!("key {id} is already trusted")));
    }
    if keys.len() >= MAX_KEYS {
        return Err(bad(format!("at most {MAX_KEYS} trusted keys")));
    }
    let key = TrustedKey {
        id: id.clone(),
        label: label.to_string(),
        public_key: public_key_b64.trim().to_string(),
        added_by: actor.to_string(),
        added_at: stamp(now),
    };
    keys.push(key.clone());
    save(b, KEYS_CM, "content-keys", "keys.json", &keys).await?;
    b.audit(
        actor,
        "content.key.add",
        "success",
        format!("trusted key {id} ({label})"),
    )
    .await;
    Ok(key)
}

pub async fn remove_key<B: Backend>(b: &B, id: &str, actor: &str) -> Result<(), StoreError> {
    let _g = lock().lock().await;
    let mut keys = list_keys(b).await?;
    let before = keys.len();
    keys.retain(|k| k.id != id);
    if keys.len() == before {
        return Err(StoreError::NotFound(format!("no trusted key '{id}'")));
    }
    save(b, KEYS_CM, "content-keys", "keys.json", &keys).await?;
    b.audit(
        actor,
        "content.key.remove",
        "success",
        format!("removed trusted key {id}; drafts already imported stay"),
    )
    .await;
    Ok(())
}

// ------------------------------------------------------------------ drafts

pub async fn list_drafts<B: Backend>(b: &B) -> Result<Vec<Draft>, StoreError> {
    load(b, DRAFTS_CM, "drafts.json").await
}

pub async fn get_draft<B: Backend>(b: &B, id: &str) -> Result<Draft, StoreError> {
    list_drafts(b)
        .await?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| StoreError::NotFound(format!("no draft '{id}'")))
}

pub async fn delete_draft<B: Backend>(b: &B, id: &str, actor: &str) -> Result<(), StoreError> {
    let _g = lock().lock().await;
    let mut all = list_drafts(b).await?;
    let before = all.len();
    all.retain(|d| d.id != id);
    if all.len() == before {
        return Err(StoreError::NotFound(format!("no draft '{id}'")));
    }
    save(b, DRAFTS_CM, "content-drafts", "drafts.json", &all).await?;
    b.audit(
        actor,
        "content.draft.delete",
        "success",
        format!("deleted draft {id}"),
    )
    .await;
    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportOptions {
    #[serde(default)]
    pub allow_unsigned: bool,
    /// The bundle's name, typed, when `allow_unsigned` is set.
    #[serde(default)]
    pub confirm: Option<String>,
}

fn draft_id(kind: Kind, name: &str, sha: &str) -> String {
    format!(
        "dft-{}",
        &super::sha256_hex(format!("{}:{name}:{sha}", kind.dir()).as_bytes())[..12]
    )
}

fn insert_drafts(
    all: &mut Vec<Draft>,
    new: Vec<Draft>,
    replace_source_prefix: Option<&str>,
) -> Result<(), StoreError> {
    for d in &new {
        if let Some(i) = all
            .iter()
            .position(|x| x.kind == d.kind && x.name == d.name)
        {
            let replaceable = replace_source_prefix.is_some_and(|p| all[i].source.starts_with(p));
            if !replaceable {
                return Err(StoreError::Conflict(format!(
                    "a draft {} '{}' already exists (from {}); delete it first",
                    d.kind.dir().trim_end_matches('s'),
                    d.name,
                    all[i].source
                )));
            }
            all.remove(i);
        }
    }
    all.extend(new);
    if all.len() > MAX_DRAFTS {
        return Err(bad(format!(
            "at most {MAX_DRAFTS} drafts; delete some first"
        )));
    }
    Ok(())
}

/// Store a verified bundle's files as drafts. A bundle that is not signed by a trusted key is refused
/// unless the caller allowed unsigned and typed the bundle's name; either way the outcome is audited.
pub async fn import<B: Backend>(
    b: &B,
    v: &Verified,
    opts: &ImportOptions,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Draft>, StoreError> {
    let source = format!("bundle:{}@{}", v.manifest.name, v.manifest.version);
    if !v.trust.is_signed() {
        let why = match &v.trust {
            super::Trust::UnknownKey { key_id } => {
                format!("signed by key {key_id}, which is not trusted here")
            }
            _ => "not signed".to_string(),
        };
        if !opts.allow_unsigned {
            b.audit(
                actor,
                "content.import",
                "denied",
                format!("{source}: {why}"),
            )
            .await;
            return Err(bad(format!(
                "the bundle is {why}. Add its key under trusted keys, or an Admin can allow unsigned for this import (allow_unsigned with the bundle name typed in confirm)"
            )));
        }
        if opts.confirm.as_deref() != Some(v.manifest.name.as_str()) {
            b.audit(
                actor,
                "content.import",
                "denied",
                format!("{source}: {why}; confirmation missing"),
            )
            .await;
            return Err(bad(format!(
                "to import an unsigned bundle, type its name '{}' in confirm",
                v.manifest.name
            )));
        }
    }
    let new: Vec<Draft> = v
        .files
        .iter()
        .map(|f| Draft {
            id: draft_id(f.kind, &f.name, &f.sha256),
            kind: f.kind,
            name: f.name.clone(),
            path: f.path.clone(),
            sha256: f.sha256.clone(),
            trust: v.trust.word(),
            signed: v.trust.is_signed(),
            source: source.clone(),
            publisher: v.manifest.publisher.clone(),
            imported_by: actor.to_string(),
            imported_at: stamp(now),
            content: f.content.clone(),
        })
        .collect();
    let _g = lock().lock().await;
    let mut all = list_drafts(b).await?;
    insert_drafts(&mut all, new.clone(), None)?;
    save(b, DRAFTS_CM, "content-drafts", "drafts.json", &all).await?;
    b.audit(
        actor,
        "content.import",
        "success",
        format!("{source}: {} draft(s), trust {}", new.len(), v.trust.word()),
    )
    .await;
    Ok(new)
}

/// Turn a draft into a cluster blueprint, profile or custom template.
pub async fn promote<B: Backend>(
    b: &B,
    id: &str,
    actor: &str,
) -> Result<(Kind, String), StoreError> {
    let d = get_draft(b, id).await?;
    let Value::Object(map) = d.content.clone() else {
        return Err(bad("draft is not an object"));
    };
    match d.kind {
        Kind::Profile => {
            let p = super::parse_profile(Value::Object(map)).map_err(bad)?;
            create_item(b, p, actor).await?;
        }
        Kind::Template => {
            let t = super::templates::parse_template(Value::Object(map)).map_err(bad)?;
            create_item(b, t, actor).await?;
        }
        _ => {
            let bp: Blueprint = super::parse_blueprint(&d.name, map).map_err(bad)?;
            create_item(b, bp, actor).await?;
        }
    }
    delete_draft(b, id, actor).await.ok();
    let word = d.kind.dir().trim_end_matches('s');
    b.audit(
        actor,
        "content.draft.promote",
        "success",
        format!("draft {id} became {word} {}", d.name),
    )
    .await;
    Ok((d.kind, d.name))
}

// ------------------------------------------------------------------ cluster blueprints and profiles

pub trait Item: Serialize + DeserializeOwned + Clone {
    const CM: &'static str;
    const LABEL: &'static str;
    const NOUN: &'static str;
    fn name(&self) -> &str;
    fn builtin_names() -> Vec<String>;
    fn check(&self) -> Result<(), String>;
}

impl Item for Blueprint {
    const CM: &'static str = "veyron-blueprints";
    const LABEL: &'static str = "blueprints";
    const NOUN: &'static str = "blueprint";
    fn name(&self) -> &str {
        &self.name
    }
    fn builtin_names() -> Vec<String> {
        crate::blueprints::builtin_list()
            .into_iter()
            .map(|b| b.name)
            .collect()
    }
    fn check(&self) -> Result<(), String> {
        crate::blueprints::validate_blueprint(self).map_err(|e| e.to_string())?;
        if !valid_name(&self.name) {
            return Err("blueprint name must be 1-63 lowercase letters, digits and '-'".into());
        }
        Ok(())
    }
}

impl Item for Profile {
    const CM: &'static str = "veyron-profiles";
    const LABEL: &'static str = "profiles";
    const NOUN: &'static str = "profile";
    fn name(&self) -> &str {
        &self.name
    }
    fn builtin_names() -> Vec<String> {
        crate::profiles::builtin_list()
            .into_iter()
            .map(|p| p.name)
            .collect()
    }
    fn check(&self) -> Result<(), String> {
        // validate_name also refuses the built-in names.
        crate::profiles::validate_profile(self).map_err(|e| e.to_string())
    }
}

pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 63
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !n.starts_with('-')
        && !n.ends_with('-')
}

pub async fn list_custom<B: Backend, T: Item>(b: &B) -> Result<Vec<T>, StoreError> {
    load(b, T::CM, "items.json").await
}

pub async fn create_item<B: Backend, T: Item>(
    b: &B,
    item: T,
    actor: &str,
) -> Result<T, StoreError> {
    item.check().map_err(bad)?;
    let name = item.name().to_string();
    if T::builtin_names().contains(&name) {
        return Err(StoreError::Conflict(format!(
            "'{name}' is a built-in {}",
            T::NOUN
        )));
    }
    let _g = lock().lock().await;
    let mut all: Vec<T> = list_custom(b).await?;
    if all.iter().any(|x| x.name() == name) {
        return Err(StoreError::Conflict(format!(
            "{} '{name}' already exists",
            T::NOUN
        )));
    }
    if all.len() >= MAX_ITEMS {
        return Err(bad(format!("at most {MAX_ITEMS} custom {}s", T::NOUN)));
    }
    all.push(item.clone());
    save(b, T::CM, T::LABEL, "items.json", &all).await?;
    b.audit(
        actor,
        &format!("{}.create", T::NOUN),
        "success",
        format!("created {} {name}", T::NOUN),
    )
    .await;
    Ok(item)
}

pub async fn replace_item<B: Backend, T: Item>(
    b: &B,
    item: T,
    actor: &str,
) -> Result<T, StoreError> {
    item.check().map_err(bad)?;
    let name = item.name().to_string();
    if T::builtin_names().contains(&name) {
        return Err(bad(format!("'{name}' is built in and cannot be changed")));
    }
    let _g = lock().lock().await;
    let mut all: Vec<T> = list_custom(b).await?;
    let Some(slot) = all.iter_mut().find(|x| x.name() == name) else {
        return Err(StoreError::NotFound(format!(
            "no custom {} '{name}'",
            T::NOUN
        )));
    };
    let digest = |x: &T| {
        super::sha256_hex(serde_json::to_string(x).unwrap_or_default().as_bytes())[..12].to_string()
    };
    let (before, after) = (digest(slot), digest(&item));
    *slot = item.clone();
    save(b, T::CM, T::LABEL, "items.json", &all).await?;
    b.audit(
        actor,
        &format!("{}.update", T::NOUN),
        "success",
        format!(
            "updated {} {name} (content {before} -> {after}{})",
            T::NOUN,
            if before == after { ", unchanged" } else { "" }
        ),
    )
    .await;
    Ok(item)
}

pub async fn delete_item<B: Backend, T: Item>(
    b: &B,
    name: &str,
    actor: &str,
) -> Result<(), StoreError> {
    if T::builtin_names().iter().any(|n| n == name) {
        return Err(bad(format!("'{name}' is built in and cannot be deleted")));
    }
    let _g = lock().lock().await;
    let mut all: Vec<T> = list_custom(b).await?;
    let before = all.len();
    all.retain(|x| x.name() != name);
    if all.len() == before {
        return Err(StoreError::NotFound(format!(
            "no custom {} '{name}'",
            T::NOUN
        )));
    }
    save(b, T::CM, T::LABEL, "items.json", &all).await?;
    b.audit(
        actor,
        &format!("{}.delete", T::NOUN),
        "success",
        format!("deleted {} {name}", T::NOUN),
    )
    .await;
    Ok(())
}

// ------------------------------------------------------------------ export

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRequest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub blueprints: Vec<String>,
    #[serde(default)]
    pub profiles: Vec<String>,
}

/// Assemble an UNSIGNED bundle of the chosen cluster blueprints and profiles (the built-in ones are not
/// exported). The server signs nothing and holds no signing key: sign the result on your own machine
/// (`veyron bundle-sign`).
pub async fn export<B: Backend>(
    b: &B,
    req: &ExportRequest,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<Value, StoreError> {
    let mut files = Vec::new();
    let bps: Vec<Blueprint> = list_custom(b).await?;
    for n in &req.blueprints {
        let item = bps.iter().find(|x| &x.name == n).ok_or_else(|| {
            if Blueprint::builtin_names().contains(n) {
                bad(format!("'{n}' is built in and is not exported"))
            } else {
                StoreError::NotFound(format!("no cluster blueprint '{n}'"))
            }
        })?;
        files.push(super::ExportFile {
            path: format!("blueprints/{n}.json"),
            kind: Kind::Blueprint,
            text: serde_json::to_string_pretty(item).map_err(cluster)?,
        });
    }
    let profs: Vec<Profile> = list_custom(b).await?;
    for n in &req.profiles {
        let item = profs.iter().find(|x| &x.name == n).ok_or_else(|| {
            if Profile::builtin_names().contains(n) {
                bad(format!("'{n}' is built in and is not exported"))
            } else {
                StoreError::NotFound(format!("no cluster profile '{n}'"))
            }
        })?;
        files.push(super::ExportFile {
            path: format!("profiles/{n}.json"),
            kind: Kind::Profile,
            text: serde_json::to_string_pretty(item).map_err(cluster)?,
        });
    }
    let bundle = super::export_bundle(
        &req.name,
        &req.version,
        req.publisher.as_deref(),
        &stamp(now),
        &files,
    )
    .map_err(bad)?;
    b.audit(
        actor,
        "content.export",
        "success",
        format!(
            "exported {}@{}: {} blueprint(s), {} profile(s), unsigned",
            req.name,
            req.version,
            req.blueprints.len(),
            req.profiles.len()
        ),
    )
    .await;
    Ok(bundle)
}

// ------------------------------------------------------------------ git template sources

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitSource {
    pub name: String,
    pub url: String,
    pub reference: String,
    pub allow_private: bool,
    pub pinned_sha: Option<String>,
    pub last_sync: Option<LastSync>,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastSync {
    pub at: String,
    pub sha: String,
    pub files: usize,
    pub by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitSourceInput {
    pub name: String,
    pub url: String,
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
    /// Allow loopback, link-local and private addresses. Needs `confirm` = the source name.
    #[serde(default)]
    pub allow_private: bool,
    #[serde(default)]
    pub confirm: Option<String>,
}

pub async fn list_sources<B: Backend>(b: &B) -> Result<Vec<GitSource>, StoreError> {
    load(b, GIT_CM, "sources.json").await
}

fn policy(allow_private: bool) -> NetPolicy {
    NetPolicy { allow_private }
}

/// The URL's shape: https only (even for private targets), no credentials, no query or fragment.
fn check_url(raw: &str, allow_private: bool) -> Result<(String, String, u16), StoreError> {
    let (url, host, port) =
        parse_target_url(raw, policy(allow_private)).map_err(|e| bad(e.to_string()))?;
    if url.scheme() != "https" {
        return Err(bad("the repository URL must use https://"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(bad(
            "the repository URL must not carry a query string or fragment",
        ));
    }
    Ok((url.to_string(), host, port))
}

pub async fn add_source<B: Backend>(
    b: &B,
    input: &GitSourceInput,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<GitSource, StoreError> {
    if !valid_name(&input.name) {
        return Err(bad(
            "source name must be 1-63 lowercase letters, digits and '-'",
        ));
    }
    if input.url.len() > 200 {
        return Err(bad("the repository URL is too long"));
    }
    let (url, _, _) = check_url(&input.url, input.allow_private)?;
    if input.allow_private && input.confirm.as_deref() != Some(input.name.as_str()) {
        return Err(bad(format!(
            "allowing private addresses needs the source name '{}' typed in confirm",
            input.name
        )));
    }
    let reference = input.reference.clone().unwrap_or_else(|| "main".into());
    if !valid_ref(&reference) {
        return Err(bad("ref must be a branch, tag or commit SHA"));
    }
    let _g = lock().lock().await;
    let mut all = list_sources(b).await?;
    if all.iter().any(|s| s.name == input.name) {
        return Err(StoreError::Conflict(format!(
            "git source '{}' already exists",
            input.name
        )));
    }
    if all.len() >= MAX_SOURCES {
        return Err(bad(format!("at most {MAX_SOURCES} git sources")));
    }
    let src = GitSource {
        name: input.name.clone(),
        url,
        // A full SHA given as the ref is the pin.
        pinned_sha: is_sha(&reference).then(|| reference.to_ascii_lowercase()),
        reference,
        allow_private: input.allow_private,
        last_sync: None,
        created_by: actor.to_string(),
        created_at: stamp(now),
    };
    all.push(src.clone());
    save(b, GIT_CM, "git-sources", "sources.json", &all).await?;
    b.audit(
        actor,
        "git-source.add",
        "success",
        format!(
            "{} -> {} ({}){}",
            src.name,
            src.url,
            src.reference,
            if src.allow_private {
                ", private addresses allowed"
            } else {
                ""
            }
        ),
    )
    .await;
    Ok(src)
}

pub async fn remove_source<B: Backend>(b: &B, name: &str, actor: &str) -> Result<(), StoreError> {
    let _g = lock().lock().await;
    let mut all = list_sources(b).await?;
    let before = all.len();
    all.retain(|s| s.name != name);
    if all.len() == before {
        return Err(StoreError::NotFound(format!("no git source '{name}'")));
    }
    save(b, GIT_CM, "git-sources", "sources.json", &all).await?;
    b.audit(
        actor,
        "git-source.remove",
        "success",
        format!("removed git source {name}; its drafts stay"),
    )
    .await;
    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncOptions {
    /// Move the pin to wherever the ref points now.
    #[serde(default)]
    pub repin: bool,
    /// Fetch and check, store nothing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncReport {
    pub source: String,
    pub sha: String,
    pub dry_run: bool,
    pub pinned: bool,
    pub drafts: Vec<Value>,
}

/// Pull `templates/` and `blueprints/` from the source's repository at its pinned commit (the first sync
/// pins the ref's current commit; `repin` moves the pin) and store the files as drafts. The whole sync is
/// refused if any file is not valid content.
pub async fn sync_source<B: Backend, F: GitFetcher>(
    b: &B,
    fetcher: &F,
    name: &str,
    opts: &SyncOptions,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<SyncReport, StoreError> {
    let src = list_sources(b)
        .await?
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| StoreError::NotFound(format!("no git source '{name}'")))?;
    let (url, host, port) = check_url(&src.url, src.allow_private)?;
    let addr = guard_host(&host, port, policy(src.allow_private))
        .await
        .map_err(|e| bad(e.to_string()))?;
    let keep_pin = (!opts.repin).then(|| src.pinned_sha.clone()).flatten();
    let req = FetchRequest {
        url,
        host,
        port,
        addr,
        reference: keep_pin.clone().unwrap_or_else(|| src.reference.clone()),
        expect_sha: keep_pin.clone(),
    };
    let fetched = match fetcher.fetch(&req).await {
        Ok(f) => f,
        Err(GitError::Unavailable(m)) => return Err(StoreError::Unavailable(m)),
        Err(GitError::Failed(m)) => {
            b.audit(actor, "git-source.sync", "failed", format!("{name}: {m}"))
                .await;
            return Err(cluster(m));
        }
    };
    let source = format!("git:{name}@{}", &fetched.sha[..12.min(fetched.sha.len())]);
    let mut problems = Vec::new();
    let mut drafts = Vec::new();
    for (path, text) in &fetched.files {
        let checked = check_path(path).and_then(|(kind, stem)| {
            if text.len() > super::MAX_FILE_BYTES {
                return Err(format!(
                    "{path}: larger than {} bytes",
                    super::MAX_FILE_BYTES
                ));
            }
            validate_content(kind, &stem, text).map(|c| (kind, stem, c))
        });
        match checked {
            Ok((kind, stem, content)) => {
                let sha = super::sha256_hex(text.as_bytes());
                drafts.push(Draft {
                    id: draft_id(kind, &stem, &sha),
                    kind,
                    name: stem,
                    path: path.clone(),
                    sha256: sha,
                    trust: "git-unsigned".into(),
                    signed: false,
                    source: source.clone(),
                    publisher: None,
                    imported_by: actor.to_string(),
                    imported_at: stamp(now),
                    content,
                });
            }
            Err(e) => problems.push(e),
        }
    }
    if !problems.is_empty() {
        b.audit(
            actor,
            "git-source.sync",
            "denied",
            format!("{name}@{}: {}", fetched.sha, problems.join("; ")),
        )
        .await;
        return Err(bad(format!(
            "the repository has content that was refused: {}",
            problems.join("; ")
        )));
    }
    if fetched.files.is_empty() {
        return Err(bad(
            "the repository has no files under templates/ or blueprints/",
        ));
    }
    let newly_pinned = src.pinned_sha.is_none() || opts.repin;
    let summaries: Vec<Value> = drafts.iter().map(Draft::summary).collect();
    if !opts.dry_run {
        let _g = lock().lock().await;
        let mut all = list_drafts(b).await?;
        insert_drafts(&mut all, drafts, Some(&format!("git:{name}@")))?;
        save(b, DRAFTS_CM, "content-drafts", "drafts.json", &all).await?;
        let mut sources = list_sources(b).await?;
        if let Some(s) = sources.iter_mut().find(|s| s.name == name) {
            if newly_pinned {
                s.pinned_sha = Some(fetched.sha.clone());
            }
            s.last_sync = Some(LastSync {
                at: stamp(now),
                sha: fetched.sha.clone(),
                files: summaries.len(),
                by: actor.to_string(),
            });
        }
        save(b, GIT_CM, "git-sources", "sources.json", &sources).await?;
        b.audit(
            actor,
            "git-source.sync",
            "success",
            format!(
                "{name}@{}: {} draft(s){}",
                fetched.sha,
                summaries.len(),
                if newly_pinned { ", pinned" } else { "" }
            ),
        )
        .await;
    }
    Ok(SyncReport {
        source: name.to_string(),
        sha: fetched.sha,
        dry_run: opts.dry_run,
        pinned: newly_pinned && !opts.dry_run,
        drafts: summaries,
    })
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    pub struct Mem {
        pub data: std::sync::Mutex<BTreeMap<(String, String), String>>,
        pub audits: std::sync::Mutex<Vec<String>>,
    }

    impl Backend for Mem {
        async fn get(&self, name: &str, key: &str) -> Result<Option<String>, String> {
            Ok(self
                .data
                .lock()
                .unwrap()
                .get(&(name.into(), key.into()))
                .cloned())
        }
        async fn put(
            &self,
            name: &str,
            _label: &str,
            key: &str,
            value: &str,
        ) -> Result<(), String> {
            self.data
                .lock()
                .unwrap()
                .insert((name.into(), key.into()), value.into());
            Ok(())
        }
        async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String) {
            self.audits
                .lock()
                .unwrap()
                .push(format!("{actor} {action} {outcome} {detail}"));
        }
    }

    pub struct FakeGit {
        pub sha: String,
        pub files: Vec<(String, String)>,
        pub seen: std::sync::Mutex<Vec<FetchRequest>>,
    }

    impl GitFetcher for FakeGit {
        async fn fetch(&self, req: &FetchRequest) -> Result<super::super::git::Fetched, GitError> {
            self.seen.lock().unwrap().push(req.clone());
            if let Some(want) = &req.expect_sha
                && *want != self.sha
            {
                return Err(GitError::Failed("the pinned commit moved".into()));
            }
            Ok(super::super::git::Fetched {
                sha: self.sha.clone(),
                files: self.files.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::*;
    use super::fake::*;
    use super::*;
    use crate::content_library::verify;

    fn now() -> DateTime<Utc> {
        "2026-12-17T10:00:00Z".parse().unwrap()
    }

    async fn trust(m: &Mem, seed: u8) {
        let k = trusted(seed, "Zyvor");
        add_key(m, &k.public_key, "Zyvor", "admin", now())
            .await
            .unwrap();
    }

    fn pack() -> serde_json::Value {
        bundle(
            &[
                ("templates/web.json", tpl("web")),
                ("blueprints/stack.json", bp("stack")),
            ],
            Some(1),
        )
    }

    #[tokio::test]
    async fn a_signed_bundle_becomes_drafts_and_nothing_else() {
        let m = Mem::default();
        trust(&m, 1).await;
        let v = verify(&pack(), &list_keys(&m).await.unwrap()).unwrap();
        let drafts = import(&m, &v, &ImportOptions::default(), "ann", now())
            .await
            .unwrap();
        assert_eq!(drafts.len(), 2);
        assert!(
            drafts
                .iter()
                .all(|d| d.signed && d.trust.starts_with("verified:"))
        );
        assert_eq!(list_drafts(&m).await.unwrap().len(), 2);
        // Nothing was created as a blueprint.
        assert!(list_custom::<_, Blueprint>(&m).await.unwrap().is_empty());
        assert!(
            m.audits
                .lock()
                .unwrap()
                .iter()
                .any(|a| a.contains("content.import success"))
        );
    }

    #[tokio::test]
    async fn importing_the_same_content_twice_is_a_conflict() {
        let m = Mem::default();
        trust(&m, 1).await;
        let v = verify(&pack(), &list_keys(&m).await.unwrap()).unwrap();
        import(&m, &v, &ImportOptions::default(), "ann", now())
            .await
            .unwrap();
        let e = import(&m, &v, &ImportOptions::default(), "ann", now())
            .await
            .unwrap_err();
        assert!(matches!(e, StoreError::Conflict(_)), "{e}");
        assert_eq!(list_drafts(&m).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn unsigned_and_unknown_key_bundles_need_an_explicit_typed_allowance() {
        let m = Mem::default();
        for b in [
            bundle(&[("templates/web.json", tpl("web"))], None),
            bundle(&[("templates/web.json", tpl("web"))], Some(5)),
        ] {
            let v = verify(&b, &list_keys(&m).await.unwrap()).unwrap();
            assert!(!v.trust.is_signed());
            let no = import(&m, &v, &ImportOptions::default(), "ann", now())
                .await
                .unwrap_err();
            assert!(no.to_string().contains("allow unsigned"), "{no}");
            let wrong = ImportOptions {
                allow_unsigned: true,
                confirm: Some("nope".into()),
            };
            assert!(import(&m, &v, &wrong, "ann", now()).await.is_err());
            let none = ImportOptions {
                allow_unsigned: true,
                confirm: None,
            };
            assert!(import(&m, &v, &none, "ann", now()).await.is_err());
            assert!(list_drafts(&m).await.unwrap().is_empty());
            let ok = ImportOptions {
                allow_unsigned: true,
                confirm: Some("starter-pack".into()),
            };
            let d = import(&m, &v, &ok, "admin", now()).await.unwrap();
            assert!(!d[0].signed);
            delete_draft(&m, &d[0].id, "admin").await.unwrap();
        }
        let audits = m.audits.lock().unwrap().join("\n");
        assert!(audits.contains("content.import denied"), "{audits}");
    }

    #[tokio::test]
    async fn keys_are_validated_unique_and_removable() {
        let m = Mem::default();
        assert!(add_key(&m, "not base64!", "x", "a", now()).await.is_err());
        assert!(add_key(&m, "AAAA", "x", "a", now()).await.is_err());
        trust(&m, 1).await;
        let k = trusted(1, "Zyvor");
        assert!(matches!(
            add_key(&m, &k.public_key, "dup", "a", now()).await,
            Err(StoreError::Conflict(_))
        ));
        remove_key(&m, &k.id, "admin").await.unwrap();
        assert!(matches!(
            remove_key(&m, &k.id, "admin").await,
            Err(StoreError::NotFound(_))
        ));
        assert!(list_keys(&m).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn blueprint_and_template_drafts_are_promoted_on_request() {
        let m = Mem::default();
        trust(&m, 1).await;
        let v = verify(&pack(), &list_keys(&m).await.unwrap()).unwrap();
        let drafts = import(&m, &v, &ImportOptions::default(), "ann", now())
            .await
            .unwrap();
        let t = drafts.iter().find(|d| d.kind == Kind::Template).unwrap();
        let bpd = drafts.iter().find(|d| d.kind == Kind::Blueprint).unwrap();
        // A template draft becomes a custom template; the pack's template is a built-in-free name.
        let made = promote(&m, &t.id, "admin").await.unwrap();
        assert_eq!(made.0, Kind::Template);
        assert_eq!(
            list_custom::<_, crate::content_library::templates::CustomTemplate>(&m)
                .await
                .unwrap()
                .len(),
            1
        );
        let promoted = promote(&m, &bpd.id, "admin").await.unwrap();
        assert_eq!(promoted, (Kind::Blueprint, "stack".to_string()));
        assert_eq!(list_custom::<_, Blueprint>(&m).await.unwrap().len(), 1);
        assert!(list_drafts(&m).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn custom_blueprints_are_stored_in_the_cluster_and_builtin_names_are_protected() {
        let m = Mem::default();
        let mut b: Blueprint = serde_json::from_value(serde_json::json!({
            "name": "mine", "description": "d", "tags": [],
            "vms": [{"name":"a","template":"t","depends_on":[],"labels":{}}]}))
        .unwrap();
        create_item(&m, b.clone(), "ann").await.unwrap();
        assert!(matches!(
            create_item(&m, b.clone(), "ann").await,
            Err(StoreError::Conflict(_))
        ));
        b.description = "changed".into();
        replace_item(&m, b.clone(), "ann").await.unwrap();
        assert_eq!(
            list_custom::<_, Blueprint>(&m).await.unwrap()[0].description,
            "changed"
        );
        let builtin = crate::blueprints::builtin_list()[0].name.clone();
        b.name = builtin.clone();
        assert!(matches!(
            create_item(&m, b, "ann").await,
            Err(StoreError::Conflict(_))
        ));
        assert!(
            delete_item::<_, Blueprint>(&m, &builtin, "ann")
                .await
                .is_err()
        );
        delete_item::<_, Blueprint>(&m, "mine", "ann")
            .await
            .unwrap();
        assert!(list_custom::<_, Blueprint>(&m).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn editing_a_blueprint_is_audited_with_before_and_after() {
        let m = Mem::default();
        let mut b: Blueprint = serde_json::from_value(serde_json::json!({
            "name": "mine", "description": "d", "tags": [],
            "vms": [{"name":"a","template":"t","depends_on":[],"labels":{}}]}))
        .unwrap();
        create_item(&m, b.clone(), "ann").await.unwrap();
        b.description = "new".into();
        replace_item(&m, b.clone(), "bob").await.unwrap();
        replace_item(&m, b, "bob").await.unwrap();
        let a = m.audits.lock().unwrap().join("\n");
        assert!(
            a.contains("bob blueprint.update success updated blueprint mine (content"),
            "{a}"
        );
        assert!(a.contains("unchanged"), "{a}");
    }

    #[tokio::test]
    async fn export_sign_verify_import_round_trip() {
        use crate::content_library::{
            ExportFile, export_bundle, generate_signing_key, sign_bundle,
        };
        let m = Mem::default();
        let bpv: Blueprint = serde_json::from_value(serde_json::json!({
            "name": "mine", "description": "d", "tags": ["x"],
            "vms": [{"name":"a","template":"t","depends_on":[],"labels":{"k":"v"}}]}))
        .unwrap();
        create_item(&m, bpv, "ann").await.unwrap();
        let prof = Profile {
            name: "tiny".into(),
            description: "d".into(),
            cpu_cores: 1,
            cpu_sockets: 1,
            cpu_threads: 1,
            memory: "1Gi".into(),
            disk_size: "10Gi".into(),
            use_cases: vec![],
            recommended_os: vec![],
        };
        create_item(&m, prof, "ann").await.unwrap();
        let files = [
            ExportFile {
                path: "blueprints/mine.json".into(),
                kind: Kind::Blueprint,
                text: serde_json::to_string_pretty(
                    &list_custom::<_, Blueprint>(&m).await.unwrap()[0],
                )
                .unwrap(),
            },
            ExportFile {
                path: "profiles/tiny.json".into(),
                kind: Kind::Profile,
                text: serde_json::to_string_pretty(
                    &list_custom::<_, Profile>(&m).await.unwrap()[0],
                )
                .unwrap(),
            },
        ];
        let mut bundle = export_bundle(
            "round-trip",
            "1.0.0",
            Some("acme"),
            "2026-12-17T00:00:00Z",
            &files,
        )
        .unwrap();
        let (key_text, public, _) = generate_signing_key().unwrap();
        sign_bundle(&mut bundle, &key_text).unwrap();
        // A different cluster: trust the public key, verify, import as drafts, promote.
        let n = Mem::default();
        add_key(&n, &public, "acme", "admin", now()).await.unwrap();
        let v = verify(&bundle, &list_keys(&n).await.unwrap()).unwrap();
        assert!(v.trust.is_signed());
        let drafts = import(&n, &v, &ImportOptions::default(), "admin", now())
            .await
            .unwrap();
        assert_eq!(drafts.len(), 2);
        assert!(list_custom::<_, Blueprint>(&n).await.unwrap().is_empty());
        for d in &drafts {
            promote(&n, &d.id, "admin").await.unwrap();
        }
        assert_eq!(
            list_custom::<_, Blueprint>(&n).await.unwrap()[0].vms.len(),
            1
        );
        assert_eq!(list_custom::<_, Profile>(&n).await.unwrap()[0].name, "tiny");
    }

    #[tokio::test]
    async fn export_takes_only_cluster_items_and_is_unsigned() {
        let m = Mem::default();
        let bpv: Blueprint = serde_json::from_value(serde_json::json!({
            "name": "mine", "description": "d", "tags": [],
            "vms": [{"name":"a","template":"t","depends_on":[],"labels":{}}]}))
        .unwrap();
        create_item(&m, bpv, "ann").await.unwrap();
        let req = |bp: &str| ExportRequest {
            name: "p".into(),
            version: "1".into(),
            publisher: None,
            blueprints: vec![bp.into()],
            profiles: vec![],
        };
        let b = export(&m, &req("mine"), "admin", now()).await.unwrap();
        assert!(b.get("signature").is_none());
        assert!(verify(&b, &[]).is_ok());
        assert!(matches!(
            export(&m, &req("nope"), "admin", now()).await,
            Err(StoreError::NotFound(_))
        ));
        let builtin = crate::blueprints::builtin_list()[0].name.clone();
        assert!(matches!(
            export(&m, &req(&builtin), "admin", now()).await,
            Err(StoreError::BadRequest(_))
        ));
        assert!(
            m.audits
                .lock()
                .unwrap()
                .iter()
                .any(|a| a.contains("content.export success"))
        );
    }

    #[tokio::test]
    async fn custom_profiles_are_validated() {
        let m = Mem::default();
        let p = Profile {
            name: "tiny".into(),
            description: "d".into(),
            cpu_cores: 1,
            cpu_sockets: 1,
            cpu_threads: 1,
            memory: "1Gi".into(),
            disk_size: "10Gi".into(),
            use_cases: vec![],
            recommended_os: vec![],
        };
        create_item(&m, p.clone(), "ann").await.unwrap();
        let mut bad_p = p.clone();
        bad_p.name = "bad-p".into();
        bad_p.memory = "lots".into();
        assert!(matches!(
            create_item(&m, bad_p, "ann").await,
            Err(StoreError::BadRequest(_))
        ));
    }

    fn input(name: &str, url: &str) -> GitSourceInput {
        GitSourceInput {
            name: name.into(),
            url: url.into(),
            reference: None,
            allow_private: false,
            confirm: None,
        }
    }

    #[tokio::test]
    async fn git_source_urls_follow_the_ssrf_rules() {
        let m = Mem::default();
        for url in [
            "http://93.184.216.34/r.git",
            "https://user:pw@93.184.216.34/r.git",
            "https://127.0.0.1/r.git",
            "https://169.254.169.254/latest",
            "https://10.0.0.5/r.git",
            "https://[::1]/r.git",
            "https://localhost/r.git",
            "git://93.184.216.34/r.git",
            "ssh://git@93.184.216.34/r.git",
            "file:///etc",
            "https://93.184.216.34/r.git?token=x",
        ] {
            assert!(
                add_source(&m, &input("s1", url), "admin", now())
                    .await
                    .is_err(),
                "{url}"
            );
        }
        add_source(
            &m,
            &input("s1", "https://93.184.216.34/acme/t.git"),
            "admin",
            now(),
        )
        .await
        .unwrap();
        // Private targets need the explicit flag and the typed name, and stay https only.
        let mut p = input("lab", "https://10.0.0.5/r.git");
        p.allow_private = true;
        assert!(add_source(&m, &p, "admin", now()).await.is_err());
        p.confirm = Some("lab".into());
        add_source(&m, &p, "admin", now()).await.unwrap();
        let mut h = input("labh", "http://10.0.0.5/r.git");
        h.allow_private = true;
        h.confirm = Some("labh".into());
        assert!(add_source(&m, &h, "admin", now()).await.is_err());
    }

    fn repo() -> FakeGit {
        FakeGit {
            sha: "a".repeat(40),
            files: vec![
                ("templates/web.json".into(), tpl("web")),
                ("blueprints/stack.json".into(), bp("stack")),
            ],
            seen: Default::default(),
        }
    }

    #[tokio::test]
    async fn a_git_sync_imports_drafts_and_pins_the_commit() {
        let m = Mem::default();
        add_source(
            &m,
            &input("acme", "https://93.184.216.34/acme/t.git"),
            "admin",
            now(),
        )
        .await
        .unwrap();
        let g = repo();
        let dry = sync_source(
            &m,
            &g,
            "acme",
            &SyncOptions {
                dry_run: true,
                repin: false,
            },
            "admin",
            now(),
        )
        .await
        .unwrap();
        assert!(dry.dry_run && dry.drafts.len() == 2);
        assert!(list_drafts(&m).await.unwrap().is_empty());
        let r = sync_source(&m, &g, "acme", &SyncOptions::default(), "admin", now())
            .await
            .unwrap();
        assert!(r.pinned);
        let drafts = list_drafts(&m).await.unwrap();
        assert_eq!(drafts.len(), 2);
        assert!(drafts.iter().all(|d| d.trust == "git-unsigned"
            && !d.signed
            && d.source == format!("git:acme@{}", "a".repeat(12))));
        let s = &list_sources(&m).await.unwrap()[0];
        assert_eq!(s.pinned_sha.as_deref(), Some("a".repeat(40).as_str()));
        assert_eq!(s.last_sync.as_ref().unwrap().files, 2);
        // The second sync asks git for exactly the pinned commit and replaces its own drafts.
        sync_source(&m, &g, "acme", &SyncOptions::default(), "admin", now())
            .await
            .unwrap();
        assert_eq!(
            g.seen.lock().unwrap().last().unwrap().reference,
            "a".repeat(40)
        );
        assert_eq!(list_drafts(&m).await.unwrap().len(), 2);
        // The ref moved: refused until the Admin re-pins.
        let moved = FakeGit {
            sha: "b".repeat(40),
            ..repo()
        };
        assert!(
            sync_source(&m, &moved, "acme", &SyncOptions::default(), "admin", now())
                .await
                .is_err()
        );
        let r = sync_source(
            &m,
            &moved,
            "acme",
            &SyncOptions {
                repin: true,
                dry_run: false,
            },
            "admin",
            now(),
        )
        .await
        .unwrap();
        assert!(r.pinned);
        assert_eq!(
            list_sources(&m).await.unwrap()[0].pinned_sha.as_deref(),
            Some("b".repeat(40).as_str())
        );
    }

    #[tokio::test]
    async fn a_git_sync_with_one_bad_file_imports_nothing() {
        let m = Mem::default();
        add_source(
            &m,
            &input("acme", "https://93.184.216.34/acme/t.git"),
            "admin",
            now(),
        )
        .await
        .unwrap();
        let mut g = repo();
        g.files
            .push(("templates/../../etc/x.json".into(), tpl("x")));
        let e = sync_source(&m, &g, "acme", &SyncOptions::default(), "admin", now())
            .await
            .unwrap_err();
        assert!(matches!(e, StoreError::BadRequest(_)), "{e}");
        assert!(list_drafts(&m).await.unwrap().is_empty());
        let mut g = repo();
        g.files.push((
            "templates/evil.json".into(),
            r#"{"name":"evil","run":"x"}"#.into(),
        ));
        assert!(
            sync_source(&m, &g, "acme", &SyncOptions::default(), "admin", now())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_git_sync_does_not_overwrite_another_sources_draft() {
        let m = Mem::default();
        trust(&m, 1).await;
        let v = verify(&pack(), &list_keys(&m).await.unwrap()).unwrap();
        import(&m, &v, &ImportOptions::default(), "ann", now())
            .await
            .unwrap();
        add_source(
            &m,
            &input("acme", "https://93.184.216.34/acme/t.git"),
            "admin",
            now(),
        )
        .await
        .unwrap();
        let e = sync_source(&m, &repo(), "acme", &SyncOptions::default(), "admin", now())
            .await
            .unwrap_err();
        assert!(matches!(e, StoreError::Conflict(_)), "{e}");
    }

    #[tokio::test]
    async fn a_sync_to_a_private_name_is_refused_before_any_fetch() {
        let m = Mem::default();
        // Stored directly, as if an older record: the guard still runs at sync time.
        let src = GitSource {
            name: "evil".into(),
            url: "https://localhost/r.git".into(),
            reference: "main".into(),
            allow_private: false,
            pinned_sha: None,
            last_sync: None,
            created_by: "x".into(),
            created_at: "t".into(),
        };
        save(&m, GIT_CM, "git-sources", "sources.json", &[src])
            .await
            .unwrap();
        let g = repo();
        assert!(
            sync_source(&m, &g, "evil", &SyncOptions::default(), "admin", now())
                .await
                .is_err()
        );
        assert!(g.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_corrupt_record_is_an_error_not_an_empty_list() {
        let m = Mem::default();
        m.data
            .lock()
            .unwrap()
            .insert((DRAFTS_CM.into(), "drafts.json".into()), "{oops".into());
        assert!(matches!(list_drafts(&m).await, Err(StoreError::Cluster(_))));
    }
}
