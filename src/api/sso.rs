// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Browser sign-in through an OpenID Connect provider (authorization code flow with PKCE).
//!
//! The server brokers the whole flow, so the client secret never reaches the browser:
//!
//! 1. `GET /api/v1/auth/sso/login` builds a state, nonce and PKCE verifier, seals them (AES-256-GCM
//!    under a key derived from the session signing secret) into a short-lived HttpOnly cookie, and
//!    redirects to the provider.
//! 2. `GET /api/v1/auth/sso/callback` opens the cookie, compares `state` in constant time (this is
//!    the CSRF defence: a callback that was not started from this browser has no matching
//!    cookie), exchanges the code with the PKCE verifier, and validates the ID token: RS256 or ES256
//!    signature against the provider's JWKS, `iss`, `aud` (and `azp`), `exp`/`nbf`, and `nonce`.
//! 3. The role comes from the configured group claim, plus groups pushed over SCIM; no match
//!    gives the default role (read-only) or, with `VEYRON_OIDC_DEFAULT_ROLE=deny`, no access.
//! 4. A Veyron session (recorded, revocable) is minted and the browser is sent to the console
//!    with the token in the URL fragment, which is never sent to a server.
//!
//! Redirect URIs come from an allow-list (`VEYRON_OIDC_REDIRECT_URIS`); the post-login target is
//! limited to console paths, so the callback cannot be used as an open redirect.
//!
//! Verified against a fake provider in unit tests only. Not verified against a real IdP.

use crate::api::oidc_roles::{self, Role};
use base64::Engine;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const COOKIE_NAME: &str = "veyron_sso";
pub const COOKIE_PATH: &str = "/api/v1/auth/sso";
pub const CALLBACK_PATH: &str = "/api/v1/auth/sso/callback";
const PENDING_TTL_SECS: i64 = 600;
const LEEWAY_SECS: u64 = 60;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .ok()
}

pub fn random_b64(n: usize) -> String {
    use rand::RngCore;
    let mut b = vec![0u8; n];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b64(&b)
}

pub fn pkce_challenge(verifier: &str) -> String {
    b64(&Sha256::digest(verifier.as_bytes()))
}

// ------------------------------------------------------------------ config

#[derive(Debug, Clone, PartialEq)]
pub struct SsoConfig {
    pub provider_name: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub authorization_url: Option<String>,
    pub token_url: Option<String>,
    pub jwks_url: Option<String>,
    pub redirect_uris: Vec<String>,
    pub role_claim: String,
    /// Space-separated scopes requested at the provider (`VEYRON_OIDC_SCOPES`, default `openid profile email`).
    pub scopes: String,
    pub admin_groups: Vec<String>,
    pub write_groups: Vec<String>,
    pub readonly_groups: Vec<String>,
    pub role_map: oidc_roles::Config,
    /// `None` denies callers whose groups match nothing.
    pub default_role: Option<Role>,
    pub session_ttl_secs: i64,
}

fn list(v: Option<String>, default: &str) -> Vec<String> {
    v.unwrap_or_else(|| default.to_string())
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// An absolute http(s) URL without fragment or credentials.
/// The scopes asked of the provider when `VEYRON_OIDC_SCOPES` is not set.
pub const DEFAULT_SCOPES: &str = "openid profile email";

/// Normalises `VEYRON_OIDC_SCOPES` (separated by spaces or commas) to a space-separated list without
/// duplicates. A value that does not include `openid`, or holds anything but plain scope tokens, falls
/// back to the default: an ID token cannot be issued without `openid`, so honouring it would only break sign-in.
fn parse_scopes(v: Option<&str>) -> String {
    let Some(v) = v else {
        return DEFAULT_SCOPES.to_string();
    };
    let mut out: Vec<&str> = Vec::new();
    for t in v.split(|c: char| c == ',' || c.is_whitespace()) {
        if t.is_empty() {
            continue;
        }
        if !t
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
        {
            return DEFAULT_SCOPES.to_string();
        }
        if !out.contains(&t) {
            out.push(t);
        }
    }
    if out.contains(&"openid") {
        out.join(" ")
    } else {
        DEFAULT_SCOPES.to_string()
    }
}

pub fn valid_redirect_uri(u: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(u) else {
        return false;
    };
    matches!(url.scheme(), "https" | "http")
        && url.host_str().is_some()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && (url.scheme() == "https"
            || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

impl SsoConfig {
    /// `None` when SSO is not (fully) configured: no client id, no issuer, or no valid allowed
    /// redirect URI. SSO is off rather than half-on.
    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> Option<SsoConfig> {
        let nonempty = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let issuer = nonempty("VEYRON_OIDC_ISSUER")?;
        let client_id = nonempty("VEYRON_OIDC_CLIENT_ID")?;
        // The singular `VEYRON_OIDC_REDIRECT_URI` (what the Helm chart used to emit) is the fallback
        // when the plural allow-list is unset, so existing installs keep working.
        let redirect_uris: Vec<String> = nonempty("VEYRON_OIDC_REDIRECT_URIS")
            .or_else(|| nonempty("VEYRON_OIDC_REDIRECT_URI"))?
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if redirect_uris.is_empty() || !redirect_uris.iter().all(|u| valid_redirect_uri(u)) {
            return None;
        }
        let default_role = match nonempty("VEYRON_OIDC_DEFAULT_ROLE")
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None => Some(Role::ReadOnly),
            Some("deny") | Some("none") => None,
            Some(r) => Some(Role::parse(r).unwrap_or(Role::ReadOnly)),
        };
        let ttl = nonempty("VEYRON_OIDC_SESSION_TTL_SECS")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(86_400)
            .clamp(300, 86_400);
        Some(SsoConfig {
            provider_name: nonempty("VEYRON_OIDC_PROVIDER_NAME")
                .unwrap_or_else(|| "SSO".to_string())
                .chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect(),
            issuer,
            client_id,
            client_secret: nonempty("VEYRON_OIDC_CLIENT_SECRET"),
            authorization_url: nonempty("VEYRON_OIDC_AUTHORIZATION_URL"),
            token_url: nonempty("VEYRON_OIDC_TOKEN_URL"),
            jwks_url: nonempty("VEYRON_OIDC_JWKS_URL"),
            redirect_uris,
            role_claim: nonempty("VEYRON_OIDC_ROLE_CLAIM").unwrap_or_else(|| "groups".to_string()),
            scopes: parse_scopes(nonempty("VEYRON_OIDC_SCOPES").as_deref()),
            admin_groups: list(
                get("VEYRON_OIDC_GROUP_ADMIN"),
                "veyron-admins,cluster-admins",
            ),
            write_groups: list(
                get("VEYRON_OIDC_GROUP_WRITE"),
                "veyron-write,veyron-editors",
            ),
            readonly_groups: list(
                get("VEYRON_OIDC_GROUP_READONLY"),
                "veyron-readonly,veyron-viewers",
            ),
            role_map: oidc_roles::parse_config(get(oidc_roles::ENV_ROLE_MAP).as_deref()),
            default_role,
            session_ttl_secs: ttl,
        })
    }

    pub fn from_env() -> Option<SsoConfig> {
        Self::from_lookup(&|k| std::env::var(k).ok())
    }

    /// The redirect URI to use: the only one configured, or the requested one if it is on the
    /// allow-list (exact match).
    pub fn pick_redirect_uri(&self, requested: Option<&str>) -> Result<String, &'static str> {
        match requested.map(str::trim).filter(|r| !r.is_empty()) {
            None => self.redirect_uris.first().cloned().ok_or("no redirect uri"),
            Some(r) => self
                .redirect_uris
                .iter()
                .find(|a| a.as_str() == r)
                .cloned()
                .ok_or("redirect_uri is not allowed"),
        }
    }

    /// Role for the caller's groups. `None` denies. With a role map only the map applies (plus the
    /// exact group lists as `*` grants); without, the exact lists apply and then the default.
    pub fn role_for(&self, groups: &[String]) -> Option<Role> {
        self.role_inner(groups, true)
    }

    /// Like [`Self::role_for`] but without the default role: what the groups themselves grant.
    pub fn explicit_role_for(&self, groups: &[String]) -> Option<Role> {
        self.role_inner(groups, false)
    }

    fn role_inner(&self, groups: &[String], use_default: bool) -> Option<Role> {
        let lower: Vec<String> = groups.iter().map(|g| g.trim().to_lowercase()).collect();
        let hit = |names: &[String]| lower.iter().any(|g| names.contains(g));
        let legacy = if hit(&self.admin_groups) {
            Some(Role::Admin)
        } else if hit(&self.write_groups) {
            Some(Role::Write)
        } else if hit(&self.readonly_groups) {
            Some(Role::ReadOnly)
        } else {
            None
        };
        let refs: Vec<&str> = lower.iter().map(String::as_str).collect();
        match &self.role_map {
            oidc_roles::Config::Unset => legacy.or(self.default_role.filter(|_| use_default)),
            other => oidc_roles::effective_role(other, legacy, &refs, None),
        }
    }
}

// ------------------------------------------------------------------ pending state (cookie)

#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
pub struct Pending {
    pub state: String,
    pub nonce: String,
    pub verifier: String,
    pub redirect_uri: String,
    pub return_to: String,
    pub exp: i64,
}

impl Pending {
    pub fn new(redirect_uri: &str, return_to: &str, now: i64) -> Pending {
        Pending {
            state: random_b64(32),
            nonce: random_b64(32),
            verifier: random_b64(32),
            redirect_uri: redirect_uri.to_string(),
            return_to: return_to.to_string(),
            exp: now + PENDING_TTL_SECS,
        }
    }
}

fn cookie_key(secret: &str) -> ring::aead::LessSafeKey {
    let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    let derived = ring::hmac::sign(&k, b"veyron-sso-cookie/v1");
    let key = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, derived.as_ref())
        .expect("32-byte key");
    ring::aead::LessSafeKey::new(key)
}

