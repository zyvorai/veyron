// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Content library: signed template and blueprint bundles (and files pulled from a git repository)
//! that are imported as DRAFTS. A draft is a stored, validated record. Nothing in this module applies
//! anything: a draft never becomes a template, a blueprint or a machine unless an Admin promotes it.
//!
//! A bundle is one JSON document:
//!
//! ```json
//! { "format": "veyron-content-bundle/v1",
//!   "manifest": "<base64 of the manifest JSON bytes>",
//!   "signature": { "key_id": "...", "algorithm": "ed25519", "value": "<base64 of 64 bytes>" },
//!   "files": { "templates/web.json": "<file text>", "blueprints/stack.json": "<file text>" } }
//! ```
//!
//! The detached ed25519 signature covers the exact manifest bytes. The manifest lists every file with its
//! SHA-256, so a signed manifest pins every byte of every file. Import checks, in this order: size limits,
//! the signature against the trusted keys stored in the cluster, that the files are exactly the files the
//! manifest lists, each digest, each path (no traversal, only `templates/<name>.json` and
//! `blueprints/<name>.json`) and each file's content (unknown fields are refused).
//!
//! Tested with fakes, not verified on a live cluster. Export and signing of bundles is not built (the
//! tests sign with a fixed test key).

pub mod applies;
pub mod git;
pub mod plan;
pub mod store;
pub mod templates;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const NOTICE: &str = "Tested with fakes, not verified on a live cluster. Imported content is stored as drafts; nothing is applied automatically.";
pub const BUNDLE_FORMAT: &str = "veyron-content-bundle/v1";
pub const ALGORITHM: &str = "ed25519";
pub const MAX_BUNDLE_BYTES: usize = 512 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;
pub const MAX_FILES: usize = 50;
pub const MAX_FILE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Template,
    Blueprint,
    Profile,
}

impl Kind {
    pub fn dir(self) -> &'static str {
        match self {
            Kind::Template => "templates",
            Kind::Blueprint => "blueprints",
            Kind::Profile => "profiles",
        }
    }
    pub fn from_dir(dir: &str) -> Option<Kind> {
        match dir {
            "templates" => Some(Kind::Template),
            "blueprints" => Some(Kind::Blueprint),
            "profiles" => Some(Kind::Profile),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub format: String,
    /// Base64 of the manifest JSON bytes: the bytes that are signed.
    pub manifest: String,
    #[serde(default)]
    pub signature: Option<Signature>,
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    pub key_id: String,
    pub algorithm: String,
    /// Base64 of the 64-byte ed25519 signature.
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub created: Option<String>,
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestFile {
    pub path: String,
    pub sha256: String,
    pub kind: Kind,
}

/// A trusted ed25519 public key (the id is the first 16 hex digits of the SHA-256 of the key).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedKey {
    pub id: String,
    pub label: String,
    /// Base64 of the 32-byte public key.
    pub public_key: String,
    pub added_by: String,
    pub added_at: String,
}

/// A validated item waiting for review. It is a record only: nothing reads a draft as a template or
/// a blueprint until an Admin promotes it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Draft {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub path: String,
    pub sha256: String,
    /// `verified:<key id>`, `unsigned`, `unknown-key:<id>` or `git-unsigned`.
    pub trust: String,
    pub signed: bool,
    /// `bundle:<name>@<version>` or `git:<source>@<commit>`.
    pub source: String,
    pub publisher: Option<String>,
    pub imported_by: String,
    pub imported_at: String,
    pub content: Value,
}

impl Draft {
    /// The listing form: everything but the content.
    pub fn summary(&self) -> Value {
        json!({
            "id": self.id, "kind": self.kind, "name": self.name, "path": self.path,
            "sha256": self.sha256, "trust": self.trust, "signed": self.signed,
            "source": self.source, "publisher": self.publisher,
            "importedBy": self.imported_by, "importedAt": self.imported_at,
        })
    }
}

