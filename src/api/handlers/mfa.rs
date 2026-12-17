// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Second factor for console sign-in (TOTP + recovery codes, and WebAuthn in
//! [`super::webauthn`], not verified on hardware).
//!
//! Scope: MFA applies to username+password sign-in (`POST /auth/login`). It does NOT apply to
//! API keys, SCIM/automation tokens, or SSO/OIDC sign-in (the identity provider owns that
//! factor). Roles that must use MFA are set by an admin (default: none).
//!
//! Routes (all under `/api/v1/auth/mfa/`):
//! - public, carrying the signed `mfa_token` from login: `verify`, `enrol/begin`, `enrol/confirm`
//! - any signed-in console account: `status`, `totp/begin`, `totp/confirm`, `disable`,
//!   `recovery/regenerate`, `webauthn/*` (register, remove)
//! - Admin: `admin/policy` (GET/PUT), `admin/users`, `admin/users/:user/reset`

use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::api::mfa_core::{self as core, Attempt, CHALLENGE_TTL_SECS, Challenge, Gate, UserMfa};
use crate::kube::KubeClient;
use crate::kube::user_store::UserAccount;

pub(super) type Resp = (StatusCode, Json<Value>);

const ISSUER: &str = "Veyron";

pub(super) fn err(status: StatusCode, code: &str, message: impl Into<String>) -> Resp {
    (
        status,
        Json(json!({ "error": code, "message": message.into() })),
    )
}

fn bad_code() -> Resp {
    err(
        StatusCode::UNAUTHORIZED,
        "MFA_CODE_INVALID",
        "Invalid or already used code",
    )
}

pub(super) fn locked(until: i64) -> Resp {
    err(
        StatusCode::TOO_MANY_REQUESTS,
        "MFA_LOCKED",
        format!(
            "Too many wrong codes: second-factor attempts are locked until {}. An admin can reset it with `veyron mfa-reset`.",
            chrono::DateTime::from_timestamp(until, 0)
                .map(|d| d.to_rfc3339())
                .unwrap_or_default()
        ),
    )
}

pub(super) fn store_down(e: impl std::fmt::Display) -> Resp {
    log::error!("mfa: store error: {e}");
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "MFA_UNAVAILABLE",
        "Could not read or write the MFA store (refusing to sign in without checking it)",
    )
}

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/auth/mfa/verify", post(verify))
        .route("/auth/mfa/enrol/begin", post(enrol_begin))
        .route("/auth/mfa/enrol/confirm", post(enrol_confirm))
        .route("/auth/mfa/status", get(status))
        .route("/auth/mfa/totp/begin", post(totp_begin))
        .route("/auth/mfa/totp/confirm", post(totp_confirm))
        .route("/auth/mfa/disable", post(disable))
        .route("/auth/mfa/recovery/regenerate", post(regenerate))
        .merge(super::webauthn::routes())
        .route("/auth/mfa/admin/policy", get(policy_get).put(policy_put))
        .route("/auth/mfa/admin/users", get(admin_users))
        .route("/auth/mfa/admin/users/:user/reset", post(admin_reset))
        .with_state(state)
}

// ---------- audit ----------

pub(super) async fn audit(
    client: &KubeClient,
    ns: &str,
    actor: &str,
    action: &str,
    target: &str,
    outcome: &str,
    severity: &str,
) {
    log::info!("audit: mfa {action} actor={actor} target={target} outcome={outcome}");
    let ev = crate::soc::event::SecurityEvent::new(
        "audit",
        severity,
        "veyron",
        format!("mfa {action} {outcome}: {target}"),
    )
    .with_actor(actor)
    .with_action(format!("mfa.{action}"))
    .with_target(format!("user/{target}"))
    .with_outcome(outcome);
    crate::soc::store::append_events(&client.client(), ns, vec![ev]).await;
}

// ---------- login hook ----------