/// Encrypts and authenticates `p`: nonce || ciphertext || tag, URL-safe base64.
pub fn seal(secret: &str, p: &Pending) -> String {
    use rand::RngCore;
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let mut buf = serde_json::to_vec(p).unwrap_or_default();
    let _ = cookie_key(secret).seal_in_place_append_tag(
        ring::aead::Nonce::assume_unique_for_key(nonce),
        ring::aead::Aad::from(COOKIE_NAME.as_bytes()),
        &mut buf,
    );
    let mut out = nonce.to_vec();
    out.extend(buf);
    b64(&out)
}

/// The pending state, or `None` when the cookie is forged, corrupt or expired.
pub fn open(secret: &str, sealed: &str, now: i64) -> Option<Pending> {
    let raw = b64_decode(sealed)?;
    if raw.len() < 12 + 16 {
        return None;
    }
    let (nonce, rest) = raw.split_at(12);
    let mut buf = rest.to_vec();
    let plain = cookie_key(secret)
        .open_in_place(
            ring::aead::Nonce::try_assume_unique_for_key(nonce).ok()?,
            ring::aead::Aad::from(COOKIE_NAME.as_bytes()),
            &mut buf,
        )
        .ok()?;
    let p: Pending = serde_json::from_slice(plain).ok()?;
    (p.exp > now).then_some(p)
}

/// Constant-time string equality.
pub fn ct_eq_str(a: &str, b: &str) -> bool {
    crate::api::scim_token::ct_eq(a.as_bytes(), b.as_bytes())
}

/// Reads one cookie value from a `Cookie` header.
pub fn cookie_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.split(';').find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name).then_some(v)
    })
}

pub fn set_cookie(value: &str, secure: bool) -> String {
    format!(
        "{COOKIE_NAME}={value}; Max-Age={PENDING_TTL_SECS}; Path={COOKIE_PATH}; HttpOnly; SameSite=Lax{}",
        if secure { "; Secure" } else { "" }
    )
}

pub fn clear_cookie(secure: bool) -> String {
    format!(
        "{COOKIE_NAME}=; Max-Age=0; Path={COOKIE_PATH}; HttpOnly; SameSite=Lax{}",
        if secure { "; Secure" } else { "" }
    )
}

/// Where to send the browser after sign-in. Only console paths are allowed; anything else
/// (another host, a scheme, `//host`, backslashes, control characters) falls back to `/console/`.
pub fn safe_return_to(raw: Option<&str>) -> String {
    const DEFAULT: &str = "/console/";
    let Some(r) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
        return DEFAULT.to_string();
    };
    let r = r.split('#').next().unwrap_or(r);
    let rest = match r.strip_prefix("/console") {
        Some(rest) => rest,
        None => return DEFAULT.to_string(),
    };
    let ok_next = rest.is_empty() || rest.starts_with('/') || rest.starts_with('?');
    let bad = r.contains("//")
        || r.contains('\\')
        || r.chars().any(|c| c.is_control() || c == ' ')
        || r.contains("/../")
        || r.ends_with("/..")
        || r.len() > 256
        || r.to_ascii_lowercase().contains("%2f")
        || r.to_ascii_lowercase().contains("%5c")
        || r.to_ascii_lowercase().contains("%2e");
    if ok_next && !bad {
        r.to_string()
    } else {
        DEFAULT.to_string()
    }
}

// ------------------------------------------------------------------ provider endpoints

#[derive(Debug, Clone, PartialEq)]
pub struct Endpoints {
    pub authorization: String,
    pub token: String,
    pub jwks: String,
}

static DISCOVERY: Mutex<Option<(Instant, String, Endpoints)>> = Mutex::new(None);

pub async fn endpoints(cfg: &SsoConfig) -> Result<Endpoints, &'static str> {
    if let (Some(a), Some(t), Some(j)) = (&cfg.authorization_url, &cfg.token_url, &cfg.jwks_url) {
        return Ok(Endpoints {
            authorization: a.clone(),
            token: t.clone(),
            jwks: j.clone(),
        });
    }
    if let Some((at, iss, ep)) = DISCOVERY.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed() < Duration::from_secs(3600)
        && *iss == cfg.issuer
    {
        return Ok(merge(cfg, ep.clone()));
    }
    let client = crate::api::integrations::http_client()
        .await
        .map_err(|_| "idp_unreachable")?;
    let url = format!(
        "{}/.well-known/openid-configuration",
        cfg.issuer.trim_end_matches('/')
    );
    let doc: Value = client
        .get(&url)
        .send()
        .await
        .map_err(|_| "idp_unreachable")?
        .error_for_status()
        .map_err(|_| "idp_unreachable")?
        .json()
        .await
        .map_err(|_| "idp_unreachable")?;
    if doc
        .get("issuer")
        .and_then(Value::as_str)
        .map(|i| i.trim_end_matches('/'))
        != Some(cfg.issuer.trim_end_matches('/'))
        || !discovery_algs_usable(&doc)
    {
        return Err("idp_misconfigured");
    }
    let get = |k: &str| doc.get(k).and_then(Value::as_str).map(str::to_string);
    let ep = Endpoints {
        authorization: get("authorization_endpoint").unwrap_or_default(),
        token: get("token_endpoint").unwrap_or_default(),
        jwks: get("jwks_uri").unwrap_or_default(),
    };
    let ep = merge(cfg, ep);
    if ep.authorization.is_empty() || ep.token.is_empty() || ep.jwks.is_empty() {
        return Err("idp_misconfigured");
    }
    *DISCOVERY.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((Instant::now(), cfg.issuer.clone(), ep.clone()));
    Ok(ep)
}

/// Explicit settings win over discovered ones.
fn merge(cfg: &SsoConfig, ep: Endpoints) -> Endpoints {
    Endpoints {
        authorization: cfg.authorization_url.clone().unwrap_or(ep.authorization),
        token: cfg.token_url.clone().unwrap_or(ep.token),
        jwks: cfg.jwks_url.clone().unwrap_or(ep.jwks),
    }
}

/// The URL the browser is sent to.
pub fn authorization_redirect(cfg: &SsoConfig, ep: &Endpoints, p: &Pending) -> Option<String> {
    let mut url = reqwest::Url::parse(&ep.authorization).ok()?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &cfg.client_id)
        .append_pair("redirect_uri", &p.redirect_uri)
        .append_pair("scope", &cfg.scopes)
        .append_pair("state", &p.state)
        .append_pair("nonce", &p.nonce)
        .append_pair("code_challenge", &pkce_challenge(&p.verifier))
        .append_pair("code_challenge_method", "S256");
    Some(url.to_string())
}

// ------------------------------------------------------------------ token exchange and validation