pub fn key_id(public_key: &[u8]) -> String {
    hex::encode(Sha256::digest(public_key))[..16].to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Trust {
    /// The signature checked out against a trusted key.
    Signed { key_id: String, label: String },
    /// No signature at all.
    Unsigned,
    /// Signed with a key this cluster does not trust. The signature was not checked.
    UnknownKey { key_id: String },
}

impl Trust {
    pub fn is_signed(&self) -> bool {
        matches!(self, Trust::Signed { .. })
    }
    pub fn word(&self) -> String {
        match self {
            Trust::Signed { key_id, .. } => format!("verified:{key_id}"),
            Trust::Unsigned => "unsigned".into(),
            Trust::UnknownKey { key_id } => format!("unknown-key:{key_id}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct VerifiedFile {
    pub path: String,
    pub kind: Kind,
    pub name: String,
    pub sha256: String,
    pub content: Value,
}

#[derive(Debug, Clone)]
pub struct Verified {
    pub manifest: Manifest,
    pub trust: Trust,
    pub files: Vec<VerifiedFile>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn valid_stem(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

/// A file path is exactly `templates/<name>.json` or `blueprints/<name>.json`. Anything else (absolute
/// paths, `..`, backslashes, other directories, other extensions, nesting) is refused. Returns the kind and name.
pub fn check_path(path: &str) -> Result<(Kind, String), String> {
    if path.len() > 100 {
        return Err(format!("path '{}' is too long", short(path)));
    }
    if !path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '-' | '_'))
    {
        return Err(format!(
            "path '{}' has characters outside letters, digits and . / - _",
            short(path)
        ));
    }
    let segs: Vec<&str> = path.split('/').collect();
    if path.starts_with('/') || segs.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return Err(format!(
            "path '{}' is absolute or tries to leave the bundle",
            short(path)
        ));
    }
    let [dir, file] = segs.as_slice() else {
        return Err(format!(
            "path '{}' must be templates/, blueprints/ or profiles/<name>.json",
            short(path)
        ));
    };
    let Some(kind) = Kind::from_dir(dir) else {
        return Err(format!(
            "path '{}': unknown content directory '{}' (only templates, blueprints and profiles)",
            short(path),
            short(dir)
        ));
    };
    let Some(stem) = file.strip_suffix(".json") else {
        return Err(format!("path '{}' must end in .json", short(path)));
    };
    if !valid_stem(stem) {
        return Err(format!(
            "path '{}': the file name must be 1-63 lowercase letters, digits and '-'",
            short(path)
        ));
    }
    Ok((kind, stem.to_string()))
}

fn short(s: &str) -> String {
    s.chars().take(60).collect()
}

fn reject_unknown(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("{what}: unknown field '{}'", short(k)));
        }
    }
    Ok(())
}

fn size_ok(s: &str) -> bool {
    let digits = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &s[digits.len()..];
    !digits.is_empty()
        && digits.len() <= 7
        && digits.chars().all(|c| c.is_ascii_digit())
        && digits != "0"
        && ["Mi", "Gi", "Ti", "M", "G", "T"].contains(&unit)
}

/// Parse and validate a blueprint object (`tags`, `description`, and each VM's `depends_on` and `labels`
/// default to empty). Unknown fields are refused.
pub fn parse_blueprint(
    what: &str,
    mut obj: Map<String, Value>,
) -> Result<crate::blueprints::Blueprint, String> {
    reject_unknown(&obj, &["name", "description", "vms", "tags"], what)?;
    obj.entry("tags").or_insert_with(|| json!([]));
    obj.entry("description").or_insert_with(|| json!(""));
    let vms = obj
        .get_mut("vms")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("{what}: vms must be a list"))?;
    for vm in vms.iter_mut() {
        let o = vm
            .as_object_mut()
            .ok_or_else(|| format!("{what}: each vm must be an object"))?;
        reject_unknown(
            o,
            &[
                "name",
                "template",
                "profile",
                "cpu",
                "memory",
                "disk_size",
                "depends_on",
                "labels",
            ],
            &format!("{what} vm"),
        )?;
        o.entry("depends_on").or_insert_with(|| json!([]));
        o.entry("labels").or_insert_with(|| json!({}));
    }
    let bp: crate::blueprints::Blueprint = serde_json::from_value(Value::Object(obj))
        .map_err(|e| format!("{what}: not a blueprint: {e}"))?;
    crate::blueprints::validate_blueprint(&bp).map_err(|e| format!("{what}: {e}"))?;
    Ok(bp)
}

