// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Content library, cluster blueprints and profiles, and git template sources. The logic and the state
//! live in [`crate::content_library`]; this file serves it.
//!
//! * `GET /content-library`, `GET/POST /content-library/keys`, `DELETE /content-library/keys/:id`: trusted keys (Admin writes)
//! * `POST /content-library/verify` (Write): check a bundle, store nothing
//! * `POST /content-library/import` (Admin): verify, then store as drafts
//! * `GET /content-library/drafts[/:id]`, `DELETE /content-library/drafts/:id`, `POST .../promote` (Admin)
//! * `GET/POST /cluster-blueprints`, `GET/PUT/DELETE /cluster-blueprints/:name`, `POST /cluster-blueprints/:name/apply`
//! * `GET /cluster-blueprints/:name/applies`, `POST /cluster-blueprints/:name/apply/:id/rollback` (Admin; dry run by default)
//! * `GET/POST /cluster-profiles`, `GET/PUT/DELETE /cluster-profiles/:name`
//! * `GET/POST /git-template-sources`, `DELETE /git-template-sources/:name`, `POST /git-template-sources/:name/sync` (Admin)
//!
//! Tested with fakes, not verified on a live cluster. Nothing here applies imported content on its own.

use crate::api::auth_context::AuthContext;
use crate::api::handlers::compliance_fw::ClusterBackend;
use crate::api::http_server::web::SharedState;
use crate::blueprints::Blueprint;
use crate::content_library::applies::{self, Live, MachineGate};
use crate::content_library::git::SystemGit;
use crate::content_library::plan::{self, VmCreator};
use crate::content_library::store::{self, GitSourceInput, ImportOptions, StoreError, SyncOptions};
use crate::content_library::templates as ctpl;
use crate::content_library::{self as cl, NOTICE};
use crate::kube::KubeClient;
use crate::profiles::Profile;
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/content-library", get(summary))
        .route("/content-library/keys", get(list_keys).post(add_key))
        .route("/content-library/keys/:id", delete(remove_key))
        .route("/content-library/verify", post(verify_bundle))
        .route("/content-library/import", post(import_bundle))
        .route("/content-library/export", post(export_bundle))
        .route("/content-library/drafts", get(list_drafts))
        .route(
            "/content-library/drafts/:id",
            get(get_draft).delete(delete_draft),
        )
        .route("/content-library/drafts/:id/promote", post(promote_draft))
        .route(
            "/cluster-blueprints",
            get(list_blueprints).post(create_blueprint),
        )
        .route(
            "/cluster-blueprints/:name",
            get(get_blueprint)
                .put(update_blueprint)
                .delete(delete_blueprint),
        )
        .route("/cluster-blueprints/:name/apply", post(apply_blueprint))
        .route("/cluster-blueprints/:name/applies", get(list_applies))
        .route(
            "/cluster-blueprints/:name/apply/:id/rollback",
            post(rollback_apply),
        )
        .route(
            "/cluster-blueprints/:name/validate",
            post(validate_blueprint),
        )
        .route("/cluster-profiles", get(list_profiles).post(create_profile))
        .route(
            "/cluster-profiles/:name",
            get(get_profile).put(update_profile).delete(delete_profile),
        )
        .route("/git-template-sources", get(list_sources).post(add_source))
        .route("/git-template-sources/:name", delete(remove_source))
        .route("/git-template-sources/:name/sync", post(sync_source))
        .with_state(state)
}

fn reply(e: StoreError) -> Response {
    let code = match &e {
        StoreError::BadRequest(_) => StatusCode::BAD_REQUEST,
        StoreError::NotFound(_) => StatusCode::NOT_FOUND,
        StoreError::Conflict(_) => StatusCode::CONFLICT,
        StoreError::Unavailable(_) => StatusCode::NOT_IMPLEMENTED,
        StoreError::Cluster(_) => StatusCode::BAD_GATEWAY,
    };
    (
        code,
        Json(json!({ "error": e.to_string(), "notice": NOTICE })),
    )
        .into_response()
}

fn problems(p: Vec<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": format!("the bundle was refused: {}", p.first().cloned().unwrap_or_default()),
            "problems": p,
            "notice": NOTICE,
        })),
    )
        .into_response()
}

async fn backend(state: &SharedState) -> (ClusterBackend, ()) {
    let s = state.read().await;
    (ClusterBackend::new(&s.kube_client, &s.namespace), ())
}