/// Exchanges the code for an ID token. Errors are short codes; provider response bodies are
/// never logged or returned.
pub async fn exchange_code(
    cfg: &SsoConfig,
    ep: &Endpoints,
    code: &str,
    p: &Pending,
) -> Result<String, &'static str> {
    let client = crate::api::integrations::http_client()
        .await
        .map_err(|_| "idp_unreachable")?;
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", p.redirect_uri.as_str()),
        ("client_id", cfg.client_id.as_str()),
        ("code_verifier", p.verifier.as_str()),
    ];
    if let Some(s) = cfg.client_secret.as_deref() {
        form.push(("client_secret", s));
    }
    let resp = client
        .post(&ep.token)
        .form(&form)
        .send()
        .await
        .map_err(|_| "idp_unreachable")?;
    if !resp.status().is_success() {
        log::warn!("sso: token endpoint answered {}", resp.status().as_u16());
        return Err("code_rejected");
    }
    let v: Value = resp.json().await.map_err(|_| "idp_bad_response")?;
    v.get("id_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or("no_id_token")
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Jwk {
    pub kid: Option<String>,
    pub kty: Option<String>,
    #[serde(rename = "use")]
    pub key_use: Option<String>,
    pub alg: Option<String>,
    pub n: Option<String>,
    pub e: Option<String>,
    pub crv: Option<String>,
    pub x: Option<String>,
    pub y: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Jwks {
    pub keys: Vec<Jwk>,
}

static JWKS: Mutex<Option<(Instant, String, Jwks)>> = Mutex::new(None);
static JWKS_REFRESHED: Mutex<Option<Instant>> = Mutex::new(None);

/// The provider's signing keys; cached 10 minutes, refetched (at most every 30 s) when a token
/// names a key id we do not have.
pub async fn fetch_jwks(url: &str, force: bool) -> Result<Jwks, &'static str> {
    if let Some((at, u, j)) = JWKS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && u == url
        && !force
        && at.elapsed() < Duration::from_secs(600)
    {
        return Ok(j.clone());
    }
    if force
        && JWKS_REFRESHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30))
    {
        return Err("jwks_throttled");
    }
    *JWKS_REFRESHED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    let client = crate::api::integrations::http_client()
        .await
        .map_err(|_| "idp_unreachable")?;
    let jwks: Jwks = client
        .get(url)
        .send()
        .await
        .map_err(|_| "idp_unreachable")?
        .error_for_status()
        .map_err(|_| "idp_unreachable")?
        .json()
        .await
        .map_err(|_| "idp_bad_response")?;
    *JWKS.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((Instant::now(), url.to_string(), jwks.clone()));
    Ok(jwks)
}

/// The ID token algorithms Veyron verifies: RS256 (RSA keys) and ES256 (EC P-256 keys).
pub fn supported_alg(alg: jsonwebtoken::Algorithm) -> bool {
    matches!(
        alg,
        jsonwebtoken::Algorithm::RS256 | jsonwebtoken::Algorithm::ES256
    )
}

/// Does the key's own metadata allow `alg`? `kty` (and `crv` for EC) must fit the algorithm, `use`
/// must be absent or `sig`, and a key-level `alg` must equal the token's.
fn key_allows(k: &Jwk, alg: jsonwebtoken::Algorithm) -> bool {
    use jsonwebtoken::Algorithm;
    let family_ok = match alg {
        Algorithm::RS256 => k.kty.as_deref() == Some("RSA"),
        Algorithm::ES256 => k.kty.as_deref() == Some("EC") && k.crv.as_deref() == Some("P-256"),
        _ => false,
    };
    family_ok
        && k.key_use.as_deref().is_none_or(|u| u == "sig")
        && k.alg.as_deref().is_none_or(|a| a == alg_name(alg))
}

fn alg_name(alg: jsonwebtoken::Algorithm) -> &'static str {
    match alg {
        jsonwebtoken::Algorithm::RS256 => "RS256",
        jsonwebtoken::Algorithm::ES256 => "ES256",
        _ => "",
    }
}

/// Picks the verification key for a token that names `alg` and (maybe) `kid`.
///
/// With a `kid` the key with that id is used, and it must itself allow `alg`
/// (`Err("key_alg_mismatch")` otherwise, so a token cannot pick an algorithm the key does not
/// allow). Without a `kid` there must be exactly one key that allows `alg`.
/// `Err("unknown_signing_key")` means no usable key (the caller may refetch the JWKS).
pub fn select_key<'a>(
    keys: &'a [Jwk],
    alg: jsonwebtoken::Algorithm,
    kid: Option<&str>,
) -> Result<&'a Jwk, &'static str> {
    match kid {
        Some(kid) => {
            let k = keys
                .iter()
                .find(|k| k.kid.as_deref() == Some(kid) && key_allows(k, alg))
                .or_else(|| keys.iter().find(|k| k.kid.as_deref() == Some(kid)));
            match k {
                Some(k) if key_allows(k, alg) => Ok(k),
                Some(_) => Err("key_alg_mismatch"),
                None => Err("unknown_signing_key"),
            }
        }
        None => {
            let mut it = keys.iter().filter(|k| key_allows(k, alg));
            match (it.next(), it.next()) {
                (Some(k), None) => Ok(k),
                _ => Err("unknown_signing_key"),
            }
        }
    }
}

/// Builds the verification key for `alg` from the JWK members. An EC key must carry 32-byte
/// `x` and `y`.
pub fn decoding_key(
    k: &Jwk,
    alg: jsonwebtoken::Algorithm,
) -> Result<jsonwebtoken::DecodingKey, &'static str> {
    use jsonwebtoken::{Algorithm, DecodingKey};
    let bad = "unknown_signing_key";
    match alg {
        Algorithm::RS256 => {
            DecodingKey::from_rsa_components(k.n.as_deref().ok_or(bad)?, k.e.as_deref().ok_or(bad)?)
                .map_err(|_| bad)
        }
        Algorithm::ES256 => {
            let (x, y) = (k.x.as_deref().ok_or(bad)?, k.y.as_deref().ok_or(bad)?);
            if b64_decode(x).is_none_or(|v| v.len() != 32)
                || b64_decode(y).is_none_or(|v| v.len() != 32)
            {
                return Err(bad);
            }
            DecodingKey::from_ec_components(x, y).map_err(|_| bad)
        }
        _ => Err(bad),
    }
}

/// Whether discovery's `id_token_signing_alg_values_supported` leaves us a usable algorithm.
/// An absent list means "not stated" (the OIDC default is RS256) and is accepted.
fn discovery_algs_usable(doc: &Value) -> bool {
    match doc
        .get("id_token_signing_alg_values_supported")
        .and_then(Value::as_array)
    {
        Some(a) => a
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s == "RS256" || s == "ES256"),
        None => true,
    }
}

/// Checks an ID token and returns its claims. Short error codes only.
///
/// Verified: RS256 or ES256 signature (the token's `alg` must be one the selected key allows by its
/// `kty`/`crv`/`alg`/`use`; any other algorithm, including `none` and HMAC, is refused),
/// `iss` equals the configured issuer, `aud` contains the client id (and `azp` equals it when
/// there are several audiences), `exp` and `nbf` with 60 s leeway, and `nonce` equals the one
/// this browser started the flow with.
pub fn validate_id_token(
    cfg: &SsoConfig,
    jwks: &Jwks,
    token: &str,
    expected_nonce: &str,
) -> Result<Value, &'static str> {
    use jsonwebtoken::{Validation, decode, decode_header};
    let header = decode_header(token).map_err(|_| "bad_id_token")?;
    if !supported_alg(header.alg) {
        return Err("bad_id_token_alg");
    }
    let key = select_key(&jwks.keys, header.alg, header.kid.as_deref())?;
    let dk = decoding_key(key, header.alg)?;
    let mut v = Validation::new(header.alg);
    v.set_issuer(&[cfg.issuer.as_str()]);
    v.set_audience(&[cfg.client_id.as_str()]);
    v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    v.leeway = LEEWAY_SECS;
    v.validate_exp = true;
    v.validate_nbf = true;
    let claims = decode::<Value>(token, &dk, &v)
        .map_err(|e| {
            use jsonwebtoken::errors::ErrorKind as K;
            match e.kind() {
                K::ExpiredSignature => "id_token_expired",
                K::InvalidIssuer => "id_token_issuer",
                K::InvalidAudience => "id_token_audience",
                K::InvalidSignature => "id_token_signature",
                _ => "bad_id_token",
            }
        })?
        .claims;
    let multi_aud = matches!(claims.get("aud"), Some(Value::Array(a)) if a.len() > 1);
    if multi_aud && claims.get("azp").and_then(Value::as_str) != Some(cfg.client_id.as_str()) {
        return Err("id_token_azp");
    }
    match claims.get("nonce").and_then(Value::as_str) {
        Some(n) if !expected_nonce.is_empty() && ct_eq_str(n, expected_nonce) => {}
        _ => return Err("nonce_mismatch"),
    }
    Ok(claims)
}

/// Who signed in: a verified e-mail, else `preferred_username`, else `sub`.
pub fn identity_of(claims: &Value) -> Option<String> {
    let verified = match claims.get("email_verified") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.eq_ignore_ascii_case("false"),
        _ => true,
    };
    let pick = |k: &str| {
        claims
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let id = pick("email")
        .filter(|_| verified)
        .or_else(|| pick("preferred_username"))
        .or_else(|| pick("sub"))?;
    (id.chars().count() <= 200 && !id.chars().any(char::is_control)).then(|| id.to_string())
}

