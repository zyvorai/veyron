// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! First-run setup wizard API.
//!
//! Routes (all under `/api/v1`):
//!
//! - `GET /setup/status` is public. It answers `{completed:true}` once finished, otherwise the next
//!   step and a few plain-English server checks.
//! - `POST /setup/verify` takes `{code}` and checks it against the one-time `veyron-setup-code`
//!   Secret (key `code`, e.g. `4F7K-92QD`) in constant time. Five wrong tries lock it for 15
//!   minutes. Success returns a short-lived session token, sent back as `X-Setup-Token`.
//! - `POST /setup/organization`, `/setup/admin`, `/setup/backup` and `/setup/backup/test`.
//! - `POST /setup/complete` marks the wizard done and deletes the code Secret.
//!
//! Progress is persisted in the `veyron-setup-state` ConfigMap so a refresh resumes where the person
//! was. Once setup is complete every setup route answers 403, and the paths stop being exempt from
//! API authentication (see `dashboard_paths::is_setup_path`).
//!
//! A cluster with no `veyron-setup-code` Secret and no setup state (an install that did not use the
//! installer) is treated as already set up, so the wizard never appears on existing deployments.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const CODE_SECRET: &str = "veyron-setup-code";
pub const STATE_CONFIGMAP: &str = "veyron-setup-state";
pub const ORG_CONFIGMAP: &str = "veyron-organization";
pub const BACKUP_CONFIGMAP: &str = "veyron-backup-settings";
pub const BACKUP_SECRET: &str = "veyron-backup-credentials";
pub const SETUP_TOKEN_HEADER: &str = "x-setup-token";

pub const MAX_FAILURES: u32 = 5;
pub const LOCKOUT_SECS: u64 = 15 * 60;
pub const SESSION_TTL_SECS: u64 = 30 * 60;
const MAX_SESSIONS: usize = 16;

// ---------------------------------------------------------------------------
// Setup code
// ---------------------------------------------------------------------------

/// Upper-case a typed code and drop separators, so `4f7k 92qd` equals `4F7K-92QD`.
pub fn normalize_code(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(|c| c.to_uppercase())
        .collect()
}

/// A well-formed code is 8 letters or digits once separators are removed.
pub fn code_format_ok(normalized: &str) -> bool {
    normalized.len() == 8 && normalized.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Constant-time equality: both sides are hashed to a fixed length first, so neither the content
/// nor the length of the secret changes how long the comparison takes.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let ha = Sha256::digest(a);
    let hb = Sha256::digest(b);
    let mut diff = 0u8;
    for (x, y) in ha.iter().zip(hb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Compare a typed code against the stored one. Format problems never reach the comparison.
pub fn code_matches(typed: &str, stored: &str) -> bool {
    let typed = normalize_code(typed);
    let stored = normalize_code(stored);
    // Always run the comparison so the timing does not reveal a format error.
    let equal = ct_eq(typed.as_bytes(), stored.as_bytes());
    equal && code_format_ok(&typed)
}

/// Wrong-code counter with a time lock. Times are unix seconds so tests control the clock.
#[derive(Debug, Default, Clone)]
pub struct Lockout {
    failures: u32,
    locked_until: u64,
}

impl Lockout {
    /// `Err(seconds_left)` while locked.
    pub fn check(&self, now: u64) -> Result<(), u64> {
        if self.locked_until > now {
            Err(self.locked_until - now)
        } else {
            Ok(())
        }
    }

    /// Record a wrong attempt; returns the remaining attempts, or 0 when this one locked the door.
    pub fn record_failure(&mut self, now: u64) -> u32 {
        if self.locked_until > now {
            return 0;
        }
        self.failures += 1;
        if self.failures >= MAX_FAILURES {
            self.failures = 0;
            self.locked_until = now + LOCKOUT_SECS;
            0
        } else {
            MAX_FAILURES - self.failures
        }
    }

    pub fn record_success(&mut self) {
        self.failures = 0;
        self.locked_until = 0;
    }
}

/// Short-lived setup session tokens, kept in memory (a restart asks for the code again).
#[derive(Debug, Default)]
pub struct Sessions {
    tokens: Vec<(String, u64)>,
}

impl Sessions {
    pub fn issue(&mut self, now: u64) -> String {
        self.tokens.retain(|(_, exp)| *exp > now);
        if self.tokens.len() >= MAX_SESSIONS {
            self.tokens.remove(0);
        }
        let bytes: [u8; 32] = rand::random();
        let token = hex::encode(bytes);
        self.tokens.push((token.clone(), now + SESSION_TTL_SECS));
        token
    }

    pub fn valid(&self, token: &str, now: u64) -> bool {
        let mut ok = false;
        for (t, exp) in &self.tokens {
            // No early exit: every stored token is compared.
            let same = ct_eq(t.as_bytes(), token.as_bytes());
            ok |= same && *exp > now;
        }
        ok
    }

    pub fn clear(&mut self) {
        self.tokens.clear();
    }
}

// ---------------------------------------------------------------------------
// Progress state machine
// ---------------------------------------------------------------------------

/// Server-side progress. The first screens (Welcome, Check) and the last two (first operating
/// system, first machine) are optional UI steps that need no server memory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub organization: bool,
    pub admin: bool,
    pub backup: bool,
    pub completed: bool,
}

impl Progress {
    /// The step the wizard should resume at.
    pub fn next_step(&self) -> &'static str {
        if self.completed {
            "done"
        } else if !self.organization {
            "organization"
        } else if !self.admin {
            "admin"
        } else if !self.backup {
            "backup"
        } else {
            "finish"
        }
    }

    /// An admin account is the only hard requirement: without one nobody could sign in afterwards.
    pub fn can_complete(&self) -> bool {
        self.admin && !self.completed
    }

    pub fn from_data(data: &BTreeMap<String, String>) -> Self {
        let flag = |k: &str| data.get(k).map(|v| v == "true").unwrap_or(false);
        Self {
            organization: flag("organization"),
            admin: flag("admin"),
            backup: flag("backup"),
            completed: flag("completed"),
        }
    }

    pub fn to_data(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("organization".into(), self.organization.to_string()),
            ("admin".into(), self.admin.to_string()),
            ("backup".into(), self.backup.to_string()),
            ("completed".into(), self.completed.to_string()),
        ])
    }
}

