// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! SCIM 2.0 endpoints, mounted at `/scim/v2` (see `api::scim` for what is supported).
//!
//! Callers present the SCIM token (see `api::scim_token`); the auth middleware accepts it on
//! this prefix only. Admin credentials may also call these routes.

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::Value;
use std::collections::HashMap;

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::api::identity_store::ModifyError;
use crate::api::scim::{self, Directory, ScimError, UserChange};
use crate::api::sessions;

fn reply(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [(header::CONTENT_TYPE, "application/scim+json")],
        Json(body),
    )
        .into_response()
}

fn fail(e: ScimError) -> Response {
    reply(e.status, e.to_json())
}

fn store_fail(e: ModifyError<ScimError>) -> Response {
    match e {
        ModifyError::Edit(e) => fail(e),
        ModifyError::Store(m) => {
            log::error!("scim: {m}");
            fail(ScimError::new(
                503,
                None,
                "The directory store is unavailable",
            ))
        }
    }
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
        .route(
            "/ServiceProviderConfig",
            get(|| async { reply(200, scim::service_provider_config()) }),
        )
        .route("/ResourceTypes", get(resource_types))
        .route("/ResourceTypes/:id", get(resource_type))
        .route("/Schemas", get(schemas))
        .route("/Schemas/:id", get(schema))
        .route("/Users", get(list_users).post(create_user))
        .route(
            "/Users/:id",
            get(get_user)
                .put(put_user)
                .patch(patch_user)
                .delete(delete_user),
        )
        .route("/Groups", get(list_groups).post(create_group))
        .route(
            "/Groups/:id",
            get(get_group)
                .put(put_group)
                .patch(patch_group)
                .delete(delete_group),
        )
        .with_state(state)
}

async fn resource_types() -> Response {
    reply(200, scim::list_response(scim::resource_types(), None, None))
}

async fn resource_type(Path(id): Path<String>) -> Response {
    match scim::resource_types()
        .into_iter()
        .find(|r| r["id"] == id.as_str())
    {
        Some(r) => reply(200, r),
        None => fail(ScimError::not_found("ResourceType", &id)),
    }
}

async fn schemas() -> Response {
    reply(200, scim::list_response(scim::schemas(), None, None))
}

async fn schema(Path(id): Path<String>) -> Response {
    match scim::schemas().into_iter().find(|r| r["id"] == id.as_str()) {
        Some(r) => reply(200, r),
        None => fail(ScimError::not_found("Schema", &id)),
    }
}

fn page(q: &HashMap<String, String>) -> (Option<usize>, Option<usize>) {
    (
        q.get("startIndex").and_then(|v| v.parse().ok()),
        q.get("count").and_then(|v| v.parse().ok()),
    )
}

async fn read(state: &SharedState) -> Result<Directory, Response> {
    let (client, ns) = stores(state).await;
    scim::read_directory(&client, &ns).await.map_err(|e| {
        log::error!("scim: {e}");
        fail(ScimError::new(
            503,
            None,
            "The directory store is unavailable",
        ))
    })
}

async fn list_users(
    State(state): State<SharedState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let dir = match read(&state).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let filter = match q.get("filter").map(|f| scim::parse_filter(f)).transpose() {
        Ok(f) => f,
        Err(e) => return fail(e),
    };
    let mut rows = Vec::new();
    for u in &dir.users {
        match filter
            .as_ref()
            .map(|f| scim::user_matches(u, f))
            .transpose()
        {
            Ok(Some(false)) => continue,
            Ok(_) => rows.push(scim::user_json(u, &dir)),
            Err(e) => return fail(e),
        }
    }
    let (start, count) = page(&q);
    reply(200, scim::list_response(rows, start, count))
}

async fn get_user(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    let dir = match read(&state).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    match dir.users.iter().find(|u| u.id == id) {
        Some(u) => reply(200, scim::user_json(u, &dir)),
        None => fail(ScimError::not_found("User", &id)),
    }
}