/// Groups from the configured claim (array of strings, or one string).
pub fn claim_groups(cfg: &SsoConfig, claims: &Value) -> Vec<String> {
    match claims.get(&cfg.role_claim) {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// What a completed callback yields.
#[derive(Debug, Clone, PartialEq)]
pub struct SignIn {
    pub subject: String,
    pub role: Role,
}

/// Validates the callback and decides who signed in with which role.
/// `dir` is the SCIM directory: a disabled user is refused, and groups pushed over SCIM add to
/// the groups from the token.
pub async fn complete(
    cfg: &SsoConfig,
    ep: &Endpoints,
    pending: &Pending,
    state_param: &str,
    code: &str,
    dir: &crate::api::scim::Directory,
) -> Result<SignIn, &'static str> {
    if code.is_empty() || code.len() > 2048 || !ct_eq_str(state_param, &pending.state) {
        return Err("state_mismatch");
    }
    let id_token = exchange_code(cfg, ep, code, pending).await?;
    let claims = match validate_id_token(
        cfg,
        &fetch_jwks(&ep.jwks, false).await?,
        &id_token,
        &pending.nonce,
    ) {
        Err("unknown_signing_key") => validate_id_token(
            cfg,
            &fetch_jwks(&ep.jwks, true).await?,
            &id_token,
            &pending.nonce,
        )?,
        other => other?,
    };
    let subject = identity_of(&claims).ok_or("no_identity")?;
    let mut groups = claim_groups(cfg, &claims);
    if let Some(u) = dir.find_identity(&subject) {
        if !u.active {
            return Err("user_disabled");
        }
        groups.extend(dir.group_names_of(&u.id));
    }
    let role = cfg.role_for(&groups).ok_or("no_role")?;
    Ok(SignIn { subject, role })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{Algorithm, EncodingKey, Header};
    use serde_json::json;

    // TEST ONLY: a throwaway RSA key generated for these tests. It protects nothing.
    const TEST_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAwLP11e/NWmuSZTB+M/hRFwLxCpz72WMUW2B6F8ZLcez9anNy\nPw+y6TAI35+5lrbieIl5SL8hmi40MWBg/AQX3wSZjBNGoyXX53r+HjXz5D/RRwuB\nYaAryHDhesWBf/9oTSnMebMEoXwpHzRWKlXNaZKuQNSLU7ILnCvqAEEpbBday87Q\nAIXWZLZt99Fk213FEdJ3eEjBLKVHSAhOGQIK13XRu58Zv8W8jivoo9me5NcqXCic\n38lbaQugjE0gBc2W5oawlC4HOKe/q4WRWn0Nyy6jUaOwlmiZYut9fXssbxkZ+GI3\nBFPoyjFTRLnqmVTTug+xbaOvH7PABUOKxl5ynwIDAQABAoIBADqFTFZ8fToE6g/1\n0pW4xvN8jrQA6ZDigHehjGJ080t1Q55U0fCptVUQo9k5mfRVtOATK7R2at92QZ5v\nHPTbz14IeRLrdautHeyr0slc7CS4ZrczHMcHi9RSx37vxPyYlVW9qF2bCoB6Asj5\nrWMs7HUvuOByS5+Otezm/yi1oT00MNz5QClQNGohu9bBMzPZFNhQLms22YNZpd1+\nfTGQcRFgONA7ffKUtLd0Wn4lBwFUXXKsvkjL3C9Vt/5M/RknQh2aTEvU6TMhwav7\na/DsvnexkHZ1fdLh2vgssXUvGJ4k5w4jxVk21yAzBuRQxb8T6LLgEysB9pDbOvin\nG1sAPs0CgYEA9kAP/q47f/oDbvwpnswLw3LzRfT2j7hsPfkpR8M1qziR9qVce/7m\n8jM4KpM79ovwnV1TKbAr3SDVER8wRPsPbHt2w9xlZh18p3DU9Mh1Gj8zXXqbr/cd\nczJLg3hicQbVrSCXVv6STPrxpHU31X+zIaWJFPS8YGO3XFuj4WeB0+0CgYEAyFUn\nk4PsQBh94uQabrB17ew3B6PIeCHKQo0+jBZZ7qzzoss9saUG58h4gWrSXfbOCY0K\nmWNB0i7ZX0ZBNPnmpclFD9MyqaIwUCCkRvo/ri96njZ/tJ/jrVM8gfReMxxnwn7C\nUlBylQy5Xor63m3ayH8ILTwKvk0jQZWYbsKfpzsCgYBeS9nUJNQUBaEa9uTZMjmu\n9m3B9DQWhQCuGqN8H3yFvHvofxoTQWEejg6L/yWPG7dgC0S1SgkB/Hiavd62C420\ndPLdvZ/2ooQBemuR8NEm49y/hxvnHjHg0vmntom7zmo0ia5qWcGcSNwPpfNjhisK\nT2FW7QDVyFmGvHDc9833YQKBgDzYaEHMorfA+JMuFr0hyV+vC/O9EgkyshzOi32+\n2Ce+zezW7/EBn3xMjhU4nZY+fMu3081MsVQmOI1QaEOv1xbpb5lj2xJcmXHsyBhq\nr2a3MvXUtarlmSAulMUftHCvovAW0exwVKzihXaqnZFrKjUVKCWdA+JSyW+FARw6\n7oS7AoGBANshxxer8TnLdojUFFhpYAdhKYJwU7UwoxNmzg6tChoIRcxiWT9buZqS\naXkrcI+s+2VsXhcWaNxn/fzy2evZgDgSYdV4Ncy9VD7+bsAdcwUE2tdX065qHD8u\ni3PD3ryV6DxlgQGT1U8j4vl/NGTx4Z0t+iHI5y/l1jOdN50ok56a\n-----END RSA PRIVATE KEY-----\n";
    const TEST_N: &str = "wLP11e_NWmuSZTB-M_hRFwLxCpz72WMUW2B6F8ZLcez9anNyPw-y6TAI35-5lrbieIl5SL8hmi40MWBg_AQX3wSZjBNGoyXX53r-HjXz5D_RRwuBYaAryHDhesWBf_9oTSnMebMEoXwpHzRWKlXNaZKuQNSLU7ILnCvqAEEpbBday87QAIXWZLZt99Fk213FEdJ3eEjBLKVHSAhOGQIK13XRu58Zv8W8jivoo9me5NcqXCic38lbaQugjE0gBc2W5oawlC4HOKe_q4WRWn0Nyy6jUaOwlmiZYut9fXssbxkZ-GI3BFPoyjFTRLnqmVTTug-xbaOvH7PABUOKxl5ynw";
    const ISS: &str = "https://idp.example.test/realms/veyron";
    const CID: &str = "veyron-console";

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(a, _)| *a == k)
                .map(|(_, v)| v.to_string())
        }
    }

    const BASE: &[(&str, &str)] = &[
        ("VEYRON_OIDC_ISSUER", ISS),
        ("VEYRON_OIDC_CLIENT_ID", CID),
        (
            "VEYRON_OIDC_REDIRECT_URIS",
            "https://veyron.example.test/api/v1/auth/sso/callback",
        ),
    ];

    fn cfg() -> SsoConfig {
        SsoConfig::from_lookup(&env(BASE)).expect("configured")
    }

    fn jwks() -> Jwks {
        Jwks {
            keys: vec![Jwk {
                kid: Some("k1".into()),
                kty: Some("RSA".into()),
                key_use: Some("sig".into()),
                n: Some(TEST_N.into()),
                e: Some("AQAB".into()),
                ..Default::default()
            }],
        }
    }

    fn now() -> i64 {
        chrono::Utc::now().timestamp()
    }

    fn id_token(claims: Value, kid: Option<&str>) -> String {
        let mut h = Header::new(Algorithm::RS256);
        h.kid = kid.map(str::to_string);
        jsonwebtoken::encode(
            &h,
            &claims,
            &EncodingKey::from_rsa_pem(TEST_KEY.as_bytes()).unwrap(),
        )
        .unwrap()
    }

    fn good(nonce: &str) -> Value {
        json!({"iss": ISS, "aud": CID, "sub": "u-1", "exp": now() + 300, "iat": now(), "nonce": nonce,
               "email": "alice@example.com", "groups": ["Veyron-Write"]})
    }

    #[test]
    fn config_is_off_unless_complete_and_safe() {
        assert!(SsoConfig::from_lookup(&|_| None).is_none());
        let no_redirect: &[(&str, &str)] =
            &[("VEYRON_OIDC_ISSUER", ISS), ("VEYRON_OIDC_CLIENT_ID", CID)];
        assert!(SsoConfig::from_lookup(&env(no_redirect)).is_none());
        let plain_http: &[(&str, &str)] = &[
            ("VEYRON_OIDC_ISSUER", ISS),
            ("VEYRON_OIDC_CLIENT_ID", CID),
            ("VEYRON_OIDC_REDIRECT_URIS", "http://veyron.example.test/cb"),
        ];
        assert!(
            SsoConfig::from_lookup(&env(plain_http)).is_none(),
            "plain http is only for localhost"
        );
        let frag: &[(&str, &str)] = &[
            ("VEYRON_OIDC_ISSUER", ISS),
            ("VEYRON_OIDC_CLIENT_ID", CID),
            ("VEYRON_OIDC_REDIRECT_URIS", "https://a.test/cb#x"),
        ];
        assert!(SsoConfig::from_lookup(&env(frag)).is_none());
        let local: &[(&str, &str)] = &[
            ("VEYRON_OIDC_ISSUER", ISS),
            ("VEYRON_OIDC_CLIENT_ID", CID),
            ("VEYRON_OIDC_REDIRECT_URIS", "http://localhost:8080/cb"),
        ];
        assert!(SsoConfig::from_lookup(&env(local)).is_some());
        let c = cfg();
        assert_eq!(
            c.default_role,
            Some(Role::ReadOnly),
            "least privilege by default"
        );
        assert_eq!(c.provider_name, "SSO");
        assert!(c.client_secret.is_none());
    }

    #[test]
    fn redirect_uri_allow_list_is_exact() {
        let c = cfg();
        let ok = "https://veyron.example.test/api/v1/auth/sso/callback";
        assert_eq!(c.pick_redirect_uri(None).unwrap(), ok);
        assert_eq!(c.pick_redirect_uri(Some(ok)).unwrap(), ok);
        for bad in [
            "https://evil.test/cb",
            "https://veyron.example.test/api/v1/auth/sso/callback/",
            "https://veyron.example.test/api/v1/auth/sso/callback?x=1",
            "https://veyron.example.test.evil.test/api/v1/auth/sso/callback",
        ] {
            assert!(c.pick_redirect_uri(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn role_mapping_and_least_privilege() {
        let g = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = cfg();
        assert_eq!(c.role_for(&g(&["VEYRON-ADMINS"])), Some(Role::Admin));
        assert_eq!(
            c.role_for(&g(&["veyron-write", "veyron-readonly"])),
            Some(Role::Write)
        );
        assert_eq!(c.role_for(&g(&["veyron-readonly"])), Some(Role::ReadOnly));
        assert_eq!(
            c.role_for(&g(&["sysadmin-readers", "admin"])),
            Some(Role::ReadOnly),
            "no substring matching: unmatched groups get the default"
        );
        assert_eq!(c.role_for(&[]), Some(Role::ReadOnly));
        let deny = SsoConfig {
            default_role: None,
            ..cfg()
        };
        assert_eq!(deny.role_for(&g(&["random"])), None);
        assert_eq!(deny.role_for(&g(&["veyron-admins"])), Some(Role::Admin));
        let mapped = SsoConfig {
            role_map: oidc_roles::parse_config(Some(r#"{"*":{"ops":"write"}}"#)),
            ..cfg()
        };
        assert_eq!(mapped.role_for(&g(&["ops"])), Some(Role::Write));
        assert_eq!(
            mapped.role_for(&g(&["random"])),
            None,
            "a role map denies by default"
        );
        let broken = SsoConfig {
            role_map: oidc_roles::parse_config(Some("nope")),
            ..cfg()
        };
        assert_eq!(
            broken.role_for(&g(&["veyron-admins"])),
            None,
            "an invalid map denies everyone"
        );
    }

    #[test]
    fn sealed_cookie_roundtrips_and_resists_tampering() {
        let p = Pending::new("https://a.test/cb", "/console/", 1000);
        let s = seal("secret-one", &p);
        assert_eq!(open("secret-one", &s, 1001), Some(p.clone()));
        assert_eq!(open("secret-two", &s, 1001), None, "wrong key");
        assert_eq!(
            open("secret-one", &s, 1000 + PENDING_TTL_SECS + 1),
            None,
            "expired"
        );
        let mut raw = b64_decode(&s).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 1;
        assert_eq!(open("secret-one", &b64(&raw), 1001), None, "tampered");
        assert_eq!(open("secret-one", "", 1001), None);
        assert_eq!(open("secret-one", "AAAA", 1001), None);
        assert!(
            !s.contains(&p.verifier),
            "the verifier is not readable in the cookie"
        );
        assert_ne!(seal("secret-one", &p), s, "fresh nonce each time");
    }

    #[test]
    fn cookie_header_parsing_and_flags() {
        assert_eq!(
            cookie_value("a=1; veyron_sso=xyz; b=2", COOKIE_NAME),
            Some("xyz")
        );
        assert_eq!(cookie_value("a=1", COOKIE_NAME), None);
        let c = set_cookie("v", true);
        assert!(
            c.contains("HttpOnly")
                && c.contains("SameSite=Lax")
                && c.contains("Secure")
                && c.contains("Path=/api/v1/auth/sso")
        );
        assert!(!set_cookie("v", false).contains("Secure"));
        assert!(clear_cookie(true).contains("Max-Age=0"));
    }

    #[test]
    fn return_to_cannot_leave_the_console() {
        assert_eq!(safe_return_to(None), "/console/");
        assert_eq!(safe_return_to(Some("/console/#x")), "/console/");
        assert_eq!(
            safe_return_to(Some("/console/machines?x=1")),
            "/console/machines?x=1"
        );
        assert_eq!(safe_return_to(Some("/console")), "/console");
        for bad in [
            "https://evil.test",
            "//evil.test",
            "/\\evil.test",
            "/console//evil.test",
            "/consolex",
            "/console\\..\\x",
            "/console/../api/v1/vms",
            "javascript:alert(1)",
            "/console/%2F%2Fevil.test",
            "/console/%5Cevil",
            "/console/a b",
            "/console/\nSet-Cookie: x=1",
            "evil.test",
            "/api/v1/vms",
            "//console/",
            "/console/%2e%2e/x",
        ] {
            assert_eq!(safe_return_to(Some(bad)), "/console/", "{bad:?}");
        }
        assert_eq!(
            safe_return_to(Some(&format!("/console/{}", "a".repeat(300)))),
            "/console/"
        );
    }

    #[test]
    fn authorization_redirect_carries_pkce_state_nonce_and_no_secret() {
        let c = SsoConfig {
            client_secret: Some("s3cret-value".into()),
            ..cfg()
        };
        let ep = Endpoints {
            authorization: format!("{ISS}/auth"),
            token: String::new(),
            jwks: String::new(),
        };
        let p = Pending::new(
            "https://veyron.example.test/api/v1/auth/sso/callback",
            "/console/",
            0,
        );
        let u = authorization_redirect(&c, &ep, &p).unwrap();
        let url = reqwest::Url::parse(&u).unwrap();
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["client_id"], CID);
        assert_eq!(q["state"], p.state);
        assert_eq!(q["nonce"], p.nonce);
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["code_challenge"], pkce_challenge(&p.verifier));
        assert!(!u.contains(&p.verifier) && !u.contains("s3cret-value"));
        assert_eq!(q["redirect_uri"], p.redirect_uri);
    }

    /// BASE plus one extra setting.
    fn with(ek: &str, ev: &str) -> impl Fn(&str) -> Option<String> {
        let (ek, ev) = (ek.to_string(), ev.to_string());
        move |k| {
            if k == ek {
                Some(ev.clone())
            } else {
                env(BASE)(k)
            }
        }
    }

    #[test]
    fn client_secret_is_trimmed_so_a_from_file_newline_does_not_break_the_exchange() {
        // `kubectl create secret --from-file` and `$(cat file)` style values end in a newline.
        let c = SsoConfig::from_lookup(&with("VEYRON_OIDC_CLIENT_SECRET", "  s3cret-value\r\n"))
            .unwrap();
        assert_eq!(c.client_secret.as_deref(), Some("s3cret-value"));
        let c = SsoConfig::from_lookup(&with("VEYRON_OIDC_CLIENT_SECRET", "\n")).unwrap();
        assert_eq!(
            c.client_secret, None,
            "whitespace only means a public client"
        );
    }

    #[test]
    fn scopes_default_unchanged_and_configurable() {
        assert_eq!(cfg().scopes, "openid profile email");
        assert_eq!(parse_scopes(None), "openid profile email");
        assert_eq!(
            parse_scopes(Some("openid, profile email groups groups")),
            "openid profile email groups"
        );
        // no `openid`, or something that is not a scope token: keep the default
        assert_eq!(parse_scopes(Some("profile groups")), DEFAULT_SCOPES);
        assert_eq!(parse_scopes(Some("openid a&b=c")), DEFAULT_SCOPES);
        let c = SsoConfig::from_lookup(&with("VEYRON_OIDC_SCOPES", "openid profile email groups"))
            .unwrap();
        let ep = Endpoints {
            authorization: format!("{ISS}/auth"),
            token: String::new(),
            jwks: String::new(),
        };
        let p = Pending::new(
            "https://veyron.example.test/api/v1/auth/sso/callback",
            "/console/",
            0,
        );
        let u = authorization_redirect(&c, &ep, &p).unwrap();
        let q: std::collections::HashMap<_, _> = reqwest::Url::parse(&u)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(q["scope"], "openid profile email groups");
        let u = authorization_redirect(&cfg(), &ep, &p).unwrap();
        let q: std::collections::HashMap<_, _> = reqwest::Url::parse(&u)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(q["scope"], "openid profile email");
    }

    #[test]
    fn pkce_matches_rfc7636_example() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn id_token_good_path_and_every_check() {
        let c = cfg();
        let k = jwks();
        let ok = validate_id_token(&c, &k, &id_token(good("n1"), Some("k1")), "n1").unwrap();
        assert_eq!(ok["sub"], "u-1");
        // single RSA key, no kid in the token
        assert!(validate_id_token(&c, &k, &id_token(good("n1"), None), "n1").is_ok());
        let cases: Vec<(&str, Value, &str)> = vec![
            (
                "issuer",
                {
                    let mut v = good("n1");
                    v["iss"] = json!("https://evil.test");
                    v
                },
                "id_token_issuer",
            ),
            (
                "audience",
                {
                    let mut v = good("n1");
                    v["aud"] = json!("other");
                    v
                },
                "id_token_audience",
            ),
            (
                "expired",
                {
                    let mut v = good("n1");
                    v["exp"] = json!(now() - 3600);
                    v
                },
                "id_token_expired",
            ),
            ("nonce", good("other"), "nonce_mismatch"),
            (
                "no nonce",
                {
                    let mut v = good("n1");
                    v.as_object_mut().unwrap().remove("nonce");
                    v
                },
                "nonce_mismatch",
            ),
            (
                "azp",
                {
                    let mut v = good("n1");
                    v["aud"] = json!([CID, "second"]);
                    v["azp"] = json!("second");
                    v
                },
                "id_token_azp",
            ),
            (
                "no exp",
                {
                    let mut v = good("n1");
                    v.as_object_mut().unwrap().remove("exp");
                    v
                },
                "bad_id_token",
            ),
            (
                "no sub",
                {
                    let mut v = good("n1");
                    v.as_object_mut().unwrap().remove("sub");
                    v
                },
                "bad_id_token",
            ),
        ];
        for (name, claims, want) in cases {
            assert_eq!(
                validate_id_token(&c, &k, &id_token(claims, Some("k1")), "n1").unwrap_err(),
                want,
                "{name}"
            );
        }
        let multi = {
            let mut v = good("n1");
            v["aud"] = json!(["x", CID]);
            v["azp"] = json!(CID);
            v
        };
        assert!(validate_id_token(&c, &k, &id_token(multi, Some("k1")), "n1").is_ok());
        assert_eq!(
            validate_id_token(&c, &k, &id_token(good("n1"), Some("zz")), "n1").unwrap_err(),
            "unknown_signing_key"
        );
        assert_eq!(
            validate_id_token(&c, &k, &id_token(good("n1"), Some("k1")), "").unwrap_err(),
            "nonce_mismatch"
        );
    }

    #[test]
    fn id_token_rejects_forgeries() {
        let c = cfg();
        let k = jwks();
        // HS256 signed with the public modulus as the secret (algorithm confusion).
        let hs = jsonwebtoken::encode(
            &Header::new(Algorithm::HS256),
            &good("n1"),
            &EncodingKey::from_secret(TEST_N.as_bytes()),
        )
        .unwrap();
        assert_eq!(
            validate_id_token(&c, &k, &hs, "n1").unwrap_err(),
            "bad_id_token_alg"
        );
        // alg none
        let h = b64(br#"{"alg":"none","typ":"JWT"}"#);
        let p = b64(good("n1").to_string().as_bytes());
        assert!(validate_id_token(&c, &k, &format!("{h}.{p}."), "n1").is_err());
        // payload swapped under a valid signature
        let real = id_token(good("n1"), Some("k1"));
        let mut parts: Vec<&str> = real.split('.').collect();
        let forged = b64(
            json!({"iss": ISS, "aud": CID, "sub": "admin", "exp": now() + 300, "nonce": "n1"})
                .to_string()
                .as_bytes(),
        );
        parts[1] = &forged;
        assert_eq!(
            validate_id_token(&c, &k, &parts.join("."), "n1").unwrap_err(),
            "id_token_signature"
        );
        assert!(validate_id_token(&c, &k, "garbage", "n1").is_err());
        assert!(validate_id_token(&c, &Jwks::default(), &real, "n1").is_err());
    }

    #[test]
    fn identity_prefers_verified_email() {
        assert_eq!(
            identity_of(&json!({"email": "a@x.test", "sub": "s"})).as_deref(),
            Some("a@x.test")
        );
        assert_eq!(identity_of(&json!({"email": "a@x.test", "email_verified": false, "preferred_username": "al", "sub": "s"})).as_deref(), Some("al"));
        assert_eq!(
            identity_of(&json!({"email": "a@x.test", "email_verified": "false", "sub": "s"}))
                .as_deref(),
            Some("s")
        );
        assert_eq!(identity_of(&json!({"sub": "s"})).as_deref(), Some("s"));
        assert_eq!(identity_of(&json!({})), None);
        assert_eq!(identity_of(&json!({"sub": "a\nb"})), None);
    }

    // TEST ONLY: throwaway P-256 keys (A signs, B is "the wrong key"). They protect nothing.
    const EC_A_PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgU9janM33hpyOWBRF\nszU9UHclln2VC8NPWH7G0zIZPcOhRANCAAQVcVG9irt0GCUt9wdh9yrR6LNhc8F7\n3BH35Jg/9ws2jGispzeDYAp7DMEk2at7LRG3ebB5KHBhMkilPlUq4KrT\n-----END PRIVATE KEY-----\n";
    const EC_A_X: &str = "FXFRvYq7dBglLfcHYfcq0eizYXPBe9wR9-SYP_cLNow";
    const EC_A_Y: &str = "aKynN4NgCnsMwSTZq3stEbd5sHkocGEySKU-VSrgqtM";
    const EC_B_PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg3uVT0CDMh7eAzLAr\n3Wdyi74maJm53ecMcnMQco9lbHmhRANCAAQp2+DceL+bbJMBQRzc0LBGiOrhXJUM\nqTPEOsZIBOvxgjWpPwkW0D2TeyGQ0JSo4YbRbrVZqQUgEF1Paa3bPANS\n-----END PRIVATE KEY-----\n";
    const EC_B_X: &str = "Kdvg3Hi_m2yTAUEc3NCwRojq4VyVDKkzxDrGSATr8YI";
    const EC_B_Y: &str = "Nak_CRbQPZN7IZDQlKjhhtFutVmpBSAQXU9prds8A1I";

    fn ec_jwk(kid: &str, x: &str, y: &str) -> Jwk {
        Jwk {
            kid: Some(kid.into()),
            kty: Some("EC".into()),
            key_use: Some("sig".into()),
            alg: Some("ES256".into()),
            crv: Some("P-256".into()),
            x: Some(x.into()),
            y: Some(y.into()),
            ..Default::default()
        }
    }

    fn ec_jwks() -> Jwks {
        Jwks {
            keys: vec![ec_jwk("e1", EC_A_X, EC_A_Y)],
        }
    }

    fn es_token(claims: Value, kid: Option<&str>, pem: &str) -> String {
        let mut h = Header::new(Algorithm::ES256);
        h.kid = kid.map(str::to_string);
        jsonwebtoken::encode(
            &h,
            &claims,
            &EncodingKey::from_ec_pem(pem.as_bytes()).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn es256_valid_token_is_accepted() {
        let t = es_token(good("n1"), Some("e1"), EC_A_PEM);
        let c = validate_id_token(&cfg(), &ec_jwks(), &t, "n1").unwrap();
        assert_eq!(c["sub"], "u-1");
        // no kid: exactly one EC key allows ES256
        let t = es_token(good("n1"), None, EC_A_PEM);
        assert!(validate_id_token(&cfg(), &ec_jwks(), &t, "n1").is_ok());
        // a key without alg/use members is fine too
        let mut k = ec_jwks();
        k.keys[0].alg = None;
        k.keys[0].key_use = None;
        let t = es_token(good("n1"), Some("e1"), EC_A_PEM);
        assert!(validate_id_token(&cfg(), &k, &t, "n1").is_ok());
    }

    #[test]
    fn es256_claim_checks_are_unchanged() {
        let (c, k) = (cfg(), ec_jwks());
        let tok = |v: Value| es_token(v, Some("e1"), EC_A_PEM);
        let mut expired = good("n1");
        expired["exp"] = json!(now() - 3600);
        assert_eq!(
            validate_id_token(&c, &k, &tok(expired), "n1").unwrap_err(),
            "id_token_expired"
        );
        let mut not_yet = good("n1");
        not_yet["nbf"] = json!(now() + 3600);
        assert!(validate_id_token(&c, &k, &tok(not_yet), "n1").is_err());
        let mut iss = good("n1");
        iss["iss"] = json!("https://evil.test");
        assert_eq!(
            validate_id_token(&c, &k, &tok(iss), "n1").unwrap_err(),
            "id_token_issuer"
        );
        let mut aud = good("n1");
        aud["aud"] = json!("someone-else");
        assert_eq!(
            validate_id_token(&c, &k, &tok(aud), "n1").unwrap_err(),
            "id_token_audience"
        );
        assert_eq!(
            validate_id_token(&c, &k, &tok(good("n1")), "other").unwrap_err(),
            "nonce_mismatch"
        );
    }

    #[test]
    fn es256_wrong_key_and_tampered_payload_are_refused() {
        let (c, k) = (cfg(), ec_jwks());
        // signed by key B, published key is A
        let t = es_token(good("n1"), Some("e1"), EC_B_PEM);
        assert_eq!(
            validate_id_token(&c, &k, &t, "n1").unwrap_err(),
            "id_token_signature"
        );
        // payload swapped under a valid signature
        let real = es_token(good("n1"), Some("e1"), EC_A_PEM);
        let mut parts: Vec<&str> = real.split('.').collect();
        let forged = b64(
            json!({"iss": ISS, "aud": CID, "sub": "admin", "exp": now() + 300, "nonce": "n1"})
                .to_string()
                .as_bytes(),
        );
        parts[1] = &forged;
        assert_eq!(
            validate_id_token(&c, &k, &parts.join("."), "n1").unwrap_err(),
            "id_token_signature"
        );
        // a malformed key (short x) is unusable, not a panic
        let mut bad = ec_jwks();
        bad.keys[0].x = Some("AAAA".into());
        assert_eq!(
            validate_id_token(&c, &bad, &real, "n1").unwrap_err(),
            "unknown_signing_key"
        );
    }

    #[test]
    fn alg_must_fit_the_key_type() {
        let c = cfg();
        // ES256 token whose kid names the RSA key
        let mixed = Jwks {
            keys: vec![jwks().keys.remove(0), ec_jwk("e1", EC_A_X, EC_A_Y)],
        };
        let es_on_rsa = es_token(good("n1"), Some("k1"), EC_A_PEM);
        assert_eq!(
            validate_id_token(&c, &mixed, &es_on_rsa, "n1").unwrap_err(),
            "key_alg_mismatch"
        );
        // RS256 token whose kid names the EC key
        let rs_on_ec = id_token(good("n1"), Some("e1"));
        assert_eq!(
            validate_id_token(&c, &mixed, &rs_on_ec, "n1").unwrap_err(),
            "key_alg_mismatch"
        );
        // key-level alg pins the algorithm
        let mut pinned = ec_jwks();
        pinned.keys[0].alg = Some("RS256".into());
        let t = es_token(good("n1"), Some("e1"), EC_A_PEM);
        assert_eq!(
            validate_id_token(&c, &pinned, &t, "n1").unwrap_err(),
            "key_alg_mismatch"
        );
        // key meant for encryption, or another curve, is not a signing key for ES256
        let mut enc = ec_jwks();
        enc.keys[0].key_use = Some("enc".into());
        assert!(validate_id_token(&c, &enc, &t, "n1").is_err());
        let mut p384 = ec_jwks();
        p384.keys[0].crv = Some("P-384".into());
        assert!(validate_id_token(&c, &p384, &t, "n1").is_err());
    }

    #[test]
    fn es256_rejects_none_and_hmac_confusion() {
        let (c, k) = (cfg(), ec_jwks());
        // HS256 with the public point (and x) as the secret
        let mut point = vec![4u8];
        point.extend(b64_decode(EC_A_X).unwrap());
        point.extend(b64_decode(EC_A_Y).unwrap());
        for secret in [point.as_slice(), EC_A_X.as_bytes()] {
            let mut h = Header::new(Algorithm::HS256);
            h.kid = Some("e1".into());
            let hs =
                jsonwebtoken::encode(&h, &good("n1"), &EncodingKey::from_secret(secret)).unwrap();
            assert_eq!(
                validate_id_token(&c, &k, &hs, "n1").unwrap_err(),
                "bad_id_token_alg"
            );
        }
        // ES384 / PS256 / EdDSA headers are not on the list either
        for alg in ["ES384", "PS256", "EdDSA", "RS512", "none", "None", "HS512"] {
            let h = b64(format!(r#"{{"alg":"{alg}","kid":"e1"}}"#).as_bytes());
            let p = b64(good("n1").to_string().as_bytes());
            assert!(
                validate_id_token(&c, &k, &format!("{h}.{p}.AAAA"), "n1").is_err(),
                "{alg}"
            );
        }
        let h = b64(br#"{"alg":"none","typ":"JWT"}"#);
        let p = b64(good("n1").to_string().as_bytes());
        assert!(validate_id_token(&c, &k, &format!("{h}.{p}."), "n1").is_err());
    }

    #[test]
    fn mixed_jwks_selects_by_kid_and_alg() {
        let (c, rsa) = (cfg(), jwks().keys.remove(0));
        let mixed = Jwks {
            keys: vec![
                rsa,
                ec_jwk("e0", EC_B_X, EC_B_Y),
                ec_jwk("e1", EC_A_X, EC_A_Y),
            ],
        };
        assert!(
            validate_id_token(
                &c,
                &mixed,
                &es_token(good("n1"), Some("e1"), EC_A_PEM),
                "n1"
            )
            .is_ok()
        );
        assert!(
            validate_id_token(
                &c,
                &mixed,
                &es_token(good("n1"), Some("e0"), EC_B_PEM),
                "n1"
            )
            .is_ok()
        );
        assert!(validate_id_token(&c, &mixed, &id_token(good("n1"), Some("k1")), "n1").is_ok());
        // the right kid with the other EC key's signature fails
        assert_eq!(
            validate_id_token(
                &c,
                &mixed,
                &es_token(good("n1"), Some("e0"), EC_A_PEM),
                "n1"
            )
            .unwrap_err(),
            "id_token_signature"
        );
        assert_eq!(
            validate_id_token(
                &c,
                &mixed,
                &es_token(good("n1"), Some("zz"), EC_A_PEM),
                "n1"
            )
            .unwrap_err(),
            "unknown_signing_key"
        );
        // no kid: two EC keys are ambiguous, one RSA key among them is not
        assert_eq!(
            validate_id_token(&c, &mixed, &es_token(good("n1"), None, EC_A_PEM), "n1").unwrap_err(),
            "unknown_signing_key"
        );
        assert!(validate_id_token(&c, &mixed, &id_token(good("n1"), None), "n1").is_ok());
    }

    #[test]
    fn discovery_signing_algs() {
        assert!(discovery_algs_usable(&json!({})));
        assert!(discovery_algs_usable(
            &json!({"id_token_signing_alg_values_supported": ["ES256"]})
        ));
        assert!(discovery_algs_usable(
            &json!({"id_token_signing_alg_values_supported": ["PS256", "RS256"]})
        ));
        assert!(!discovery_algs_usable(
            &json!({"id_token_signing_alg_values_supported": ["PS256", "EdDSA"]})
        ));
    }

    #[test]
    fn bearer_verifier_accepts_es256_and_refuses_confusion() {
        let k = ec_jwks();
        let t = es_token(good("n1"), Some("e1"), EC_A_PEM);
        let claims = crate::api::oidc::verify_with_jwks(&t, &k).expect("valid ES256 bearer");
        assert_eq!(claims["sub"], "u-1");
        let wrong = es_token(good("n1"), Some("e1"), EC_B_PEM);
        assert!(crate::api::oidc::verify_with_jwks(&wrong, &k).is_none());
        let mut expired = good("n1");
        expired["exp"] = json!(now() - 3600);
        assert!(
            crate::api::oidc::verify_with_jwks(&es_token(expired, Some("e1"), EC_A_PEM), &k)
                .is_none()
        );
        let hs = jsonwebtoken::encode(
            &Header::new(Algorithm::HS256),
            &good("n1"),
            &EncodingKey::from_secret(EC_A_X.as_bytes()),
        )
        .unwrap();
        assert!(crate::api::oidc::verify_with_jwks(&hs, &k).is_none());
        let rsa = id_token(good("n1"), Some("k1"));
        assert!(crate::api::oidc::verify_with_jwks(&rsa, &jwks()).is_some());
        assert!(crate::api::oidc::verify_with_jwks(&rsa, &k).is_none());
    }

    #[test]
    fn singular_redirect_uri_is_accepted_as_fallback() {
        const SINGULAR: &[(&str, &str)] = &[
            ("VEYRON_OIDC_ISSUER", ISS),
            ("VEYRON_OIDC_CLIENT_ID", CID),
            ("VEYRON_OIDC_REDIRECT_URI", "https://a.test/cb"),
        ];
        let c = SsoConfig::from_lookup(&env(SINGULAR)).expect("singular works");
        assert_eq!(c.redirect_uris, vec!["https://a.test/cb".to_string()]);
        // The plural wins when both are set.
        const BOTH: &[(&str, &str)] = &[
            ("VEYRON_OIDC_ISSUER", ISS),
            ("VEYRON_OIDC_CLIENT_ID", CID),
            ("VEYRON_OIDC_REDIRECT_URI", "https://old.test/cb"),
            (
                "VEYRON_OIDC_REDIRECT_URIS",
                "https://a.test/cb, https://b.test/cb",
            ),
        ];
        let c = SsoConfig::from_lookup(&env(BOTH)).unwrap();
        assert_eq!(c.redirect_uris.len(), 2);
        // A legacy relative value such as `/console` is not a valid allow-list entry: SSO stays off.
        const REL: &[(&str, &str)] = &[
            ("VEYRON_OIDC_ISSUER", ISS),
            ("VEYRON_OIDC_CLIENT_ID", CID),
            ("VEYRON_OIDC_REDIRECT_URI", "/console"),
        ];
        assert!(SsoConfig::from_lookup(&env(REL)).is_none());
    }

    /// Live check against a real Haven (`haven-idp dev`): discovery (which lists only ES256),
    /// the JWKS endpoint and a Haven-issued ID token. Not part of CI. Needs `HAVEN_E2E_DIR` with
    /// `id_token`, `nonce` (the files a sign-in script wrote) and `HAVEN_E2E_ISSUER`.
    /// Run: `HAVEN_E2E_DIR=... HAVEN_E2E_ISSUER=... cargo test --lib haven_live -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn haven_live_es256_id_token_verifies() {
        let dir = std::env::var("HAVEN_E2E_DIR").expect("HAVEN_E2E_DIR");
        let iss = std::env::var("HAVEN_E2E_ISSUER").expect("HAVEN_E2E_ISSUER");
        let read = |f: &str| std::fs::read_to_string(format!("{dir}/{f}")).unwrap();
        let (token, nonce) = (read("id_token"), read("nonce"));
        let lookup = move |k: &str| match k {
            "VEYRON_OIDC_ISSUER" => Some(iss.clone()),
            "VEYRON_OIDC_CLIENT_ID" => Some("veyron".to_string()),
            "VEYRON_OIDC_REDIRECT_URIS" => {
                Some("http://127.0.0.1:18443/api/v1/auth/sso/callback".to_string())
            }
            _ => None,
        };
        let cfg = SsoConfig::from_lookup(&lookup).unwrap();
        let ep = endpoints(&cfg)
            .await
            .expect("discovery accepts an ES256-only list");
        let keys = fetch_jwks(&ep.jwks, true).await.expect("jwks");
        assert!(keys.keys.iter().any(|k| k.kty.as_deref() == Some("EC")));
        let claims = validate_id_token(&cfg, &keys, token.trim(), nonce.trim()).unwrap();
        assert_eq!(claims["aud"], "veyron");
        let mut parts: Vec<String> = token.trim().split('.').map(str::to_string).collect();
        parts[1] = b64(json!({"sub": "admin"}).to_string().as_bytes());
        assert!(validate_id_token(&cfg, &keys, &parts.join("."), nonce.trim()).is_err());
    }

    // ---- a fake identity provider on loopback ----

    use axum::{
        Router,
        extract::{Form, State},
        http::StatusCode,
        routing::{get, post},
    };
    use std::collections::HashMap;
    use std::sync::Arc;

    #[derive(Clone)]
    struct Fake {
        challenge: Arc<Mutex<String>>,
        nonce: String,
        secret: &'static str,
        claims: Arc<Mutex<Option<Value>>>,
    }

    async fn token(
        State(f): State<Fake>,
        Form(form): Form<HashMap<String, String>>,
    ) -> Result<axum::Json<Value>, StatusCode> {
        let ok = form.get("grant_type").map(String::as_str) == Some("authorization_code")
            && form.get("code").map(String::as_str) == Some("good-code")
            && form.get("client_id").map(String::as_str) == Some(CID)
            && form.get("client_secret").map(String::as_str) == Some(f.secret)
            && form
                .get("code_verifier")
                .is_some_and(|v| pkce_challenge(v) == *f.challenge.lock().unwrap());
        if !ok {
            return Err(StatusCode::BAD_REQUEST);
        }
        let claims = f
            .claims
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| good(&f.nonce));
        Ok(axum::Json(
            json!({"access_token": "opaque-not-used", "id_token": id_token(claims, Some("k1"))}),
        ))
    }

    async fn jwks_doc() -> axum::Json<Value> {
        axum::Json(
            json!({"keys": [{"kid": "k1", "kty": "RSA", "use": "sig", "alg": "RS256", "n": TEST_N, "e": "AQAB"}]}),
        )
    }

    async fn start(pending: &Pending, claims: Option<Value>) -> (SsoConfig, Endpoints) {
        let fake = Fake {
            challenge: Arc::new(Mutex::new(pkce_challenge(&pending.verifier))),
            nonce: pending.nonce.clone(),
            secret: "fake-secret",
            claims: Arc::new(Mutex::new(claims)),
        };
        let app = Router::new()
            .route("/token", post(token))
            .route("/jwks", get(jwks_doc))
            .with_state(fake);
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let c = SsoConfig {
            client_secret: Some("fake-secret".into()),
            ..cfg()
        };
        (
            c,
            Endpoints {
                authorization: format!("{base}/auth"),
                token: format!("{base}/token"),
                jwks: format!("{base}/jwks"),
            },
        )
    }

    fn pending() -> Pending {
        Pending::new(
            "https://veyron.example.test/api/v1/auth/sso/callback",
            "/console/",
            now(),
        )
    }

    #[tokio::test]
    async fn fake_idp_full_flow_signs_in_with_mapped_role() {
        let p = pending();
        let (c, ep) = start(&p, None).await;
        let s = complete(
            &c,
            &ep,
            &p,
            &p.state,
            "good-code",
            &crate::api::scim::Directory::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            s,
            SignIn {
                subject: "alice@example.com".into(),
                role: Role::Write
            }
        );
    }

    #[tokio::test]
    async fn fake_idp_flow_rejects_bad_state_code_and_pkce() {
        let p = pending();
        let (c, ep) = start(&p, None).await;
        let dir = crate::api::scim::Directory::default();
        assert_eq!(
            complete(&c, &ep, &p, "attacker-state", "good-code", &dir)
                .await
                .unwrap_err(),
            "state_mismatch"
        );
        assert_eq!(
            complete(&c, &ep, &p, &p.state, "", &dir).await.unwrap_err(),
            "state_mismatch"
        );
        assert_eq!(
            complete(&c, &ep, &p, &p.state, "stolen-code", &dir)
                .await
                .unwrap_err(),
            "code_rejected"
        );
        // A callback whose verifier does not match the challenge the provider saw.
        let mut other = p.clone();
        other.verifier = random_b64(32);
        assert_eq!(
            complete(&c, &ep, &other, &p.state, "good-code", &dir)
                .await
                .unwrap_err(),
            "code_rejected"
        );
        // Provider unreachable.
        let dead = Endpoints {
            token: "http://127.0.0.1:1/token".into(),
            ..ep.clone()
        };
        assert_eq!(
            complete(&c, &dead, &p, &p.state, "good-code", &dir)
                .await
                .unwrap_err(),
            "idp_unreachable"
        );
    }

    #[tokio::test]
    async fn fake_idp_flow_checks_token_claims_and_scim_directory() {
        use crate::api::scim::{create_group, create_user};
        let p = pending();
        let mut bad = good(&p.nonce);
        bad["iss"] = json!("https://evil.test");
        let (c, ep) = start(&p, Some(bad)).await;
        let dir = crate::api::scim::Directory::default();
        assert_eq!(
            complete(&c, &ep, &p, &p.state, "good-code", &dir)
                .await
                .unwrap_err(),
            "id_token_issuer"
        );

        // A disabled SCIM user cannot sign in; SCIM groups add to the token's groups.
        let mut plain = good(&p.nonce);
        plain["groups"] = json!([]);
        let (c, ep) = start(&p, Some(plain)).await;
        let mut dir = crate::api::scim::Directory::default();
        let u = create_user(&mut dir, &json!({"userName": "Alice@example.com"}), 1)
            .unwrap()
            .user;
        create_group(
            &mut dir,
            &json!({"displayName": "veyron-admins", "members": [{"value": u.id.clone()}]}),
            1,
        )
        .unwrap();
        assert_eq!(
            complete(&c, &ep, &p, &p.state, "good-code", &dir)
                .await
                .unwrap()
                .role,
            Role::Admin
        );
        dir.users[0].active = false;
        assert_eq!(
            complete(&c, &ep, &p, &p.state, "good-code", &dir)
                .await
                .unwrap_err(),
            "user_disabled"
        );

        // Deny-by-default role policy: unmatched groups are refused.
        let mut plain = good(&p.nonce);
        plain["groups"] = json!(["nobody"]);
        let (mut c, ep) = start(&p, Some(plain)).await;
        c.default_role = None;
        assert_eq!(
            complete(
                &c,
                &ep,
                &p,
                &p.state,
                "good-code",
                &crate::api::scim::Directory::default()
            )
            .await
            .unwrap_err(),
            "no_role"
        );
    }
}