/// One file of an export: its path (`templates/`, `blueprints/` or `profiles/`), kind and text.
pub struct ExportFile {
    pub path: String,
    pub kind: Kind,
    pub text: String,
}

/// Assemble an UNSIGNED bundle from files. Checks every path and content and the size limits, so what
/// is exported is something the verifier accepts. Signing happens elsewhere, with a key the server
/// never sees.
pub fn export_bundle(
    name: &str,
    version: &str,
    publisher: Option<&str>,
    created: &str,
    files: &[ExportFile],
) -> Result<Value, String> {
    if !valid_stem(name) {
        return Err("the bundle name must be 1-63 lowercase letters, digits and '-'".into());
    }
    if version.is_empty() || version.len() > 40 {
        return Err("the version is required (up to 40 characters)".into());
    }
    if files.is_empty() || files.len() > MAX_FILES {
        return Err(format!("choose 1 to {MAX_FILES} items to export"));
    }
    let mut seen = BTreeSet::new();
    let mut manifest_files = Vec::new();
    let mut texts = Map::new();
    for f in files {
        let (kind, stem) = check_path(&f.path)?;
        if kind != f.kind || !seen.insert(f.path.clone()) {
            return Err(format!(
                "'{}' is listed twice or under the wrong directory",
                short(&f.path)
            ));
        }
        if f.text.len() > MAX_FILE_BYTES {
            return Err(format!(
                "'{}' is larger than {MAX_FILE_BYTES} bytes",
                short(&f.path)
            ));
        }
        validate_content(kind, &stem, &f.text)?;
        manifest_files
            .push(json!({"path": f.path, "sha256": sha256_hex(f.text.as_bytes()), "kind": kind}));
        texts.insert(f.path.clone(), json!(f.text));
    }
    let mut manifest = json!({"name": name, "version": version, "files": manifest_files});
    if let Some(p) = publisher.filter(|p| !p.is_empty()) {
        manifest["publisher"] = json!(p);
    }
    if !created.is_empty() {
        manifest["created"] = json!(created);
    }
    let bytes = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err("the manifest is too large".into());
    }
    let bundle = json!({"format": BUNDLE_FORMAT, "manifest": B64.encode(&bytes), "files": texts});
    let size = serde_json::to_vec(&bundle)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    if size > MAX_BUNDLE_BYTES {
        return Err(format!(
            "the bundle would be {size} bytes; the limit is {MAX_BUNDLE_BYTES}"
        ));
    }
    Ok(bundle)
}

// ---- client side signing: used by the CLI only, the server never calls these ----

const KEY_FILE_HEADER: &str = "veyron-bundle-signing-key-v1";

/// A new ed25519 key: the private key file text and the public key (base64) with its id.
pub fn generate_signing_key() -> Result<(String, String, String), String> {
    use ring::signature::{Ed25519KeyPair, KeyPair};
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 =
        Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "could not generate a key".to_string())?;
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| "could not read the new key".to_string())?;
    let public = kp.public_key().as_ref().to_vec();
    Ok((
        format!("{KEY_FILE_HEADER}\n{}\n", B64.encode(pkcs8.as_ref())),
        B64.encode(&public),
        key_id(&public),
    ))
}

fn read_key_file(text: &str) -> Result<ring::signature::Ed25519KeyPair, String> {
    let mut lines = text.lines();
    if lines.next() != Some(KEY_FILE_HEADER) {
        return Err("not a veyron bundle signing key file".into());
    }
    let der = B64
        .decode(lines.next().unwrap_or("").trim().as_bytes())
        .map_err(|_| "the key file is damaged".to_string())?;
    ring::signature::Ed25519KeyPair::from_pkcs8(&der)
        .map_err(|_| "the key file is damaged".to_string())
}

/// Sign the exact manifest bytes of `bundle` with the key file's key and set `signature`. Returns the key id.
/// The private key is never returned, logged or put in an error.
pub fn sign_bundle(bundle: &mut Value, key_file_text: &str) -> Result<String, String> {
    use ring::signature::KeyPair;
    let kp = read_key_file(key_file_text)?;
    let manifest = bundle
        .get("manifest")
        .and_then(Value::as_str)
        .ok_or_else(|| "the bundle has no manifest".to_string())?;
    let bytes = B64
        .decode(manifest.as_bytes())
        .map_err(|_| "the manifest is not valid base64".to_string())?;
    let id = key_id(kp.public_key().as_ref());
    bundle["signature"] = json!({"key_id": id, "algorithm": ALGORITHM, "value": B64.encode(kp.sign(&bytes).as_ref())});
    Ok(id)
}

