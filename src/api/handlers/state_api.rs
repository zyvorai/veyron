// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Roles, groups, automation rules and workflows, kept in the cluster (see `api/state_records.rs`).
//!
//! - `GET /roles`, `GET /roles/:name`: the three roles the server enforces. There are no custom roles.
//! - `/groups`: named lists of console users. A group's role is recorded, not applied.
//! - `/automation/rules` and `/automation/workflows`: stored definitions. This build has no
//!   executor, so every record says `engine: plan-only, executed: false` and `…/run` answers 501.

use crate::api::state_records::{self as store, ENGINE, ENGINE_NOTE, Kind, StateError};
#[cfg(feature = "web")]
use crate::api::{auth_context::AuthContext, http_server::web::SharedState};
#[cfg(feature = "web")]
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

/// The roles the server enforces, with what each may do (see `min_role_for_route`).
pub fn builtin_roles() -> Value {
    json!([
        {"name": "readonly", "builtin": true, "description": "Reads everything the API shows; changes nothing."},
        {"name": "write", "builtin": true, "description": "Reads, and operates machines, snapshots, backups and other day-to-day objects."},
        {"name": "admin", "builtin": true, "description": "Everything, including tenants, quotas, users, API keys, groups and automation."},
    ])
}

#[derive(Debug, Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MemberRequest {
    pub user: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateRuleRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "manual")]
    pub trigger: String,
    #[serde(default)]
    pub cron: Option<String>,
    #[serde(default)]
    pub event_type: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct EnabledRequest {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateWorkflowRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub template: String,
}

fn manual() -> String {
    "manual".into()
}
fn yes() -> bool {
    true
}

/// The spec for a new rule, or why it is refused. Shared with the CLI.
pub fn new_rule_spec(req: &CreateRuleRequest) -> Result<Value, StateError> {
    let trigger = crate::handlers::automation::parse_trigger_type(
        &req.trigger,
        req.cron.as_deref(),
        req.event_type.as_deref(),
    )
    .map_err(|e| StateError::Invalid(e.to_string()))?;
    Ok(store::rule_spec(
        req.description.clone(),
        &trigger,
        req.enabled,
    ))
}

/// The spec for a new workflow, or why it is refused. Shared with the CLI.
pub fn new_workflow_spec(req: &CreateWorkflowRequest) -> Result<Value, StateError> {
    let wf = crate::handlers::automation::builtin_workflow(&req.template).ok_or_else(|| {
        StateError::Invalid(format!(
            "unknown template '{}'. Templates: {}",
            req.template,
            crate::handlers::automation::BUILTIN_WORKFLOW_KEYS
        ))
    })?;
    Ok(store::workflow_spec(
        req.description.clone(),
        &req.template,
        &wf,
    ))
}

pub fn not_executed(what: &str, name: &str) -> String {
    format!(
        "{what} '{name}' was not run: Veyron has no automation executor yet. Nothing was started, stopped or snapshotted, and no step was run."
    )
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/roles", get(list_roles))
        .route("/roles/:name", get(get_role))
        .route("/groups", get(list_groups).post(create_group))
        .route("/groups/:name", get(get_group).delete(delete_group))
        .route("/groups/:name/members", post(add_member))
        .route(
            "/groups/:name/members/:user",
            axum::routing::delete(remove_member),
        )
        .route("/automation", get(automation_status))
        .route("/automation/rules", get(list_rules).post(create_rule))
        .route("/automation/rules/:name", get(get_rule).delete(delete_rule))
        .route("/automation/rules/:name/enabled", post(set_rule_enabled))
        .route("/automation/rules/:name/run", post(run_rule))
        .route(
            "/automation/workflows",
            get(list_workflows).post(create_workflow),
        )
        .route(
            "/automation/workflows/:name",
            get(get_workflow).delete(delete_workflow),
        )
        .route("/automation/workflows/:name/run", post(run_workflow))
        .with_state(state)
}

#[cfg(feature = "web")]
type Reply = (StatusCode, Json<Value>);

#[cfg(feature = "web")]
fn fail(e: StateError) -> Reply {
    let (status, code) = match &e {
        StateError::Invalid(_) => (StatusCode::BAD_REQUEST, "INVALID_REQUEST"),
        StateError::Exists(_) => (StatusCode::CONFLICT, "ALREADY_EXISTS"),
        StateError::NotFound(_) => (StatusCode::NOT_FOUND, "NOT_FOUND"),
        StateError::Kube(_) => (StatusCode::INTERNAL_SERVER_ERROR, "UPSTREAM_FAILED"),
    };
    (
        status,
        Json(json!({"error": code, "message": e.to_string()})),
    )
}