/// The wizard is finished when it was marked so, or when no code was ever issued.
pub fn is_completed(progress: &Progress, code_present: bool) -> bool {
    progress.completed || !code_present
}

// ---------------------------------------------------------------------------
// Validation (plain-English messages)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

fn fe(field: &'static str, message: &str) -> FieldError {
    FieldError {
        field,
        message: message.to_string(),
    }
}

/// Admin account rules. Username and minimum password length are the same ones the account store
/// enforces (`user_store::validate_username`, 8 characters), spelled out so the person can fix them.
pub fn validate_admin(username: &str, password: &str, confirm: &str) -> Vec<FieldError> {
    let mut out = Vec::new();
    let username = username.trim();
    if username.is_empty() {
        out.push(fe("username", "Choose a username."));
    } else if username.len() > 32 {
        out.push(fe(
            "username",
            "Use 32 characters or fewer for the username.",
        ));
    } else if !crate::kube::user_store::validate_username(username) {
        out.push(fe(
            "username",
            "Use only letters, numbers, dots, dashes and underscores, and do not start with a dot.",
        ));
    }
    if password.chars().count() < 8 {
        out.push(fe("password", "The password needs at least 8 characters."));
    } else if password.trim().is_empty() {
        out.push(fe("password", "The password cannot be only spaces."));
    } else if password.eq_ignore_ascii_case(username) {
        out.push(fe(
            "password",
            "The password cannot be the same as the username.",
        ));
    }
    if password != confirm {
        out.push(fe("confirm", "The two passwords do not match."));
    }
    out
}

pub fn validate_organization(name: &str) -> Result<String, FieldError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(fe("name", "Type your organisation's name."));
    }
    if name.chars().count() > 80 {
        return Err(fe("name", "Use 80 characters or fewer."));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(fe("name", "The name cannot contain control characters."));
    }
    Ok(name.to_string())
}

// ---------------------------------------------------------------------------
// Backup destination
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct BackupRequest {
    /// `none`, `disk`, `s3` or `nfs`.
    pub destination: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub export: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub access_key: String,
    #[serde(default)]
    pub secret_key: String,
}

fn host_ok(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':')
}

fn abs_path_ok(p: &str) -> bool {
    p.starts_with('/') && !p.split('/').any(|s| s == "..") && !p.chars().any(|c| c.is_control())
}

/// Reject malformed destinations before anything is stored or contacted.
pub fn validate_backup(r: &BackupRequest) -> Vec<FieldError> {
    let mut out = Vec::new();
    match r.destination.as_str() {
        "none" => {}
        "disk" => {
            if !abs_path_ok(r.path.trim()) {
                out.push(fe(
                    "path",
                    "Type a full folder path on the server, starting with a slash, for example /var/lib/veyron/backups.",
                ));
            }
        }
        "nfs" => {
            if !host_ok(r.server.trim()) {
                out.push(fe("server", "Type the network storage server name or address."));
            }
            if !abs_path_ok(r.export.trim()) {
                out.push(fe("export", "Type the shared folder, starting with a slash, for example /exports/backups."));
            }
        }
        "s3" => {
            if r.bucket.trim().is_empty()
                || !r
                    .bucket
                    .trim()
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
            {
                out.push(fe("bucket", "Type the bucket name (letters, numbers, dots and dashes)."));
            }
            if r.access_key.trim().is_empty() {
                out.push(fe("access_key", "Type the access key."));
            }
            if r.secret_key.trim().is_empty() {
                out.push(fe("secret_key", "Type the secret key."));
            }
            if let Err(m) = s3_endpoint(r) {
                out.push(fe("endpoint", &m));
            }
        }
        _ => out.push(fe(
            "destination",
            "Choose one of: no backups, a disk on this server, cloud storage (S3) or network storage (NFS).",
        )),
    }
    out
}

/// The URL to talk to: the custom endpoint (S3-compatible stores) or AWS for the region.
/// Cloud metadata addresses are refused so the test button cannot be aimed at them.
pub fn s3_endpoint(r: &BackupRequest) -> Result<String, String> {
    let endpoint = r.endpoint.trim().trim_end_matches('/');
    if endpoint.is_empty() {
        let region = if r.region.trim().is_empty() {
            "us-east-1"
        } else {
            r.region.trim()
        };
        if !region
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err("The region looks wrong, for example us-east-1.".into());
        }
        return Ok(format!("https://s3.{region}.amazonaws.com"));
    }
    let rest = endpoint
        .strip_prefix("https://")
        .or_else(|| endpoint.strip_prefix("http://"))
        .ok_or_else(|| "The address must start with https:// or http://.".to_string())?;
    let host = rest.split(['/', ':']).next().unwrap_or("");
    if !host_ok(host) {
        return Err("That address does not look right.".into());
    }
    if host.starts_with("169.254.") || host == "metadata.google.internal" {
        return Err("That address is not allowed.".into());
    }
    Ok(endpoint.to_string())
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TestResult {
    /// `ok` (proven end to end), `partial` (reachable, rest unproven), `unverified`, `failed`.
    pub status: &'static str,
    pub message: String,
}