/// Parse a profile object (`cpu_sockets`, `cpu_threads` default to 1, the lists to empty).
pub fn parse_profile(v: Value) -> Result<crate::profiles::Profile, String> {
    let Value::Object(mut obj) = v else {
        return Err("the profile must be a JSON object".into());
    };
    reject_unknown(
        &obj,
        &[
            "name",
            "description",
            "cpu_cores",
            "cpu_sockets",
            "cpu_threads",
            "memory",
            "disk_size",
            "use_cases",
            "recommended_os",
        ],
        "profile",
    )?;
    obj.entry("cpu_sockets").or_insert_with(|| json!(1));
    obj.entry("cpu_threads").or_insert_with(|| json!(1));
    obj.entry("use_cases").or_insert_with(|| json!([]));
    obj.entry("recommended_os").or_insert_with(|| json!([]));
    let p: crate::profiles::Profile =
        serde_json::from_value(Value::Object(obj)).map_err(|e| format!("not a profile: {e}"))?;
    crate::profiles::validate_profile(&p).map_err(|e| e.to_string())?;
    Ok(p)
}

/// A container disk reference: `registry/repo/path:tag` or `...@sha256:<64 hex>`. No scheme, no spaces, and a registry
/// host first, so a template cannot name a local path or URL.
pub fn image_ref_ok(s: &str) -> bool {
    if s.len() > 255 || s.contains("://") {
        return false;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._/:@-".contains(c))
    {
        return false;
    }
    let (path, digest_ok) = match s.split_once("@sha256:") {
        Some((p, d)) => (p, d.len() == 64 && d.chars().all(|c| c.is_ascii_hexdigit())),
        None => (s, true),
    };
    if !digest_ok {
        return false;
    }
    let Some((host, repo)) = path.split_once('/') else {
        return false;
    };
    let has_tag_or_digest = s.contains("@sha256:")
        || repo.rsplit('/').next().is_some_and(|last| {
            last.split_once(':')
                .is_some_and(|(n, t)| !n.is_empty() && !t.is_empty())
        });
    !host.is_empty()
        && (host.contains('.') || host.contains(':') || host == "localhost")
        && !repo.is_empty()
        && has_tag_or_digest
        && !s.starts_with(['/', '-', '.'])
}

/// Validate one file's text for its kind. Unknown fields are refused. Returns the parsed content;
/// its `name` must equal the file name.
pub fn validate_content(kind: Kind, stem: &str, text: &str) -> Result<Value, String> {
    let mut v: Value =
        serde_json::from_str(text).map_err(|e| format!("{stem}: not valid JSON: {e}"))?;
    let obj = v
        .as_object_mut()
        .ok_or_else(|| format!("{stem}: must be a JSON object"))?;
    match obj.get("name").and_then(Value::as_str) {
        Some(n) if n == stem => {}
        Some(n) => {
            return Err(format!(
                "{stem}: the name '{}' must equal the file name",
                short(n)
            ));
        }
        None => return Err(format!("{stem}: missing name")),
    }
    match kind {
        Kind::Template => {
            reject_unknown(
                obj,
                &[
                    "name",
                    "description",
                    "os_type",
                    "cpus",
                    "memory",
                    "disk_size",
                    "tags",
                    "image",
                ],
                stem,
            )?;
            if let Some(i) = obj.get("image")
                && !i.as_str().is_some_and(image_ref_ok)
            {
                return Err(format!(
                    "{stem}: image must be a container disk reference such as quay.io/containerdisks/fedora:45 (registry/repository with a :tag or @sha256: digest, no scheme)"
                ));
            }
            if obj
                .get("description")
                .and_then(Value::as_str)
                .is_none_or(|d| d.trim().is_empty() || d.len() > 500)
            {
                return Err(format!(
                    "{stem}: description is required (up to 500 characters)"
                ));
            }
            match obj.get("cpus").and_then(Value::as_u64) {
                Some(1..=256) => {}
                _ => return Err(format!("{stem}: cpus must be a whole number from 1 to 256")),
            }
            for f in ["memory", "disk_size"] {
                if !obj.get(f).and_then(Value::as_str).is_some_and(size_ok) {
                    return Err(format!("{stem}: {f} must look like 4Gi, 512Mi or 100G"));
                }
            }
            if let Some(o) = obj.get("os_type")
                && !o.as_str().is_some_and(|s| s.len() <= 40)
            {
                return Err(format!("{stem}: os_type must be a short string"));
            }
            if let Some(t) = obj.get("tags")
                && !t.as_array().is_some_and(|a| {
                    a.len() <= 20 && a.iter().all(|x| x.as_str().is_some_and(|s| s.len() <= 40))
                })
            {
                return Err(format!("{stem}: tags must be up to 20 short strings"));
            }
        }
        Kind::Blueprint => {
            parse_blueprint(stem, obj.clone())?;
        }
        Kind::Profile => {
            parse_profile(Value::Object(obj.clone())).map_err(|e| format!("{stem}: {e}"))?;
        }
    }
    Ok(v)
}

/// Check a bundle against the trusted keys. Returns every problem found, or the verified files.
/// An unsigned bundle and a bundle signed by an unknown key verify (their trust says so); the caller
/// decides whether to import them. A signature that does not match a trusted key's signature, a digest
/// that does not match, an unlisted or missing file, a bad path or bad content is always an error.
pub fn verify(raw: &Value, keys: &[TrustedKey]) -> Result<Verified, Vec<String>> {
    let size = serde_json::to_vec(raw)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    if size > MAX_BUNDLE_BYTES {
        return Err(vec![format!(
            "the bundle is {size} bytes; the limit is {MAX_BUNDLE_BYTES}"
        )]);
    }
    let bundle: Bundle =
        serde_json::from_value(raw.clone()).map_err(|e| vec![format!("not a bundle: {e}")])?;
    if bundle.format != BUNDLE_FORMAT {
        return Err(vec![format!(
            "unknown bundle format '{}'; this server reads {BUNDLE_FORMAT}",
            short(&bundle.format)
        )]);
    }
    let manifest_bytes = B64
        .decode(bundle.manifest.as_bytes())
        .map_err(|_| vec!["the manifest is not valid base64".to_string()])?;
    if manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err(vec![format!(
            "the manifest is larger than {MAX_MANIFEST_BYTES} bytes"
        )]);
    }

    let trust = match &bundle.signature {
        None => Trust::Unsigned,
        Some(sig) => {
            if sig.algorithm != ALGORITHM {
                return Err(vec![format!(
                    "unsupported signature algorithm '{}'; only {ALGORITHM}",
                    short(&sig.algorithm)
                )]);
            }
            match keys.iter().find(|k| k.id == sig.key_id) {
                None => Trust::UnknownKey {
                    key_id: short(&sig.key_id),
                },
                Some(k) => {
                    let pk = B64
                        .decode(k.public_key.as_bytes())
                        .map_err(|_| vec![format!("stored key {} is unreadable", k.id)])?;
                    let sig_bytes = B64
                        .decode(sig.value.as_bytes())
                        .map_err(|_| vec!["the signature is not valid base64".to_string()])?;
                    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &pk)
                        .verify(&manifest_bytes, &sig_bytes)
                        .map_err(|_| {
                            vec![format!(
                                "the signature does not match the manifest for key {}",
                                k.id
                            )]
                        })?;
                    Trust::Signed {
                        key_id: k.id.clone(),
                        label: k.label.clone(),
                    }
                }
            }
        }
    };

    let manifest: Manifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| vec![format!("the manifest is not valid: {e}")])?;
    if manifest.files.is_empty() || manifest.files.len() > MAX_FILES {
        return Err(vec![format!("a bundle holds 1 to {MAX_FILES} files")]);
    }
    if !valid_stem(&manifest.name) || manifest.version.is_empty() || manifest.version.len() > 40 {
        return Err(vec![
            "the manifest needs a lowercase name (letters, digits, '-') and a version".into(),
        ]);
    }

    let mut problems = Vec::new();
    let listed: BTreeSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    if listed.len() != manifest.files.len() {
        problems.push("the manifest lists a path twice".to_string());
    }
    for path in bundle.files.keys() {
        if !listed.contains(path.as_str()) {
            problems.push(format!(
                "'{}' is in the bundle but not in the manifest",
                short(path)
            ));
        }
    }
    let mut files = Vec::new();
    for mf in &manifest.files {
        let Some(text) = bundle.files.get(&mf.path) else {
            problems.push(format!(
                "'{}' is in the manifest but missing from the bundle",
                short(&mf.path)
            ));
            continue;
        };
        let (kind, stem) = match check_path(&mf.path) {
            Ok(x) => x,
            Err(e) => {
                problems.push(e);
                continue;
            }
        };
        if kind != mf.kind {
            problems.push(format!(
                "'{}' is listed as a {:?} but lives under {}",
                short(&mf.path),
                mf.kind,
                kind.dir()
            ));
            continue;
        }
        if text.len() > MAX_FILE_BYTES {
            problems.push(format!(
                "'{}' is {} bytes; the limit is {MAX_FILE_BYTES}",
                short(&mf.path),
                text.len()
            ));
            continue;
        }
        let digest = sha256_hex(text.as_bytes());
        if !digest.eq_ignore_ascii_case(&mf.sha256) {
            problems.push(format!(
                "'{}' does not match its digest in the manifest",
                short(&mf.path)
            ));
            continue;
        }
        match validate_content(kind, &stem, text) {
            Ok(content) => files.push(VerifiedFile {
                path: mf.path.clone(),
                kind,
                name: stem,
                sha256: digest,
                content,
            }),
            Err(e) => problems.push(e),
        }
    }
    if problems.is_empty() {
        Ok(Verified {
            manifest,
            trust,
            files,
        })
    } else {
        Err(problems)
    }
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    pub fn keypair(seed: u8) -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
    }

    pub fn trusted(seed: u8, label: &str) -> TrustedKey {
        let pk = keypair(seed).public_key().as_ref().to_vec();
        TrustedKey {
            id: key_id(&pk),
            label: label.into(),
            public_key: B64.encode(&pk),
            added_by: "admin".into(),
            added_at: "2026-12-17T00:00:00Z".into(),
        }
    }

    pub fn tpl(name: &str) -> String {
        json!({"name": name, "description": "A web server", "cpus": 2, "memory": "4Gi", "disk_size": "20Gi"})
            .to_string()
    }

    pub fn bp(name: &str) -> String {
        json!({"name": name, "description": "Two VMs", "vms": [
            {"name": "db", "template": "ubuntu-24.04"},
            {"name": "web", "template": "ubuntu-24.04", "depends_on": ["db"]}]})
        .to_string()
    }

    /// Build a bundle from (path, text) pairs, signed by `seed` when given.
    pub fn bundle(files: &[(&str, String)], seed: Option<u8>) -> Value {
        let manifest = json!({
            "name": "starter-pack", "version": "1.0.0", "publisher": "Zyvor",
            "files": files.iter().map(|(p, t)| json!({
                "path": p, "sha256": sha256_hex(t.as_bytes()),
                "kind": if p.starts_with("templates/") { "template" } else if p.starts_with("profiles/") { "profile" } else { "blueprint" }
            })).collect::<Vec<_>>()
        });
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let mut b = json!({
            "format": BUNDLE_FORMAT,
            "manifest": B64.encode(&bytes),
            "files": files.iter().map(|(p, t)| (p.to_string(), json!(t))).collect::<Map<_, _>>(),
        });
        if let Some(seed) = seed {
            let kp = keypair(seed);
            let pk = kp.public_key().as_ref().to_vec();
            b["signature"] = json!({
                "key_id": key_id(&pk), "algorithm": ALGORITHM,
                "value": B64.encode(kp.sign(&bytes).as_ref()),
            });
        }
        b
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;

    fn good() -> Value {
        bundle(
            &[
                ("templates/web.json", tpl("web")),
                ("blueprints/stack.json", bp("stack")),
            ],
            Some(1),
        )
    }

    #[test]
    fn a_signed_bundle_from_a_trusted_key_verifies() {
        let v = verify(&good(), &[trusted(1, "Zyvor")]).unwrap();
        assert!(v.trust.is_signed());
        assert_eq!(v.files.len(), 2);
        assert_eq!(v.manifest.name, "starter-pack");
    }

    #[test]
    fn an_unknown_key_and_no_signature_verify_but_are_not_trusted() {
        let v = verify(&good(), &[trusted(2, "Other")]).unwrap();
        assert!(matches!(v.trust, Trust::UnknownKey { .. }));
        let unsigned = bundle(&[("templates/web.json", tpl("web"))], None);
        assert_eq!(verify(&unsigned, &[]).unwrap().trust, Trust::Unsigned);
    }

    #[test]
    fn a_tampered_manifest_fails_the_signature() {
        let mut b = good();
        let other = bundle(&[("templates/web.json", tpl("web"))], None);
        b["manifest"] = other["manifest"].clone();
        let e = verify(&b, &[trusted(1, "Zyvor")]).unwrap_err();
        assert!(e[0].contains("signature does not match"), "{e:?}");
    }

    #[test]
    fn a_signature_by_a_different_key_with_the_same_id_claim_fails() {
        let mut b = good();
        b["signature"]["value"] =
            bundle(&[("templates/x.json", tpl("x"))], Some(9))["signature"]["value"].clone();
        assert!(verify(&b, &[trusted(1, "Zyvor")]).is_err());
    }

    #[test]
    fn a_changed_file_fails_its_digest_even_when_signed() {
        let mut b = good();
        b["files"]["templates/web.json"] = json!(tpl("web").replace("4Gi", "8Gi"));
        let e = verify(&b, &[trusted(1, "Zyvor")]).unwrap_err();
        assert!(e.iter().any(|m| m.contains("digest")), "{e:?}");
    }

    #[test]
    fn extra_and_missing_files_are_refused() {
        let mut b = good();
        b["files"]["templates/extra.json"] = json!(tpl("extra"));
        let e = verify(&b, &[trusted(1, "Zyvor")]).unwrap_err();
        assert!(e.iter().any(|m| m.contains("not in the manifest")), "{e:?}");
        let mut b = good();
        b["files"]
            .as_object_mut()
            .unwrap()
            .remove("templates/web.json");
        let e = verify(&b, &[trusted(1, "Zyvor")]).unwrap_err();
        assert!(
            e.iter().any(|m| m.contains("missing from the bundle")),
            "{e:?}"
        );
    }

    #[test]
    fn paths_that_escape_or_name_unknown_places_are_refused() {
        for bad in [
            "../templates/web.json",
            "/etc/passwd",
            "templates/../web.json",
            "templates//web.json",
            "templates/web.json/../x.json",
            "templates\\web.json",
            "other/web.json",
            "templates/sub/web.json",
            "templates/web.yaml",
            "templates/Web.json",
            "templates/.json",
            "templates/web\u{0}.json",
            "web.json",
        ] {
            assert!(check_path(bad).is_err(), "{bad} should be refused");
        }
        assert_eq!(
            check_path("templates/web-2.json").unwrap(),
            (Kind::Template, "web-2".into())
        );
        // A signed bundle with a traversal path is still refused.
        let b = bundle(&[("../evil.json", tpl("evil"))], Some(1));
        assert!(verify(&b, &[trusted(1, "Zyvor")]).is_err());
    }

    #[test]
    fn oversized_content_is_refused() {
        let big = json!({"name": "big", "description": "x".repeat(MAX_FILE_BYTES), "cpus": 1, "memory": "1Gi", "disk_size": "1Gi"}).to_string();
        let b = bundle(&[("templates/big.json", big)], Some(1));
        let e = verify(&b, &[trusted(1, "Zyvor")]).unwrap_err();
        assert!(e.iter().any(|m| m.contains("limit")), "{e:?}");
        let huge =
            json!({"format": BUNDLE_FORMAT, "manifest": "x".repeat(MAX_BUNDLE_BYTES), "files": {}});
        assert!(verify(&huge, &[]).unwrap_err()[0].contains("limit"));
    }

    #[test]
    fn unknown_fields_formats_and_content_are_refused() {
        let b = bundle(&[("templates/web.json", json!({"name":"web","description":"d","cpus":2,"memory":"4Gi","disk_size":"1Gi","run":"rm -rf /"}).to_string())], Some(1));
        let e = verify(&b, &[trusted(1, "Zyvor")]).unwrap_err();
        assert!(e.iter().any(|m| m.contains("unknown field")), "{e:?}");
        let mut b = good();
        b["format"] = json!("veyron-content-bundle/v9");
        assert!(verify(&b, &[]).is_err());
        let mut b = good();
        b["extra"] = json!(1);
        assert!(verify(&b, &[]).is_err());
        let b = bundle(&[("templates/web.json", tpl("other"))], Some(1));
        assert!(verify(&b, &[trusted(1, "Zyvor")]).unwrap_err()[0].contains("file name"));
    }

    #[test]
    fn blueprint_content_is_validated_like_a_local_blueprint() {
        let cyc = json!({"name":"loop","description":"d","vms":[
            {"name":"a","template":"t","depends_on":["b"]},{"name":"b","template":"t","depends_on":["a"]}]}).to_string();
        let b = bundle(&[("blueprints/loop.json", cyc)], Some(1));
        assert!(verify(&b, &[trusted(1, "Zyvor")]).is_err());
    }

    fn exported() -> Value {
        use super::{ExportFile, export_bundle};
        let files = [
            ExportFile { path: "blueprints/stack.json".into(), kind: Kind::Blueprint, text: bp("stack") },
            ExportFile {
                path: "profiles/tiny.json".into(),
                kind: Kind::Profile,
                text: json!({"name":"tiny","description":"d","cpu_cores":1,"memory":"1Gi","disk_size":"10Gi"}).to_string(),
            },
        ];
        export_bundle(
            "my-pack",
            "1.0.0",
            Some("acme"),
            "2026-12-17T00:00:00Z",
            &files,
        )
        .unwrap()
    }

    #[test]
    fn an_export_is_unsigned_and_verifies_after_client_side_signing() {
        let b = exported();
        assert!(b.get("signature").is_none());
        assert_eq!(verify(&b, &[]).unwrap().trust, Trust::Unsigned);
        let (key_text, public, id) = generate_signing_key().unwrap();
        let mut signed = b.clone();
        assert_eq!(sign_bundle(&mut signed, &key_text).unwrap(), id);
        let trusted = TrustedKey {
            id: id.clone(),
            label: "me".into(),
            public_key: public,
            added_by: "a".into(),
            added_at: "t".into(),
        };
        let v = verify(&signed, std::slice::from_ref(&trusted)).unwrap();
        assert!(v.trust.is_signed());
        assert_eq!(v.files.len(), 2);
        // Signing again with another key, or a changed manifest, does not verify.
        let (other, _, _) = generate_signing_key().unwrap();
        let mut forged = b;
        sign_bundle(&mut forged, &other).unwrap();
        forged["signature"]["key_id"] = json!(id);
        assert!(verify(&forged, &[trusted]).is_err());
    }

    #[test]
    fn the_key_file_text_never_appears_in_errors() {
        let (key_text, _, _) = generate_signing_key().unwrap();
        let secret = key_text.lines().nth(1).unwrap().to_string();
        let mut bundle = json!({"no": "manifest"});
        let e = sign_bundle(&mut bundle, &key_text).unwrap_err();
        assert!(!e.contains(&secret));
        let e = sign_bundle(&mut exported(), "garbage").unwrap_err();
        assert!(!e.contains("garbage"));
        assert!(
            !serde_json::to_string(&exported())
                .unwrap()
                .contains(&secret)
        );
    }

    #[test]
    fn an_export_refuses_what_the_verifier_would_refuse() {
        use super::{ExportFile, export_bundle};
        let bad = [ExportFile {
            path: "../x.json".into(),
            kind: Kind::Template,
            text: tpl("x"),
        }];
        assert!(export_bundle("p", "1", None, "", &bad).is_err());
        let bad = [ExportFile {
            path: "templates/x.json".into(),
            kind: Kind::Template,
            text: "{}".into(),
        }];
        assert!(export_bundle("p", "1", None, "", &bad).is_err());
        assert!(export_bundle("Bad Name", "1", None, "", &[]).is_err());
    }

    #[test]
    fn key_ids_are_stable_and_short() {
        assert_eq!(key_id(&[1u8; 32]).len(), 16);
        assert_eq!(key_id(&[1u8; 32]), key_id(&[1u8; 32]));
    }
}
