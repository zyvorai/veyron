// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// HTTP Server - Real web server using axum for serving API and dashboard
//
// This module is only compiled when the "web" feature is enabled.

#[cfg(feature = "web")]
pub mod web {
    use crate::api::auth_context::{self, AuthContext};
    use crate::api::dashboard_paths;
    use crate::api::{ApiResponse, HttpMethod, RequestContext};
    use crate::config::{
        CloudInitDelivery, DiskSource, VMConfigBuilder, VmExposeConfig, VmExposePort,
    };
    use crate::copilot::{self, AiMode};
    use crate::kube::{KubeClient, vm_expose_service_name, vm_internet, vm_rdp};
    use crate::profiles::PROFILES;
    use crate::templates::TEMPLATES;
    use axum::{
        Json, Router,
        body::Bytes,
        extract::{
            DefaultBodyLimit, Path, Query, State, WebSocketUpgrade,
            ws::{Message, WebSocket},
        },
        http::{HeaderMap, StatusCode, header},
        middleware,
        response::IntoResponse,
        routing::{delete, get, post, put},
    };
    use include_dir::{Dir, include_dir};
    use k8s_openapi::api::core::v1::Service;
    use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
    use serde::{Deserialize, Serialize};
    use std::borrow::Cow;
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::RwLock;
    use tower_http::cors::{AllowOrigin, CorsLayer};
    use tower_http::timeout::TimeoutLayer;

    /// First non-empty environment variable from `keys` (Veyron names take precedence).
    pub(crate) mod resources;
    mod tls;
    pub(crate) mod vm;
    mod ws;
    use self::{resources::*, tls::*, vm::*, ws::*};

    fn env_var_first(keys: &[&str]) -> Option<String> {
        keys.iter().find_map(|k| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
    }

    /// Fixed-window limiter with one counter per key (client IP, IP+username).
    /// Bounded: when the map is full, expired windows are dropped first and, if it
    /// is still full, the oldest entry is evicted, so a flood of distinct keys
    /// cannot grow memory without limit.
    struct KeyedRateLimiter {
        inner: std::sync::Mutex<std::collections::HashMap<String, (u64, u64)>>,
        max_requests: u64,
        window_secs: u64,
    }

    const KEYED_LIMITER_MAX_KEYS: usize = 10_000;

    impl KeyedRateLimiter {
        fn new(max_requests: u64, window_secs: u64) -> Self {
            Self {
                inner: std::sync::Mutex::new(std::collections::HashMap::new()),
                max_requests,
                window_secs,
            }
        }

        fn check(&self, key: &str) -> bool {
            self.check_at(key, now_secs())
        }

        fn check_at(&self, key: &str, now: u64) -> bool {
            if self.max_requests == 0 {
                return true;
            }
            let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= KEYED_LIMITER_MAX_KEYS && !map.contains_key(key) {
                let window = self.window_secs;
                map.retain(|_, (_, start)| now.saturating_sub(*start) < window);
                if map.len() >= KEYED_LIMITER_MAX_KEYS {
                    if let Some(oldest) = map
                        .iter()
                        .min_by_key(|(_, (_, s))| *s)
                        .map(|(k, _)| k.clone())
                    {
                        map.remove(&oldest);
                    }
                }
            }
            let entry = map.entry(key.to_string()).or_insert((0, now));
            if now.saturating_sub(entry.1) >= self.window_secs {
                *entry = (0, now);
            }
            entry.0 += 1;
            entry.0 <= self.max_requests
        }
    }

    fn now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    /// Per-client request limiter for the API. A client is the peer IP plus a hash of the
    /// credential it presents (so several console users behind one ingress address do not share
    /// a budget), with a looser per-IP ceiling so rotating bogus credentials cannot dodge the
    /// limit. `X-Forwarded-For` is used only when the peer is listed in `VEYRON_TRUSTED_PROXIES`
    /// (empty by default), see `request_client_ip`; otherwise the header is client-controlled. `max_requests == 0` disables the limiter. Memory is bounded by
    /// `KeyedRateLimiter`.
    struct ClientRateLimiter {
        per_client: KeyedRateLimiter,
        per_ip: KeyedRateLimiter,
    }

    /// The per-IP ceiling is this many times the per-client budget.
    const IP_CEILING_FACTOR: u64 = 20;

    impl ClientRateLimiter {
        fn new(max_requests: u64, window_secs: u64) -> Self {
            Self {
                per_client: KeyedRateLimiter::new(max_requests, window_secs),
                per_ip: KeyedRateLimiter::new(
                    max_requests.saturating_mul(IP_CEILING_FACTOR),
                    window_secs,
                ),
            }
        }

        fn check_at(&self, ip: &str, credential: Option<&str>, now: u64) -> bool {
            let key = match credential {
                Some(c) => format!("{ip}|{:016x}", hash_str(c)),
                None => ip.to_string(),
            };
            let a = self.per_client.check_at(&key, now);
            let b = self.per_ip.check_at(ip, now);
            a && b
        }

        fn check(&self, ip: &str, credential: Option<&str>) -> bool {
            self.check_at(ip, credential, now_secs())
        }
    }

    fn hash_str(s: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        h.finish()
    }

    /// Client address of a request: the peer, or the right-most untrusted `X-Forwarded-For`
    /// entry when the peer is a configured trusted proxy (`VEYRON_TRUSTED_PROXIES`).
    pub(crate) fn request_client_ip(
        trusted: &crate::api::client_ip::TrustedProxies,
        peer: Option<std::net::IpAddr>,
        headers: &HeaderMap,
    ) -> String {
        let Some(peer) = peer else {
            return "unknown".to_string();
        };
        let xff: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        trusted.client_ip(peer, &xff).to_string()
    }

    /// Client IP and presented credential (X-API-Key or Bearer token) of a request.
    fn rate_limit_identity(
        trusted: &crate::api::client_ip::TrustedProxies,
        request: &axum::extract::Request,
    ) -> (String, Option<String>) {
        let peer = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|c| c.0.ip());
        let h = request.headers();
        let ip = request_client_ip(trusted, peer, h);
        let cred = h
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .or_else(|| {
                h.get(axum::http::header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer "))
            })
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        (ip, cred)
    }

    /// Login brute-force guard: a per-client-IP budget plus a tighter budget per
    /// (IP, username), so one client flooding cannot lock out other clients.
    struct LoginRateLimiter {
        per_ip: KeyedRateLimiter,
        per_ip_user: KeyedRateLimiter,
    }

    impl LoginRateLimiter {
        fn new() -> Self {
            Self {
                per_ip: KeyedRateLimiter::new(30, 300),
                per_ip_user: KeyedRateLimiter::new(10, 300),
            }
        }

        fn check(&self, ip: &str, username: &str) -> bool {
            let user = username.trim().to_lowercase();
            // Evaluate both so every attempt is counted against both budgets.
            let a = self.per_ip.check(ip);
            let b = self.per_ip_user.check(&format!("{ip}|{user}"));
            a && b
        }
    }

    /// TLS configuration for the API server.
    #[derive(Clone, Debug)]
    pub struct TlsConfig {
        pub cert_path: String,
        pub key_path: String,
    }

    impl TlsConfig {
        /// Validate that the cert and key files exist on disk.
        pub fn validate(&self) -> anyhow::Result<()> {
            if !std::path::Path::new(&self.cert_path).exists() {
                return Err(anyhow::anyhow!(
                    "TLS certificate file not found: {}",
                    self.cert_path
                ));
            }
            if !std::path::Path::new(&self.key_path).exists() {
                return Err(anyhow::anyhow!("TLS key file not found: {}", self.key_path));
            }
            Ok(())
        }
    }

    /// API key role for RBAC enforcement.
    #[derive(Debug, Clone, PartialEq)]
    pub enum ApiRole {
        Admin,    // Full access
        Write,    // Read + mutating operations
        ReadOnly, // GET only
    }

    /// An API key with an associated role.
    #[derive(Debug, Clone)]
    pub struct ApiKeyEntry {
        pub key: String,
        pub role: ApiRole,
        pub name: String,
    }

    pub struct WebState {
        pub namespace: String,
        pub kube_client: KubeClient,
        /// Kubeconfig context name used for API calls (may differ from file default).
        pub active_kube_context: Option<String>,
        pub api_key: Option<String>,
        pub api_keys: Vec<ApiKeyEntry>,
        rate_limiter: ClientRateLimiter,
        ai_rate_limiter: ClientRateLimiter,
        login_rate_limiter: LoginRateLimiter,
        pub(crate) trusted_proxies: crate::api::client_ip::TrustedProxies,
    }

    impl WebState {
        pub async fn new(namespace: String, rate_limit_per_minute: u64) -> anyhow::Result<Self> {
            let api_key = env_var_first(&["VEYRON_API_KEY", "VEYRON_API_KEY"]);
            if api_key.is_none() {
                log::warn!(
                    "VEYRON_API_KEY (or VEYRON_API_KEY) is not set - API will reject all requests. \
                     Set VEYRON_API_KEY to enable access."
                );
            }

            // Load additional API keys with roles from VEYRON_API_KEYS
            // Format: "name1:key1:admin,name2:key2:readonly,name3:key3:write"
            let mut api_keys = Vec::new();
            if let Some(ref primary) = api_key {
                api_keys.push(ApiKeyEntry {
                    key: primary.clone(),
                    role: ApiRole::Admin,
                    name: "primary".to_string(),
                });
            }
            if let Some(keys_str) = env_var_first(&["VEYRON_API_KEYS", "VEYRON_API_KEYS"]) {
                for entry in keys_str.split(',') {
                    let parts: Vec<&str> = entry.trim().split(':').collect();
                    if parts.len() >= 2 {
                        let name = parts[0].to_string();
                        let key = parts[1].to_string();
                        let role = match parts.get(2).copied() {
                            Some("admin") => ApiRole::Admin,
                            Some("write") => ApiRole::Write,
                            Some("readonly") | Some("read") => ApiRole::ReadOnly,
                            _ => ApiRole::ReadOnly,
                        };
                        api_keys.push(ApiKeyEntry { key, role, name });
                    }
                }
            }
            for (name, key, role) in crate::ai::exec::internal_keys() {
                api_keys.push(ApiKeyEntry { key, role, name });
            }

            let mut active_kube_context = None;
            let bootstrap = KubeClient::new().await?;
            if let Some(ctx) =
                crate::api::handlers::clusters::load_persisted_kube_context(&bootstrap, &namespace)
                    .await
            {
                crate::kube::set_active_kube_context(Some(ctx.clone()));
                active_kube_context = Some(ctx);
            }
            // A saved cluster that can no longer be resolved (its kubeconfig was unmounted, or the
            // context was removed) must not stop the API from starting: fall back to the home cluster.
            let kube_client = match KubeClient::new().await {
                Ok(c) => c,
                Err(e) if active_kube_context.is_some() => {
                    log::warn!(
                        "saved cluster {:?} cannot be used ({e}); starting on the home cluster",
                        active_kube_context.as_deref().unwrap_or_default()
                    );
                    crate::kube::set_active_kube_context(None);
                    active_kube_context = None;
                    KubeClient::new().await?
                }
                Err(e) => return Err(e),
            };
            Ok(Self {
                namespace,
                kube_client,
                active_kube_context,
                api_key,
                api_keys,
                rate_limiter: ClientRateLimiter::new(rate_limit_per_minute, 60),
                ai_rate_limiter: ClientRateLimiter::new(copilot::ai_rate_limit_per_min(), 60),
                // Brute-force guard on the public, unauthenticated login endpoint.
                login_rate_limiter: LoginRateLimiter::new(),
                trusted_proxies: crate::api::client_ip::TrustedProxies::from_env(),
            })
        }

        /// A state backed by an unreachable API server, for tests that only build routers.
        #[cfg(test)]
        pub(crate) fn for_router_test() -> Self {
            let cfg = kube::Config::new("http://127.0.0.1:1".parse().expect("static uri"));
            crate::install_crypto_provider();
            let client = kube::Client::try_from(cfg).expect("offline kube client");
            Self {
                namespace: "default".into(),
                kube_client: KubeClient::from_client(client),
                active_kube_context: None,
                api_key: None,
                api_keys: Vec::new(),
                rate_limiter: ClientRateLimiter::new(60, 60),
                ai_rate_limiter: ClientRateLimiter::new(60, 60),
                login_rate_limiter: LoginRateLimiter::new(),
                trusted_proxies: Default::default(),
            }
        }

        /// Switch kube API client to another kubeconfig context (multi-cluster file).
        pub async fn apply_kube_context(&mut self, context: Option<String>) -> anyhow::Result<()> {
            crate::kube::set_active_kube_context(context.clone());
            self.kube_client = KubeClient::new().await?;
            self.active_kube_context = context;
            Ok(())
        }

        pub fn client(&self) -> &KubeClient {
            &self.kube_client
        }

        pub fn api_key_name(&self, key: &str) -> Option<String> {
            self.api_keys
                .iter()
                .find(|e| constant_time_eq(key.as_bytes(), e.key.as_bytes()))
                .map(|e| e.name.clone())
        }

        /// Authenticate an API key and return its role.
        pub fn authenticate(&self, key: &str) -> Option<&ApiRole> {
            self.api_keys.iter().find_map(|entry| {
                if constant_time_eq(key.as_bytes(), entry.key.as_bytes()) {
                    Some(&entry.role)
                } else {
                    None
                }
            })
        }

        /// Authenticate a JWT Bearer token with HMAC-SHA256 signature verification.
        ///
        /// **Required:** Set VEYRON_JWT_SECRET (shared secret for HMAC-SHA256 signature).
        /// **Required:** Set VEYRON_JWT_ISSUER (expected issuer claim).
        /// **Optional:** Set VEYRON_JWT_ROLE_CLAIM (claim containing role, default: "role").
        /// JWT roles: "admin", "write", "readonly" (default: "readonly").
        ///
        /// The token signature is verified using HMAC-SHA256 before claims are trusted.
        pub fn authenticate_jwt(&self, token: &str) -> Option<ApiRole> {
            self.verify_jwt(token).map(|(role, _)| role)
        }

        /// [`Self::authenticate_jwt`] plus revocation for login-minted session
        /// tokens: such a token (claim `vsess`) stops working once its user is
        /// deleted or their password is reset. Tokens from other issuers of the
        /// shared secret (no `vsess`) are unaffected.
        pub async fn authenticate_jwt_checked(&self, token: &str) -> Option<ApiRole> {
            let (role, claims) = self.verify_jwt(token)?;
            // A session recorded at sign-in is rejected the moment it is revoked or expires.
            if let Some(sid) = claims.get("sid").and_then(|v| v.as_str()) {
                let live = match crate::api::sessions::cached_verdict(sid) {
                    Some(v) => v,
                    None => {
                        let home = self.kube_client.home_or_self().await.client();
                        crate::api::sessions::session_is_valid(&home, &self.namespace, sid).await
                    }
                };
                if !live {
                    return None;
                }
            }
            if claims.get("vsess").and_then(|v| v.as_bool()) == Some(true) {
                let sub = claims.get("sub").and_then(|v| v.as_str())?;
                let tv = claims.get("tv").and_then(|v| v.as_u64()).unwrap_or(0);
                if !self
                    .kube_client
                    .session_token_valid(&self.namespace, sub, tv)
                    .await
                {
                    return None;
                }
            }
            Some(role)
        }

        fn verify_jwt(&self, token: &str) -> Option<(ApiRole, serde_json::Value)> {
            let secret = crate::kube::session_key::signing_secret()?;
            let expected_issuer = std::env::var("VEYRON_JWT_ISSUER").ok()?;
            if secret.is_empty() || expected_issuer.is_empty() {
                return None;
            }

            let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::HS256);
            validation.set_issuer(&[expected_issuer.as_str()]);
            validation.validate_exp = true;

            let token_data = jsonwebtoken::decode::<serde_json::Value>(
                token,
                &jsonwebtoken::DecodingKey::from_secret(secret.as_bytes()),
                &validation,
            )
            .map_err(|e| {
                log::debug!("JWT validation failed: {e}");
                e
            })
            .ok()?;

            let role_claim =
                std::env::var("VEYRON_JWT_ROLE_CLAIM").unwrap_or_else(|_| "role".to_string());
            let role_str = token_data
                .claims
                .get(&role_claim)
                .and_then(|v| v.as_str())
                .unwrap_or("readonly");

            let role = match role_str {
                "admin" => ApiRole::Admin,
                "write" => ApiRole::Write,
                _ => ApiRole::ReadOnly,
            };

            Some((role, token_data.claims))
        }

        /// Whether another login attempt from `client` (the peer IP) for
        /// `username` is allowed: 30 per 5 min per IP and 10 per 5 min per
        /// (IP, username). One client's flood does not affect other clients.
        pub fn check_login_rate_limit(&self, client: &str, username: &str) -> bool {
            self.login_rate_limiter.check(client, username)
        }

        /// Mint a signed session token for a successfully authenticated username+
        /// password login. Reuses the same `VEYRON_JWT_SECRET`/`VEYRON_JWT_ISSUER`
        /// that `authenticate_jwt` already validates against, so the returned
        /// token is accepted by every existing auth path with no other changes.
        pub fn issue_jwt(
            &self,
            username: &str,
            role: &str,
            ttl_secs: i64,
            token_version: u64,
        ) -> Result<String, String> {
            self.issue_jwt_with(username, role, ttl_secs, token_version, None, true)
        }

        /// [`Self::issue_jwt`] with a recorded session id (`sid`, see `api::sessions`) and a flag
        /// saying whether the subject is a local console account (`vsess`). SSO sessions are not.
        pub fn issue_jwt_with(
            &self,
            username: &str,
            role: &str,
            ttl_secs: i64,
            token_version: u64,
            sid: Option<&str>,
            local_account: bool,
        ) -> Result<String, String> {
            let secret = crate::kube::session_key::signing_secret()
                .ok_or_else(|| "VEYRON_JWT_SECRET is not configured".to_string())?;
            let issuer = std::env::var("VEYRON_JWT_ISSUER")
                .map_err(|_| "VEYRON_JWT_ISSUER is not configured".to_string())?;
            if secret.is_empty() || issuer.is_empty() {
                return Err("VEYRON_JWT_SECRET/VEYRON_JWT_ISSUER must not be empty".to_string());
            }
            let role_claim =
                std::env::var("VEYRON_JWT_ROLE_CLAIM").unwrap_or_else(|_| "role".to_string());
            let now = chrono::Utc::now().timestamp();
            let mut claims = serde_json::Map::new();
            claims.insert(
                "sub".to_string(),
                serde_json::Value::String(username.to_string()),
            );
            claims.insert("iss".to_string(), serde_json::Value::String(issuer));
            // Marks a login-minted session so it can be revoked (user deleted /
            // password reset): see `authenticate_jwt_checked`.
            claims.insert("vsess".to_string(), serde_json::Value::Bool(local_account));
            if let Some(sid) = sid {
                claims.insert(
                    "sid".to_string(),
                    serde_json::Value::String(sid.to_string()),
                );
            }
            claims.insert("tv".to_string(), serde_json::Value::from(token_version));
            claims.insert("iat".to_string(), serde_json::Value::from(now));
            claims.insert("exp".to_string(), serde_json::Value::from(now + ttl_secs));
            claims.insert(role_claim, serde_json::Value::String(role.to_string()));

            jsonwebtoken::encode(
                &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
                &serde_json::Value::Object(claims),
                &jsonwebtoken::EncodingKey::from_secret(secret.as_bytes()),
            )
            .map_err(|e| format!("failed to sign session token: {e}"))
        }
    }

