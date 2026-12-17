// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! WebAuthn (passkey / security key) routes. The verification is in
//! [`crate::api::webauthn_core`]; read its header for what is and is not checked.
//!
//! Not verified on hardware: tested against a software fake authenticator only.
//!
//! WebAuthn here is a second sign-in method next to TOTP, never instead of it: a passkey can only
//! be added by a user who already has TOTP enabled (so recovery codes exist), and removing TOTP
//! removes the passkeys with it. Challenges live server-side in the `veyron-mfa` document, are
//! single use and expire after five minutes. It stays off until `VEYRON_WEBAUTHN_RP_ID` and
//! `VEYRON_WEBAUTHN_ORIGINS` are set.

use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::mfa::{
    Resp, audit, challenge_user, challenge_user_with, ctx_of, err, locked, now, peer_of,
    rate_limited, self_user, session_response, step_up, store_down, ua_of,
};
use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::api::mfa_core as core;
use crate::api::webauthn_attest as att;
use crate::api::webauthn_core::{self as wa, WaChallenge, WaConfig, WaCred, WaError};

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/auth/mfa/webauthn", get(status))
        .route("/auth/mfa/webauthn/register/begin", post(register_begin))
        .route("/auth/mfa/webauthn/register/finish", post(register_finish))
        .route("/auth/mfa/webauthn/remove", post(remove))
        .route("/auth/mfa/webauthn/assert/begin", post(assert_begin))
        .route("/auth/mfa/webauthn/assert/finish", post(assert_finish))
}

fn config() -> Result<WaConfig, Resp> {
    match WaConfig::from_env() {
        Ok(Some(c)) => Ok(c),
        Ok(None) => Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "WEBAUTHN_NOT_CONFIGURED",
            "WebAuthn is off: set VEYRON_WEBAUTHN_RP_ID (the domain) and VEYRON_WEBAUTHN_ORIGINS (the https origins the console is served from). Not verified on hardware.",
        )),
        Err(m) => Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "WEBAUTHN_MISCONFIGURED",
            m,
        )),
    }
}

fn wa_err(e: &WaError) -> Resp {
    let status = match e {
        WaError::Counter | WaError::Signature => StatusCode::UNAUTHORIZED,
        WaError::DuplicateCredential => StatusCode::CONFLICT,
        _ => StatusCode::BAD_REQUEST,
    };
    err(status, e.code(), e.message())
}

fn summary(c: &WaCred) -> Value {
    json!({
        "id": c.id, "name": c.name, "added_at": c.added_at, "last_used": c.last_used,
        "user_verified_at_registration": c.uv, "attestation": c.attestation,
        "attestation_label": att::status_label(&c.attestation),
        "attestation_signature_valid": matches!(c.attestation.as_str(), "packed-basic" | "packed-self" | "fido-u2f"),
        "attestation_chain_validated": false,
        "algorithm": att::alg_name(c.algorithm()),
        "sign_count": c.sign_count,
    })
}

/// `GET /auth/mfa/webauthn` — whether it is configured and which passkeys the caller has.
async fn status(State(state): State<SharedState>, Extension(auth): Extension<AuthContext>) -> Resp {
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let doc = match c.client.mfa_load(&c.ns).await {
        Ok(d) => d,
        Err(e) => return store_down(e),
    };
    let cfg = WaConfig::from_env();
    let creds: Vec<Value> = doc
        .users
        .get(&user.username)
        .map(|u| u.webauthn.iter().map(summary).collect())
        .unwrap_or_default();
    (
        StatusCode::OK,
        Json(json!({
            "built": true,
            "configured": matches!(cfg, Ok(Some(_))),
            "rp_id": cfg.as_ref().ok().and_then(|c| c.as_ref()).map(|c| c.rp_id.clone()),
            "config_error": cfg.err(),
            "credentials": creds,
            "require_attestation": doc.policy.require_attestation,
            "attestation_chain_validated": false,
            "algorithms": att::SUPPORTED_ALGS.iter().map(|a| att::alg_name(*a)).collect::<Vec<_>>(),
            "verified_on_hardware": false,
            "note": wa::WEBAUTHN_NOTE,
        })),
    )
}