pub(super) fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn sign_key() -> Option<Vec<u8>> {
    crate::kube::session_key::signing_secret().map(String::into_bytes)
}

/// Called by `POST /auth/login` after the password is verified. `None` means "no second factor
/// needed, carry on and issue the session". `Some` is the response to return instead: either a
/// challenge (`mfa_required` / `mfa_enrol_required`) or a refusal.
pub async fn login_gate(client: &KubeClient, ns: &str, user: &UserAccount) -> Option<Resp> {
    let doc = match client.mfa_load(ns).await {
        Ok(d) => d,
        Err(e) => return Some(store_down(e)),
    };
    let gate = core::gate(&doc, &user.username, &user.role);
    if gate == Gate::Proceed {
        return None;
    }
    let passkeys = gate == Gate::Verify
        && crate::api::webauthn_core::WaConfig::from_env()
            .ok()
            .flatten()
            .is_some()
        && doc
            .users
            .get(&user.username)
            .is_some_and(|u| !u.webauthn.is_empty());
    let methods = if passkeys {
        json!(["totp", "recovery_code", "webauthn"])
    } else {
        json!(["totp", "recovery_code"])
    };
    let webauthn_note = if passkeys {
        crate::api::webauthn_core::WEBAUTHN_NOTE
    } else {
        "no passkey registered for this account (or WebAuthn is not configured)"
    };
    let Some(key) = sign_key() else {
        return Some(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "AUTH_NOT_CONFIGURED",
            "VEYRON_JWT_SECRET is not configured",
        ));
    };
    let kind = if gate == Gate::Verify {
        "verify"
    } else {
        "enrol"
    };
    let token = core::sign_challenge(
        &key,
        &Challenge {
            sub: user.username.clone(),
            kind: kind.into(),
            tv: user.token_version,
            exp: now() + CHALLENGE_TTL_SECS,
        },
    );
    let (flag, msg) = if gate == Gate::Verify {
        (
            "mfa_required",
            "Enter the code from your authenticator app, or a recovery code, at POST /api/v1/auth/mfa/verify.",
        )
    } else {
        (
            "mfa_enrol_required",
            "An admin requires a second factor for your role. Enrol with POST /api/v1/auth/mfa/enrol/begin then /enrol/confirm.",
        )
    };
    Some((
        StatusCode::OK,
        Json(json!({
            flag: true,
            "mfa_token": token,
            "expires_in": CHALLENGE_TTL_SECS,
            "methods": methods,
            "webauthn": webauthn_note,
            "message": msg,
        })),
    ))
}

pub(super) async fn session_response(
    state: &SharedState,
    c: &Ctx,
    user: &UserAccount,
    ip: &str,
    ua: &str,
    extra: Value,
) -> Resp {
    let ttl = crate::api::handlers::auth::LOGIN_TOKEN_TTL_SECS;
    // Same as password login: the token needs a live, revocable session record.
    let sid = match crate::api::sessions::record_session(
        &c.client.home_or_self().await.client(),
        &c.ns,
        crate::api::sessions::NewSession {
            subject: &user.username,
            role: &user.role,
            source: "password+mfa",
            ttl_secs: ttl,
            ip,
            user_agent: ua,
        },
    )
    .await
    {
        Ok(sid) => sid,
        Err(e) => {
            log::error!("mfa: could not record the session: {e}");
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "SESSION_STORE_UNAVAILABLE",
                "The session store could not be written; try again shortly",
            );
        }
    };
    let token = match state.read().await.issue_jwt_with(
        &user.username,
        &user.role,
        ttl,
        user.token_version,
        Some(&sid),
        true,
    ) {
        Ok(t) => t,
        Err(e) => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "AUTH_NOT_CONFIGURED",
                format!("Username/password login is not fully configured on the server: {e}"),
            );
        }
    };
    let mut body = json!({
        "token": token,
        "role": user.role,
        "display_name": user.display_name,
        "expires_at": (chrono::Utc::now() + chrono::Duration::seconds(ttl)).to_rfc3339(),
    });
    if let (Some(b), Some(x)) = (body.as_object_mut(), extra.as_object()) {
        b.extend(x.clone());
    }
    (StatusCode::OK, Json(body))
}