fn actor(auth: Option<Extension<AuthContext>>) -> String {
    auth.map(|a| a.0.subject)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn ok(v: Value) -> Response {
    Json(v).into_response()
}

// ------------------------------------------------------------------ keys, bundles, drafts

async fn summary(State(state): State<SharedState>) -> Response {
    let (b, _) = backend(&state).await;
    let keys = store::list_keys(&b).await.map(|k| k.len());
    let drafts = store::list_drafts(&b).await.map(|d| d.len());
    match (keys, drafts) {
        (Ok(keys), Ok(drafts)) => ok(json!({
            "notice": NOTICE,
            "format": cl::BUNDLE_FORMAT,
            "signature": "detached ed25519 over the manifest bytes; the manifest lists the SHA-256 of every file",
            "limits": {
                "bundleBytes": cl::MAX_BUNDLE_BYTES, "fileBytes": cl::MAX_FILE_BYTES,
                "files": cl::MAX_FILES, "drafts": store::MAX_DRAFTS, "trustedKeys": store::MAX_KEYS,
            },
            "trustedKeys": keys,
            "drafts": drafts,
            "notBuilt": "Exporting and signing bundles is not built; sign with your own tooling and add the public key here.",
        })),
        (Err(e), _) | (_, Err(e)) => reply(e),
    }
}

async fn list_keys(State(state): State<SharedState>) -> Response {
    let (b, _) = backend(&state).await;
    match store::list_keys(&b).await {
        Ok(keys) => ok(json!({ "keys": keys })),
        Err(e) => reply(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyBody {
    public_key: String,
    label: String,
}

async fn add_key(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(body): Json<KeyBody>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::add_key(&b, &body.public_key, &body.label, &actor(auth), Utc::now()).await {
        Ok(k) => (StatusCode::CREATED, Json(json!({ "key": k }))).into_response(),
        Err(e) => reply(e),
    }
}

async fn remove_key(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::remove_key(&b, &id, &actor(auth)).await {
        Ok(()) => ok(json!({ "removed": id })),
        Err(e) => reply(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyBody {
    bundle: Value,
}

fn trust_json(v: &cl::Verified) -> Value {
    json!({
        "trust": v.trust,
        "manifest": { "name": v.manifest.name, "version": v.manifest.version, "publisher": v.manifest.publisher, "created": v.manifest.created },
        "files": v.files.iter().map(|f| json!({"path": f.path, "kind": f.kind, "name": f.name, "sha256": f.sha256})).collect::<Vec<_>>(),
    })
}

async fn verify_bundle(State(state): State<SharedState>, Json(body): Json<VerifyBody>) -> Response {
    let (b, _) = backend(&state).await;
    let keys = match store::list_keys(&b).await {
        Ok(k) => k,
        Err(e) => return reply(e),
    };
    match cl::verify(&body.bundle, &keys) {
        Ok(v) => {
            let mut j = trust_json(&v);
            j["notice"] = json!(NOTICE);
            j["importable"] = json!(v.trust.is_signed());
            j["note"] = json!(if v.trust.is_signed() {
                "Signed by a trusted key. Importing stores drafts only."
            } else {
                "Not signed by a trusted key. An Admin can still import it as drafts by allowing unsigned and typing the bundle name."
            });
            ok(j)
        }
        Err(p) => problems(p),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportBody {
    bundle: Value,
    #[serde(default)]
    allow_unsigned: bool,
    #[serde(default)]
    confirm: Option<String>,
}

async fn import_bundle(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(body): Json<ImportBody>,
) -> Response {
    let (b, _) = backend(&state).await;
    let who = actor(auth);
    let keys = match store::list_keys(&b).await {
        Ok(k) => k,
        Err(e) => return reply(e),
    };
    let v = match cl::verify(&body.bundle, &keys) {
        Ok(v) => v,
        Err(p) => {
            use crate::compliance_fw::store::Backend;
            b.audit(
                &who,
                "content.import",
                "denied",
                format!("bundle refused: {}", p.first().cloned().unwrap_or_default()),
            )
            .await;
            return problems(p);
        }
    };
    let opts = ImportOptions {
        allow_unsigned: body.allow_unsigned,
        confirm: body.confirm,
    };
    match store::import(&b, &v, &opts, &who, Utc::now()).await {
        Ok(drafts) => {
            let mut j = trust_json(&v);
            j["notice"] = json!(NOTICE);
            j["drafts"] = json!(drafts.iter().map(cl::Draft::summary).collect::<Vec<_>>());
            j["note"] = json!("Stored as drafts. Nothing was applied.");
            (StatusCode::CREATED, Json(j)).into_response()
        }
        Err(e) => reply(e),
    }
}

async fn list_drafts(State(state): State<SharedState>) -> Response {
    let (b, _) = backend(&state).await;
    match store::list_drafts(&b).await {
        Ok(d) => ok(
            json!({ "notice": NOTICE, "drafts": d.iter().map(cl::Draft::summary).collect::<Vec<_>>() }),
        ),
        Err(e) => reply(e),
    }
}

async fn get_draft(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    let (b, _) = backend(&state).await;
    match store::get_draft(&b, &id).await {
        Ok(d) => ok(json!({ "notice": NOTICE, "draft": d })),
        Err(e) => reply(e),
    }
}

async fn delete_draft(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::delete_draft(&b, &id, &actor(auth)).await {
        Ok(()) => ok(json!({ "deleted": id })),
        Err(e) => reply(e),
    }
}

async fn promote_draft(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::promote(&b, &id, &actor(auth)).await {
        Ok((kind, name)) => ok(
            json!({ "promoted": id, "kind": kind, "name": name, "note": "It is a cluster item now; applying a blueprint is still a dry run until confirmed." }),
        ),
        Err(e) => reply(e),
    }
}

// ------------------------------------------------------------------ cluster blueprints

fn blueprint_row(b: &Blueprint, builtin: bool) -> Value {
    json!({ "name": b.name, "description": b.description, "tags": b.tags, "vms": b.vms.len(), "builtin": builtin })
}

async fn list_blueprints(State(state): State<SharedState>) -> Response {
    let (b, _) = backend(&state).await;
    let custom = match store::list_custom::<_, Blueprint>(&b).await {
        Ok(c) => c,
        Err(e) => return reply(e),
    };
    let mut rows: Vec<Value> = crate::blueprints::builtin_list()
        .iter()
        .map(|x| blueprint_row(x, true))
        .collect();
    rows.extend(custom.iter().map(|x| blueprint_row(x, false)));
    ok(json!({ "notice": NOTICE, "blueprints": rows }))
}

async fn find_blueprint(b: &ClusterBackend, name: &str) -> Result<(Blueprint, bool), StoreError> {
    if let Some(x) = crate::blueprints::builtin_list()
        .into_iter()
        .find(|x| x.name == name)
    {
        return Ok((x, true));
    }
    store::list_custom::<_, Blueprint>(b)
        .await?
        .into_iter()
        .find(|x| x.name == name)
        .map(|x| (x, false))
        .ok_or_else(|| StoreError::NotFound(format!("no blueprint '{name}'")))
}

async fn get_blueprint(State(state): State<SharedState>, Path(name): Path<String>) -> Response {
    let (b, _) = backend(&state).await;
    match find_blueprint(&b, &name).await {
        Ok((bp, builtin)) => ok(json!({ "blueprint": bp, "builtin": builtin })),
        Err(e) => reply(e),
    }
}

fn parse_bp(name_hint: &str, v: Value) -> Result<Blueprint, StoreError> {
    let Value::Object(map) = v else {
        return Err(StoreError::BadRequest(
            "the blueprint must be a JSON object".into(),
        ));
    };
    cl::parse_blueprint(name_hint, map).map_err(StoreError::BadRequest)
}

async fn create_blueprint(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(v): Json<Value>,
) -> Response {
    let (b, _) = backend(&state).await;
    let hint = v
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("blueprint")
        .to_string();
    match parse_bp(&hint, v) {
        Ok(bp) => match store::create_item(&b, bp, &actor(auth)).await {
            Ok(bp) => (StatusCode::CREATED, Json(json!({ "blueprint": bp }))).into_response(),
            Err(e) => reply(e),
        },
        Err(e) => reply(e),
    }
}

async fn update_blueprint(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
    Json(mut v): Json<Value>,
) -> Response {
    let (b, _) = backend(&state).await;
    if let Some(o) = v.as_object_mut() {
        o.insert("name".into(), json!(name));
    }
    match parse_bp(&name, v) {
        Ok(bp) => match store::replace_item(&b, bp, &actor(auth)).await {
            Ok(bp) => ok(json!({ "blueprint": bp })),
            Err(e) => reply(e),
        },
        Err(e) => reply(e),
    }
}

async fn delete_blueprint(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::delete_item::<_, Blueprint>(&b, &name, &actor(auth)).await {
        Ok(()) => ok(json!({ "deleted": name })),
        Err(e) => reply(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyBody {
    /// Namespace the VMs are created in.
    namespace: String,
    #[serde(default)]
    prefix: Option<String>,
    #[serde(default)]
    start: bool,
    /// Defaults to true: only a plan is returned.
    #[serde(default = "yes")]
    dry_run: bool,
    /// The hash of a plan the caller has seen.
    #[serde(default)]
    plan_hash: Option<String>,
    /// The blueprint name, typed.
    #[serde(default)]
    confirm: Option<String>,
}

fn yes() -> bool {
    true
}

pub(crate) struct ClusterCreator(pub(crate) KubeClient);

fn machines(k: &KubeClient, ns: &str) -> kube::Api<crate::kairon::Machine> {
    kube::Api::namespaced(k.client(), ns)
}

impl VmCreator for ClusterCreator {
    /// A create over an existing machine fails (the backend uses a plain create, never an apply); the UID is
    /// read back so a rollback can tell this machine from any other of the same name.
    async fn create(&self, config: &crate::config::VMConfig) -> Result<String, String> {
        self.0
            .create_vm(config)
            .await
            .map_err(|e| format!("{e:#}"))?;
        Ok(machines(&self.0, &config.namespace)
            .get(&config.name)
            .await
            .ok()
            .and_then(|m| m.metadata.uid)
            .unwrap_or_default())
    }
}

/// The live side of a rollback: a machine is only ever deleted with a UID precondition.
pub(crate) struct ClusterGate(pub(crate) KubeClient);

impl MachineGate for ClusterGate {
    async fn inspect(&self, namespace: &str, name: &str) -> Result<Option<Live>, String> {
        let m = machines(&self.0, namespace)
            .get_opt(name)
            .await
            .map_err(|e| e.to_string())?;
        Ok(m.map(|m| Live {
            uid: m.metadata.uid.clone().unwrap_or_default(),
            apply_label: m
                .metadata
                .labels
                .as_ref()
                .and_then(|l| l.get(applies::LABEL_APPLY).cloned()),
        }))
    }
    async fn delete(&self, namespace: &str, name: &str, uid: &str) -> Result<(), String> {
        let dp = kube::api::DeleteParams {
            preconditions: Some(kube::api::Preconditions {
                uid: Some(uid.to_string()),
                resource_version: None,
            }),
            ..Default::default()
        };
        machines(&self.0, namespace)
            .delete(name, &dp)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// A namespace-scoped API key may only apply into its own namespaces. The auth middleware
/// already refuses such a key on this route (no namespace in the path); this is the second lock
/// for the namespace in the body, so it holds if the route ever becomes reachable.
fn apply_scope_refusal(scopes: Option<&[String]>, namespace: &str) -> Option<String> {
    let scopes = scopes?;
    crate::api::key_store::scope_forbids_namespace(scopes, namespace).then(|| {
        format!(
            "API key is scoped to namespaces [{}] and cannot apply a blueprint into namespace '{namespace}'",
            scopes.join(", ")
        )
    })
}

async fn apply_blueprint(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    scopes: Option<Extension<crate::api::key_store::KeyScopes>>,
    Path(name): Path<String>,
    Json(body): Json<ApplyBody>,
) -> Response {
    if let Some(msg) =
        apply_scope_refusal(scopes.as_ref().map(|s| s.0.0.as_slice()), &body.namespace)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": msg, "notice": NOTICE })),
        )
            .into_response();
    }
    let (b, kube) = {
        let s = state.read().await;
        (
            ClusterBackend::new(&s.kube_client, &s.namespace),
            s.kube_client.clone(),
        )
    };
    let who = actor(auth);
    let (bp, _) = match find_blueprint(&b, &name).await {
        Ok(x) => x,
        Err(e) => return reply(e),
    };
    let custom_profiles = match store::list_custom::<_, Profile>(&b).await {
        Ok(p) => p,
        Err(e) => return reply(e),
    };
    let custom_templates = match ctpl::list(&b).await {
        Ok(t) => t,
        Err(e) => return reply(e),
    };
    let builtin_profiles = crate::profiles::builtin_list();
    let profile = |n: &str| {
        custom_profiles
            .iter()
            .chain(builtin_profiles.iter())
            .find(|p| p.name == n)
            .cloned()
    };
    let prefix = body.prefix.clone().unwrap_or_else(|| name.clone());
    let (plan, steps) = match plan::build(
        &bp,
        &prefix,
        &body.namespace,
        body.start,
        |t| ctpl::resolve(t, &custom_templates),
        profile,
    ) {
        Ok(x) => x,
        Err(e) => return reply(StoreError::BadRequest(e.to_string())),
    };
    if body.dry_run {
        return ok(json!({
            "dryRun": true,
            "plan": plan,
            "notice": NOTICE,
            "note": "Nothing was created. To apply, send dry_run=false with this plan_hash and confirm=<blueprint name>. Nothing is rolled back automatically: VMs created before a failure stay. After a failed apply an Admin can ask for a rollback (a dry run of its own).",
        }));
    }
    if body.plan_hash.as_deref() != Some(plan.hash.as_str()) {
        use crate::compliance_fw::store::Backend;
        b.audit(
            &who,
            "blueprint.apply",
            "denied",
            format!("{name}: plan hash missing or stale"),
        )
        .await;
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "plan_hash is missing or does not match the plan the server builds now; review the plan and send its hash",
                "plan": plan,
                "notice": NOTICE,
            })),
        )
            .into_response();
    }
    if body.confirm.as_deref() != Some(name.as_str()) {
        return reply(StoreError::BadRequest(format!(
            "type the blueprint name '{name}' in confirm to create {} machine(s)",
            plan.steps.len()
        )));
    }
    let now = Utc::now();
    let apply_id = applies::new_id(&name, &plan.hash, now);
    let outcome = plan::apply(&steps, &ClusterCreator(kube), &apply_id).await;
    let rec = applies::ApplyRecord {
        id: apply_id.clone(),
        blueprint: name.clone(),
        namespace: body.namespace.clone(),
        prefix: prefix.clone(),
        plan_hash: plan.hash.clone(),
        actor: who.clone(),
        at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        created: outcome.created_machines.clone(),
        failed: outcome.failed.clone(),
        rollback: None,
    };
    let offered = rec.rollback_offered();
    let recorded = applies::record(&b, rec).await;
    {
        use crate::compliance_fw::store::Backend;
        b.audit(
            &who,
            "blueprint.apply",
            if outcome.failed.is_empty() {
                "success"
            } else {
                "partial"
            },
            format!(
                "{name} in {}: {} created, {} failed (apply {apply_id}, plan {})",
                body.namespace,
                outcome.created.len(),
                outcome.failed.len(),
                &plan.hash[..12]
            ),
        )
        .await;
    }
    ok(json!({
        "dryRun": false,
        "plan": plan,
        "outcome": outcome,
        "complete": outcome.failed.is_empty(),
        "applyId": apply_id,
        "recorded": recorded.is_ok(),
        "recordError": recorded.err().map(|e| e.to_string()),
        "rollback": if offered { json!({
            "offered": true,
            "request": format!("POST /cluster-blueprints/{name}/apply/{apply_id}/rollback"),
            "note": "Not automatic. Send it with dry_run=true (the default) to see exactly which machines would be deleted, then again with dry_run=false, that plan's hash and the typed phrase.",
        }) } else { json!({ "offered": false }) },
        "notice": NOTICE,
    }))
}

async fn list_applies(State(state): State<SharedState>, Path(name): Path<String>) -> Response {
    let (b, _) = backend(&state).await;
    match applies::list(&b, &name).await {
        Ok(r) => ok(json!({
            "blueprint": name,
            "applies": r.iter().map(|x| {
                let mut v = serde_json::to_value(x).unwrap_or_default();
                v["rollbackOffered"] = json!(x.rollback_offered());
                v
            }).collect::<Vec<_>>(),
            "keeps": applies::MAX_PER_BLUEPRINT,
            "notice": NOTICE,
        })),
        Err(e) => reply(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RollbackBody {
    /// Defaults to true: only the plan is returned.
    #[serde(default = "yes")]
    dry_run: bool,
    #[serde(default)]
    plan_hash: Option<String>,
    /// The phrase from the plan, typed.
    #[serde(default)]
    confirm: Option<String>,
}

/// The explicit follow-up to a failed apply. Dry run by default; a real run needs the hash of that dry
/// run's plan and the typed phrase, and deletes only machines this apply created (UID and label checked).
async fn rollback_apply(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((name, id)): Path<(String, String)>,
    body: Option<Json<RollbackBody>>,
) -> Response {
    let (b, kube) = {
        let s = state.read().await;
        (
            ClusterBackend::new(&s.kube_client, &s.namespace),
            s.kube_client.clone(),
        )
    };
    let body = body.map(|b| b.0).unwrap_or(RollbackBody {
        dry_run: true,
        plan_hash: None,
        confirm: None,
    });
    let gate = ClusterGate(kube);
    if body.dry_run {
        let rec = match applies::get(&b, &name, &id).await {
            Ok(r) => r,
            Err(e) => return reply(e),
        };
        return match applies::plan_rollback(&rec, &gate).await {
            Ok(plan) => ok(json!({
                "dryRun": true,
                "plan": plan,
                "notice": NOTICE,
                "note": "Nothing was deleted. Only the machines under will_delete are removed, and only if they still have the recorded UID and this apply's label. To run it, send dry_run=false with this plan_hash and confirm set to the confirm_phrase.",
            })),
            Err(e) => reply(e),
        };
    }
    match applies::run_rollback(
        &b,
        &gate,
        &name,
        &id,
        body.plan_hash.as_deref(),
        body.confirm.as_deref(),
        &actor(auth),
        Utc::now(),
    )
    .await
    {
        Ok((plan, out)) => ok(json!({
            "dryRun": false,
            "plan": plan,
            "outcome": out,
            "complete": out.failed.is_empty(),
            "notice": NOTICE,
        })),
        Err(e) => reply(e),
    }
}

// ------------------------------------------------------------------ cluster profiles

async fn list_profiles(State(state): State<SharedState>) -> Response {
    let (b, _) = backend(&state).await;
    let custom = match store::list_custom::<_, Profile>(&b).await {
        Ok(c) => c,
        Err(e) => return reply(e),
    };
    let mut rows: Vec<Value> = crate::profiles::builtin_list()
        .iter()
        .map(|p| json!({"profile": p, "builtin": true}))
        .collect();
    rows.extend(
        custom
            .iter()
            .map(|p| json!({"profile": p, "builtin": false})),
    );
    ok(json!({ "profiles": rows }))
}

async fn get_profile(State(state): State<SharedState>, Path(name): Path<String>) -> Response {
    let (b, _) = backend(&state).await;
    if let Some(p) = crate::profiles::builtin_list()
        .into_iter()
        .find(|p| p.name == name)
    {
        return ok(json!({ "profile": p, "builtin": true }));
    }
    match store::list_custom::<_, Profile>(&b).await {
        Ok(c) => match c.into_iter().find(|p| p.name == name) {
            Some(p) => ok(json!({ "profile": p, "builtin": false })),
            None => reply(StoreError::NotFound(format!("no profile '{name}'"))),
        },
        Err(e) => reply(e),
    }
}

async fn create_profile(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(v): Json<Value>,
) -> Response {
    let (b, _) = backend(&state).await;
    match cl::parse_profile(v) {
        Ok(p) => match store::create_item(&b, p, &actor(auth)).await {
            Ok(p) => (StatusCode::CREATED, Json(json!({ "profile": p }))).into_response(),
            Err(e) => reply(e),
        },
        Err(e) => reply(StoreError::BadRequest(e)),
    }
}

async fn update_profile(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
    Json(mut v): Json<Value>,
) -> Response {
    let (b, _) = backend(&state).await;
    if let Some(o) = v.as_object_mut() {
        o.insert("name".into(), json!(name));
    }
    match cl::parse_profile(v) {
        Ok(p) => match store::replace_item(&b, p, &actor(auth)).await {
            Ok(p) => ok(json!({ "profile": p })),
            Err(e) => reply(e),
        },
        Err(e) => reply(StoreError::BadRequest(e)),
    }
}

async fn delete_profile(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::delete_item::<_, Profile>(&b, &name, &actor(auth)).await {
        Ok(()) => ok(json!({ "deleted": name })),
        Err(e) => reply(e),
    }
}

// ------------------------------------------------------------------ git template sources

async fn list_sources(State(state): State<SharedState>) -> Response {
    let (b, _) = backend(&state).await;
    match store::list_sources(&b).await {
        Ok(s) => ok(json!({
            "notice": NOTICE,
            "note": "Read-only pull of templates/ and blueprints/ over https, pinned to a commit, imported as unsigned drafts. Needs git in the API image.",
            "sources": s,
        })),
        Err(e) => reply(e),
    }
}

async fn add_source(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(input): Json<GitSourceInput>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::add_source(&b, &input, &actor(auth), Utc::now()).await {
        Ok(s) => (StatusCode::CREATED, Json(json!({ "source": s }))).into_response(),
        Err(e) => reply(e),
    }
}

async fn remove_source(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::remove_source(&b, &name, &actor(auth)).await {
        Ok(()) => ok(json!({ "removed": name })),
        Err(e) => reply(e),
    }
}

async fn sync_source(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
    body: Option<Json<SyncOptions>>,
) -> Response {
    let (b, _) = backend(&state).await;
    let opts = body.map(|b| b.0).unwrap_or_default();
    match store::sync_source(&b, &SystemGit, &name, &opts, &actor(auth), Utc::now()).await {
        Ok(r) => ok(
            json!({ "notice": NOTICE, "sync": r, "note": "Stored as unsigned drafts. Nothing was applied." }),
        ),
        Err(e) => reply(e),
    }
}

async fn export_bundle(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<store::ExportRequest>,
) -> Response {
    let (b, _) = backend(&state).await;
    match store::export(&b, &req, &actor(auth), Utc::now()).await {
        Ok(bundle) => ok(json!({
            "notice": NOTICE,
            "bundle": bundle,
            "signed": false,
            "note": "The bundle is NOT signed and the server holds no signing key. Sign it on your own machine with `veyron bundle-sign --key <file>`, then trust the public key on the cluster that imports it.",
        })),
        Err(e) => reply(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ValidateBody {
    /// Namespace the plan is built for. Default `default`.
    #[serde(default)]
    namespace: Option<String>,
    /// A definition to check instead of the stored blueprint.
    #[serde(default)]
    blueprint: Option<Value>,
}

/// Read-only: the checks of an apply's dry run, for the stored blueprint or a definition in the body.
async fn validate_blueprint(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    body: Option<Json<ValidateBody>>,
) -> Response {
    let (b, _) = backend(&state).await;
    let body = body.map(|b| b.0).unwrap_or(ValidateBody {
        namespace: None,
        blueprint: None,
    });
    let bp = match body.blueprint {
        Some(mut v) => {
            if let Some(o) = v.as_object_mut() {
                o.entry("name").or_insert_with(|| json!(name));
            }
            match parse_bp(&name, v) {
                Ok(bp) => bp,
                Err(e) => {
                    return ok(
                        json!({ "valid": false, "problems": [e.to_string()], "plan": null, "notice": NOTICE }),
                    );
                }
            }
        }
        None => match find_blueprint(&b, &name).await {
            Ok((bp, _)) => bp,
            Err(e) => return reply(e),
        },
    };
    let profiles = match store::list_custom::<_, Profile>(&b).await {
        Ok(p) => p,
        Err(e) => return reply(e),
    };
    let templates = match ctpl::list(&b).await {
        Ok(t) => t,
        Err(e) => return reply(e),
    };
    let v = plan::validate(
        &bp,
        body.namespace.as_deref().unwrap_or("default"),
        &profiles,
        &templates,
    );
    ok(json!({
        "valid": v.valid, "problems": v.problems, "plan": v.plan, "notice": NOTICE,
        "note": "Read-only: nothing was created or stored.",
    }))
}

#[cfg(test)]
mod apply_scope_tests {
    use super::apply_scope_refusal;

    fn one() -> Vec<String> {
        vec!["team-a".to_string()]
    }

    #[test]
    fn scoped_key_may_apply_into_its_own_namespace() {
        assert!(apply_scope_refusal(Some(&one()), "team-a").is_none());
    }

    #[test]
    fn scoped_key_is_refused_for_another_namespace_with_a_clear_message() {
        let msg = apply_scope_refusal(Some(&one()), "team-b").unwrap();
        assert!(msg.contains("team-a") && msg.contains("'team-b'"), "{msg}");
    }

    #[test]
    fn scoped_key_is_refused_for_an_empty_namespace() {
        assert!(apply_scope_refusal(Some(&one()), "").is_some());
    }

    #[test]
    fn unscoped_and_non_key_callers_are_not_refused_here() {
        assert!(apply_scope_refusal(None, "anything").is_none());
        assert!(apply_scope_refusal(Some(&[]), "anything").is_none());
        assert!(apply_scope_refusal(Some(&["*".to_string()]), "anything").is_none());
    }
}