#[derive(Deserialize)]
struct BeginReq {
    /// A current TOTP (or recovery) code: adding a factor is a step-up action.
    code: String,
}

/// `POST /auth/mfa/webauthn/register/begin`
async fn register_begin(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BeginReq>,
) -> Resp {
    let cfg = match config() {
        Ok(c) => c,
        Err(r) => return r,
    };
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let doc = match c.client.mfa_load(&c.ns).await {
        Ok(d) => d,
        Err(e) => return store_down(e),
    };
    let Some(m) = doc.users.get(&user.username).filter(|u| u.enabled) else {
        return err(
            StatusCode::CONFLICT,
            "MFA_TOTP_REQUIRED",
            "Turn on TOTP first: a passkey is added next to it, so recovery codes always exist",
        );
    };
    if m.webauthn.len() >= wa::MAX_CREDENTIALS {
        return err(
            StatusCode::CONFLICT,
            "WEBAUTHN_LIMIT",
            format!("At most {} passkeys per account", wa::MAX_CREDENTIALS),
        );
    }
    if let Err(r) = step_up(&c, &user, &req.code, "webauthn_register").await {
        return r;
    }
    let existing = m.webauthn.clone();
    let direct = doc.policy.require_attestation;
    let challenge = wa::new_challenge();
    let rec = WaChallenge {
        id: wa::new_challenge_id(),
        user: user.username.clone(),
        kind: "register".into(),
        challenge: challenge.clone(),
        exp: now() + wa::CHALLENGE_TTL_SECS,
    };
    let (rec2, t) = (rec.clone(), now());
    if let Err(e) = c
        .client
        .mfa_update(&c.ns, move |d| {
            wa::store_challenge(&mut d.challenges, rec2.clone(), t)
        })
        .await
    {
        return store_down(e);
    }
    (
        StatusCode::OK,
        Json(json!({
            "challenge_id": rec.id,
            "public_key": wa::registration_options(&cfg, &user.username, &user.display_name, &existing, &challenge, direct),
            "expires_in": wa::CHALLENGE_TTL_SECS,
            "note": wa::WEBAUTHN_NOTE,
        })),
    )
}

#[derive(Deserialize)]
struct FinishReg {
    challenge_id: String,
    /// Label shown in the console.
    #[serde(default)]
    name: String,
    #[serde(rename = "clientDataJSON")]
    client_data_json: String,
    #[serde(rename = "attestationObject")]
    attestation_object: String,
}

/// `POST /auth/mfa/webauthn/register/finish`
async fn register_finish(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<FinishReg>,
) -> Resp {
    let cfg = match config() {
        Ok(c) => c,
        Err(r) => return r,
    };
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let (cd, ao) = match (
        wa::b64(&req.client_data_json),
        wa::b64(&req.attestation_object),
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return wa_err(&e),
    };
    let name: String = req.name.trim().chars().take(60).collect();
    let name = if name.is_empty() {
        "Passkey".to_string()
    } else {
        name
    };
    let (uname, id, t) = (user.username.clone(), req.challenge_id.clone(), now());
    let res = c
        .client
        .mfa_update(&c.ns, move |doc| {
            // The challenge is consumed whether or not the response verifies.
            let Some(ch) = wa::take_challenge(&mut doc.challenges, &id, &uname, "register", t)
            else {
                return Err(WaError::Challenge);
            };
            let new = wa::verify_registration_with(
                &cfg,
                &ch.challenge,
                &cd,
                &ao,
                doc.policy.require_attestation,
            )?;
            if doc
                .users
                .values()
                .any(|u| u.webauthn.iter().any(|w| w.id == new.id))
            {
                return Err(WaError::DuplicateCredential);
            }
            let Some(u) = doc.users.get_mut(&uname).filter(|u| u.enabled) else {
                return Err(WaError::Challenge);
            };
            if u.webauthn.len() >= wa::MAX_CREDENTIALS {
                return Err(WaError::Malformed("too many passkeys".into()));
            }
            let cred = WaCred {
                id: new.id,
                name: name.clone(),
                public_key: new.public_key,
                alg: new.alg,
                sign_count: new.sign_count,
                aaguid: new.aaguid,
                uv: new.uv,
                attestation: new.attestation,
                added_at: chrono::Utc::now().to_rfc3339(),
                last_used: String::new(),
            };
            u.webauthn.push(cred.clone());
            Ok(cred)
        })
        .await;
    match res {
        Err(e) => store_down(e),
        Ok(Err(e)) => {
            audit(
                &c.client,
                &c.ns,
                &user.username,
                "webauthn_register",
                &user.username,
                "failure",
                "medium",
            )
            .await;
            wa_err(&e)
        }
        Ok(Ok(cred)) => {
            audit(
                &c.client,
                &c.ns,
                &user.username,
                "webauthn_register",
                &user.username,
                "success",
                "medium",
            )
            .await;
            (
                StatusCode::OK,
                Json(json!({ "credential": summary(&cred), "note": wa::WEBAUTHN_NOTE })),
            )
        }
    }
}