pub(super) struct Ctx {
    pub(super) client: KubeClient,
    pub(super) ns: String,
}

pub(super) async fn ctx_of(state: &SharedState) -> Ctx {
    let s = state.read().await;
    Ctx {
        client: s.kube_client.clone(),
        ns: s.namespace.clone(),
    }
}

/// Resolves a challenge token to its account (the account must still exist, with the same
/// token version, i.e. no password reset since).
pub(super) async fn challenge_user(
    state: &SharedState,
    c: &Ctx,
    token: &str,
    want_kind: &str,
    peer: &str,
) -> Result<UserAccount, Resp> {
    challenge_user_with(state, c, token, want_kind, peer, true).await
}

/// [`challenge_user`], optionally without spending a login rate-limit slot (`charge = false`). The
/// passkey finish step uses that: its slot was spent by the begin step of the same ceremony, and a
/// failed finish is charged separately by the caller.
pub(super) async fn challenge_user_with(
    state: &SharedState,
    c: &Ctx,
    token: &str,
    want_kind: &str,
    peer: &str,
    charge: bool,
) -> Result<UserAccount, Resp> {
    let Some(key) = sign_key() else {
        return Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "AUTH_NOT_CONFIGURED",
            "VEYRON_JWT_SECRET is not configured",
        ));
    };
    let Some(ch) = core::verify_challenge(&key, token, now()) else {
        return Err(err(
            StatusCode::UNAUTHORIZED,
            "MFA_TOKEN_INVALID",
            "The sign-in expired or is invalid; sign in again",
        ));
    };
    if ch.kind != want_kind {
        return Err(err(
            StatusCode::CONFLICT,
            "MFA_WRONG_STEP",
            format!("This sign-in needs the '{}' step", ch.kind),
        ));
    }
    if charge && !state.read().await.check_login_rate_limit(peer, &ch.sub) {
        return Err(rate_limited());
    }
    match c.client.get_user(&c.ns, &ch.sub).await {
        Ok(Some(u)) if u.token_version == ch.tv => Ok(u),
        Ok(_) => Err(err(
            StatusCode::UNAUTHORIZED,
            "MFA_TOKEN_INVALID",
            "The sign-in expired or is invalid; sign in again",
        )),
        Err(e) => Err(store_down(e)),
    }
}

pub(super) fn rate_limited() -> Resp {
    err(
        StatusCode::TOO_MANY_REQUESTS,
        "RATE_LIMITED",
        "Too many attempts, try again shortly",
    )
}

pub(super) fn ua_of(h: &axum::http::HeaderMap) -> String {
    h.get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
}