impl TestResult {
    fn new(status: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    pub fn usable(&self) -> bool {
        self.status != "failed"
    }
}

/// What the HTTP status of `HEAD <bucket>` means for an S3 destination.
pub fn s3_status_result(code: u16) -> TestResult {
    match code {
        200 | 204 => TestResult::new(
            "ok",
            "Connected. The bucket exists and the keys were accepted.",
        ),
        301 | 307 => TestResult::new(
            "failed",
            "The bucket lives in a different region. Check the region and try again.",
        ),
        401 | 403 => TestResult::new(
            "failed",
            "The storage answered but rejected the keys. Check the access key and secret key.",
        ),
        404 => TestResult::new(
            "failed",
            "The storage answered, but there is no bucket with that name.",
        ),
        c => TestResult::new(
            "failed",
            format!("The storage answered with an unexpected error ({c})."),
        ),
    }
}

// --- AWS Signature V4 (HEAD bucket), so the S3 test proves the keys, not just the network -------

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner);
    outer.finalize().into()
}

/// The derived signing key (`kSigning`) for a date, region and service.
pub fn sigv4_signing_key(secret: &str, date: &str, region: &str, service: &str) -> [u8; 32] {
    let k_date = hmac_sha256(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    hmac_sha256(&k_service, b"aws4_request")
}

/// `Authorization` header value for `HEAD {path}` with an empty body.
pub fn sigv4_authorization(
    access: &str,
    secret: &str,
    region: &str,
    host: &str,
    path: &str,
    amz_date: &str, // 20240101T000000Z
) -> String {
    let date = &amz_date[..8];
    let payload_hash = hex::encode(Sha256::digest(b""));
    let canonical = format!(
        "HEAD\n{path}\n\nhost:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n\nhost;x-amz-content-sha256;x-amz-date\n{payload_hash}"
    );
    let scope = format!("{date}/{region}/s3/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex::encode(Sha256::digest(canonical.as_bytes()))
    );
    let key = sigv4_signing_key(secret, date, region, "s3");
    let sig = hex::encode(hmac_sha256(&key, to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={access}/{scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={sig}"
    )
}

// ---------------------------------------------------------------------------
// Server checks shown on the "Check this server" step
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SetupCheck {
    pub id: &'static str,
    pub title: &'static str,
    /// `ok`, `warn` or `fail`.
    pub status: &'static str,
    pub plain_english: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeFacts {
    pub ready: bool,
    /// Kairon marks a node `kairon.zyvor.dev/capable=true` when it can run virtual machines.
    pub capable: bool,
}

/// Turn what the cluster told us into three green/amber/red lines. `nodes` is `None` when the
/// control plane could not be asked at all.
pub fn evaluate_setup_checks(nodes: Option<&[NodeFacts]>) -> Vec<SetupCheck> {
    let Some(nodes) = nodes else {
        return vec![SetupCheck {
            id: "control_plane",
            title: "Veyron can talk to this server",
            status: "fail",
            plain_english: "Veyron could not reach the part of the server that manages everything. Wait a minute and check again.".into(),
        }];
    };
    let ready = nodes.iter().filter(|n| n.ready).count();
    let capable = nodes.iter().filter(|n| n.capable && n.ready).count();
    vec![
        SetupCheck {
            id: "control_plane",
            title: "Veyron can talk to this server",
            status: "ok",
            plain_english: "Veyron is connected and working.".into(),
        },
        SetupCheck {
            id: "servers_ready",
            title: "A server is ready",
            status: if ready > 0 { "ok" } else { "fail" },
            plain_english: match (ready, nodes.len()) {
                (0, _) => "No server is ready yet. This usually settles within a few minutes after the install.".into(),
                (r, t) if r == t => format!("{r} of {t} server(s) ready."),
                (r, t) => format!("{r} of {t} servers are ready; the rest are still starting or need attention."),
            },
        },
        SetupCheck {
            id: "virtualization",
            title: "This server can run virtual machines",
            status: if capable > 0 { "ok" } else { "warn" },
            plain_english: if capable > 0 {
                "Virtual machines can run here.".into()
            } else {
                "Veyron has not seen a server that is ready to run virtual machines. You can continue, then open Health after setup for the exact fix.".into()
            },
        },
    ]
}

// ---------------------------------------------------------------------------
// HTTP layer
// ---------------------------------------------------------------------------

#[cfg(feature = "web")]
mod http {
    use super::*;
    use crate::api::http_server::web::SharedState;
    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use k8s_openapi::api::core::v1::{ConfigMap, Node, Secret};
    use kube::api::{Api, DeleteParams, PostParams};
    use serde_json::{Value, json};
    use std::sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    };

    type Reply = (StatusCode, Json<Value>);

    static LOCKOUT: OnceLock<Mutex<Lockout>> = OnceLock::new();
    static SESSIONS: OnceLock<Mutex<Sessions>> = OnceLock::new();
    /// Latch: once completed in this process it never reopens.
    static DONE: AtomicBool = AtomicBool::new(false);

    fn lockout() -> &'static Mutex<Lockout> {
        LOCKOUT.get_or_init(|| Mutex::new(Lockout::default()))
    }
    fn sessions() -> &'static Mutex<Sessions> {
        SESSIONS.get_or_init(|| Mutex::new(Sessions::default()))
    }
    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
    fn reply(status: StatusCode, code: &str, message: impl Into<String>) -> Reply {
        (
            status,
            Json(json!({ "error": code, "message": message.into() })),
        )
    }
    fn invalid(errors: Vec<FieldError>) -> Reply {
        let message = errors
            .first()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "Please check what you typed.".into());
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "VALIDATION", "message": message, "errors": errors })),
        )
    }
    fn internal(what: &str, e: impl std::fmt::Display) -> Reply {
        log::error!("setup: {what}: {e}");
        reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            format!(
                "Something went wrong while {what}. Try again; if it keeps happening, check the Veyron logs."
            ),
        )
    }

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/setup/status", get(status))
            .route("/setup/verify", post(verify))
            .route("/setup/organization", post(organization))
            .route("/setup/admin", post(admin))
            .route("/setup/backup", post(backup))
            .route("/setup/backup/test", post(backup_test))
            .route("/setup/complete", post(complete))
            .with_state(state)
    }

    struct Ctx {
        client: kube::Client,
        ns: String,
        kube_client: crate::kube::KubeClient,
    }

    async fn ctx(state: &SharedState) -> Ctx {
        let s = state.read().await;
        Ctx {
            client: s.kube_client.client(),
            ns: s.namespace.clone(),
            kube_client: s.kube_client.clone(),
        }
    }

    async fn code_secret(c: &Ctx) -> Result<Option<String>, kube::Error> {
        let api: Api<Secret> = Api::namespaced(c.client.clone(), &c.ns);
        match api.get_opt(CODE_SECRET).await? {
            None => Ok(None),
            Some(s) => Ok(Some(
                s.data
                    .as_ref()
                    .and_then(|d| d.get("code"))
                    .and_then(|b| String::from_utf8(b.0.clone()).ok())
                    .or_else(|| s.string_data.as_ref().and_then(|d| d.get("code").cloned()))
                    .unwrap_or_default(),
            )),
        }
    }

    async fn load_progress(c: &Ctx) -> Result<Progress, kube::Error> {
        let api: Api<ConfigMap> = Api::namespaced(c.client.clone(), &c.ns);
        Ok(api
            .get_opt(STATE_CONFIGMAP)
            .await?
            .and_then(|cm| cm.data)
            .map(|d| Progress::from_data(&d))
            .unwrap_or_default())
    }

    fn labelled_cm(name: &str, kind: &str, data: BTreeMap<String, String>) -> ConfigMap {
        let mut cm = ConfigMap::default();
        cm.metadata.name = Some(name.to_string());
        cm.metadata.labels = Some(BTreeMap::from([
            ("veyron.io/type".to_string(), kind.to_string()),
            (
                "app.kubernetes.io/managed-by".to_string(),
                "veyron-setup".to_string(),
            ),
        ]));
        cm.data = Some(data);
        cm
    }

    /// Create or replace a labelled ConfigMap.
    async fn put_cm(
        c: &Ctx,
        name: &str,
        kind: &str,
        data: BTreeMap<String, String>,
    ) -> Result<(), kube::Error> {
        let api: Api<ConfigMap> = Api::namespaced(c.client.clone(), &c.ns);
        let cm = labelled_cm(name, kind, data);
        match api.get_opt(name).await? {
            Some(existing) => {
                let mut cm = cm;
                cm.metadata.resource_version = existing.metadata.resource_version;
                api.replace(name, &PostParams::default(), &cm).await?;
            }
            None => {
                api.create(&PostParams::default(), &cm).await?;
            }
        }
        Ok(())
    }

    async fn save_progress(c: &Ctx, p: &Progress) -> Result<(), kube::Error> {
        put_cm(c, STATE_CONFIGMAP, "setup-state", p.to_data()).await
    }

    fn mark_done() {
        DONE.store(true, Ordering::SeqCst);
        crate::api::dashboard_paths::set_setup_open(false);
        sessions().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// `Err(reply)` when setup is over; otherwise the current progress.
    async fn require_open(c: &Ctx) -> Result<Progress, Reply> {
        if DONE.load(Ordering::SeqCst) {
            return Err(reply(
                StatusCode::FORBIDDEN,
                "SETUP_COMPLETED",
                "Setup is already finished.",
            ));
        }
        let progress = load_progress(c)
            .await
            .map_err(|e| internal("reading setup progress", e))?;
        let code = code_secret(c)
            .await
            .map_err(|e| internal("reading the setup code", e))?;
        if is_completed(&progress, code.is_some()) {
            mark_done();
            return Err(reply(
                StatusCode::FORBIDDEN,
                "SETUP_COMPLETED",
                "Setup is already finished.",
            ));
        }
        Ok(progress)
    }

    /// Open setup plus a valid session token.
    async fn require_session(c: &Ctx, headers: &HeaderMap) -> Result<Progress, Reply> {
        let progress = require_open(c).await?;
        let token = headers
            .get(SETUP_TOKEN_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let ok = sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .valid(token, now());
        if !ok {
            return Err(reply(
                StatusCode::UNAUTHORIZED,
                "SETUP_CODE_REQUIRED",
                "Enter the setup code first. If your session timed out, enter it again.",
            ));
        }
        Ok(progress)
    }

    async fn status(State(state): State<SharedState>) -> Reply {
        if DONE.load(Ordering::SeqCst) {
            return (StatusCode::OK, Json(json!({ "completed": true })));
        }
        let c = ctx(&state).await;
        let progress = match load_progress(&c).await {
            Ok(p) => p,
            Err(e) => return internal("reading setup progress", e),
        };
        let code = match code_secret(&c).await {
            Ok(v) => v,
            Err(e) => return internal("reading the setup code", e),
        };
        if is_completed(&progress, code.is_some()) {
            mark_done();
            return (StatusCode::OK, Json(json!({ "completed": true })));
        }
        let nodes: Option<Vec<NodeFacts>> = match Api::<Node>::all(c.client.clone())
            .list(&Default::default())
            .await
        {
            Ok(list) => Some(
                list.items
                    .iter()
                    .map(|n| NodeFacts {
                        ready: n
                            .status
                            .as_ref()
                            .and_then(|s| s.conditions.as_ref())
                            .map(|cs| cs.iter().any(|c| c.type_ == "Ready" && c.status == "True"))
                            .unwrap_or(false),
                        capable: n
                            .metadata
                            .labels
                            .as_ref()
                            .and_then(|l| l.get("kairon.zyvor.dev/capable"))
                            .map(|v| v == "true")
                            .unwrap_or(false),
                    })
                    .collect(),
            ),
            Err(_) => None,
        };
        let locked = lockout()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .check(now())
            .err()
            .unwrap_or(0);
        (
            StatusCode::OK,
            Json(json!({
                "completed": false,
                "step": progress.next_step(),
                "progress": progress,
                "locked_seconds": locked,
                "checks": evaluate_setup_checks(nodes.as_deref()),
            })),
        )
    }

    #[derive(Deserialize)]
    struct VerifyReq {
        code: String,
    }

    async fn verify(State(state): State<SharedState>, Json(req): Json<VerifyReq>) -> Reply {
        let c = ctx(&state).await;
        if let Err(r) = require_open(&c).await {
            return r;
        }
        let t = now();
        if let Err(left) = lockout().lock().unwrap_or_else(|e| e.into_inner()).check(t) {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": "LOCKED",
                    "message": format!("Too many wrong codes. Try again in {} minute(s).", left.div_ceil(60)),
                    "retry_after_seconds": left,
                })),
            );
        }
        let stored = match code_secret(&c).await {
            Ok(Some(s)) => s,
            Ok(None) => {
                return reply(
                    StatusCode::FORBIDDEN,
                    "SETUP_COMPLETED",
                    "Setup is already finished.",
                );
            }
            Err(e) => return internal("reading the setup code", e),
        };
        if code_matches(&req.code, &stored) {
            let token = {
                lockout()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record_success();
                sessions()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .issue(t)
            };
            log::info!("setup: code accepted, session issued");
            return (
                StatusCode::OK,
                Json(json!({ "token": token, "expires_in_seconds": SESSION_TTL_SECS })),
            );
        }
        let left = lockout()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_failure(t);
        log::warn!("setup: wrong setup code ({left} attempts left)");
        if left == 0 {
            (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": "LOCKED",
                    "message": "Too many wrong codes. Setup is locked for 15 minutes.",
                    "retry_after_seconds": LOCKOUT_SECS,
                })),
            )
        } else {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "error": "WRONG_CODE",
                    "message": format!("That code is not right. {left} {} left.", if left == 1 { "try" } else { "tries" }),
                    "attempts_left": left,
                })),
            )
        }
    }

    #[derive(Deserialize)]
    struct OrgReq {
        #[serde(default)]
        name: String,
        #[serde(default)]
        skip: bool,
    }

    async fn organization(
        State(state): State<SharedState>,
        headers: HeaderMap,
        Json(req): Json<OrgReq>,
    ) -> Reply {
        let c = ctx(&state).await;
        let mut progress = match require_session(&c, &headers).await {
            Ok(p) => p,
            Err(r) => return r,
        };
        if !req.skip {
            let name = match validate_organization(&req.name) {
                Ok(n) => n,
                Err(e) => return invalid(vec![e]),
            };
            if let Err(e) = put_cm(
                &c,
                ORG_CONFIGMAP,
                "settings",
                BTreeMap::from([("name".to_string(), name)]),
            )
            .await
            {
                return internal("saving the organisation name", e);
            }
        }
        progress.organization = true;
        if let Err(e) = save_progress(&c, &progress).await {
            return internal("saving your progress", e);
        }
        (
            StatusCode::OK,
            Json(json!({ "ok": true, "step": progress.next_step() })),
        )
    }

    #[derive(Deserialize)]
    struct AdminReq {
        username: String,
        password: String,
        #[serde(default)]
        confirm: String,
        #[serde(default)]
        display_name: String,
    }

    async fn admin(
        State(state): State<SharedState>,
        headers: HeaderMap,
        Json(req): Json<AdminReq>,
    ) -> Reply {
        let c = ctx(&state).await;
        let mut progress = match require_session(&c, &headers).await {
            Ok(p) => p,
            Err(r) => return r,
        };
        if progress.admin {
            return reply(
                StatusCode::CONFLICT,
                "ALREADY_CREATED",
                "The administrator account was already created. Continue to the next step.",
            );
        }
        let errors = validate_admin(&req.username, &req.password, &req.confirm);
        if !errors.is_empty() {
            return invalid(errors);
        }
        let username = req.username.trim();
        let display = if req.display_name.trim().is_empty() {
            username
        } else {
            req.display_name.trim()
        };
        if let Err(e) = c
            .kube_client
            .create_user(&c.ns, username, &req.password, "admin", display)
            .await
        {
            let msg = e.to_string();
            if msg.contains("already exists") {
                return invalid(vec![fe(
                    "username",
                    "That username is already taken. Choose another.",
                )]);
            }
            return internal("creating the account", msg);
        }
        progress.admin = true;
        if let Err(e) = save_progress(&c, &progress).await {
            return internal("saving your progress", e);
        }
        log::info!("setup: administrator account '{username}' created");
        (
            StatusCode::CREATED,
            Json(json!({ "ok": true, "username": username, "step": progress.next_step() })),
        )
    }

    async fn tcp_reachable(host: &str, port: u16) -> bool {
        matches!(
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                tokio::net::TcpStream::connect((host, port)),
            )
            .await,
            Ok(Ok(_))
        )
    }

    async fn run_test(r: &BackupRequest) -> TestResult {
        match r.destination.as_str() {
            "none" => TestResult::new("ok", "No backups will be made. You can turn them on later."),
            "disk" => TestResult::new(
                "unverified",
                "Saved, but Veyron cannot look inside the server's disks from here. The first backup will show whether this folder works.",
            ),
            "nfs" => {
                if tcp_reachable(r.server.trim(), 2049).await {
                    TestResult::new(
                        "partial",
                        "The network storage server answered. The shared folder itself is only proven by the first backup.",
                    )
                } else {
                    TestResult::new(
                        "failed",
                        "Could not reach that network storage server on its standard port (2049). Check the name and that it is switched on.",
                    )
                }
            }
            "s3" => {
                let endpoint = match s3_endpoint(r) {
                    Ok(e) => e,
                    Err(m) => return TestResult::new("failed", m),
                };
                let region = if r.region.trim().is_empty() {
                    "us-east-1"
                } else {
                    r.region.trim()
                };
                let host = endpoint
                    .split("://")
                    .nth(1)
                    .unwrap_or("")
                    .split('/')
                    .next()
                    .unwrap_or("")
                    .to_string();
                let path = format!("/{}", r.bucket.trim());
                let amz_date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
                let auth = sigv4_authorization(
                    r.access_key.trim(),
                    r.secret_key.trim(),
                    region,
                    &host,
                    &path,
                    &amz_date,
                );
                let client = match reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                {
                    Ok(c) => c,
                    Err(e) => {
                        return TestResult::new("failed", format!("Could not start the test: {e}"));
                    }
                };
                match client
                    .head(format!("{endpoint}{path}"))
                    .header("x-amz-date", &amz_date)
                    .header("x-amz-content-sha256", hex::encode(Sha256::digest(b"")))
                    .header("authorization", auth)
                    .send()
                    .await
                {
                    Ok(resp) => s3_status_result(resp.status().as_u16()),
                    Err(_) => TestResult::new(
                        "failed",
                        "Could not reach the storage. Check the address and that this server can reach the internet.",
                    ),
                }
            }
            _ => TestResult::new("failed", "Choose a backup destination first."),
        }
    }

    async fn backup_test(
        State(state): State<SharedState>,
        headers: HeaderMap,
        Json(req): Json<BackupRequest>,
    ) -> Reply {
        let c = ctx(&state).await;
        if let Err(r) = require_session(&c, &headers).await {
            return r;
        }
        let errors = validate_backup(&req);
        if !errors.is_empty() {
            return invalid(errors);
        }
        (StatusCode::OK, Json(json!(run_test(&req).await)))
    }

    async fn backup(
        State(state): State<SharedState>,
        headers: HeaderMap,
        Json(req): Json<BackupRequest>,
    ) -> Reply {
        let c = ctx(&state).await;
        let mut progress = match require_session(&c, &headers).await {
            Ok(p) => p,
            Err(r) => return r,
        };
        let errors = validate_backup(&req);
        if !errors.is_empty() {
            return invalid(errors);
        }
        // Never store a destination that was just proven unreachable.
        let result = run_test(&req).await;
        if !result.usable() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "TEST_FAILED", "message": result.message, "test": result })),
            );
        }
        let mut data = BTreeMap::from([
            ("destination".to_string(), req.destination.clone()),
            ("test_status".to_string(), result.status.to_string()),
            ("tested_at".to_string(), chrono::Utc::now().to_rfc3339()),
        ]);
        match req.destination.as_str() {
            "disk" => {
                data.insert("path".into(), req.path.trim().into());
            }
            "nfs" => {
                data.insert("server".into(), req.server.trim().into());
                data.insert("export".into(), req.export.trim().into());
            }
            "s3" => {
                data.insert("endpoint".into(), s3_endpoint(&req).unwrap_or_default());
                data.insert("bucket".into(), req.bucket.trim().into());
                data.insert("region".into(), req.region.trim().into());
            }
            _ => {}
        }
        if req.destination == "s3" {
            let api: Api<Secret> = Api::namespaced(c.client.clone(), &c.ns);
            let mut secret = Secret::default();
            secret.metadata.name = Some(BACKUP_SECRET.into());
            secret.string_data = Some(BTreeMap::from([
                ("access_key".to_string(), req.access_key.trim().to_string()),
                ("secret_key".to_string(), req.secret_key.trim().to_string()),
            ]));
            let res = match api.get_opt(BACKUP_SECRET).await {
                Ok(Some(_)) => api
                    .replace(BACKUP_SECRET, &PostParams::default(), &{
                        let mut s = secret.clone();
                        s.metadata.resource_version = api
                            .get(BACKUP_SECRET)
                            .await
                            .ok()
                            .and_then(|s| s.metadata.resource_version);
                        s
                    })
                    .await
                    .map(|_| ()),
                Ok(None) => api
                    .create(&PostParams::default(), &secret)
                    .await
                    .map(|_| ()),
                Err(e) => Err(e),
            };
            if let Err(e) = res {
                return internal("saving the storage keys", e);
            }
        }
        if let Err(e) = put_cm(&c, BACKUP_CONFIGMAP, "settings", data).await {
            return internal("saving the backup settings", e);
        }
        progress.backup = true;
        if let Err(e) = save_progress(&c, &progress).await {
            return internal("saving your progress", e);
        }
        (
            StatusCode::OK,
            Json(json!({ "ok": true, "test": result, "step": progress.next_step() })),
        )
    }

    async fn complete(State(state): State<SharedState>, headers: HeaderMap) -> Reply {
        let c = ctx(&state).await;
        let mut progress = match require_session(&c, &headers).await {
            Ok(p) => p,
            Err(r) => return r,
        };
        if !progress.can_complete() {
            return reply(
                StatusCode::CONFLICT,
                "ADMIN_REQUIRED",
                "Create the administrator account first, so you can sign in afterwards.",
            );
        }
        progress.completed = true;
        // Record completion first: if deleting the code fails, setup is still closed.
        if let Err(e) = save_progress(&c, &progress).await {
            return internal("finishing setup", e);
        }
        let secrets: Api<Secret> = Api::namespaced(c.client.clone(), &c.ns);
        if let Err(e) = secrets.delete(CODE_SECRET, &DeleteParams::default()).await {
            if !matches!(&e, kube::Error::Api(a) if a.code == 404) {
                log::error!("setup: completed but could not delete {CODE_SECRET}: {e}");
            }
        }
        mark_done();
        let ev = crate::soc::SecurityEvent::new(
            "audit",
            "low",
            "veyron",
            "first-run setup completed".to_string(),
        )
        .with_actor("setup-wizard".to_string())
        .with_action("setup.complete".to_string())
        .with_outcome("success");
        crate::soc::store::append_events(&c.client, &c.ns, vec![ev]).await;
        log::info!("setup: completed");
        (StatusCode::OK, Json(json!({ "completed": true })))
    }
}

