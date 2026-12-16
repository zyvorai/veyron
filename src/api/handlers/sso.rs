// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Browser SSO routes (public; see `api::sso` for the flow and its checks).
//!
//! * `GET /auth/sso/config`    whether SSO is on, for the sign-in page. No secrets.
//! * `GET /auth/sso/login`     start: sets the sealed state cookie, redirects to the provider.
//! * `GET /auth/sso/callback`  finish: validates, mints a recorded session, redirects to the console.

use axum::{
    Json, Router,
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use std::collections::HashMap;

use crate::api::http_server::web::SharedState;
use crate::api::{scim, sessions, sso};

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/auth/sso/config", get(config))
        .route("/auth/sso/login", get(login))
        .route("/auth/sso/callback", get(callback))
        .with_state(state)
}

/// SSO needs the session signing secret and issuer too: without them no token can be minted.
fn sso_config() -> Option<sso::SsoConfig> {
    crate::kube::session_key::signing_secret()?;
    std::env::var("VEYRON_JWT_ISSUER")
        .ok()
        .filter(|v| !v.is_empty())?;
    sso::SsoConfig::from_env()
}

async fn config() -> Json<serde_json::Value> {
    match sso_config() {
        Some(c) => Json(json!({
            "enabled": true,
            "provider_name": c.provider_name,
            "login_url": "/api/v1/auth/sso/login",
            "verification": "Not verified against a real identity provider; tested against a fake one.",
            "default_role": c.default_role.map(|r| r.as_str()),
        })),
        None => Json(json!({ "enabled": false })),
    }
}