pub(super) fn peer_of(peer: Option<ConnectInfo<std::net::SocketAddr>>) -> String {
    peer.map(|ConnectInfo(a)| a.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

#[derive(Deserialize)]
struct VerifyReq {
    mfa_token: String,
    code: String,
}

/// `POST /auth/mfa/verify` (public): second step of sign-in.
async fn verify(
    State(state): State<SharedState>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
    headers: axum::http::HeaderMap,
    Json(req): Json<VerifyReq>,
) -> Resp {
    let c = ctx_of(&state).await;
    let ip = peer_of(peer);
    let ua = ua_of(&headers);
    let user = match challenge_user(&state, &c, &req.mfa_token, "verify", &ip).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match code_attempt(&c, &user.username, &req.code, true).await {
        Ok(Attempt::Ok { recovery }) => {
            let action = if recovery { "recovery_used" } else { "verify" };
            audit(
                &c.client,
                &c.ns,
                &user.username,
                action,
                &user.username,
                "success",
                if recovery { "high" } else { "low" },
            )
            .await;
            let left = c
                .client
                .mfa_load(&c.ns)
                .await
                .ok()
                .and_then(|d| d.users.get(&user.username).map(|u| u.recovery.len()));
            let extra = match (recovery, left) {
                (true, Some(n)) => {
                    json!({ "recovery_codes_remaining": n, "warning": "A recovery code was used; regenerate your codes in Settings > Security." })
                }
                _ => json!({}),
            };
            session_response(&state, &c, &user, &ip, &ua, extra).await
        }
        Ok(Attempt::Bad { locked_now }) => {
            audit(
                &c.client,
                &c.ns,
                &user.username,
                "verify",
                &user.username,
                "failure",
                "medium",
            )
            .await;
            if locked_now {
                audit(
                    &c.client,
                    &c.ns,
                    &user.username,
                    "lockout",
                    &user.username,
                    "failure",
                    "high",
                )
                .await;
            }
            bad_code()
        }
        Ok(Attempt::Locked { until }) => locked(until),
        Err(r) => r,
    }
}

/// Runs one code attempt for `username` against the store and persists the counters.
async fn code_attempt(
    c: &Ctx,
    username: &str,
    code: &str,
    allow_recovery: bool,
) -> Result<Attempt, Resp> {
    let name = username.to_string();
    let code = code.to_string();
    let t = now();
    c.client
        .mfa_update(&c.ns, move |doc| match doc.users.get_mut(&name) {
            // Sign-in and step-up (allow_recovery) only ever check an enrolled factor: a pending
            // seed that was never confirmed must not sign anyone in.
            Some(u) if u.enabled || !allow_recovery => core::attempt(u, &code, t, allow_recovery),
            Some(_) => Attempt::Bad { locked_now: false },
            None => Attempt::Bad { locked_now: false },
        })
        .await
        .map_err(store_down)
}

// ---------- enrolment ----------

/// Starts (or restarts) enrolment: stores a pending seed and returns it once.
async fn begin_enrol(c: &Ctx, user: &UserAccount) -> Result<Value, Resp> {
    let name = user.username.clone();
    let seed = core::generate_secret();
    let s2 = seed.clone();
    let already = c
        .client
        .mfa_update(&c.ns, move |doc| {
            if doc.users.get(&name).is_some_and(|u| u.enabled) {
                return true;
            }
            doc.users.insert(
                name.clone(),
                UserMfa {
                    totp_secret: s2.clone(),
                    ..Default::default()
                },
            );
            false
        })
        .await
        .map_err(store_down)?;
    if already {
        return Err(err(
            StatusCode::CONFLICT,
            "MFA_ALREADY_ENABLED",
            "MFA is already enabled; disable it first to enrol a new device",
        ));
    }
    let uri = core::otpauth_uri(ISSUER, &user.username, &seed);
    Ok(json!({
        "secret": seed,
        "otpauth_uri": uri,
        "qr_svg": core::qr_svg(&uri),
        "algorithm": "SHA1", "digits": core::TOTP_DIGITS, "period": core::TOTP_STEP_SECS,
        "note": "Shown once. Add it to your authenticator app, then confirm with a current code. Nothing is active until you confirm.",
    }))
}

/// Confirms the first code, switches MFA on and returns 10 recovery codes (once).
async fn confirm_enrol(c: &Ctx, user: &UserAccount, code: &str) -> Result<Vec<String>, Resp> {
    let name = user.username.clone();
    let code = code.to_string();
    let t = now();
    let (codes, hashes) = core::new_recovery_set();
    let h2 = hashes.clone();
    let res = c
        .client
        .mfa_update(&c.ns, move |doc| {
            let Some(u) = doc.users.get_mut(&name) else {
                return Err(None);
            };
            if u.enabled {
                return Err(Some(Attempt::Ok { recovery: false }));
            }
            let a = core::attempt(u, &code, t, false);
            if a == (Attempt::Ok { recovery: false }) {
                u.enabled = true;
                u.enrolled_at = chrono::Utc::now().to_rfc3339();
                u.recovery = h2.clone();
                Ok(())
            } else {
                Err(Some(a))
            }
        })
        .await
        .map_err(store_down)?;
    match res {
        Ok(()) => {
            audit(
                &c.client,
                &c.ns,
                &user.username,
                "enrol",
                &user.username,
                "success",
                "medium",
            )
            .await;
            Ok(codes)
        }
        Err(None) => Err(err(
            StatusCode::CONFLICT,
            "MFA_NOT_STARTED",
            "Start enrolment first (totp/begin)",
        )),
        Err(Some(Attempt::Ok { .. })) => Err(err(
            StatusCode::CONFLICT,
            "MFA_ALREADY_ENABLED",
            "MFA is already enabled",
        )),
        Err(Some(Attempt::Locked { until })) => Err(locked(until)),
        Err(Some(Attempt::Bad { locked_now })) => {
            audit(
                &c.client,
                &c.ns,
                &user.username,
                "enrol",
                &user.username,
                "failure",
                "medium",
            )
            .await;
            if locked_now {
                audit(
                    &c.client,
                    &c.ns,
                    &user.username,
                    "lockout",
                    &user.username,
                    "failure",
                    "high",
                )
                .await;
            }
            Err(bad_code())
        }
    }
}

#[derive(Deserialize)]
struct TokenReq {
    mfa_token: String,
}

#[derive(Deserialize)]
struct EnrolConfirmReq {
    mfa_token: String,
    code: String,
}

/// `POST /auth/mfa/enrol/begin` (public, needs an `enrol` challenge from login).
async fn enrol_begin(
    State(state): State<SharedState>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
    Json(req): Json<TokenReq>,
) -> Resp {
    let c = ctx_of(&state).await;
    let user = match challenge_user(&state, &c, &req.mfa_token, "enrol", &peer_of(peer)).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match begin_enrol(&c, &user).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(r) => r,
    }
}

/// `POST /auth/mfa/enrol/confirm` (public): confirms the first code, then signs the user in.
async fn enrol_confirm(
    State(state): State<SharedState>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
    headers: axum::http::HeaderMap,
    Json(req): Json<EnrolConfirmReq>,
) -> Resp {
    let c = ctx_of(&state).await;
    let ip = peer_of(peer);
    let ua = ua_of(&headers);
    let user = match challenge_user(&state, &c, &req.mfa_token, "enrol", &ip).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match confirm_enrol(&c, &user, &req.code).await {
        Ok(codes) => {
            session_response(
                &state,
                &c,
                &user,
                &ip,
                &ua,
                json!({ "recovery_codes": codes, "recovery_note": "Shown once. Each code works one time." }),
            )
            .await
        }
        Err(r) => r,
    }
}

// ---------- self service (signed-in console accounts) ----------

pub(super) async fn self_user(
    state: &SharedState,
    auth: &AuthContext,
) -> Result<(Ctx, UserAccount), Resp> {
    let c = ctx_of(state).await;
    match c.client.get_user(&c.ns, &auth.subject).await {
        Ok(Some(u)) => Ok((c, u)),
        Ok(None) => Err(err(
            StatusCode::FORBIDDEN,
            "NOT_A_CONSOLE_ACCOUNT",
            "MFA belongs to console accounts. API keys and automation tokens are not affected by MFA and have none.",
        )),
        Err(e) => Err(store_down(e)),
    }
}

/// `GET /auth/mfa/status`
async fn status(State(state): State<SharedState>, Extension(auth): Extension<AuthContext>) -> Resp {
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let doc = match c.client.mfa_load(&c.ns).await {
        Ok(d) => d,
        Err(e) => return store_down(e),
    };
    let u = doc.users.get(&user.username);
    (
        StatusCode::OK,
        Json(json!({
            "username": user.username,
            "enabled": u.is_some_and(|u| u.enabled),
            "enrolment_pending": u.is_some_and(|u| !u.enabled),
            "recovery_codes_remaining": u.map(|u| u.recovery.len()).unwrap_or(0),
            "locked": u.is_some_and(|u| u.locked(now())),
            "required_by_policy": doc.policy.require_roles.contains(&user.role),
            "methods": { "totp": true, "recovery_codes": true, "webauthn": u.is_some_and(|u| !u.webauthn.is_empty()) },
            "webauthn": {
                "built": true,
                "configured": matches!(crate::api::webauthn_core::WaConfig::from_env(), Ok(Some(_))),
                "credentials": u.map(|u| u.webauthn.len()).unwrap_or(0),
                "verified_on_hardware": false,
                "note": crate::api::webauthn_core::WEBAUTHN_NOTE,
            },
            "scope": "Applies to username+password sign-in. API keys, SCIM/automation tokens and SSO sign-in are not affected.",
        })),
    )
}

/// `POST /auth/mfa/totp/begin`
async fn totp_begin(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
) -> Resp {
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    match begin_enrol(&c, &user).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct CodeReq {
    code: String,
}

/// `POST /auth/mfa/totp/confirm`
async fn totp_confirm(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CodeReq>,
) -> Resp {
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    match confirm_enrol(&c, &user, &req.code).await {
        Ok(codes) => (
            StatusCode::OK,
            Json(json!({
                "enabled": true,
                "recovery_codes": codes,
                "recovery_note": "Shown once. Each code works one time; store them offline.",
            })),
        ),
        Err(r) => r,
    }
}

/// Step-up: a signed-in user changing their own MFA must give a current code (or a recovery
/// code), so a stolen session cannot switch the second factor off.
pub(super) async fn step_up(
    c: &Ctx,
    user: &UserAccount,
    code: &str,
    action: &str,
) -> Result<(), Resp> {
    match code_attempt(c, &user.username, code, true).await? {
        Attempt::Ok { recovery } => {
            if recovery {
                audit(
                    &c.client,
                    &c.ns,
                    &user.username,
                    "recovery_used",
                    &user.username,
                    "success",
                    "high",
                )
                .await;
            }
            Ok(())
        }
        Attempt::Bad { locked_now } => {
            audit(
                &c.client,
                &c.ns,
                &user.username,
                action,
                &user.username,
                "failure",
                "medium",
            )
            .await;
            if locked_now {
                audit(
                    &c.client,
                    &c.ns,
                    &user.username,
                    "lockout",
                    &user.username,
                    "failure",
                    "high",
                )
                .await;
            }
            Err(bad_code())
        }
        Attempt::Locked { until } => Err(locked(until)),
    }
}

/// `POST /auth/mfa/disable` — needs a current code; refused while policy requires MFA for the role.
async fn disable(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CodeReq>,
) -> Resp {
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let doc = match c.client.mfa_load(&c.ns).await {
        Ok(d) => d,
        Err(e) => return store_down(e),
    };
    if !doc.users.get(&user.username).is_some_and(|u| u.enabled) {
        return err(
            StatusCode::CONFLICT,
            "MFA_NOT_ENABLED",
            "MFA is not enabled",
        );
    }
    if doc.policy.require_roles.contains(&user.role) {
        return err(
            StatusCode::CONFLICT,
            "MFA_REQUIRED_BY_POLICY",
            "An admin requires MFA for your role, so it cannot be turned off",
        );
    }
    if let Err(r) = step_up(&c, &user, &req.code, "disable").await {
        return r;
    }
    let name = user.username.clone();
    if let Err(e) = c
        .client
        .mfa_update(&c.ns, move |d| d.users.remove(&name).is_some())
        .await
    {
        return store_down(e);
    }
    audit(
        &c.client,
        &c.ns,
        &user.username,
        "remove",
        &user.username,
        "success",
        "medium",
    )
    .await;
    (StatusCode::OK, Json(json!({ "enabled": false })))
}

/// `POST /auth/mfa/recovery/regenerate` — needs a current code; the old codes stop working.
async fn regenerate(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CodeReq>,
) -> Resp {
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let doc = match c.client.mfa_load(&c.ns).await {
        Ok(d) => d,
        Err(e) => return store_down(e),
    };
    if !doc.users.get(&user.username).is_some_and(|u| u.enabled) {
        return err(
            StatusCode::CONFLICT,
            "MFA_NOT_ENABLED",
            "MFA is not enabled",
        );
    }
    if let Err(r) = step_up(&c, &user, &req.code, "recovery_regenerate").await {
        return r;
    }
    let (codes, hashes) = core::new_recovery_set();
    let name = user.username.clone();
    if let Err(e) = c
        .client
        .mfa_update(&c.ns, move |d| {
            if let Some(u) = d.users.get_mut(&name) {
                u.recovery = hashes.clone();
            }
        })
        .await
    {
        return store_down(e);
    }
    audit(
        &c.client,
        &c.ns,
        &user.username,
        "recovery_regenerate",
        &user.username,
        "success",
        "medium",
    )
    .await;
    (
        StatusCode::OK,
        Json(
            json!({ "recovery_codes": codes, "recovery_note": "Shown once. The previous codes no longer work." }),
        ),
    )
}

// ---------- admin ----------

/// `GET /auth/mfa/admin/policy`
async fn policy_get(State(state): State<SharedState>) -> Resp {
    let c = ctx_of(&state).await;
    match c.client.mfa_load(&c.ns).await {
        Ok(d) => (
            StatusCode::OK,
            Json(json!({
                "policy": d.policy,
                "default": "off (no role is required to use MFA, passkey attestation is not required)",
                "attestation_note": "require_attestation makes passkey registration need an attestation signature from a certificate (packed or fido-u2f). The certificate chain is not validated to a vendor root. Not verified on hardware.",
                "scope": "Applies to username+password sign-in. API keys, SCIM/automation tokens and SSO sign-in are not affected.",
            })),
        ),
        Err(e) => store_down(e),
    }
}

#[derive(Deserialize)]
struct PolicyReq {
    require_roles: Vec<String>,
    /// Absent keeps the current setting.
    #[serde(default)]
    require_attestation: Option<bool>,
}

/// `PUT /auth/mfa/admin/policy` — refused when it would require MFA for admins while the caller
/// (an admin) has none.
async fn policy_put(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PolicyReq>,
) -> Resp {
    let c = ctx_of(&state).await;
    let doc = match c.client.mfa_load(&c.ns).await {
        Ok(d) => d,
        Err(e) => return store_down(e),
    };
    let enrolled = doc.users.get(&auth.subject).is_some_and(|u| u.enabled);
    let roles = match core::validate_policy(&req.require_roles, enrolled) {
        Ok(r) => r,
        Err(m) => return err(StatusCode::CONFLICT, "MFA_POLICY_REFUSED", m),
    };
    let (by, r2) = (auth.subject.clone(), roles.clone());
    let attest = req
        .require_attestation
        .unwrap_or(doc.policy.require_attestation);
    if let Err(e) = c
        .client
        .mfa_update(&c.ns, move |d| {
            d.policy = core::Policy {
                require_roles: r2.clone(),
                require_attestation: attest,
                updated_by: by.clone(),
                updated_at: chrono::Utc::now().to_rfc3339(),
            };
        })
        .await
    {
        return store_down(e);
    }
    audit(
        &c.client,
        &c.ns,
        &auth.subject,
        "policy",
        &format!("{};require_attestation={attest}", roles.join(",")),
        "success",
        "medium",
    )
    .await;
    (
        StatusCode::OK,
        Json(json!({
            "require_roles": roles,
            "require_attestation": attest,
            "note": "Users in these roles who have no second factor are made to enrol at their next password sign-in; nobody is locked out.",
        })),
    )
}

/// `GET /auth/mfa/admin/users` — who has MFA. Never any secret.
async fn admin_users(State(state): State<SharedState>) -> Resp {
    let c = ctx_of(&state).await;
    let (users, doc) = match (
        c.client.list_users(&c.ns).await,
        c.client.mfa_load(&c.ns).await,
    ) {
        (Ok(u), Ok(d)) => (u, d),
        (Err(e), _) | (_, Err(e)) => return store_down(e),
    };
    let t = now();
    let rows: Vec<Value> = users
        .iter()
        .map(|u| {
            let m = doc.users.get(&u.username);
            json!({
                "username": u.username,
                "role": u.role,
                "enabled": m.is_some_and(|m| m.enabled),
                "enrolment_pending": m.is_some_and(|m| !m.enabled),
                "recovery_codes_remaining": m.map(|m| m.recovery.len()).unwrap_or(0),
                "locked": m.is_some_and(|m| m.locked(t)),
                "enrolled_at": m.map(|m| m.enrolled_at.clone()).unwrap_or_default(),
            })
        })
        .collect();
    (StatusCode::OK, Json(json!({ "users": rows })))
}

#[derive(Deserialize)]
struct ResetReq {
    /// Dry run unless `false`.
    #[serde(default = "yes")]
    dry_run: bool,
    /// Must equal the username to apply.
    #[serde(default)]
    confirm: String,
}

fn yes() -> bool {
    true
}

impl Default for ResetReq {
    /// A missing body is a dry run.
    fn default() -> Self {
        Self {
            dry_run: true,
            confirm: String::new(),
        }
    }
}

/// `POST /auth/mfa/admin/users/:user/reset` — removes the user's second factor (lost device).
/// Dry run by default; applying needs `dry_run:false` and `confirm` set to the username.
async fn admin_reset(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Path(user): Path<String>,
    body: Option<Json<ResetReq>>,
) -> Resp {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let c = ctx_of(&state).await;
    let doc = match c.client.mfa_load(&c.ns).await {
        Ok(d) => d,
        Err(e) => return store_down(e),
    };
    let Some(m) = doc.users.get(&user) else {
        return err(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            format!("'{user}' has no MFA enrolment"),
        );
    };
    let enabled = m.enabled;
    if req.dry_run {
        return (
            StatusCode::OK,
            Json(json!({
                "dry_run": true, "user": user, "had_mfa_enabled": enabled,
                "would": "remove the TOTP seed, recovery codes and lockout for this user",
                "to_apply": { "dry_run": false, "confirm": user },
            })),
        );
    }
    if req.confirm != user {
        return err(
            StatusCode::BAD_REQUEST,
            "CONFIRMATION_REQUIRED",
            format!("Set confirm to \"{user}\" to apply"),
        );
    }
    let name = user.clone();
    if let Err(e) = c
        .client
        .mfa_update(&c.ns, move |d| d.users.remove(&name).is_some())
        .await
    {
        return store_down(e);
    }
    audit(
        &c.client,
        &c.ns,
        &auth.subject,
        "reset",
        &user,
        "success",
        "high",
    )
    .await;
    (
        StatusCode::OK,
        Json(json!({
            "dry_run": false, "user": user, "reset": true,
            "note": "If the policy requires MFA for their role, they enrol again at their next sign-in.",
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_defaults_to_dry_run() {
        let r: ResetReq = serde_json::from_str("{}").unwrap();
        assert!(r.dry_run && r.confirm.is_empty());
        let r = ResetReq::default();
        assert!(r.dry_run, "a missing body must never apply");
    }

    #[test]
    fn webauthn_is_labelled_not_verified_on_hardware() {
        assert!(crate::api::webauthn_core::WEBAUTHN_NOTE.contains("Not verified on hardware"));
    }
}