#[cfg(feature = "web")]
fn not_implemented(message: String) -> Reply {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({"error": "NOT_IMPLEMENTED", "message": message, "engine": ENGINE})),
    )
}

#[cfg(feature = "web")]
async fn clients(state: &SharedState) -> (crate::kube::KubeClient, kube::Client, String) {
    let (kc, ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let client = kc.home_or_self().await.client();
    (kc, client, ns)
}

#[cfg(feature = "web")]
async fn list_of(state: SharedState, kind: Kind) -> Result<Json<Value>, Reply> {
    let (_, client, _) = clients(&state).await;
    let rows = store::list(&client, kind).await.map_err(fail)?;
    Ok(Json(Value::Array(
        rows.iter().map(|r| store::view(kind, r)).collect(),
    )))
}

#[cfg(feature = "web")]
async fn get_of(state: SharedState, kind: Kind, name: String) -> Result<Json<Value>, Reply> {
    let (_, client, _) = clients(&state).await;
    let r = store::get(&client, kind, &name).await.map_err(fail)?;
    Ok(Json(store::view(kind, &r)))
}

#[cfg(feature = "web")]
async fn delete_of(state: SharedState, kind: Kind, name: String) -> Result<Json<Value>, Reply> {
    let (_, client, _) = clients(&state).await;
    store::delete(&client, kind, &name).await.map_err(fail)?;
    Ok(Json(json!({"status": "deleted", "name": name})))
}

#[cfg(feature = "web")]
async fn create_of(
    state: SharedState,
    kind: Kind,
    name: &str,
    spec: Result<Value, StateError>,
    actor: &str,
) -> Result<Reply, Reply> {
    let (_, client, _) = clients(&state).await;
    let r = store::create(&client, kind, name, spec.map_err(fail)?, actor)
        .await
        .map_err(fail)?;
    Ok((StatusCode::CREATED, Json(store::view(kind, &r))))
}

#[cfg(feature = "web")]
async fn list_roles() -> Json<Value> {
    Json(builtin_roles())
}

#[cfg(feature = "web")]
async fn get_role(Path(name): Path<String>) -> Result<Json<Value>, Reply> {
    builtin_roles()
        .as_array()
        .and_then(|a| a.iter().find(|r| r["name"] == name.to_lowercase()).cloned())
        .map(Json)
        .ok_or_else(|| {
            fail(StateError::NotFound(format!(
                "role '{name}' not found: the server has only {}",
                store::ROLES.join(", ")
            )))
        })
}

#[cfg(feature = "web")]
async fn list_groups(State(state): State<SharedState>) -> Result<Json<Value>, Reply> {
    list_of(state, Kind::Group).await
}

#[cfg(feature = "web")]
async fn get_group(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Reply> {
    get_of(state, Kind::Group, name).await
}

#[cfg(feature = "web")]
async fn create_group(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Json(req): Json<CreateGroupRequest>,
) -> Result<Reply, Reply> {
    let spec = store::group_spec(req.description, req.role);
    create_of(state, Kind::Group, &req.name, spec, &ctx.subject).await
}

#[cfg(feature = "web")]
async fn delete_group(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Reply> {
    delete_of(state, Kind::Group, name).await
}

#[cfg(feature = "web")]
async fn add_member(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(req): Json<MemberRequest>,
) -> Result<Json<Value>, Reply> {
    let (kc, _, ns) = clients(&state).await;
    let (rec, changed) = store::add_user_to_group(&kc, &ns, &name, req.user.trim())
        .await
        .map_err(fail)?;
    let mut v = store::view(Kind::Group, &rec);
    v["changed"] = json!(changed);
    Ok(Json(v))
}

#[cfg(feature = "web")]
async fn remove_member(
    State(state): State<SharedState>,
    Path((name, user)): Path<(String, String)>,
) -> Result<Json<Value>, Reply> {
    let (_, client, _) = clients(&state).await;
    let (rec, changed) = store::remove_user_from_group(&client, &name, &user)
        .await
        .map_err(fail)?;
    let mut v = store::view(Kind::Group, &rec);
    v["changed"] = json!(changed);
    Ok(Json(v))
}

#[cfg(feature = "web")]
async fn automation_status(State(state): State<SharedState>) -> Result<Json<Value>, Reply> {
    let (_, client, _) = clients(&state).await;
    let rules = store::list(&client, Kind::AutomationRule)
        .await
        .map_err(fail)?;
    let workflows = store::list(&client, Kind::Workflow).await.map_err(fail)?;
    Ok(Json(json!({
        "engine": ENGINE,
        "executes": false,
        "note": ENGINE_NOTE,
        "rules": rules.len(),
        "workflows": workflows.len(),
    })))
}

#[cfg(feature = "web")]
async fn list_rules(State(state): State<SharedState>) -> Result<Json<Value>, Reply> {
    list_of(state, Kind::AutomationRule).await
}

#[cfg(feature = "web")]
async fn get_rule(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Reply> {
    get_of(state, Kind::AutomationRule, name).await
}

#[cfg(feature = "web")]
async fn create_rule(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Json(req): Json<CreateRuleRequest>,
) -> Result<Reply, Reply> {
    create_of(
        state,
        Kind::AutomationRule,
        &req.name,
        new_rule_spec(&req),
        &ctx.subject,
    )
    .await
}

#[cfg(feature = "web")]
async fn delete_rule(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Reply> {
    delete_of(state, Kind::AutomationRule, name).await
}

#[cfg(feature = "web")]
async fn set_rule_enabled(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(req): Json<EnabledRequest>,
) -> Result<Json<Value>, Reply> {
    let (_, client, _) = clients(&state).await;
    let r = store::modify(&client, Kind::AutomationRule, &name, |spec| {
        spec["enabled"] = json!(req.enabled);
        Ok(())
    })
    .await
    .map_err(fail)?;
    Ok(Json(store::view(Kind::AutomationRule, &r)))
}

#[cfg(feature = "web")]
async fn run_rule(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Reply> {
    // A rule that is not there is a 404; one that is there cannot run.
    let _ = get_of(state, Kind::AutomationRule, name.clone()).await?;
    Err(not_implemented(not_executed("Automation rule", &name)))
}

#[cfg(feature = "web")]
async fn list_workflows(State(state): State<SharedState>) -> Result<Json<Value>, Reply> {
    list_of(state, Kind::Workflow).await
}

#[cfg(feature = "web")]
async fn get_workflow(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Reply> {
    get_of(state, Kind::Workflow, name).await
}

#[cfg(feature = "web")]
async fn create_workflow(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Json(req): Json<CreateWorkflowRequest>,
) -> Result<Reply, Reply> {
    create_of(
        state,
        Kind::Workflow,
        &req.name,
        new_workflow_spec(&req),
        &ctx.subject,
    )
    .await
}

#[cfg(feature = "web")]
async fn delete_workflow(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Reply> {
    delete_of(state, Kind::Workflow, name).await
}

#[cfg(feature = "web")]
async fn run_workflow(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Reply> {
    let _ = get_of(state, Kind::Workflow, name.clone()).await?;
    Err(not_implemented(not_executed("Workflow", &name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_has_three_roles_and_no_custom_ones() {
        let roles = builtin_roles();
        let names: Vec<&str> = roles
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, store::ROLES);
    }

    #[test]
    fn rule_requests_are_validated_like_the_cli_did() {
        let mk = |trigger: &str, cron: Option<&str>| CreateRuleRequest {
            name: "r".into(),
            description: None,
            trigger: trigger.into(),
            cron: cron.map(str::to_string),
            event_type: None,
            enabled: true,
        };
        assert!(new_rule_spec(&mk("manual", None)).is_ok());
        assert!(new_rule_spec(&mk("schedule", Some("0 3 * * *"))).is_ok());
        assert!(new_rule_spec(&mk("schedule", None)).is_err());
        assert!(new_rule_spec(&mk("metric", None)).is_err());
        let spec = new_rule_spec(&mk("schedule", Some("0 3 * * *"))).unwrap();
        assert_eq!(spec["enabled"], true);
    }

    #[test]
    fn workflows_come_from_a_known_template_and_keep_its_steps() {
        let req = |t: &str| CreateWorkflowRequest {
            name: "w".into(),
            description: None,
            template: t.into(),
        };
        let spec = new_workflow_spec(&req("maintenance")).unwrap();
        assert!(!spec["steps"].as_array().unwrap().is_empty());
        let e = new_workflow_spec(&req("nope")).unwrap_err().to_string();
        assert!(e.contains("vm-provisioning"), "{e}");
    }

    #[test]
    fn a_run_request_says_nothing_ran() {
        let m = not_executed("Workflow", "w");
        assert!(
            m.contains("was not run") && m.contains("no automation executor"),
            "{m}"
        );
    }
}
