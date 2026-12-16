// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Identity administration (Admin only): console sessions, the SCIM token, the SCIM directory.
//!
//! * `GET    /auth/sessions`                  active sessions: who, when, from where. No tokens.
//! * `DELETE /auth/sessions/:id`              revoke one session.
//! * `POST   /auth/sessions/revoke-user`      revoke all of one user's sessions.
//! * `POST   /auth/sessions/revoke-all`       emergency: dry run unless `confirm` is the plan hash.
//! * `GET    /auth/scim-token`                token metadata (never the token).
//! * `POST   /auth/scim-token`                create or rotate; the token is in this response only.
//! * `DELETE /auth/scim-token`                revoke.
//! * `GET    /auth/directory`                 users and groups pushed over SCIM, with mapped roles.

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::json;

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::api::{scim, scim_token, sessions};

type Reply = (StatusCode, Json<serde_json::Value>);

fn err(status: StatusCode, code: &str, message: impl Into<String>) -> Reply {
    (
        status,
        Json(json!({ "error": code, "message": message.into() })),
    )
}

async fn stores(state: &SharedState) -> (kube::Client, String) {
    let (kc, ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    (kc.home_or_self().await.client(), ns)
}

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/auth/sessions", get(list_sessions))
        .route("/auth/sessions/revoke-user", post(revoke_user))
        .route("/auth/sessions/revoke-all", post(revoke_all))
        .route("/auth/sessions/:id", delete(revoke_one))
        .route(
            "/auth/scim-token",
            get(token_status).post(token_rotate).delete(token_revoke),
        )
        .route("/auth/directory", get(directory))
        .with_state(state)
}

async fn list_sessions(State(state): State<SharedState>) -> Reply {
    let (client, ns) = stores(&state).await;
    match sessions::list_sessions(&client, &ns).await {
        Ok(doc) => {
            let now = chrono::Utc::now().timestamp();
            let active: Vec<_> = doc
                .active(now)
                .into_iter()
                .map(|s| sessions::view(s, now))
                .collect();
            let revoked: Vec<_> = doc
                .sessions
                .iter()
                .filter(|s| s.revoked_at.is_some())
                .take(50)
                .map(|s| sessions::view(s, now))
                .collect();
            (
                StatusCode::OK,
                Json(json!({
                    "active": active,
                    "recently_revoked": revoked,
                    "note": "Sessions are the tokens Veyron issued at sign-in (password and SSO). API keys and bearer tokens from your identity provider are not sessions. The address is the peer address the API saw, which is a proxy's address behind an ingress.",
                })),
            )
        }
        Err(e) => {
            log::error!("sessions: {e}");
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "SESSIONS_UNAVAILABLE",
                "The session store could not be read",
            )
        }
    }
}

fn valid_sid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn revoke_one(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Reply {
    if !valid_sid(&id) {
        return err(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "No active session with that id",
        );
    }
    let (client, ns) = stores(&state).await;
    match sessions::revoke_one(&client, &ns, &id, &ctx.subject).await {
        Ok(r) if !r.is_empty() => {
            sessions::audit_identity(
                &client,
                &ns,
                &ctx.subject,
                "session.revoke",
                &format!("session/{id}"),
                "success",
                "revoked one session",
            )
            .await;
            (
                StatusCode::OK,
                Json(json!({ "revoked": r.len(), "id": id })),
            )
        }
        Ok(_) => err(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "No active session with that id",
        ),
        Err(e) => {
            log::error!("revoke session: {e}");
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "SESSIONS_UNAVAILABLE",
                "The session store could not be written",
            )
        }
    }
}

#[derive(Debug, Deserialize)]
struct RevokeUser {
    user: String,
}

async fn revoke_user(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Json(req): Json<RevokeUser>,
) -> Reply {
    let user = req.user.trim();
    if user.is_empty() || user.len() > 200 {
        return err(
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
            "user is required",
        );
    }
    let (client, ns) = stores(&state).await;
    match sessions::revoke_user(&client, &ns, user, &ctx.subject).await {
        Ok(r) => {
            sessions::audit_identity(
                &client,
                &ns,
                &ctx.subject,
                "session.revoke-user",
                &format!("user/{user}"),
                "success",
                &format!("revoked {} session(s)", r.len()),
            )
            .await;
            (
                StatusCode::OK,
                Json(json!({ "user": user, "revoked": r.len() })),
            )
        }
        Err(e) => {
            log::error!("revoke user sessions: {e}");
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "SESSIONS_UNAVAILABLE",
                "The session store could not be written",
            )
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct RevokeAll {
    /// The plan hash from the dry run. Without it nothing is revoked.
    #[serde(default)]
    confirm: Option<String>,
}

async fn revoke_all(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    body: Option<Json<RevokeAll>>,
) -> Reply {
    let req = body.map(|b| b.0).unwrap_or_default();
    let (client, ns) = stores(&state).await;
    match req
        .confirm
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        None => match sessions::list_sessions(&client, &ns).await {
            Ok(doc) => {
                let now = chrono::Utc::now().timestamp();
                (
                    StatusCode::OK,
                    Json(json!({
                        "dry_run": true,
                        "would_revoke": doc.active(now).len(),
                        "plan_hash": doc.plan_hash(now),
                        "note": "Nothing was revoked. Every active session, including yours, ends if you send {\"confirm\": <plan_hash>}. The hash changes when anyone signs in or out.",
                    })),
                )
            }
            Err(e) => {
                log::error!("revoke-all plan: {e}");
                err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "SESSIONS_UNAVAILABLE",
                    "The session store could not be read",
                )
            }
        },
        Some(hash) => match sessions::revoke_all_if(&client, &ns, &ctx.subject, hash).await {
            Ok(Some(r)) => {
                sessions::audit_identity(
                    &client,
                    &ns,
                    &ctx.subject,
                    "session.revoke-all",
                    "sessions",
                    "success",
                    &format!("revoked {} session(s)", r.len()),
                )
                .await;
                (
                    StatusCode::OK,
                    Json(json!({ "dry_run": false, "revoked": r.len() })),
                )
            }
            Ok(None) => err(
                StatusCode::CONFLICT,
                "PLAN_CHANGED",
                "The set of active sessions changed since the dry run. Run it again and confirm the new plan hash.",
            ),
            Err(e) => {
                log::error!("revoke-all: {e}");
                err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "SESSIONS_UNAVAILABLE",
                    "The session store could not be written",
                )
            }
        },
    }
}