fn redirect(location: &str, cookie: Option<String>) -> Response {
    let mut r = (
        StatusCode::FOUND,
        [
            (header::LOCATION, location.to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::REFERRER_POLICY, "no-referrer".to_string()),
        ],
    )
        .into_response();
    if let Some(c) = cookie
        && let Ok(v) = c.parse()
    {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    r
}

fn fail_redirect(code: &str, secure: bool) -> Response {
    redirect(
        &format!("/console/#sso_error={code}"),
        Some(sso::clear_cookie(secure)),
    )
}

fn plain(status: StatusCode, msg: &str) -> Response {
    (
        status,
        Json(json!({ "error": "SSO_ERROR", "message": msg })),
    )
        .into_response()
}

fn peer(p: Option<ConnectInfo<std::net::SocketAddr>>) -> String {
    p.map(|ConnectInfo(a)| a.ip().to_string())
        .unwrap_or_else(|| "unknown".into())
}

async fn login(
    State(state): State<SharedState>,
    peer_addr: Option<ConnectInfo<std::net::SocketAddr>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(cfg) = sso_config() else {
        return plain(StatusCode::NOT_FOUND, "Single sign-on is not configured");
    };
    if !state
        .read()
        .await
        .check_login_rate_limit(&peer(peer_addr), "sso")
    {
        return plain(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many sign-in attempts, try again shortly",
        );
    }
    let redirect_uri = match cfg.pick_redirect_uri(q.get("redirect_uri").map(String::as_str)) {
        Ok(u) => u,
        Err(m) => return plain(StatusCode::BAD_REQUEST, m),
    };
    let ep = match sso::endpoints(&cfg).await {
        Ok(e) => e,
        Err(code) => {
            return plain(
                StatusCode::BAD_GATEWAY,
                &format!("The identity provider could not be reached ({code})"),
            );
        }
    };
    let secret = match crate::kube::session_key::signing_secret() {
        Some(s) => s,
        None => {
            return plain(
                StatusCode::SERVICE_UNAVAILABLE,
                "Sessions are not configured",
            );
        }
    };
    let pending = sso::Pending::new(
        &redirect_uri,
        &sso::safe_return_to(q.get("return").map(String::as_str)),
        chrono::Utc::now().timestamp(),
    );
    let Some(url) = sso::authorization_redirect(&cfg, &ep, &pending) else {
        return plain(
            StatusCode::BAD_GATEWAY,
            "The identity provider's authorization URL is invalid",
        );
    };
    let secure = redirect_uri.starts_with("https://");
    redirect(
        &url,
        Some(sso::set_cookie(&sso::seal(&secret, &pending), secure)),
    )
}

async fn callback(
    State(state): State<SharedState>,
    peer_addr: Option<ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(cfg) = sso_config() else {
        return fail_redirect("not_configured", true);
    };
    let secure = cfg.redirect_uris.iter().all(|u| u.starts_with("https://"));
    let ip = peer(peer_addr);
    let (kc, ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let client = kc.home_or_self().await.client();
    let audit_fail = |code: &'static str| {
        let (client, ns) = (client.clone(), ns.clone());
        async move {
            sessions::audit_identity(
                &client,
                &ns,
                "anonymous",
                "sso.login",
                "sso",
                "failure",
                code,
            )
            .await;
        }
    };
    if !state.read().await.check_login_rate_limit(&ip, "sso") {
        return fail_redirect("rate_limited", secure);
    }
    if q.contains_key("error") {
        audit_fail("idp_denied").await;
        return fail_redirect("idp_denied", secure);
    }
    // CSRF: the state in the URL must match the one sealed in this browser's cookie.
    let Some(secret) = crate::kube::session_key::signing_secret() else {
        return fail_redirect("not_configured", secure);
    };
    let pending = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| sso::cookie_value(c, sso::COOKIE_NAME))
        .and_then(|v| sso::open(&secret, v, chrono::Utc::now().timestamp()));
    let (Some(pending), Some(state_param), Some(code)) = (pending, q.get("state"), q.get("code"))
    else {
        audit_fail("state_mismatch").await;
        return fail_redirect("state_mismatch", secure);
    };
    let ep = match sso::endpoints(&cfg).await {
        Ok(e) => e,
        Err(code) => {
            audit_fail(code).await;
            return fail_redirect(code, secure);
        }
    };
    let dir = match scim::read_directory(&client, &ns).await {
        Ok(d) => d,
        Err(e) => {
            log::error!("sso: directory unreadable: {e}");
            audit_fail("directory_unavailable").await;
            return fail_redirect("directory_unavailable", secure);
        }
    };
    let signed_in = match sso::complete(&cfg, &ep, &pending, state_param, code, &dir).await {
        Ok(s) => s,
        Err(code) => {
            audit_fail(code).await;
            return fail_redirect(code, secure);
        }
    };
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let sid = match sessions::record_session(
        &client,
        &ns,
        sessions::NewSession {
            subject: &signed_in.subject,
            role: signed_in.role.as_str(),
            source: "sso",
            ttl_secs: cfg.session_ttl_secs,
            ip: &ip,
            user_agent: ua,
        },
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            log::error!("sso: could not record session: {e}");
            audit_fail("session_store_unavailable").await;
            return fail_redirect("session_store_unavailable", secure);
        }
    };
    let token = match state.read().await.issue_jwt_with(
        &signed_in.subject,
        signed_in.role.as_str(),
        cfg.session_ttl_secs,
        0,
        Some(&sid),
        false,
    ) {
        Ok(t) => t,
        Err(e) => {
            log::error!("sso: could not mint session token: {e}");
            let _ = sessions::revoke_one(&client, &ns, &sid, "system").await;
            audit_fail("not_configured").await;
            return fail_redirect("not_configured", secure);
        }
    };
    sessions::audit_identity(
        &client,
        &ns,
        &signed_in.subject,
        "sso.login",
        &format!("session/{sid}"),
        "success",
        &format!(
            "signed in through {} as {}",
            cfg.provider_name,
            signed_in.role.as_str()
        ),
    )
    .await;
    // The token travels in the fragment: it is not sent to any server, and the console removes it
    // from the address bar at once.
    redirect(
        &format!(
            "{}#sso_token={token}",
            sso::safe_return_to(Some(&pending.return_to))
        ),
        Some(sso::clear_cookie(secure)),
    )
}