    /// URL percent-decode (e.g., %40 → @, %20 → space).
    fn percent_decode(input: &str) -> String {
        let mut result = String::with_capacity(input.len());
        let mut chars = input.chars();
        while let Some(c) = chars.next() {
            if c == '%' {
                let hex: String = chars.by_ref().take(2).collect();
                if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                    result.push(byte as char);
                } else {
                    result.push('%');
                    result.push_str(&hex);
                }
            } else if c == '+' {
                result.push(' ');
            } else {
                result.push(c);
            }
        }
        result
    }

    pub type SharedState = Arc<RwLock<WebState>>;

    // ── Kubernetes name validation (RFC 1123 DNS label) ──────────

    /// Validate that a string is a valid Kubernetes name (RFC 1123 DNS label).
    /// Must be at most 63 characters, consist of lowercase alphanumeric characters
    /// or '-', and must start and end with an alphanumeric character.
    fn is_valid_k8s_name(s: &str) -> bool {
        if s.is_empty() || s.len() > 63 {
            return false;
        }
        let bytes = s.as_bytes();
        // Must start and end with alphanumeric
        if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
            return false;
        }
        if !bytes[bytes.len() - 1].is_ascii_lowercase() && !bytes[bytes.len() - 1].is_ascii_digit()
        {
            return false;
        }
        // All characters must be lowercase alphanumeric or '-'
        s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }

    /// Return a 400 error if a path parameter is not a valid Kubernetes name.
    fn validate_k8s_params(
        params: &[(&str, &str)],
    ) -> Option<(StatusCode, Json<serde_json::Value>)> {
        for (label, value) in params {
            if !is_valid_k8s_name(value) {
                return Some(err_json(
                    400,
                    "INVALID_PARAMETER",
                    &format!("'{}' is not a valid Kubernetes name", label),
                ));
            }
        }
        None
    }

    // ── Auth middleware ──────────────────────────────────────────

    /// Constant-time byte comparison to prevent timing attacks.
    fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let mut result = 0u8;
        for (x, y) in a.iter().zip(b.iter()) {
            result |= x ^ y;
        }
        result == 0
    }

    /// Largest JSON body looked into for the audit trail; uploads and bigger bodies pass through.
    const AUDIT_BODY_PEEK: usize = 64 * 1024;

    fn is_small_json(headers: &HeaderMap) -> bool {
        let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
        text(axum::http::header::CONTENT_TYPE).is_some_and(|t| t.starts_with("application/json"))
            && text(axum::http::header::CONTENT_LENGTH)
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|n| n <= AUDIT_BODY_PEEK)
    }

    /// Read the names a mutating request is about, handing the request on unchanged.
    async fn audit_request_subject(
        request: axum::extract::Request,
    ) -> (
        axum::extract::Request,
        Option<crate::soc::collect::AuditSubject>,
    ) {
        if request.method().is_safe() {
            return (request, None);
        }
        let path = request.uri().path().to_string();
        let query = request.uri().query().unwrap_or_default().to_string();
        let peek = is_small_json(request.headers());
        if !peek {
            let subject = crate::soc::collect::subject_from_request(&path, &query, b"");
            return (request, subject);
        }
        let (parts, body) = request.into_parts();
        // The length was declared and is small; a body that breaks off fails in the handler too.
        let bytes = axum::body::to_bytes(body, AUDIT_BODY_PEEK)
            .await
            .unwrap_or_default();
        let subject = crate::soc::collect::subject_from_request(&path, &query, &bytes);
        (
            axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes)),
            subject,
        )
    }

    /// Error bodies are small; anything larger is not one and is left alone.
    const MAX_REASON_BODY: usize = 64 * 1024;

    /// Why a request failed, in the words the caller was given. The body is handed on unchanged.
    pub(in crate::api) async fn failure_reason(
        response: axum::response::Response,
    ) -> (axum::response::Response, String) {
        use axum::body::HttpBody;
        let status = response.status();
        let fallback = if status == StatusCode::REQUEST_TIMEOUT {
            "the request timed out; Veyron carries on with the operation and logs how it ends"
                .to_string()
        } else {
            status.to_string()
        };
        if response
            .body()
            .size_hint()
            .upper()
            .is_none_or(|n| n > MAX_REASON_BODY as u64)
        {
            return (response, fallback);
        }
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, MAX_REASON_BODY)
            .await
            .unwrap_or_default();
        let reason = reason_text(&bytes).unwrap_or(fallback);
        (
            axum::response::Response::from_parts(parts, axum::body::Body::from(bytes)),
            reason,
        )
    }

    fn reason_text(body: &[u8]) -> Option<String> {
        let text = match serde_json::from_slice::<serde_json::Value>(body) {
            Ok(v) => ["/error/message", "/message", "/error"]
                .iter()
                .find_map(|p| v.pointer(p).and_then(|s| s.as_str()).map(str::to_string))?,
            Err(_) => String::from_utf8_lossy(body).into_owned(),
        };
        let text = text.trim();
        (!text.is_empty()).then(|| text.chars().take(300).collect())
    }

    /// The longest a mutating request's work may run once nobody is waiting for it.
    const MAX_DETACHED_WORK: std::time::Duration = std::time::Duration::from_secs(900);

    /// Runs every mutating request in a task of its own. The request timeout, or a client that
    /// disconnects, then ends only the waiting: a handler that writes several objects is never
    /// cut off between them (a machine left off, a temporary network opening with no timer, a
    /// thaw never sent).
    pub(in crate::api) async fn finish_mutations(
        request: axum::extract::Request,
        next: middleware::Next,
    ) -> axum::response::Response {
        if request.method().is_safe() {
            return next.run(request).await;
        }
        let what = format!("{} {}", request.method(), request.uri().path());
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let response = match tokio::time::timeout(MAX_DETACHED_WORK, next.run(request)).await {
                Ok(response) => response,
                Err(_) => {
                    log::error!("{what}: gave up after {}s", MAX_DETACHED_WORK.as_secs());
                    StatusCode::GATEWAY_TIMEOUT.into_response()
                }
            };
            if let Err(unheard) = tx.send(response) {
                let status = unheard.status();
                if status.is_success() {
                    log::info!("{what}: finished after the request had ended ({status})");
                } else {
                    let (_, reason) = failure_reason(unheard).await;
                    log::error!("{what}: failed after the request had ended ({status}): {reason}");
                }
            }
        });
        rx.await
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }

    /// Record mutating API calls into the SOC event buffer (after auth succeeds).
    async fn soc_audit_middleware(
        State(state): State<SharedState>,
        request: axum::extract::Request,
        next: middleware::Next,
    ) -> impl IntoResponse {
        let method = request.method().to_string();
        let path = request.uri().path().to_string();
        let actor = request
            .extensions()
            .get::<AuthContext>()
            .map(|c| c.subject.clone())
            .unwrap_or_else(|| "api".to_string());
        let client_ip = {
            let peer = request
                .extensions()
                .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
                .map(|c| c.0.ip());
            let s = state.read().await;
            request_client_ip(&s.trusted_proxies, peer, request.headers())
        };
        let (request, from_request) = audit_request_subject(request).await;
        let response = next.run(request).await;
        // What the handler says about its own work wins over what the request said.
        let mut subject = response
            .extensions()
            .get::<crate::soc::collect::AuditSubject>()
            .cloned()
            .or(from_request);
        let outcome = if response.status().is_success() {
            "success"
        } else {
            "failure"
        };
        let mutating = !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS");
        let response = if mutating && !response.status().is_success() {
            let (response, reason) = failure_reason(response).await;
            log::warn!(
                "{method} {path} by {actor} failed ({}): {reason}",
                response.status().as_u16()
            );
            subject.get_or_insert_with(Default::default).reason = reason;
            response
        } else {
            response
        };
        let state_c = state.clone();
        let method_c = method.clone();
        let path_c = path.clone();
        let outcome_c = outcome.to_string();
        tokio::spawn(async move {
            crate::api::handlers::soc::record_api_audit(
                &state_c, &actor, &method_c, &path_c, &outcome_c, subject, &client_ip,
            )
            .await;
        });
        response
    }

    /// Resolve the RBAC role for an authenticated credential.
    async fn resolve_api_role(
        state: &SharedState,
        key: &str,
        is_primary: bool,
        namespace: Option<&str>,
    ) -> Option<ApiRole> {
        if is_primary {
            let s = state.read().await;
            if let Some(role) = s.authenticate(key) {
                return Some(role.clone());
            }
            return Some(ApiRole::Admin);
        }

        let s = state.read().await;
        if let Some(role) = s.authenticate(key) {
            return Some(role.clone());
        }
        if let Some(role) = s.authenticate_jwt_checked(key).await {
            return Some(role);
        }
        drop(s);

        if crate::api::oidc::oidc_configured() {
            return crate::api::oidc::oidc_role_from_bearer_for(key, namespace)
                .await
                .map(|rstr| match rstr.as_str() {
                    "admin" => ApiRole::Admin,
                    "write" => ApiRole::Write,
                    _ => ApiRole::ReadOnly,
                });
        }
        if crate::api::integrations::env_var("VEYRON_OIDC_USERINFO_URL").is_some() {
            return match crate::api::integrations::oidc_userinfo_role(key).await {
                Ok(Some(rstr)) => Some(match rstr.as_str() {
                    "admin" => ApiRole::Admin,
                    "write" => ApiRole::Write,
                    _ => ApiRole::ReadOnly,
                }),
                _ => None,
            };
        }
        None
    }

    /// Authenticate a persistent API key (`vk_...`, see `api::key_store`). Reads the key
    /// Secret through a short cache and fails closed: any error means "not authenticated".
    /// Returns the role, the audit subject and the key's namespace scopes.
    async fn resolve_store_key(
        state: &SharedState,
        token: &str,
    ) -> Result<(ApiRole, String, Vec<String>, Vec<String>), &'static str> {
        const INVALID: &str = "Invalid or missing API key";
        let pepper = crate::api::key_store::Pepper::from_env().ok_or(INVALID)?;
        let (client, namespace) = {
            let s = state.read().await;
            (s.kube_client.clone(), s.namespace.clone())
        };
        let keys = client.cached_api_keys(&namespace).await.map_err(|e| {
            log::warn!("api key store unavailable, denying stored key: {e}");
            INVALID
        })?;
        // Expired and revoked are only reported once the secret itself verified.
        let v = crate::api::key_store::verify_token(&keys, &pepper, token, chrono::Utc::now())
            .map_err(|e| match e {
                crate::api::key_store::VerifyError::Expired => {
                    "API key has expired; create a new one"
                }
                crate::api::key_store::VerifyError::Revoked => "API key has been revoked",
                _ => INVALID,
            })?;
        let role = match v.role.as_str() {
            "admin" => ApiRole::Admin,
            "write" => ApiRole::Write,
            _ => ApiRole::ReadOnly,
        };
        // Prefixed so a stored key's name can never match an env key or a tenant-scope subject.
        Ok((role, format!("key:{}", v.name), v.scopes, v.route_groups))
    }

    /// Best-effort caller identity for audit and AI proposals. The role was already
    /// verified by `resolve_api_role`; this only names who holds it.
    async fn resolve_subject(state: &SharedState, key: &str, headers: &HeaderMap) -> String {
        let s = state.read().await;
        if let Some(name) = s.api_key_name(key) {
            if name.starts_with(crate::ai::exec::INTERNAL_KEY_PREFIX) {
                let on_behalf = headers
                    .get(crate::ai::exec::ON_BEHALF_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("unknown");
                return format!("{on_behalf} (via Veyron AI)");
            }
            return name;
        }
        drop(s);
        jwt_unverified_subject(key).unwrap_or_else(|| "bearer".to_string())
    }

    fn jwt_unverified_subject(token: &str) -> Option<String> {
        use base64::Engine;
        let payload = token.split('.').nth(1)?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload.trim_end_matches('='))
            .ok()?;
        let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        ["email", "preferred_username", "sub"]
            .iter()
            .find_map(|k| claims.get(*k).and_then(|v| v.as_str()))
            .map(str::to_string)
    }

    fn authorize_request(
        role: ApiRole,
        subject: String,
        method: &axum::http::Method,
        path: &str,
    ) -> Result<AuthContext, (StatusCode, Json<serde_json::Value>)> {
        let ctx = AuthContext { role, subject };
        let required = auth_context::min_role_for_route(method, path);
        if !ctx.allows(&required) {
            let msg = if required == ApiRole::Admin {
                "Admin role required for this operation"
            } else {
                "Insufficient permissions for this operation"
            };
            let (status, json) = err_json(403, "FORBIDDEN", msg);
            return Err((status, json));
        }
        Ok(ctx)
    }

    /// API key authentication middleware.
    ///
    /// If the `VEYRON_API_KEY` env var was set at startup, every request must present
    /// that key via `X-API-Key` header or `Authorization: Bearer <key>`.
    /// If the env var was unset, all requests are rejected (deny by default).
    async fn auth_middleware(
        State(state): State<SharedState>,
        headers: HeaderMap,
        request: axum::extract::Request,
        next: middleware::Next,
    ) -> impl IntoResponse {
        // Allow health, dashboard, static assets, and dashboard-originated API calls without auth
        let path = request.uri().path();
        if dashboard_paths::is_auth_exempt_path(path)
            || dashboard_paths::is_public_status_route(request.method().as_str(), path)
        {
            return next.run(request).await.into_response();
        }

        // Dashboard API calls must include the API key like any other client.
        // The dashboard login stores the key in localStorage and sends it
        // via the X-API-Key header on every fetch call.

        // Allow CORS preflight (OPTIONS) requests without auth
        if request.method() == axum::http::Method::OPTIONS {
            return next.run(request).await.into_response();
        }

        let s = state.read().await;
        let expected_key = match &s.api_key {
            Some(k) => k.clone(),
            None => {
                let (status, json) = err_json(
                    503,
                    "AUTH_NOT_CONFIGURED",
                    "API key not configured. Set VEYRON_API_KEY (or VEYRON_API_KEY) environment variable.",
                );
                return (status, json).into_response();
            }
        };
        drop(s);

        // Check X-API-Key header, Authorization: Bearer, ?ticket= (WS consoles), or legacy ?token= (WebSocket upgrades only)
        let ws_ticket = request.uri().query().and_then(|q| {
            q.split('&')
                .find_map(|p| p.strip_prefix("ticket=").map(percent_decode))
        });
        if auth_context::is_ws_console_path(path) {
            if let Some(ticket) = ws_ticket {
                if let Some(ctx) = crate::api::ws_ticket::consume_ws_ticket(&ticket) {
                    let mut request = request;
                    request.extensions_mut().insert(ctx);
                    return next.run(request).await.into_response();
                }
                let (status, json) =
                    err_json(401, "UNAUTHORIZED", "Invalid or expired WebSocket ticket");
                return (status, json).into_response();
            }
        }

        let provided_key = headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string())
            .or_else(|| {
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer ").map(|s| s.to_string()))
            })
            .or_else(|| {
                let is_ws_upgrade = headers
                    .get(header::UPGRADE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
                if !auth_context::query_token_allowed(path, is_ws_upgrade) {
                    return None;
                }
                request.uri().query().and_then(|q| {
                    q.split('&')
                        .find_map(|p| p.strip_prefix("token=").map(percent_decode))
                })
            });

        let method = request.method().clone();

        // A SCIM token is accepted on /scim/v2 and nowhere else. It never reaches the API key,
        // session or OIDC checks below, so it cannot be mistaken for another credential.
        if let Some(k) = &provided_key
            && crate::api::scim_token::is_scim_token(k)
            && !constant_time_eq(k.as_bytes(), expected_key.as_bytes())
        {
            if !crate::api::scim_token::is_scim_path(path) {
                let (status, json) = err_json(
                    403,
                    "FORBIDDEN",
                    "A SCIM token can only be used on /scim/v2",
                );
                return (status, json).into_response();
            }
            let (kc, ns) = {
                let s = state.read().await;
                (s.kube_client.clone(), s.namespace.clone())
            };
            let home = kc.home_or_self().await.client();
            if !crate::api::scim_token::authenticate(&home, &ns, k).await {
                let (status, json) = err_json(401, "UNAUTHORIZED", "Invalid or missing API key");
                return (status, json).into_response();
            }
            return match authorize_request(ApiRole::Admin, "scim".to_string(), &method, path) {
                Ok(ctx) => {
                    let mut request = request;
                    request.extensions_mut().insert(ctx);
                    next.run(request).await.into_response()
                }
                Err(resp) => resp.into_response(),
            };
        }

        // Persistent keys: only for `vk_` tokens that no environment key claims, so env keys
        // behave exactly as before.
        let mut store_auth = None;
        if let Some(k) = &provided_key
            && crate::api::key_store::is_store_token(k)
            && !constant_time_eq(k.as_bytes(), expected_key.as_bytes())
        {
            let env_key = state.read().await.authenticate(k).is_some();
            if !env_key {
                store_auth = Some(resolve_store_key(&state, k).await);
            }
        }
        // Namespace named in the path, for namespace-scoped OIDC grants.
        let path_ns = crate::api::key_store::path_namespace(path).map(str::to_string);

        match provided_key {
            Some(_) if store_auth.is_some() => match store_auth
                .unwrap_or(Err("Invalid or missing API key"))
            {
                Ok((role, subject, scopes, route_groups)) => {
                    // A scoped key may list the VMs of one of its own namespaces. The query
                    // is rewritten to just that namespace, so nothing else can be read.
                    let list_ns = (method == axum::http::Method::GET)
                        .then(|| {
                            crate::api::key_store::scoped_vm_list_namespace(
                                &scopes,
                                path,
                                request.uri().query(),
                            )
                            .map(|ns| format!("{path}?namespace={ns}"))
                        })
                        .flatten();
                    if list_ns.is_none() && !crate::api::key_store::scopes_allow_path(&scopes, path)
                    {
                        let (status, json) = err_json(
                            403,
                            "FORBIDDEN",
                            "API key is not scoped to this namespace or route",
                        );
                        return (status, json).into_response();
                    }
                    if !crate::api::route_groups::groups_allow(&route_groups, &method, path) {
                        let (status, json) = err_json(
                            403,
                            "FORBIDDEN",
                            "API key is not allowed to use this route group",
                        );
                        return (status, json).into_response();
                    }
                    match authorize_request(role, subject, &method, path) {
                        Ok(ctx) => {
                            let mut request = request;
                            if let Some(rewritten) = list_ns {
                                let mut parts = request.uri().clone().into_parts();
                                parts.path_and_query = rewritten.parse().ok();
                                match axum::http::Uri::from_parts(parts) {
                                    Ok(uri) => *request.uri_mut() = uri,
                                    // Never let the handler see the original query.
                                    Err(_) => {
                                        let (status, json) = err_json(
                                            403,
                                            "FORBIDDEN",
                                            "API key is not scoped to this namespace or route",
                                        );
                                        return (status, json).into_response();
                                    }
                                }
                            }
                            request.extensions_mut().insert(ctx);
                            request
                                .extensions_mut()
                                .insert(crate::api::key_store::KeyScopes(scopes));
                            next.run(request).await.into_response()
                        }
                        Err(resp) => resp.into_response(),
                    }
                }
                Err(msg) => {
                    let (status, json) = err_json(401, "UNAUTHORIZED", msg);
                    (status, json).into_response()
                }
            },
            Some(key) if constant_time_eq(key.as_bytes(), expected_key.as_bytes()) => {
                let role = resolve_api_role(&state, &key, true, None)
                    .await
                    .unwrap_or(ApiRole::Admin);
                let subject = resolve_subject(&state, &key, &headers).await;
                match authorize_request(role, subject, &method, path) {
                    Ok(ctx) => {
                        let mut request = request;
                        request.extensions_mut().insert(ctx);
                        next.run(request).await.into_response()
                    }
                    Err(resp) => resp.into_response(),
                }
            }
            Some(key) => match resolve_api_role(&state, &key, false, path_ns.as_deref()).await {
                Some(role) => match authorize_request(
                    role,
                    resolve_subject(&state, &key, &headers).await,
                    &method,
                    path,
                ) {
                    Ok(ctx) => {
                        let mut request = request;
                        request.extensions_mut().insert(ctx);
                        next.run(request).await.into_response()
                    }
                    Err(resp) => resp.into_response(),
                },
                None => {
                    let (status, json) =
                        err_json(401, "UNAUTHORIZED", "Invalid or missing API key");
                    (status, json).into_response()
                }
            },
            None => {
                let (status, json) = err_json(401, "UNAUTHORIZED", "Invalid or missing API key");
                (status, json).into_response()
            }
        }
    }

    // ── Rate limiting middleware ──────────────────────────────────

    /// Middleware that enforces a per-client request rate limit.
    async fn rate_limit_middleware(
        State(state): State<SharedState>,
        request: axum::extract::Request,
        next: middleware::Next,
    ) -> impl IntoResponse {
        // Allow health, dashboard, and internal dashboard API calls without rate limiting
        let path = request.uri().path();
        if dashboard_paths::is_rate_limit_exempt_path(path, request.method().as_str()) {
            return next.run(request).await.into_response();
        }

        let s = state.read().await;
        let (ip, cred) = rate_limit_identity(&s.trusted_proxies, &request);
        if !s.rate_limiter.check(&ip, cred.as_deref()) {
            let (status, json) =
                err_json(429, "RATE_LIMITED", "Too many requests. Please slow down.");
            return (status, json).into_response();
        }

        let method = request.method().as_str();
        if dashboard_paths::is_ai_rate_limited_path(path, method)
            && copilot::ai_mode() != AiMode::Off
            && !s.ai_rate_limiter.check(&ip, cred.as_deref())
        {
            let (status, json) = err_json(
                429,
                "AI_RATE_LIMITED",
                "Too many Copilot LLM requests. Please slow down.",
            );
            return (status, json).into_response();
        }
        drop(s);
        next.run(request).await.into_response()
    }

    // ── WebSocket Metrics Streaming ──────────────────────────────

    /// Middleware that adds security headers to every response.
    async fn security_headers_middleware(
        request: axum::extract::Request,
        next: middleware::Next,
    ) -> impl IntoResponse {
        let mut response = next.run(request).await;
        let headers = response.headers_mut();
        headers.insert("x-content-type-options", "nosniff".parse().unwrap());
        headers.insert("x-frame-options", "DENY".parse().unwrap());
        headers.insert("cache-control", "no-store".parse().unwrap());
        headers.insert("x-xss-protection", "0".parse().unwrap());
        // A handler may send a stricter policy of its own (the public status page does).
        if !headers.contains_key("content-security-policy") {
            headers.insert("content-security-policy", "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; img-src 'self' data: blob:; font-src 'self' data: https://fonts.gstatic.com; connect-src 'self' https://api.github.com ws: wss:".parse().unwrap());
        }
        headers.insert("referrer-policy", "no-referrer".parse().unwrap());
        // HSTS: instruct browsers to only use HTTPS for 1 year
        headers.insert(
            "strict-transport-security",
            "max-age=31536000; includeSubDomains".parse().unwrap(),
        );
        response
    }

    // ── Request correlation id ───────────────────────────────────

    /// Header carrying the correlation id of a request.
    const REQUEST_ID_HEADER: &str = "x-request-id";

    /// A caller-supplied request id is kept only when it is 1-64 characters of `[A-Za-z0-9._-]`;
    /// anything else (empty, long, spaces, control characters) is replaced so a client cannot
    /// inject odd text into logs or reflected headers.
    fn valid_request_id(v: &str) -> bool {
        (1..=64).contains(&v.len())
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    }

    fn generate_request_id() -> String {
        format!(
            "req-{}-{:016x}",
            chrono::Utc::now().timestamp_micros(),
            rand::random::<u64>()
        )
    }

    /// Give every request a correlation id and echo it on the response. A valid inbound
    /// `X-Request-Id` (for example from an ingress or a service mesh) is propagated, otherwise one
    /// is generated. The id is also set on the request so inner layers and handlers see the same
    /// value. This is the outermost layer, so it covers 401, 429 and timeout responses too.
    async fn request_id_middleware(
        mut request: axum::extract::Request,
        next: middleware::Next,
    ) -> impl IntoResponse {
        let id = request
            .headers()
            .get(REQUEST_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .filter(|v| valid_request_id(v))
            .map(str::to_owned)
            .unwrap_or_else(generate_request_id);
        if let Ok(value) = id.parse::<axum::http::HeaderValue>() {
            request
                .headers_mut()
                .insert(REQUEST_ID_HEADER, value.clone());
            let mut response = next.run(request).await;
            response.headers_mut().insert(REQUEST_ID_HEADER, value);
            response
        } else {
            next.run(request).await
        }
    }

    // ── CORS configuration ──────────────────────────────────────

    /// Build a CORS layer. If `VEYRON_CORS_ORIGINS` is set (comma-separated
    /// list of origins), allow those origins. Otherwise default to same-origin
    /// only (no extra origins allowed).
    /// Every verb the API routes use — PUT/PATCH back rdp-expose, network/internet,
    /// run-strategy and friends, so they must pass a cross-origin preflight too.
    const CORS_METHODS: [axum::http::Method; 6] = [
        axum::http::Method::GET,
        axum::http::Method::POST,
        axum::http::Method::PUT,
        axum::http::Method::PATCH,
        axum::http::Method::DELETE,
        axum::http::Method::OPTIONS,
    ];

    fn build_cors_layer() -> CorsLayer {
        let origins = std::env::var("VEYRON_CORS_ORIGINS").ok();

        let allow_origin = match origins {
            Some(ref raw) if !raw.is_empty() => {
                let parsed: Vec<_> = raw
                    .split(',')
                    .filter_map(|s| s.trim().parse().ok())
                    .collect();
                if parsed.is_empty() {
                    AllowOrigin::default()
                } else {
                    AllowOrigin::list(parsed)
                }
            }
            _ => AllowOrigin::default(), // same-origin: no Access-Control-Allow-Origin header
        };

        CorsLayer::new()
            .allow_origin(allow_origin)
            .allow_methods(CORS_METHODS)
            .allow_headers([
                header::CONTENT_TYPE,
                header::AUTHORIZATION,
                "x-api-key".parse().unwrap(),
            ])
    }

    // ── Router ──────────────────────────────────────────────────

    pub fn build_router(state: SharedState) -> Router {
        let request_timeout_secs = std::env::var("VEYRON_HTTP_REQUEST_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(30);

        // Long-lived WebSockets must not sit behind the global HTTP request timeout (often ~30s).
        let long_lived_ws = Router::new()
            .route("/api/v1/vms/:ns/:name/vnc", get(vnc_websocket_handler))
            .route(
                "/api/v1/vms/:ns/:name/serial",
                get(serial_websocket_handler),
            )
            .route(
                "/api/v1/vms/:ns/:name/tunnel",
                get(tunnel_websocket_handler),
            )
            .route("/api/v1/ws/metrics", get(metrics_websocket_handler))
            .with_state(state.clone())
            .merge(crate::ai::api::long_lived_router(state.clone()))
            .merge(crate::mcp::server::router(state.clone()))
            .merge(crate::sandbox::router(state.clone()));
        let long_lived_ws = long_lived_ws.merge(
            crate::api::handlers::machine_images::transfer_router(state.clone()),
        );

        let timed_rest =
            Router::new()
                .route("/", get(root_handler))
                .route("/console", get(console_handler))
                .route("/console/", get(console_handler))
                .route("/console/assets/*file", get(console_asset_handler))
                .route("/dashboard", get(console_redirect_handler))
                .route("/dashboard/", get(console_redirect_handler))
                // VM endpoints
                .route("/api/v1/vms", get(list_vms_handler))
                .route("/api/v1/vms", post(create_vm_handler))
                // Batch must be before parameterized :ns/:name routes to avoid ambiguity
                .route("/api/v1/vms/batch", post(batch_vm_handler))
                .route("/api/v1/vms/:ns/:name", get(get_vm_handler))
                .route("/api/v1/vms/:ns/:name", delete(delete_vm_handler))
                // Templates
                .route("/api/v1/templates", get(list_templates_handler))
                .route("/api/v1/vms/:ns/:name/start", post(start_vm_handler))
                .route("/api/v1/vms/:ns/:name/stop", post(stop_vm_handler))
                .route("/api/v1/vms/:ns/:name/restart", post(restart_vm_handler))
                .route("/api/v1/vms/:ns/:name/clone", post(clone_vm_handler))
                .route("/api/v1/vms/:ns/:name/pause", post(pause_vm_handler))
                .route("/api/v1/vms/:ns/:name/unpause", post(unpause_vm_handler))
                .route("/api/v1/vms/:ns/:name/migrate", post(migrate_vm_handler))
                .route(
                    "/api/v1/vms/:ns/:name/migrations",
                    get(list_vm_migrations_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/migrations/:migname",
                    delete(delete_vm_migration_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/volumes/status",
                    get(vm_volume_status_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/volumes/hotplug",
                    post(vm_hotplug_volume_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/volumes/hotremove",
                    post(vm_hotremove_volume_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/console/serial",
                    get(vm_serial_console_hint_handler),
                )
                .route("/api/v1/vms/:ns/:name/expose", get(get_vm_expose_handler))
                .route("/api/v1/vms/:ns/:name/expose", put(put_vm_expose_handler))
                .route(
                    "/api/v1/vms/:ns/:name/expose",
                    delete(delete_vm_expose_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/network/internet",
                    get(vm_internet_get_handler)
                        .put(vm_internet_put_handler)
                        .delete(vm_internet_delete_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/rdp-expose",
                    get(get_vm_rdp_expose_handler)
                        .put(put_vm_rdp_expose_handler)
                        .delete(delete_vm_rdp_expose_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/guest-agent/enable-rdp",
                    post(guest_agent_enable_rdp_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/guest-agent/disable-rdp",
                    post(guest_agent_disable_rdp_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/guest-agent/reboot",
                    post(guest_agent_reboot_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/guest-filesystem",
                    get(guest_filesystem_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/guest/status",
                    get(guest_runtime_status_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name/network",
                    get(vm_network_summary_handler),
                )
                .route("/api/v1/vms/:ns/:name/guest/exec", post(guest_exec_handler))
                // Fetched by guest cloud-init (see `templates::guestkit_binary_urls`).
                .route(
                    "/api/v1/platform/guestkit/binary",
                    get(guestkit_binary_handler),
                )
                .route(
                    "/api/v1/vms/:ns/:name",
                    axum::routing::put(update_vm_handler),
                )
                .route("/api/v1/vms/:ns/:name/security", get(vm_security_handler))
                .route("/api/v1/vms/:ns/:name/events", get(vm_events_handler))
                // Snapshots
                // POST is registered here too: the nested handlers router's `POST /snapshots`
                // is shadowed by this static node (same matchit issue as export below), so
                // without it the documented create route answered 405.
                .route(
                    "/api/v1/snapshots",
                    get(list_snapshots_handler)
                        .post(crate::api::handlers::snapshots::create_snapshot),
                )
                // Registered directly here (not via the nested handlers router) because the
                // static `/api/v1/snapshots` node above shadows nested `/snapshots/*` param
                // routes under matchit — see export_snapshots in handlers::snapshots.
                .route(
                    "/api/v1/snapshots/export",
                    get(crate::api::handlers::snapshots::export_snapshots),
                )
                .route("/api/v1/snapshots/:ns/:vm", get(list_vm_snapshots_handler))
                .route(
                    "/api/v1/snapshots/:ns/:name/delete",
                    post(delete_snapshot_handler),
                )
                // Snapshots - create & restore
                .route(
                    "/api/v1/snapshots/:ns/:vm/create",
                    post(create_snapshot_handler),
                )
                .route(
                    "/api/v1/snapshots/:ns/:name/restore",
                    post(restore_snapshot_handler),
                )
                .route(
                    "/api/v1/snapshot-schedules",
                    get(list_snapshot_schedules_handler),
                )
                .route(
                    "/api/v1/snapshot-schedules",
                    post(create_snapshot_schedule_handler),
                )
                .route(
                    "/api/v1/snapshot-schedules/:ns/:cm_name",
                    delete(delete_snapshot_schedule_handler).put(update_snapshot_schedule_handler),
                )
                .route(
                    "/api/v1/snapshot-schedules/:ns/:cm_name/run",
                    post(run_snapshot_schedule_handler),
                )
                // Events
                .route("/api/v1/events", get(list_events_handler))
                .route("/api/v1/events/recent", get(recent_events_handler))
                // Cluster resources
                .route("/api/v1/nodes", get(list_nodes_handler))
                .route(
                    "/api/v1/nodes/:name",
                    get(crate::api::handlers::nodes::get_node),
                )
                .route(
                    "/api/v1/nodes/:name/cordon",
                    post(crate::api::handlers::nodes::cordon_node),
                )
                .route(
                    "/api/v1/nodes/:name/uncordon",
                    post(crate::api::handlers::nodes::uncordon_node),
                )
                .route("/api/v1/pods", get(list_pods_handler))
                .route("/api/v1/pods/summary", get(pods_summary_handler))
                .route("/api/v1/pods/:name/logs", get(get_pod_logs_handler))
                .route(
                    "/api/v1/pods/:ns/:name",
                    delete(crate::api::handlers::pods::delete_pod),
                )
                .route(
                    "/api/v1/nodes/:name/reboot",
                    post(crate::api::handlers::nodes::reboot_node),
                )
                .route("/api/v1/profiles", get(list_profiles_handler))
                .route("/api/v1/namespaces", get(list_namespaces_handler))
                .route("/api/v1/activity", get(activity_feed_handler))
                // Storage
                .route("/api/v1/storage/pvcs", get(list_pvcs_handler))
                .route("/api/v1/storage/classes", get(list_storage_classes_handler))
                // OpenAPI
                .route("/api/openapi.json", get(openapi_handler))
                // Dashboard overview
                .route(
                    "/api/v1/dashboard/overview",
                    get(dashboard_overview_handler),
                )
                // Health + public OIDC discovery
                .route("/api/v1/health", get(health_handler))
                // K8s-style readiness/liveness with component checks (dashboard
                // Nodes → Platform Readiness card). The handlers::health router that
                // defines these was never merged, so mount them here explicitly.
                .route(
                    "/api/v1/health/ready",
                    get(crate::api::handlers::health::readiness_check),
                )
                .route(
                    "/api/v1/health/live",
                    get(crate::api::handlers::health::liveness_check),
                )
                .route("/api/v1/ws/ticket", post(ws_ticket_handler))
                .route(
                    "/api/v1/auth/oidc/config",
                    get(|| async { axum::Json(crate::api::oidc::oidc_public_config()) }),
                )
                .route(
                    "/api/v1/auth/oidc/token",
                    post(
                        |axum::Json(body): axum::Json<
                            crate::api::oidc::OidcTokenExchangeRequest,
                        >| async move {
                            match crate::api::oidc::exchange_oidc_authorization_code(body).await {
                                Ok(json) => axum::Json(json).into_response(),
                                Err(e) => (axum::http::StatusCode::BAD_REQUEST, e).into_response(),
                            }
                        },
                    ),
                )
                .with_state(state.clone())
                // Handler modules register paths like `/ingress`, `/monitoring/status`; nest under `/api/v1`
                // so the dashboard (`/api/v1/...`) and OpenAPI stay aligned.
                .merge(
                    Router::new().nest("/api/v1", crate::api::handlers::all_routes(state.clone())),
                )
                // SCIM 2.0 for identity providers; reachable with the SCIM token or an Admin credential.
                .merge(Router::new().nest(
                    "/scim/v2",
                    crate::api::handlers::scim::router(state.clone()),
                ))
                // The status page: two exact unauthenticated GET routes (see dashboard_paths).
                .merge(crate::api::handlers::sla::public_router(state.clone()))
                // Veyron product alias — same handlers as /api/v1/* (VEYRON_* env still supported).
                .merge(Router::new().nest(
                    "/api/v1/veyron",
                    crate::api::handlers::all_routes(state.clone()),
                ))
                // Inside the timeout, so that what it drops is only the wait.
                .layer(middleware::from_fn(finish_mutations))
                .layer(TimeoutLayer::with_status_code(
                    StatusCode::REQUEST_TIMEOUT,
                    std::time::Duration::from_secs(request_timeout_secs),
                ));

        Router::new()
            .merge(long_lived_ws)
            .merge(timed_rest)
            // Every name in a path or `?namespace=` is checked before a handler sees it.
            .route_layer(middleware::from_fn(crate::api::path_names::validate))
            // Innermost, so a refusal is audited like any other failed call.
            .layer(middleware::from_fn_with_state(
                state.clone(),
                crate::api::handlers::window_guard::guard,
            ))
            // Layers applied in reverse order (outermost = last .layer() call)
            .layer(middleware::from_fn(security_headers_middleware))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                rate_limit_middleware,
            ))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                soc_audit_middleware,
            ))
            .layer(middleware::from_fn(crate::api::tenant_scope::middleware))
            .layer(middleware::from_fn_with_state(state, auth_middleware))
            .layer(build_cors_layer())
            .layer(DefaultBodyLimit::max(10 * 1024 * 1024)) // 10 MiB
            .layer(middleware::from_fn(request_id_middleware))
    }

    pub async fn start_server(
        host: &str,
        port: u16,
        namespace: String,
        tls_config: Option<TlsConfig>,
        rate_limit_per_minute: u64,
    ) -> anyhow::Result<()> {
        // Validate TLS config early if provided
        if let Some(ref tls) = tls_config {
            tls.validate()?;
        }

        // Snapshot schedule worker: only one replica should run ticks (Kubernetes Lease).
        let scheduler_lease_ns = std::env::var("VEYRON_SCHEDULER_LEASE_NAMESPACE")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| namespace.clone());
        let disable_scheduler_lease = std::env::var("VEYRON_SCHEDULER_LEASE_DISABLED")
            .ok()
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let scheduler_holder = crate::snapshots::scheduler_lease::scheduler_holder_identity();

        // Initialize kube client at startup instead of lazily per-request
        let state = Arc::new(RwLock::new(
            WebState::new(namespace.clone(), rate_limit_per_minute).await?,
        ));
        {
            let kube = { state.read().await.kube_client.clone() };
            crate::api::vm_backend::resolve(&kube.client()).await;
            // Sessions and accounts live on the home cluster, not the one being shown.
            let home = kube.home_or_self().await;
            crate::kube::session_key::init(&home, &namespace).await;
            crate::kube::user_store::bootstrap_dashboard_admin(&home, &namespace).await;
            // Restarts and resizes a previous veyron-api did not finish.
            crate::api::power::set_audit_namespace(&namespace);
            tokio::spawn(async move {
                crate::api::power::resume_interrupted(&kube, std::time::Duration::ZERO).await;
            });
        }
        {
            let ns = namespace.clone();
            let k8s = {
                let s = state.read().await;
                s.kube_client.client()
            };
            crate::soc::export::spawn_export_loop(ns, k8s, 30);
        }
        {
            let (kube, ns) = {
                let s = state.read().await;
                (s.kube_client.clone(), s.namespace.clone())
            };
            crate::notifications::worker::spawn(kube.clone(), ns.clone());
            crate::notifications::digest::spawn(kube.clone(), ns.clone());
            crate::api::handlers::balancer::spawn(kube.clone(), ns.clone());
            crate::api::handlers::dr_watch::spawn(kube.clone(), ns.clone());
            crate::autoscaler::worker::spawn(kube.clone(), ns.clone());
            crate::migration::fleet_kube::spawn(kube.clone(), ns.clone());
            crate::timeline::worker::spawn(kube.clone(), ns.clone());
            crate::api::handlers::node_fencing_kube::spawn(kube.clone(), ns.clone());
            crate::api::handlers::change_requests::spawn(kube.clone(), ns.clone());
            crate::api::handlers::discovery::spawn_boot_check(kube.clone(), ns.clone());
            crate::api::handlers::guided_restore::spawn(kube, ns);
        }
        let schedule_state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            interval.tick().await;
            {
                let s = schedule_state.read().await;
                crate::ai::models::refresh_override(&s.kube_client.client(), &s.namespace).await;
            }
            let mut ai_ticks: u64 = 0;
            loop {
                interval.tick().await;
                let (client, api_ns) = {
                    let s = schedule_state.read().await;
                    (s.kube_client.client(), s.namespace.clone())
                };
                crate::ai::models::refresh_override(&client, &api_ns).await;
                if !disable_scheduler_lease {
                    match crate::snapshots::scheduler_lease::acquire_snapshot_scheduler_leader(
                        client.clone(),
                        &scheduler_lease_ns,
                        &scheduler_holder,
                    )
                    .await
                    {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(e) => {
                            log::warn!(
                                "snapshot scheduler lease (namespace={}): {}",
                                scheduler_lease_ns,
                                e
                            );
                            continue;
                        }
                    }
                }
                if let Err(e) =
                    crate::snapshots::vm_snapshot_schedule::snapshot_schedule_tick(client).await
                {
                    log::warn!("snapshot schedule tick: {}", e);
                }
                // A restart whose process went away (a killed CLI, another replica).
                {
                    let kube = { schedule_state.read().await.kube_client.clone() };
                    crate::api::power::resume_interrupted(&kube, crate::api::power::ORPHANED_AFTER)
                        .await;
                }
                // Self-healing reconciler (leader-only, gated by its policy CM).
                let kube_for_heal = { schedule_state.read().await.kube_client.clone() };
                if let Err(e) =
                    crate::api::handlers::self_healing::self_healing_tick(kube_for_heal).await
                {
                    log::warn!("self-healing tick: {}", e);
                }
                // Closed-loop remediation (leader-only; OFF until an Admin enables it).
                {
                    let (kube_for_remediation, api_ns) = {
                        let s = schedule_state.read().await;
                        (s.kube_client.clone(), s.namespace.clone())
                    };
                    crate::api::handlers::remediation_kube::leader_tick(
                        kube_for_remediation,
                        api_ns,
                    )
                    .await;
                }
                // Scheduled start and stop of machines.
                {
                    let (kube_for_power, api_ns) = {
                        let s = schedule_state.read().await;
                        (s.kube_client.clone(), s.namespace.clone())
                    };
                    if let Err(e) = crate::api::handlers::power_schedules::power_schedule_tick(
                        kube_for_power,
                        api_ns,
                    )
                    .await
                    {
                        log::warn!("power schedule tick: {}", e);
                    }
                }
                // Keep annotated machines inside their off-hours window (off unless VEYRON_OFFHOURS_ENABLED=1).
                {
                    let (kube_for_offhours, api_ns) = {
                        let s = schedule_state.read().await;
                        (s.kube_client.clone(), s.namespace.clone())
                    };
                    if let Err(e) = crate::api::handlers::machine_offhours::offhours_tick(
                        kube_for_offhours,
                        api_ns,
                    )
                    .await
                    {
                        log::warn!("off-hours tick: {}", e);
                    }
                }
                // Stop (or, if allowed, delete) machines whose lease has ended.
                {
                    let (kube_for_lease, api_ns) = {
                        let s = schedule_state.read().await;
                        (s.kube_client.clone(), s.namespace.clone())
                    };
                    if let Err(e) =
                        crate::api::handlers::machine_leases::reaper_tick(kube_for_lease, api_ns)
                            .await
                    {
                        log::warn!("lease reaper tick: {}", e);
                    }
                }
                // Remove (or, unless deleting is allowed, stop) apps whose "keep for" time is up.
                {
                    let (kube_for_apps, api_ns) = {
                        let s = schedule_state.read().await;
                        (s.kube_client.clone(), s.namespace.clone())
                    };
                    if let Err(e) =
                        crate::api::handlers::app_expiry::expiry_tick(kube_for_apps, api_ns).await
                    {
                        log::warn!("app expiry tick: {}", e);
                    }
                }
                // End timed network-access changes whose time is up (Kairon backend).
                {
                    let (kube_for_egress, api_ns) = {
                        let s = schedule_state.read().await;
                        (s.kube_client.clone(), s.namespace.clone())
                    };
                    if let Err(e) = crate::api::handlers::network_access::egress_grant_tick(
                        kube_for_egress,
                        api_ns,
                    )
                    .await
                    {
                        log::warn!("network access grant tick: {}", e);
                    }
                }
                ai_ticks = ai_ticks.wrapping_add(1);
                crate::ai::leader_tick(schedule_state.clone(), ai_ticks);
            }
        });
        let app = build_router(state.clone());
        crate::ai::exec::install_router(app.clone());
        let addr = format!("{}:{}", host, port);

        if let Some(tls) = tls_config {
            log::info!("Starting HTTPS server on {}", addr);

            // Install the aws-lc-rs crypto provider as the process default. rustls deprecated the
            // ring provider for lacking post-quantum key exchange. kube-client and reqwest still
            // bring ring in for their own use; both providers are compiled in, and this makes
            // the server's TLS use the aws-lc-rs one.
            crate::install_crypto_provider();

            let rustls_config =
                axum_server::tls_rustls::RustlsConfig::from_pem_file(&tls.cert_path, &tls.key_path)
                    .await?;
            let tls_addr: std::net::SocketAddr = addr.parse()?;

            // Start HTTP→HTTPS redirect on port 80 (or port-1 if port != 443)
            let redirect_port = if port == 443 {
                80
            } else {
                port.saturating_sub(1)
            };
            let redirect_host = host.to_string();
            let https_port = port;
            tokio::spawn(async move {
                let redirect_addr = format!("{}:{}", redirect_host, redirect_port);
                log::info!(
                    "Starting HTTP→HTTPS redirect on {} → port {}",
                    redirect_addr,
                    https_port
                );
                let public_host = env_var_first(&["VEYRON_PUBLIC_HOST"]);
                let redirect_app = Router::new().fallback(move |req: axum::extract::Request| {
                    let public_host = public_host.clone();
                    async move {
                        let host = req.headers().get("host").and_then(|h| h.to_str().ok());
                        let path = req
                            .uri()
                            .path_and_query()
                            .map(|pq| pq.as_str())
                            .unwrap_or("/");
                        match https_redirect_target(public_host.as_deref(), host, https_port, path)
                        {
                            Some(u) => axum::response::Redirect::temporary(&u).into_response(),
                            None => {
                                (StatusCode::BAD_REQUEST, "invalid Host header").into_response()
                            }
                        }
                    }
                });
                match tokio::net::TcpListener::bind(&redirect_addr).await {
                    Ok(listener) => {
                        let _ = axum::serve(listener, redirect_app).await;
                    }
                    Err(e) => {
                        log::warn!(
                            "Could not start HTTP redirect server on {}: {}",
                            redirect_addr,
                            e
                        );
                    }
                }
            });

            axum_server::bind_rustls(tls_addr, rustls_config)
                .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                .await?;
        } else {
            log::info!("Starting HTTP server on {}", addr);
            let listener = tokio::net::TcpListener::bind(&addr).await?;
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await?;
        }

        Ok(())
    }

    /// Whether `h` is a plain DNS name, IPv4 or bracketed IPv6 literal (no
    /// userinfo, path, whitespace or control characters).
    fn is_valid_redirect_host(h: &str) -> bool {
        if h.is_empty() || h.len() > 253 {
            return false;
        }
        if let Some(inner) = h.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            return inner.parse::<std::net::Ipv6Addr>().is_ok();
        }
        h.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
    }

    /// Target of the HTTP->HTTPS redirect. A configured `VEYRON_PUBLIC_HOST`
    /// is always used and the request's Host header is ignored; otherwise the
    /// Host header (port stripped) is used only if it is a well-formed
    /// hostname/IP. `None` means reject the request.
    fn https_redirect_target(
        public_host: Option<&str>,
        host_header: Option<&str>,
        https_port: u16,
        path: &str,
    ) -> Option<String> {
        let hostname = match public_host.map(str::trim).filter(|h| !h.is_empty()) {
            Some(h) => h.to_string(),
            None => {
                let raw = host_header?;
                let h = if raw.starts_with('[') {
                    raw.split_once("]").map(|(a, _)| format!("{a}]"))?
                } else {
                    raw.split(':').next().unwrap_or(raw).to_string()
                };
                if !is_valid_redirect_host(&h) {
                    return None;
                }
                h
            }
        };
        if !is_valid_redirect_host(&hostname) {
            return None;
        }
        let path = if path.starts_with('/') { path } else { "/" };
        Some(if https_port == 443 {
            format!("https://{hostname}{path}")
        } else {
            format!("https://{hostname}:{https_port}{path}")
        })
    }

    async fn root_handler() -> impl IntoResponse {
        Json(serde_json::json!({
            "service": "veyron",
            "api": "/api/v1",
            "health": "/api/v1/health",
            "console": "/console",
        }))
    }

    // React console (frontend/) — Vite build embedded via include_dir!, served at /console.
    // Local cargo build needs `cd frontend && npm run build` first; Docker runs that stage.
    static CONSOLE_DIST: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/frontend/dist");

    fn console_mime(path: &str) -> &'static str {
        if path.ends_with(".js") {
            "application/javascript"
        } else if path.ends_with(".css") {
            "text/css"
        } else if path.ends_with(".svg") {
            "image/svg+xml"
        } else if path.ends_with(".json") {
            "application/json"
        } else if path.ends_with(".html") {
            "text/html; charset=utf-8"
        } else {
            "application/octet-stream"
        }
    }

    async fn console_handler() -> impl IntoResponse {
        match CONSOLE_DIST.get_file("index.html") {
            Some(f) => (
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
                ],
                f.contents(),
            )
                .into_response(),
            None => (
                StatusCode::NOT_FOUND,
                "Console build not found — run `npm run build` in frontend/ before `cargo build`.",
            )
                .into_response(),
        }
    }

    async fn console_redirect_handler(uri: axum::http::Uri) -> impl IntoResponse {
        axum::response::Redirect::temporary(&crate::api::dashboard_paths::console_redirect_target(
            uri.query(),
        ))
    }

    async fn console_asset_handler(Path(file): Path<String>) -> impl IntoResponse {
        let rel = format!("assets/{file}");
        match CONSOLE_DIST.get_file(&rel) {
            Some(f) => (
                [
                    (header::CONTENT_TYPE, console_mime(&rel)),
                    (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                ],
                f.contents(),
            )
                .into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }

    fn req_ctx(method: HttpMethod, path: &str) -> RequestContext {
        RequestContext::new(method, path)
    }

    // ── Policy Enforcement ──────────────────────────────────────
    /// Internal error sanitize helper context (policy violation payload).
    struct PolicyViolation {
        policy_name: String,
        enforcement: String,
        message: String,
    }

    async fn check_policies(
        client: &KubeClient,
        config: &crate::config::VMConfig,
    ) -> anyhow::Result<Vec<PolicyViolation>> {
        use crate::operator_crds::VeyronPolicy;

        let api: kube::Api<VeyronPolicy> =
            kube::Api::namespaced(client.client(), &config.namespace);

        let policies = match api.list(&kube::api::ListParams::default()).await {
            Ok(list) => list.items,
            Err(e) => {
                let msg = e.to_string();
                // CRDs not installed or no permission — skip policy check
                if msg.contains("not found")
                    || msg.contains("NotFound")
                    || msg.contains("the server could not find")
                {
                    return Ok(vec![]);
                }
                log::warn!("Policy check failed: {}", msg);
                return Ok(vec![]); // fail-open but log the error
            }
        };

        let mut violations = Vec::new();

        for policy in &policies {
            if !policy.spec.enabled {
                continue;
            }

            for rule in &policy.spec.rules {
                let violated = match rule.condition.as_str() {
                    "max_cpu_cores" => {
                        if let Some(max) = rule.value {
                            config.cpu.cores > max as u32
                        } else {
                            false
                        }
                    }
                    "min_memory_gib" | "min_memory" => {
                        if let Some(min_gib) = rule.value {
                            let mem_gib = crate::utils::parse_memory_gib(&config.memory.size);
                            mem_gib < min_gib
                        } else {
                            false
                        }
                    }
                    "max_disk_gib" => {
                        if let Some(max) = rule.value {
                            let total: f64 = config
                                .disks
                                .iter()
                                .map(|d| crate::utils::parse_memory_gib(&d.size))
                                .sum();
                            total > max
                        } else {
                            false
                        }
                    }
                    "require_cloud_init" => config.cloud_init.is_none(),
                    "require_network" => config.interfaces.is_empty(),
                    _ => false,
                };

                if violated {
                    violations.push(PolicyViolation {
                        policy_name: policy.metadata.name.clone().unwrap_or_default(),
                        enforcement: policy.spec.enforcement_action.clone(),
                        message: rule.message.clone(),
                    });
                }
            }
        }

        Ok(violations)
    }

    /// Maps known error types to safe user-facing messages.
    /// For anything else, returns a generic message to avoid leaking internals.
    fn sanitize_error(e: &dyn std::fmt::Display) -> String {
        // `{}` on an anyhow::Error built with `.context(...)` only shows the
        // outer context message — the real cause (e.g. a KubeVirt admission
        // webhook denial) is invisible to `e.to_string()` and every pattern
        // below silently never matches. `{:#}` (alternate) walks the full
        // chain ("context: cause1: cause2"); harmless no-op for any other
        // Display impl that doesn't special-case the alternate flag.
        let msg = format!("{e:#}");
        // This is the single choke point ~75 handler error paths in this file
        // funnel through before returning a client-facing message — most of
        // them never separately log the real cause, so an error that doesn't
        // match one of the patterns below (falls through to a generic
        // "Internal server error") was previously unrecoverable from the API
        // response AND invisible in the logs. Log it here once, centrally,
        // instead of requiring every call site to remember to.
        log::error!("API error (sanitized for client): {msg}");
        let lower = msg.to_lowercase();

        if lower.starts_with("invalid cron expression") {
            return "Invalid cron expression — use five fields (minute hour day month weekday, UTC), e.g. 0 2 * * *".to_string();
        }

        // The kairon-node relay needs KAIRON_NODE_CONSOLE_TOKEN; without it the real
        // cause is a missing deploy setting, not an internal error.
        if lower.contains(RELAY_NOT_CONFIGURED) {
            return "kairon-node relay is not configured: set KAIRON_NODE_CONSOLE_TOKEN (veyron-kairon Secret)".to_string();
        }

        // Forge VM / CRUD: Kubernetes returns NotFound for missing namespaces and missing APIs —
        // distinguish those instead of collapsing everything to "Resource not found".
        if lower.contains("namespaces") && lower.contains("not found") {
            return "Namespace not found — create the namespace first or use one that exists"
                .to_string();
        }

        // Named KubeVirt resources (VM/VMI not found) — must precede the API-discovery heuristic below.
        if (lower.contains("virtualmachines.kubevirt.io")
            || lower.contains("virtualmachineinstances.kubevirt.io")
            || lower.contains("virtualmachinesnapshot"))
            && lower.contains("not found")
        {
            return "Resource not found".to_string();
        }

        if lower.contains("could not find the requested resource")
            || lower.contains("404 page not found")
            || lower.contains("doesn't have a resource type")
            || (lower.contains("kairon.zyvor.dev") && lower.contains("could not find"))
        {
            return "Kairon API unavailable — install kairon-controller (Machine CRDs must exist on this cluster)"
                .to_string();
        }

        if msg.contains("NodePort") && msg.contains("already used") {
            return msg;
        }

        if lower.contains("guest agent")
            || lower.contains("guest runtime")
            || lower.contains("guestkit")
            || lower.contains("virt-launcher")
            || lower.contains("qemu-agent-command")
        {
            return msg;
        }

        // Kubernetes admission / validation / conflict errors are actionable and
        // carry no secrets (kubectl surfaces them verbatim). Collapsing them to
        // "Internal server error" hides the real cause — e.g. a restore rejected
        // by the KubeVirt webhook, or an AlreadyExists conflict. Surface them.
        if lower.contains("admission webhook")
            || lower.contains("denied the request")
            || lower.contains(" is invalid")
            || lower.contains("already exists")
            || lower.contains("cannot restore")
            || lower.contains("still running")
            || lower.contains("is not running")
            || lower.contains("no vmi found")
            // "<resource> "<name>" is forbidden: exceeded quota: <quota-name>, ..." —
            // doesn't match the bare `starts_with("Forbidden")` check below (K8s
            // prefixes it with the resource/name, not the word "Forbidden"), so this
            // was previously falling all the way through to "Internal server error"
            // even though it's exactly the kind of actionable, no-secrets K8s error
            // this block already exists to surface (e.g. VM creation rejected by a
            // ResourceQuota — the user needs to see which quota and its limit/used).
            || lower.contains("is forbidden")
            || lower.contains("exceeded quota")
            // Every raw KubeVirt/K8s 409 formats as "{message} (Conflict)"
            // (see format_kube_error) — catch the whole family in one place
            // instead of enumerating each specific message going forward.
            || lower.ends_with("(conflict)")
        {
            return msg;
        }

        // Map known error patterns to safe, generic messages
        if msg.starts_with("NotFound") || msg.contains("not found") {
            "Resource not found".to_string()
        } else if msg.starts_with("Conflict") {
            "Resource conflict".to_string()
        } else if msg.starts_with("Unauthorized") {
            "Unauthorized".to_string()
        } else if msg.starts_with("Forbidden") {
            "Forbidden".to_string()
        } else if msg.starts_with("Timeout")
            || lower.contains("timed out")
            // Go's canonical context-timeout string — surfaces verbatim from any
            // k8s-client call that hits its deadline (e.g. a slow apiserver);
            // didn't contain "timed out"/"timeout" so it fell through to the
            // generic 500 despite this branch already existing to handle exactly
            // this category.
            || lower.contains("deadline exceeded")
        {
            "Request timed out".to_string()
        } else if msg.starts_with("connection")
            || lower.contains("connection refused")
            // Same gap as above but for the "service unavailable" bucket: Go's
            // networking-error prefix ("dial tcp ...") and "connection reset by
            // peer" are both common when the apiserver is briefly unreachable
            // (restart/network blip) but neither starts with "connection" nor
            // contains "connection refused".
            || lower.contains("dial tcp")
            || lower.contains("connection reset")
        {
            "Service unavailable".to_string()
        } else {
            "Internal server error".to_string()
        }
    }

    /// Maps a `sanitize_error()` output back to the HTTP status it actually
    /// represents. Handlers acting on a named VM (start/stop/restart/pause/
    /// unpause/delete/migrate/clone) previously hardcoded 500 for every
    /// failure — including "Resource not found" (the VM was deleted/renamed
    /// out from under the caller) and "is forbidden"/quota errors (like the
    /// create-VM 403 fix) — which is misleading for a client trying to
    /// distinguish "retry me" from "this VM doesn't exist"/"you're not
    /// allowed to do this". Call with the *sanitized* message (not the raw
    /// error) so this only ever inspects the same safe text already sent to
    /// the client.
    /// Substring of the error `kairon::relay` returns when the relay token is unset.
    const RELAY_NOT_CONFIGURED: &str = "relay is not configured";

    fn status_for_sanitized_error(msg: &str) -> u16 {
        let lower = msg.to_lowercase();
        if lower.contains("not found") {
            404
        } else if lower.contains("already exists") || lower.contains("conflict") {
            409
        } else if lower.contains("forbidden") || lower.contains("exceeded quota") {
            403
        } else if lower.contains("unauthorized") {
            401
        } else if lower.contains("timed out")
            || lower.contains("service unavailable")
            || lower.contains(RELAY_NOT_CONFIGURED)
        {
            503
        } else {
            500
        }
    }

    // ── VM Endpoints ──────────────────────────────────────────────

    fn ok_json<T: Serialize>(data: &T) -> (StatusCode, Json<serde_json::Value>) {
        let value = serde_json::to_value(data).unwrap_or_else(
            |e| serde_json::json!({"error": format!("serialization failed: {}", e)}),
        );
        // Extract the status code from the serialized response if present,
        // so that 201/204/etc. responses get the correct HTTP status.
        let status_code = value
            .get("status")
            .and_then(|v| v.as_u64())
            .and_then(|s| StatusCode::from_u16(s as u16).ok())
            .unwrap_or(StatusCode::OK);
        (status_code, Json(value))
    }

    fn err_json(status: u16, code: &str, message: &str) -> (StatusCode, Json<serde_json::Value>) {
        let ctx = req_ctx(HttpMethod::GET, "");
        let resp = ApiResponse::error(status, code, message, &ctx.request_id);
        let value = serde_json::to_value(&resp).unwrap_or_else(
            |_| serde_json::json!({"status": status, "error": code, "message": "internal error"}),
        );
        (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(value),
        )
    }

    fn format_age(ts: &chrono::DateTime<chrono::Utc>) -> String {
        let now = chrono::Utc::now();
        let dur = now.signed_duration_since(*ts);
        let mins = dur.num_minutes();
        if mins < 1 {
            "just now".to_string()
        } else if mins < 60 {
            format!("{}m", mins)
        } else if mins < 1440 {
            format!("{}h", mins / 60)
        } else {
            format!("{}d{}h", mins / 1440, (mins % 1440) / 60)
        }
    }

    fn parse_memory(s: &str) -> u64 {
        let s = s.trim();
        if let Some(val) = s.strip_suffix("Ti") {
            (val.parse::<f64>().unwrap_or(0.0) * 1024.0 * 1024.0 * 1024.0 * 1024.0) as u64
        } else if let Some(val) = s.strip_suffix("Gi") {
            (val.parse::<f64>().unwrap_or(0.0) * 1024.0 * 1024.0 * 1024.0) as u64
        } else if let Some(val) = s.strip_suffix("Mi") {
            (val.parse::<f64>().unwrap_or(0.0) * 1024.0 * 1024.0) as u64
        } else if let Some(val) = s.strip_suffix("Ki") {
            (val.parse::<f64>().unwrap_or(0.0) * 1024.0) as u64
        } else if let Some(val) = s.strip_suffix('T') {
            (val.parse::<f64>().unwrap_or(0.0) * 1_000_000_000_000.0) as u64
        } else if let Some(val) = s.strip_suffix('G') {
            (val.parse::<f64>().unwrap_or(0.0) * 1_000_000_000.0) as u64
        } else if let Some(val) = s.strip_suffix('M') {
            (val.parse::<f64>().unwrap_or(0.0) * 1_000_000.0) as u64
        } else {
            s.parse::<u64>().unwrap_or(0)
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn redirect_uses_configured_host_and_validates_host_header() {
            use super::https_redirect_target as t;
            assert_eq!(
                t(Some("veyron.example.com"), Some("evil.com"), 443, "/a?b=1").unwrap(),
                "https://veyron.example.com/a?b=1"
            );
            assert_eq!(
                t(None, Some("node.lan:8080"), 8443, "/x").unwrap(),
                "https://node.lan:8443/x"
            );
            assert_eq!(
                t(None, Some("[::1]:80"), 443, "/").unwrap(),
                "https://[::1]/"
            );
            assert!(t(None, Some("evil.com/@x"), 443, "/").is_none());
            assert!(t(None, Some("a b"), 443, "/").is_none());
            assert!(t(None, None, 443, "/").is_none());
            assert!(t(Some("bad host"), None, 443, "/").is_none());
        }

        #[test]
        fn request_id_validation() {
            use super::valid_request_id as v;
            assert!(v("abc-123_X.y"));
            assert!(v(&"a".repeat(64)));
            assert!(!v(""));
            assert!(!v(&"a".repeat(65)));
            assert!(!v("has space"));
            assert!(!v("line\nbreak"));
            assert!(!v("a/b"));
            assert!(!v("\u{e9}"));
        }

        async fn health_request_id(inbound: Option<&str>, path: &str) -> (u16, String) {
            use axum::body::Body;
            use tower::ServiceExt;
            let mut st = WebState::for_router_test();
            st.api_key = Some("k-primary".into());
            let app = build_router(std::sync::Arc::new(tokio::sync::RwLock::new(st)));
            let mut req = axum::http::Request::builder().uri(path);
            if let Some(id) = inbound {
                req = req.header("x-request-id", id);
            }
            let resp = app
                .oneshot(req.body(Body::empty()).expect("request"))
                .await
                .expect("router never errors");
            let id = resp
                .headers()
                .get("x-request-id")
                .map(|v| v.to_str().unwrap().to_string())
                .unwrap_or_default();
            (resp.status().as_u16(), id)
        }

        #[tokio::test]
        async fn request_id_is_propagated_or_generated() {
            // A valid inbound id is echoed unchanged.
            let (_, id) = health_request_id(Some("trace-abc.123"), "/api/v1/health").await;
            assert_eq!(id, "trace-abc.123");
            // An invalid one is replaced by a generated id.
            let (_, id) = health_request_id(Some("bad id"), "/api/v1/health").await;
            assert!(id.starts_with("req-"), "got {id:?}");
            // With none, an id is generated, and two requests get different ids.
            let (_, a) = health_request_id(None, "/api/v1/health").await;
            let (_, b) = health_request_id(None, "/api/v1/health").await;
            assert!(a.starts_with("req-") && b.starts_with("req-"));
            assert_ne!(a, b);
        }

        #[tokio::test]
        async fn request_id_is_present_on_rejected_requests() {
            // No credential: 401 from the auth layer still carries the id.
            let (status, id) = health_request_id(Some("rid-401"), "/api/v1/vms").await;
            assert_eq!(status, 401);
            assert_eq!(id, "rid-401");
        }

        #[test]
        fn login_limiter_is_per_client_not_global() {
            let l = super::LoginRateLimiter::new();
            for _ in 0..40 {
                l.check("10.0.0.1", "admin");
            }
            assert!(!l.check("10.0.0.1", "admin"), "flooding client is limited");
            assert!(l.check("10.0.0.2", "admin"), "other clients are unaffected");
            // rotating usernames from one IP still hits the per-IP budget
            let l = super::LoginRateLimiter::new();
            for i in 0..40 {
                l.check("10.0.0.1", &format!("u{i}"));
            }
            assert!(!l.check("10.0.0.1", "fresh"));
        }

        #[test]
        fn keyed_limiter_is_bounded_and_window_resets() {
            let l = super::KeyedRateLimiter::new(1, 10);
            assert!(l.check_at("a", 100));
            assert!(!l.check_at("a", 101));
            assert!(l.check_at("a", 111));
            for i in 0..(super::KEYED_LIMITER_MAX_KEYS + 50) {
                l.check_at(&format!("k{i}"), 200);
            }
            assert!(l.inner.lock().unwrap().len() <= super::KEYED_LIMITER_MAX_KEYS);
        }

        use super::*;
        use axum::http::Method;

        /// axum panics while registering overlapping routes, which only otherwise shows
        /// up as a CrashLoopBackOff after deploy.
        #[tokio::test]
        async fn full_router_builds_without_overlapping_routes() {
            let state = std::sync::Arc::new(tokio::sync::RwLock::new(WebState::for_router_test()));
            let _ = build_router(state);
        }

        #[test]
        fn unset_relay_token_is_a_503_with_the_real_reason() {
            let e = anyhow::anyhow!(
                "kairon-node relay is not configured: set KAIRON_NODE_CONSOLE_TOKEN from the kairon-console-token Secret"
            )
            .context("create snapshot");
            let msg = sanitize_error(&e);
            assert!(msg.contains("KAIRON_NODE_CONSOLE_TOKEN"), "{msg}");
            assert_eq!(status_for_sanitized_error(&msg), 503);
        }

        #[test]
        fn cors_allows_every_verb_the_routes_use() {
            for m in ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
                assert!(CORS_METHODS.iter().any(|x| x.as_str() == m), "{m} missing");
            }
        }

        /// The agent's plan routes through the real authorization gate: a read-only key can
        /// chat and inspect plans but never approve (execute) or cancel one.
        #[test]
        fn copilot_plan_routes_are_gated_by_role() {
            const PLAN: &str = "/api/v1/experience/copilot/plans/p-1a2b3c";
            let exec = format!("{PLAN}/execute");

            let status = |role: ApiRole, m: Method, path: &str| {
                authorize_request(role, "caller".into(), &m, path)
                    .err()
                    .map(|(code, _)| code.as_u16())
            };

            // Read-only: chat + inspect allowed, execute/cancel refused with 403.
            assert_eq!(
                status(
                    ApiRole::ReadOnly,
                    Method::POST,
                    "/api/v1/experience/copilot/chat"
                ),
                None
            );
            assert_eq!(status(ApiRole::ReadOnly, Method::GET, PLAN), None);
            assert_eq!(status(ApiRole::ReadOnly, Method::POST, &exec), Some(403));
            assert_eq!(status(ApiRole::ReadOnly, Method::DELETE, PLAN), Some(403));

            // Write: may execute and cancel; the caller identity reaches the handler.
            assert_eq!(status(ApiRole::Write, Method::POST, &exec), None);
            assert_eq!(status(ApiRole::Write, Method::DELETE, PLAN), None);
            let ctx = authorize_request(ApiRole::Write, "ops".into(), &Method::POST, &exec)
                .expect("write may execute");
            assert_eq!(ctx.subject, "ops");
            assert_eq!(ctx.role, ApiRole::Write);

            // Admin can do everything (admin-only steps are enforced per step in the handler).
            assert_eq!(status(ApiRole::Admin, Method::POST, &exec), None);
            // The /veyron alias is canonicalized to the same gate.
            assert_eq!(
                status(
                    ApiRole::ReadOnly,
                    Method::POST,
                    "/api/v1/veyron/experience/copilot/plans/p-1a2b3c/execute"
                ),
                Some(403)
            );
        }

        /// Requests the full router (auth middleware included) in-process against an
        /// unreachable API server, so only the authn/authz outcome is under test.
        async fn status_via_router(key: Option<&str>, method: Method, path: &str) -> u16 {
            status_via_router_with(true, key, method, path).await
        }

        async fn status_via_router_with(
            configured: bool,
            key: Option<&str>,
            method: Method,
            path: &str,
        ) -> u16 {
            use axum::body::Body;
            use tower::ServiceExt;
            let mut st = WebState::for_router_test();
            if configured {
                st.api_key = Some("k-primary".into());
            }
            for (k, role, name) in [
                ("k-ro", ApiRole::ReadOnly, "viewer"),
                ("k-rw", ApiRole::Write, "ops"),
                ("k-admin", ApiRole::Admin, "root"),
            ] {
                st.api_keys.push(ApiKeyEntry {
                    key: k.into(),
                    role,
                    name: name.into(),
                });
            }
            let app = build_router(std::sync::Arc::new(tokio::sync::RwLock::new(st)));
            let mut req = axum::http::Request::builder().method(method).uri(path);
            if let Some(k) = key {
                req = req.header("x-api-key", k);
            }
            let body = if req.method_ref() == Some(&Method::POST) {
                req = req.header("content-type", "application/json");
                Body::from("{}")
            } else {
                Body::empty()
            };
            app.oneshot(req.body(body).expect("request"))
                .await
                .expect("router never errors")
                .status()
                .as_u16()
        }

        /// Guest cloud-init downloads this binary, so the route must stay registered.
        #[tokio::test]
        async fn guestkit_binary_route_is_served() {
            let path = "/api/v1/platform/guestkit/binary";
            let status = status_via_router(Some("k-admin"), Method::GET, path).await;
            assert!(status == 200 || status == 503, "{status}");
        }

        /// Nothing reconciles these CRDs any more, so writes must not report success.
        #[tokio::test]
        async fn writes_without_a_controller_are_501() {
            for (method, path) in [
                (Method::POST, "/api/v1/crds/veyronvms"),
                (Method::POST, "/api/v1/crds/blueprints"),
                (Method::PUT, "/api/v1/crds/blueprints/default/b"),
                (Method::POST, "/api/v1/crds/actions"),
                (Method::POST, "/api/v1/crds/actions/default/a/approve"),
            ] {
                let status = status_via_router(Some("k-admin"), method, path).await;
                assert_eq!(status, 501, "{path}");
            }
        }

        /// `/soc/audit` is a read-role route: no credential is 401, a read-only key gets past
        /// authorization (a malformed query is then a plain 400 raised before any cluster access),
        /// and it is GET-only.
        #[tokio::test]
        async fn soc_audit_route_auth_and_validation() {
            let ok_q = "/api/v1/soc/audit?since=nope";
            assert_eq!(status_via_router(None, Method::GET, ok_q).await, 401);
            assert_eq!(
                status_via_router(Some("wrong"), Method::GET, ok_q).await,
                401
            );
            for key in ["k-ro", "k-rw", "k-admin"] {
                assert_eq!(
                    status_via_router(Some(key), Method::GET, ok_q).await,
                    400,
                    "{key}"
                );
            }
            for bad in [
                "since=2026-11-02T00:00:00Z&until=2026-11-01T00:00:00Z",
                "format=xml",
                "order=up",
                "limit=0",
                "outcome=maybe",
            ] {
                let path = format!("/api/v1/soc/audit?{bad}");
                assert_eq!(
                    status_via_router(Some("k-ro"), Method::GET, &path).await,
                    400,
                    "{bad}"
                );
            }
            // writing to the audit route is not allowed for any role
            let s = status_via_router(Some("k-admin"), Method::POST, "/api/v1/soc/audit").await;
            assert_eq!(s, 405);
        }

        /// `gpu.count` is validated before anything touches the cluster, so an absurd value is a
        /// plain 400 even against an unreachable API server (and allocates nothing).
        #[tokio::test]
        async fn absurd_gpu_count_is_rejected() {
            use axum::body::Body;
            use tower::ServiceExt;
            let mut st = WebState::for_router_test();
            st.api_key = Some("k-primary".into());
            let app = build_router(std::sync::Arc::new(tokio::sync::RwLock::new(st)));
            let req = axum::http::Request::builder()
                .method(Method::POST)
                .uri("/api/v1/vms")
                .header("x-api-key", "k-primary")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"name":"g1","gpu":{"count":4000000000}}"#))
                .expect("request");
            let resp = app.oneshot(req).await.expect("router never errors");
            assert_eq!(resp.status().as_u16(), 400);
        }

        /// `POST /vms` against a fake API server: the response data, and every Machine write
        /// as `(method, body)`.
        async fn create_vm_via_router(
            body: &str,
        ) -> (serde_json::Value, Vec<(Method, serde_json::Value)>) {
            use axum::body::Body;
            use tower::ServiceExt;
            let writes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = writes.clone();
            let svc = tower::service_fn(move |req: axum::http::Request<kube::client::Body>| {
                let seen = seen.clone();
                async move {
                    let method = req.method().clone();
                    let machine_write =
                        method != Method::GET && req.uri().path().contains("/machines");
                    let (status, reply) = if machine_write {
                        let bytes = req.into_body().collect_bytes().await.expect("body");
                        let sent = serde_json::from_slice(&bytes).expect("json body");
                        seen.lock().unwrap().push((method, sent));
                        (200, bytes.to_vec())
                    } else if req.uri().path() == "/api/v1/namespaces/default" {
                        // Tenant admission reads the namespace; no quota annotations here.
                        let ns = serde_json::json!({
                            "apiVersion": "v1", "kind": "Namespace",
                            "metadata": {"name": "default"}
                        });
                        (200, serde_json::to_vec(&ns).unwrap())
                    } else {
                        let missing = serde_json::json!({
                            "kind": "Status", "apiVersion": "v1", "status": "Failure",
                            "reason": "NotFound", "message": "not found", "code": 404
                        });
                        (404, serde_json::to_vec(&missing).unwrap())
                    };
                    Ok::<_, std::convert::Infallible>(
                        axum::http::Response::builder()
                            .status(status)
                            .body(kube::client::Body::from(reply))
                            .unwrap(),
                    )
                }
            });
            let mut st = WebState::for_router_test();
            st.api_key = Some("k-primary".into());
            st.kube_client =
                crate::kube::KubeClient::from_client(kube::Client::new(svc, "default"));
            let app = build_router(std::sync::Arc::new(tokio::sync::RwLock::new(st)));
            let req = axum::http::Request::builder()
                .method(Method::POST)
                .uri("/api/v1/vms")
                .header("x-api-key", "k-primary")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request");
            let resp = app.oneshot(req).await.expect("router never errors");
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .expect("response body");
            let json: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
            assert_eq!(status.as_u16(), 200, "{json}");
            let writes = writes.lock().unwrap().clone();
            (json["data"].clone(), writes)
        }

        /// The machine is born in the requested power state: one create and no later patch.
        #[tokio::test]
        async fn create_honours_the_start_flag() {
            for (start, power, started) in [
                (r#","start":false"#, "Stopped", false),
                (r#","start":true"#, "Running", true),
                ("", "Running", true),
            ] {
                let body = format!(r#"{{"name":"s1"{start}}}"#);
                let (data, writes) = create_vm_via_router(&body).await;
                assert_eq!(writes.len(), 1, "{body}: {writes:?}");
                assert_eq!(writes[0].0, Method::POST, "{body}");
                assert_eq!(writes[0].1["spec"]["powerState"], power, "{body}");
                assert_eq!(data["started"], started, "{body}");
                let message = if started {
                    "VM 's1' created and started"
                } else {
                    "VM 's1' created"
                };
                assert_eq!(data["message"], message, "{body}");
            }
        }

        /// `cpus` is validated before anything touches the cluster: 0 and absurd values are a
        /// plain 400 even against an unreachable API server.
        #[tokio::test]
        async fn out_of_range_cpus_are_rejected() {
            use axum::body::Body;
            use tower::ServiceExt;
            for cpus in ["0", "4000000000", "257"] {
                let mut st = WebState::for_router_test();
                st.api_key = Some("k-primary".into());
                let app = build_router(std::sync::Arc::new(tokio::sync::RwLock::new(st)));
                let req = axum::http::Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/vms")
                    .header("x-api-key", "k-primary")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(r#"{{"name":"c1","cpus":{cpus}}}"#)))
                    .expect("request");
                let resp = app.oneshot(req).await.expect("router never errors");
                assert_eq!(resp.status().as_u16(), 400, "cpus={cpus}");
            }
        }

        #[tokio::test]
        async fn fleet_clusters_needs_a_credential() {
            let p = "/api/v1/fleet/clusters";
            assert_eq!(status_via_router(None, Method::GET, p).await, 401);
            assert_eq!(status_via_router(Some("wrong"), Method::GET, p).await, 401);
        }

        #[test]
        fn rate_limit_zero_disables_the_limiter() {
            let off = ClientRateLimiter::new(0, 60);
            assert!((0..1000).all(|_| off.check("1.1.1.1", None)));
            let two = ClientRateLimiter::new(2, 60);
            assert!(two.check("1.1.1.1", None));
            assert!(two.check("1.1.1.1", None));
            assert!(!two.check("1.1.1.1", None));
        }

        #[test]
        fn rate_limit_is_per_client_not_global() {
            let l = ClientRateLimiter::new(2, 60);
            let now = 1000;
            assert!(l.check_at("10.0.0.1", None, now));
            assert!(l.check_at("10.0.0.1", None, now));
            assert!(!l.check_at("10.0.0.1", None, now), "busy client is limited");
            assert!(l.check_at("10.0.0.2", None, now), "other IP is unaffected");
            // Same ingress IP, different users keep separate budgets.
            assert!(l.check_at("10.0.0.9", Some("tok-a"), now));
            assert!(l.check_at("10.0.0.9", Some("tok-a"), now));
            assert!(!l.check_at("10.0.0.9", Some("tok-a"), now));
            assert!(l.check_at("10.0.0.9", Some("tok-b"), now));
            // A new window resets the budget.
            assert!(l.check_at("10.0.0.1", None, now + 61));
        }

        #[test]
        fn rotating_credentials_hit_the_per_ip_ceiling() {
            let l = ClientRateLimiter::new(1, 60);
            let ok = (0..100)
                .filter(|i| l.check_at("10.0.0.5", Some(&format!("bogus-{i}")), 5))
                .count();
            assert_eq!(ok as u64, IP_CEILING_FACTOR);
        }

        #[test]
        fn rate_limit_identity_uses_peer_and_ignores_forwarded_for() {
            let mut req = axum::extract::Request::builder()
                .header("x-forwarded-for", "9.9.9.9")
                .header("authorization", "Bearer abc")
                .body(axum::body::Body::empty())
                .expect("request");
            req.extensions_mut().insert(axum::extract::ConnectInfo(
                "10.1.2.3:5555"
                    .parse::<std::net::SocketAddr>()
                    .expect("addr"),
            ));
            let (ip, cred) = rate_limit_identity(&Default::default(), &req);
            assert_eq!(ip, "10.1.2.3");
            assert_eq!(cred.as_deref(), Some("abc"));
        }

        fn req_from(peer: &str, xff: &str) -> axum::extract::Request {
            let mut req = axum::extract::Request::builder()
                .header("x-forwarded-for", xff)
                .body(axum::body::Body::empty())
                .expect("request");
            req.extensions_mut().insert(axum::extract::ConnectInfo(
                peer.parse::<std::net::SocketAddr>().expect("addr"),
            ));
            req
        }

        #[test]
        fn trusted_proxy_peer_gets_per_client_rate_limit_buckets() {
            let (trusted, _) = crate::api::client_ip::TrustedProxies::parse("10.0.0.0/8");
            let l = ClientRateLimiter::new(1, 60);
            // Two users behind the same ingress (10.1.1.1) are separate buckets.
            let (a, _) =
                rate_limit_identity(&trusted, &req_from("10.1.1.1:1", "6.6.6.6, 198.51.100.1"));
            let (b, _) = rate_limit_identity(&trusted, &req_from("10.1.1.1:2", "198.51.100.2"));
            assert_eq!((a.as_str(), b.as_str()), ("198.51.100.1", "198.51.100.2"));
            assert!(l.check_at(&a, None, 1));
            assert!(!l.check_at(&a, None, 1));
            assert!(l.check_at(&b, None, 1));
            // Rotating the spoofed left entry does not get a fresh bucket.
            let (c, _) =
                rate_limit_identity(&trusted, &req_from("10.1.1.1:3", "7.7.7.7, 198.51.100.1"));
            assert_eq!(c, "198.51.100.1");
            // Without the setting everyone shares the peer, as before.
            let (d, _) =
                rate_limit_identity(&Default::default(), &req_from("10.1.1.1:3", "198.51.100.2"));
            assert_eq!(d, "10.1.1.1");
            // An untrusted peer cannot choose its bucket.
            let (e, _) = rate_limit_identity(&trusted, &req_from("203.0.113.5:3", "198.51.100.2"));
            assert_eq!(e, "203.0.113.5");
        }

        /// A read-only key must not reach the interactive VNC/serial consoles (403 before the
        /// WebSocket upgrade); a write key passes auth (the handler then answers its own error).
        #[tokio::test]
        async fn readonly_key_cannot_open_vnc_or_serial() {
            for p in ["/api/v1/vms/ns/vm/vnc", "/api/v1/vms/ns/vm/serial"] {
                assert_eq!(
                    status_via_router(Some("k-ro"), Method::GET, p).await,
                    403,
                    "{p}"
                );
                assert_ne!(
                    status_via_router(Some("k-rw"), Method::GET, p).await,
                    403,
                    "{p}"
                );
            }
        }

        /// The agent endpoints through the real router and auth middleware: anonymous callers
        /// get 401, a read-only key can search and chat but is refused (403) on execute and
        /// cancel, and write/admin keys get past auth (the unreachable cluster then answers).
        #[tokio::test]
        async fn copilot_and_search_routes_through_the_real_router() {
            const PLAN: &str = "/api/v1/experience/copilot/plans/p-1a2b3c";
            let exec = format!("{PLAN}/execute");
            let chat = "/api/v1/experience/copilot/chat";
            let search = "/api/v1/search?q=web";
            let approve = format!("{PLAN}/approve");
            let list = "/api/v1/experience/copilot/plans";

            // A server with no API key configured refuses everything (fails closed).
            assert_eq!(
                status_via_router_with(false, Some("k-rw"), Method::GET, search).await,
                503
            );

            // No credentials at all.
            for (m, p) in [
                (Method::GET, search),
                (Method::POST, chat),
                (Method::POST, exec.as_str()),
                (Method::DELETE, PLAN),
            ] {
                assert_eq!(status_via_router(None, m.clone(), p).await, 401, "{m} {p}");
            }
            // A wrong key is no better.
            assert_eq!(
                status_via_router(Some("nope"), Method::GET, search).await,
                401
            );

            // Read-only: search and chat pass auth; execute and cancel are 403.
            let past_auth = |c: u16| c != 401 && c != 403;
            assert!(past_auth(
                status_via_router(Some("k-ro"), Method::GET, search).await
            ));
            assert!(past_auth(
                status_via_router(Some("k-ro"), Method::POST, chat).await
            ));
            assert!(past_auth(
                status_via_router(Some("k-ro"), Method::GET, PLAN).await
            ));
            assert_eq!(
                status_via_router(Some("k-ro"), Method::POST, &exec).await,
                403
            );
            assert_eq!(
                status_via_router(Some("k-ro"), Method::DELETE, PLAN).await,
                403
            );

            // Listing plans is a read; approving one is not.
            assert!(past_auth(
                status_via_router(Some("k-ro"), Method::GET, list).await
            ));
            assert_eq!(
                status_via_router(Some("k-ro"), Method::POST, &approve).await,
                403
            );
            assert_eq!(status_via_router(None, Method::GET, list).await, 401);
            assert_eq!(status_via_router(None, Method::POST, &approve).await, 401);

            // Write and admin keys are let through to the handler.
            for key in ["k-rw", "k-admin", "k-primary"] {
                assert!(past_auth(
                    status_via_router(Some(key), Method::POST, &exec).await
                ));
                assert!(past_auth(
                    status_via_router(Some(key), Method::DELETE, PLAN).await
                ));
                assert!(past_auth(
                    status_via_router(Some(key), Method::POST, &approve).await
                ));
            }
        }

        #[test]
        fn readonly_can_read_but_not_mutate() {
            assert!(
                authorize_request(ApiRole::ReadOnly, "t".into(), &Method::GET, "/api/v1/vms")
                    .is_ok()
            );
            let err =
                authorize_request(ApiRole::ReadOnly, "t".into(), &Method::POST, "/api/v1/vms")
                    .expect_err("readonly must not create VMs");
            assert_eq!(err.0, StatusCode::FORBIDDEN);
        }

        #[test]
        fn write_can_mutate_but_admin_routes_stay_admin() {
            assert!(
                authorize_request(
                    ApiRole::Write,
                    "t".into(),
                    &Method::POST,
                    "/api/v1/vms/bulk"
                )
                .is_ok()
            );
            assert!(
                authorize_request(
                    ApiRole::Write,
                    "t".into(),
                    &Method::POST,
                    "/api/v1/platform/upgrade"
                )
                .is_err()
            );
            assert!(
                authorize_request(
                    ApiRole::Admin,
                    "t".into(),
                    &Method::POST,
                    "/api/v1/platform/upgrade"
                )
                .is_ok()
            );
        }

        #[test]
        fn k8s_name_validation_rejects_traversal() {
            assert!(is_valid_k8s_name("ubuntu-demo"));
            assert!(!is_valid_k8s_name("../etc"));
            assert!(!is_valid_k8s_name("UPPER"));
            assert!(!is_valid_k8s_name(""));
        }
    }
}