fn token_meta(t: &scim_token::StoredToken) -> serde_json::Value {
    json!({ "id": t.id(), "created_at": t.created_at, "created_by": t.created_by })
}

async fn token_status(State(state): State<SharedState>) -> Reply {
    let (client, ns) = stores(&state).await;
    match scim_token::status(&client, &ns).await {
        Ok(t) => (
            StatusCode::OK,
            Json(json!({
                "configured": t.is_some(),
                "token": t.as_ref().map(token_meta),
                "endpoint": "/scim/v2",
                "note": "The token is stored hashed and shown once, when created. It is accepted on /scim/v2 only.",
            })),
        ),
        Err(e) => {
            log::error!("scim token: {e}");
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "SCIM_UNAVAILABLE",
                "The SCIM token record could not be read",
            )
        }
    }
}

async fn token_rotate(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
) -> Reply {
    let (client, ns) = stores(&state).await;
    let had = matches!(scim_token::status(&client, &ns).await, Ok(Some(_)));
    match scim_token::rotate(&client, &ns, &ctx.subject).await {
        Ok((token, meta)) => {
            sessions::audit_identity(
                &client,
                &ns,
                &ctx.subject,
                if had {
                    "scim-token.rotate"
                } else {
                    "scim-token.create"
                },
                &format!("scim-token/{}", meta.id()),
                "success",
                "token created; the previous one (if any) no longer works",
            )
            .await;
            let mut body = token_meta(&meta);
            body["token"] = json!(token);
            body["note"] = json!(
                "Copy this token now: it is stored hashed and cannot be shown again. The previous token (if any) no longer works."
            );
            (StatusCode::CREATED, Json(body))
        }
        Err(e) => {
            log::error!("scim token rotate: {e}");
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "SCIM_UNAVAILABLE",
                "The SCIM token could not be stored",
            )
        }
    }
}

async fn token_revoke(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
) -> Reply {
    let (client, ns) = stores(&state).await;
    match scim_token::revoke(&client, &ns).await {
        Ok(true) => {
            sessions::audit_identity(
                &client,
                &ns,
                &ctx.subject,
                "scim-token.revoke",
                "scim-token",
                "success",
                "SCIM token revoked",
            )
            .await;
            (StatusCode::OK, Json(json!({ "revoked": true })))
        }
        Ok(false) => err(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "No SCIM token is configured",
        ),
        Err(e) => {
            log::error!("scim token revoke: {e}");
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "SCIM_UNAVAILABLE",
                "The SCIM token could not be revoked",
            )
        }
    }
}

async fn directory(State(state): State<SharedState>) -> Reply {
    let (client, ns) = stores(&state).await;
    let cfg = crate::api::sso::SsoConfig::from_env();
    match scim::read_directory(&client, &ns).await {
        Ok(d) => {
            let users: Vec<_> = d
                .users
                .iter()
                .map(|u| {
                    let groups = d.group_names_of(&u.id);
                    json!({
                        "id": u.id,
                        "user_name": u.user_name,
                        "display_name": u.display_name,
                        "active": u.active,
                        "groups": groups,
                        "role_from_groups": cfg.as_ref().and_then(|c| c.explicit_role_for(&groups)).map(|r| r.as_str()),
                    })
                })
                .collect();
            let groups: Vec<_> = d
                .groups
                .iter()
                .map(|g| {
                    json!({
                        "id": g.id,
                        "display_name": g.display_name,
                        "members": g.members.len(),
                        "role": cfg.as_ref().and_then(|c| c.explicit_role_for(std::slice::from_ref(&g.display_name))).map(|r| r.as_str()),
                    })
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({ "users": users, "groups": groups })),
            )
        }
        Err(e) => {
            log::error!("directory: {e}");
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "SCIM_UNAVAILABLE",
                "The directory could not be read",
            )
        }
    }
}