#[derive(Deserialize)]
struct RemoveReq {
    id: String,
    code: String,
}

/// `POST /auth/mfa/webauthn/remove` — step-up with a current code.
async fn remove(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<RemoveReq>,
) -> Resp {
    let (c, user) = match self_user(&state, &auth).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(r) = step_up(&c, &user, &req.code, "webauthn_remove").await {
        return r;
    }
    let (uname, id) = (user.username.clone(), req.id.clone());
    let removed = match c
        .client
        .mfa_update(&c.ns, move |d| {
            d.users.get_mut(&uname).is_some_and(|u| {
                let before = u.webauthn.len();
                u.webauthn.retain(|w| w.id != id);
                u.webauthn.len() != before
            })
        })
        .await
    {
        Ok(r) => r,
        Err(e) => return store_down(e),
    };
    if !removed {
        return err(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "No such passkey on this account",
        );
    }
    audit(
        &c.client,
        &c.ns,
        &user.username,
        "webauthn_remove",
        &user.username,
        "success",
        "medium",
    )
    .await;
    (StatusCode::OK, Json(json!({ "removed": req.id })))
}

#[derive(Deserialize)]
struct AssertBegin {
    mfa_token: String,
}

/// `POST /auth/mfa/webauthn/assert/begin` (public, needs the `verify` challenge from login).
async fn assert_begin(
    State(state): State<SharedState>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
    Json(req): Json<AssertBegin>,
) -> Resp {
    let cfg = match config() {
        Ok(c) => c,
        Err(r) => return r,
    };
    let c = ctx_of(&state).await;
    let user = match challenge_user(&state, &c, &req.mfa_token, "verify", &peer_of(peer)).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let doc = match c.client.mfa_load(&c.ns).await {
        Ok(d) => d,
        Err(e) => return store_down(e),
    };
    let creds = doc
        .users
        .get(&user.username)
        .filter(|u| u.enabled)
        .map(|u| u.webauthn.clone())
        .unwrap_or_default();
    if creds.is_empty() {
        return err(
            StatusCode::CONFLICT,
            "WEBAUTHN_NO_CREDENTIALS",
            "This account has no passkey; use the authenticator app code or a recovery code",
        );
    }
    let challenge = wa::new_challenge();
    let rec = WaChallenge {
        id: wa::new_challenge_id(),
        user: user.username.clone(),
        kind: "assert".into(),
        challenge: challenge.clone(),
        exp: now() + wa::CHALLENGE_TTL_SECS,
    };
    let (rec2, t) = (rec.clone(), now());
    if let Err(e) = c
        .client
        .mfa_update(&c.ns, move |d| {
            wa::store_challenge(&mut d.challenges, rec2.clone(), t)
        })
        .await
    {
        return store_down(e);
    }
    (
        StatusCode::OK,
        Json(json!({
            "challenge_id": rec.id,
            "public_key": wa::assertion_options(&cfg, &creds, &challenge),
            "expires_in": wa::CHALLENGE_TTL_SECS,
            "note": wa::WEBAUTHN_NOTE,
        })),
    )
}

#[derive(Deserialize)]
struct AssertFinish {
    mfa_token: String,
    challenge_id: String,
    /// Credential id, base64url.
    id: String,
    #[serde(rename = "clientDataJSON")]
    client_data_json: String,
    #[serde(rename = "authenticatorData")]
    authenticator_data: String,
    signature: String,
}