#[cfg(feature = "web")]
pub use http::router;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_normalising_and_format() {
        assert_eq!(normalize_code(" 4f7k-92qd "), "4F7K92QD");
        assert!(code_format_ok("4F7K92QD"));
        assert!(!code_format_ok("4F7K92Q"));
        assert!(!code_format_ok("4F7K92Q!"));
    }

    #[test]
    fn code_matches_is_forgiving_about_case_and_dash_only() {
        assert!(code_matches("4f7k-92qd", "4F7K-92QD"));
        assert!(code_matches("4F7K92QD", "4F7K-92QD"));
        assert!(!code_matches("4F7K-92QE", "4F7K-92QD"));
        assert!(!code_matches("", "4F7K-92QD"));
        // A malformed stored code never matches, even an identical typed one.
        assert!(!code_matches("ABC", "ABC"));
        assert!(!code_matches("", ""));
    }

    #[test]
    fn ct_eq_handles_length_and_content() {
        assert!(ct_eq(b"same", b"same"));
        assert!(!ct_eq(b"same", b"sama"));
        assert!(!ct_eq(b"same", b"same-longer"));
        assert!(!ct_eq(b"", b"x"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn lockout_after_five_wrong_tries_for_fifteen_minutes() {
        let mut l = Lockout::default();
        let t0 = 1_000;
        assert_eq!(l.record_failure(t0), 4);
        assert_eq!(l.record_failure(t0), 3);
        assert_eq!(l.record_failure(t0), 2);
        assert_eq!(l.record_failure(t0), 1);
        assert!(l.check(t0).is_ok());
        assert_eq!(l.record_failure(t0), 0);
        assert_eq!(l.check(t0 + 1), Err(LOCKOUT_SECS - 1));
        assert_eq!(l.check(t0 + LOCKOUT_SECS - 1), Err(1));
        assert!(l.check(t0 + LOCKOUT_SECS).is_ok());
        // After the lock expires the counter starts fresh.
        assert_eq!(l.record_failure(t0 + LOCKOUT_SECS), 4);
    }

    #[test]
    fn success_resets_the_failure_count() {
        let mut l = Lockout::default();
        for _ in 0..4 {
            l.record_failure(5);
        }
        l.record_success();
        assert_eq!(l.record_failure(6), 4);
    }

    #[test]
    fn sessions_expire_and_are_bounded() {
        let mut s = Sessions::default();
        let t = s.issue(100);
        assert_eq!(t.len(), 64);
        assert!(s.valid(&t, 100 + SESSION_TTL_SECS - 1));
        assert!(!s.valid(&t, 100 + SESSION_TTL_SECS));
        assert!(!s.valid("nope", 100));
        assert!(!s.valid("", 100));
        let first = s.issue(200);
        for _ in 0..MAX_SESSIONS {
            s.issue(200);
        }
        assert!(!s.valid(&first, 200), "oldest session is evicted");
        s.clear();
        assert!(!s.valid(&t, 100));
    }

    #[test]
    fn state_machine_walks_in_order() {
        let mut p = Progress::default();
        assert_eq!(p.next_step(), "organization");
        assert!(!p.can_complete());
        p.organization = true;
        assert_eq!(p.next_step(), "admin");
        p.admin = true;
        assert_eq!(p.next_step(), "backup");
        assert!(p.can_complete());
        p.backup = true;
        assert_eq!(p.next_step(), "finish");
        p.completed = true;
        assert_eq!(p.next_step(), "done");
        assert!(!p.can_complete(), "cannot complete twice");
    }

    #[test]
    fn progress_round_trips_through_configmap_data() {
        let p = Progress {
            organization: true,
            admin: true,
            backup: false,
            completed: false,
        };
        assert_eq!(Progress::from_data(&p.to_data()), p);
        assert_eq!(Progress::from_data(&BTreeMap::new()), Progress::default());
    }

    #[test]
    fn completed_when_marked_or_when_no_code_was_issued() {
        let open = Progress::default();
        assert!(!is_completed(&open, true));
        assert!(
            is_completed(&open, false),
            "installs without a code skip the wizard"
        );
        assert!(is_completed(
            &Progress {
                completed: true,
                ..Default::default()
            },
            true
        ));
    }

    #[test]
    fn admin_validation_messages_are_plain() {
        assert!(validate_admin("alice", "correct horse", "correct horse").is_empty());
        let e = validate_admin("", "short", "other");
        let fields: Vec<_> = e.iter().map(|x| x.field).collect();
        assert_eq!(fields, ["username", "password", "confirm"]);
        assert!(e[1].message.contains("8 characters"));
        assert_eq!(
            validate_admin("a b", "longenough", "longenough")[0].field,
            "username"
        );
        assert_eq!(
            validate_admin(".hidden", "longenough", "longenough")[0].field,
            "username"
        );
        assert_eq!(
            validate_admin(&"x".repeat(33), "longenough", "longenough")[0].field,
            "username"
        );
        assert_eq!(validate_admin("alice", "alice", "alice").len(), 1); // too short only
        assert_eq!(
            validate_admin("alicealice", "alicealice", "alicealice")[0].field,
            "password"
        );
    }

    #[test]
    fn organization_validation() {
        assert_eq!(validate_organization("  Acme Ltd ").unwrap(), "Acme Ltd");
        assert_eq!(validate_organization("   ").unwrap_err().field, "name");
        assert!(validate_organization(&"a".repeat(81)).is_err());
        assert!(validate_organization("bad\nname").is_err());
    }

    fn s3() -> BackupRequest {
        BackupRequest {
            destination: "s3".into(),
            bucket: "my-backups".into(),
            access_key: "AK".into(),
            secret_key: "SK".into(),
            region: "eu-west-1".into(),
            ..Default::default()
        }
    }

    #[test]
    fn backup_validation_per_destination() {
        assert!(
            validate_backup(&BackupRequest {
                destination: "none".into(),
                ..Default::default()
            })
            .is_empty()
        );
        assert!(validate_backup(&s3()).is_empty());
        assert_eq!(
            validate_backup(&BackupRequest {
                destination: "tape".into(),
                ..Default::default()
            })[0]
                .field,
            "destination"
        );
        let disk = BackupRequest {
            destination: "disk".into(),
            path: "relative/x".into(),
            ..Default::default()
        };
        assert_eq!(validate_backup(&disk)[0].field, "path");
        let disk = BackupRequest {
            destination: "disk".into(),
            path: "/a/../etc".into(),
            ..Default::default()
        };
        assert_eq!(validate_backup(&disk)[0].field, "path");
        let nfs = BackupRequest {
            destination: "nfs".into(),
            server: "nas.local".into(),
            export: "/exports/b".into(),
            ..Default::default()
        };
        assert!(validate_backup(&nfs).is_empty());
        let nfs = BackupRequest {
            destination: "nfs".into(),
            server: "bad host".into(),
            export: "x".into(),
            ..Default::default()
        };
        assert_eq!(validate_backup(&nfs).len(), 2);
        let mut bad = s3();
        bad.access_key.clear();
        assert_eq!(validate_backup(&bad)[0].field, "access_key");
    }

    #[test]
    fn s3_endpoint_rules() {
        assert_eq!(
            s3_endpoint(&s3()).unwrap(),
            "https://s3.eu-west-1.amazonaws.com"
        );
        let mut r = s3();
        r.endpoint = "https://minio.example.com:9000/".into();
        assert_eq!(s3_endpoint(&r).unwrap(), "https://minio.example.com:9000");
        r.endpoint = "ftp://x".into();
        assert!(s3_endpoint(&r).is_err());
        r.endpoint = "http://169.254.169.254".into();
        assert!(s3_endpoint(&r).is_err());
        r.endpoint = "https://metadata.google.internal".into();
        assert!(s3_endpoint(&r).is_err());
    }

    #[test]
    fn s3_results_never_report_success_for_errors() {
        assert_eq!(s3_status_result(200).status, "ok");
        for c in [301, 307, 400, 401, 403, 404, 500] {
            assert_eq!(s3_status_result(c).status, "failed", "{c}");
        }
        assert!(s3_status_result(403).message.contains("keys"));
    }

    #[test]
    fn sigv4_signing_key_matches_the_aws_documented_vector() {
        // From the AWS Signature V4 documentation ("Examples of how to derive a signing key").
        let key = sigv4_signing_key(
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            "20150830",
            "us-east-1",
            "iam",
        );
        assert_eq!(
            hex::encode(key),
            "c4afb1cc5771d871763a393e44b703571b55cc28424d1a5e86da6ed3c154a4b9"
        );
    }

    #[test]
    fn sigv4_authorization_has_expected_shape() {
        let a = sigv4_authorization(
            "AK",
            "SK",
            "eu-west-1",
            "s3.eu-west-1.amazonaws.com",
            "/b",
            "20240101T000000Z",
        );
        assert!(a.starts_with("AWS4-HMAC-SHA256 Credential=AK/20240101/eu-west-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature="));
        assert_eq!(a.rsplit('=').next().unwrap().len(), 64);
    }

    #[test]
    fn setup_checks_are_plain_and_honest() {
        let down = evaluate_setup_checks(None);
        assert_eq!(down.len(), 1);
        assert_eq!(down[0].status, "fail");
        let good = evaluate_setup_checks(Some(&[NodeFacts {
            ready: true,
            capable: true,
        }]));
        assert!(good.iter().all(|c| c.status == "ok"));
        let no_virt = evaluate_setup_checks(Some(&[NodeFacts {
            ready: true,
            capable: false,
        }]));
        assert_eq!(no_virt[2].status, "warn");
        let none_ready = evaluate_setup_checks(Some(&[NodeFacts {
            ready: false,
            capable: true,
        }]));
        assert_eq!(none_ready[1].status, "fail");
        assert_eq!(
            none_ready[2].status, "warn",
            "an unready node does not count as capable"
        );
        for c in good.iter().chain(&no_virt) {
            let t = format!("{} {}", c.title, c.plain_english).to_lowercase();
            for jargon in ["kubernetes", "namespace", "pvc", "crd", "pod"] {
                assert!(!t.contains(jargon), "{t}");
            }
        }
    }
}