/// A SCIM user may not take a console account's name: the account would be shadowed in audit
/// and group lists.
async fn local_account_conflict(state: &SharedState, name: &str) -> Option<Response> {
    let (kc, ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    match kc.get_user(&ns, name).await {
        Ok(Some(_)) => Some(fail(ScimError::new(
            409,
            Some("uniqueness"),
            "userName belongs to a local console account",
        ))),
        Ok(None) => None,
        Err(e) => {
            log::error!("scim: could not read local accounts: {e}");
            Some(fail(ScimError::new(
                503,
                None,
                "Local accounts could not be checked",
            )))
        }
    }
}

/// After a deactivation: end the user's sessions under every name they may have signed in as.
async fn deprovision_effects(
    client: &kube::Client,
    ns: &str,
    actor: &str,
    user: &scim::ScimUser,
    action: &str,
) {
    let mut names = vec![user.user_name.clone()];
    names.extend(user.emails.iter().map(|e| e.value.clone()));
    let mut total = 0;
    for n in names {
        match sessions::revoke_user(client, ns, &n, actor).await {
            Ok(r) => total += r.len(),
            Err(e) => log::error!("scim deprovision: could not revoke sessions: {e}"),
        }
    }
    sessions::audit_identity(
        client,
        ns,
        actor,
        action,
        &format!("scim-user/{}", user.id),
        "success",
        &format!("user disabled; {total} session(s) revoked"),
    )
    .await;
}

async fn user_response(
    client: &kube::Client,
    ns: &str,
    actor: &str,
    status: u16,
    c: UserChange,
    action: &str,
) -> Response {
    if c.deactivated {
        deprovision_effects(client, ns, actor, &c.user, "scim.user.deprovision").await;
    } else {
        sessions::audit_identity(
            client,
            ns,
            actor,
            action,
            &format!("scim-user/{}", c.user.id),
            "success",
            "directory user changed",
        )
        .await;
    }
    match scim::read_directory(client, ns).await {
        Ok(d) => reply(status, scim::user_json(&c.user, &d)),
        Err(_) => reply(status, scim::user_json(&c.user, &Directory::default())),
    }
}

async fn create_user(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(name) = body.get("userName").and_then(Value::as_str)
        && let Some(r) = local_account_conflict(&state, name.trim()).await
    {
        return r;
    }
    let (client, ns) = stores(&state).await;
    let now = chrono::Utc::now().timestamp();
    match scim::edit_directory(&client, &ns, |d| scim::create_user(d, &body, now)).await {
        Ok(c) => user_response(&client, &ns, &ctx.subject, 201, c, "scim.user.create").await,
        Err(e) => store_fail(e),
    }
}

async fn put_user(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(name) = body.get("userName").and_then(Value::as_str)
        && let Some(r) = local_account_conflict(&state, name.trim()).await
    {
        return r;
    }
    let (client, ns) = stores(&state).await;
    let now = chrono::Utc::now().timestamp();
    match scim::edit_directory(&client, &ns, |d| scim::replace_user(d, &id, &body, now)).await {
        Ok(c) => user_response(&client, &ns, &ctx.subject, 200, c, "scim.user.replace").await,
        Err(e) => store_fail(e),
    }
}

async fn patch_user(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let ops = match scim::parse_patch(&body) {
        Ok(o) => o,
        Err(e) => return fail(e),
    };
    let (client, ns) = stores(&state).await;
    let now = chrono::Utc::now().timestamp();
    match scim::edit_directory(&client, &ns, |d| scim::patch_user(d, &id, &ops, now)).await {
        Ok(c) => user_response(&client, &ns, &ctx.subject, 200, c, "scim.user.patch").await,
        Err(e) => store_fail(e),
    }
}

async fn delete_user(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Response {
    let (client, ns) = stores(&state).await;
    let now = chrono::Utc::now().timestamp();
    match scim::edit_directory(&client, &ns, |d| scim::deprovision_user(d, &id, now)).await {
        Ok(c) => {
            if c.deactivated {
                deprovision_effects(&client, &ns, &ctx.subject, &c.user, "scim.user.deprovision")
                    .await;
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => store_fail(e),
    }
}

async fn list_groups(
    State(state): State<SharedState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let dir = match read(&state).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let filter = match q.get("filter").map(|f| scim::parse_filter(f)).transpose() {
        Ok(f) => f,
        Err(e) => return fail(e),
    };
    let mut rows = Vec::new();
    for g in &dir.groups {
        match filter
            .as_ref()
            .map(|f| scim::group_matches(g, f))
            .transpose()
        {
            Ok(Some(false)) => continue,
            Ok(_) => rows.push(scim::group_json(g, &dir)),
            Err(e) => return fail(e),
        }
    }
    let (start, count) = page(&q);
    reply(200, scim::list_response(rows, start, count))
}

async fn get_group(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    let dir = match read(&state).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    match dir.groups.iter().find(|g| g.id == id) {
        Some(g) => reply(200, scim::group_json(g, &dir)),
        None => fail(ScimError::not_found("Group", &id)),
    }
}

async fn group_response(
    client: &kube::Client,
    ns: &str,
    actor: &str,
    status: u16,
    g: scim::ScimGroup,
    action: &str,
) -> Response {
    sessions::audit_identity(
        client,
        ns,
        actor,
        action,
        &format!("scim-group/{}", g.id),
        "success",
        &format!(
            "group '{}' now has {} member(s); roles apply at next sign-in",
            g.display_name.chars().take(60).collect::<String>(),
            g.members.len()
        ),
    )
    .await;
    let dir = scim::read_directory(client, ns).await.unwrap_or_default();
    reply(status, scim::group_json(&g, &dir))
}

async fn create_group(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Json(body): Json<Value>,
) -> Response {
    let (client, ns) = stores(&state).await;
    let now = chrono::Utc::now().timestamp();
    match scim::edit_directory(&client, &ns, |d| scim::create_group(d, &body, now)).await {
        Ok(g) => group_response(&client, &ns, &ctx.subject, 201, g, "scim.group.create").await,
        Err(e) => store_fail(e),
    }
}

async fn put_group(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let (client, ns) = stores(&state).await;
    let now = chrono::Utc::now().timestamp();
    match scim::edit_directory(&client, &ns, |d| scim::replace_group(d, &id, &body, now)).await {
        Ok(g) => group_response(&client, &ns, &ctx.subject, 200, g, "scim.group.replace").await,
        Err(e) => store_fail(e),
    }
}

async fn patch_group(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let ops = match scim::parse_patch(&body) {
        Ok(o) => o,
        Err(e) => return fail(e),
    };
    let (client, ns) = stores(&state).await;
    let now = chrono::Utc::now().timestamp();
    match scim::edit_directory(&client, &ns, |d| scim::patch_group(d, &id, &ops, now)).await {
        Ok(g) => group_response(&client, &ns, &ctx.subject, 200, g, "scim.group.patch").await,
        Err(e) => store_fail(e),
    }
}

async fn delete_group(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Response {
    let (client, ns) = stores(&state).await;
    match scim::edit_directory(&client, &ns, |d| scim::delete_group(d, &id)).await {
        Ok(()) => {
            sessions::audit_identity(
                &client,
                &ns,
                &ctx.subject,
                "scim.group.delete",
                &format!("scim-group/{id}"),
                "success",
                "group deleted; roles apply at next sign-in",
            )
            .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => store_fail(e),
    }
}