/// A passkey sign-in spends one login rate-limit slot (at begin; the finish of the same ceremony
/// shares it, keyed by the single-use challenge). A failed finish spends another so guessing is
/// still throttled. Returns false when the limit is exhausted.
async fn charge_failed_finish(state: &SharedState, ip: &str, username: &str) -> bool {
    state.read().await.check_login_rate_limit(ip, username)
}

enum Outcome {
    Ok,
    Bad { err: WaError, locked_now: bool },
    Locked(i64),
}

/// `POST /auth/mfa/webauthn/assert/finish` (public): second step of sign-in with a passkey.
/// Failures count toward the same lockout as wrong TOTP codes.
async fn assert_finish(
    State(state): State<SharedState>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
    headers: axum::http::HeaderMap,
    Json(req): Json<AssertFinish>,
) -> Resp {
    let cfg = match config() {
        Ok(c) => c,
        Err(r) => return r,
    };
    let c = ctx_of(&state).await;
    let ip = peer_of(peer);
    let ua = ua_of(&headers);
    // The begin step of this ceremony already spent the login rate-limit slot (one passkey sign-in is
    // one attempt); only a finish that fails is charged again, below.
    let user = match challenge_user_with(&state, &c, &req.mfa_token, "verify", &ip, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (cd, ad, sig) = match (
        wa::b64(&req.client_data_json),
        wa::b64(&req.authenticator_data),
        wa::b64(&req.signature),
    ) {
        (Ok(a), Ok(b), Ok(s)) => (a, b, s),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return wa_err(&e),
    };
    let (uname, cid, chid, t) = (
        user.username.clone(),
        req.id.clone(),
        req.challenge_id.clone(),
        now(),
    );
    let res = c
        .client
        .mfa_update(&c.ns, move |doc| {
            let challenge = wa::take_challenge(&mut doc.challenges, &chid, &uname, "assert", t);
            let Some(u) = doc.users.get_mut(&uname).filter(|u| u.enabled) else {
                return Outcome::Bad {
                    err: WaError::UnknownCredential,
                    locked_now: false,
                };
            };
            if u.locked(t) {
                return Outcome::Locked(u.locked_until);
            }
            let verdict = (|| {
                let ch = challenge.ok_or(WaError::Challenge)?;
                let cred = u
                    .webauthn
                    .iter_mut()
                    .find(|w| w.id == cid)
                    .ok_or(WaError::UnknownCredential)?;
                let count = wa::verify_assertion(&cfg, &ch.challenge, cred, &cd, &ad, &sig)?;
                cred.sign_count = count;
                cred.last_used = chrono::Utc::now().to_rfc3339();
                Ok(())
            })();
            match verdict {
                Ok(()) => {
                    u.failures = 0;
                    Outcome::Ok
                }
                Err(e) => Outcome::Bad {
                    locked_now: core::register_failure(u, t),
                    err: e,
                },
            }
        })
        .await;
    match res {
        Err(e) => store_down(e),
        Ok(Outcome::Locked(until)) => {
            if !charge_failed_finish(&state, &ip, &user.username).await {
                return rate_limited();
            }
            locked(until)
        }
        Ok(Outcome::Bad { err: e, locked_now }) => {
            let within_limit = charge_failed_finish(&state, &ip, &user.username).await;
            audit(
                &c.client,
                &c.ns,
                &user.username,
                "webauthn_verify",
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
            if e == WaError::Counter {
                audit(
                    &c.client,
                    &c.ns,
                    &user.username,
                    "webauthn_clone_suspected",
                    &user.username,
                    "failure",
                    "high",
                )
                .await;
            }
            if !within_limit {
                return rate_limited();
            }
            wa_err(&e)
        }
        Ok(Outcome::Ok) => {
            audit(
                &c.client,
                &c.ns,
                &user.username,
                "webauthn_verify",
                &user.username,
                "success",
                "low",
            )
            .await;
            session_response(
                &state,
                &c,
                &user,
                &ip,
                &ua,
                json!({ "method": "webauthn", "note": wa::WEBAUTHN_NOTE }),
            )
            .await
        }
    }
}
