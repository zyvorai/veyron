// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Multi-hypervisor discovery and bulk-migrate planning (vCenter, Proxmox, Hyper-V over WinRM).
//!
//! * `GET/POST /discovery/sources`, `DELETE /discovery/sources/:name`, `POST .../:name/test`: Admin
//! * `POST /discovery/scan`      read-only inventory of one source (Admin)
//! * `POST /discovery/plan`      per-VM mapping, compatibility warnings and a `plan_hash` (Admin)
//! * `POST /discovery/migrate`   dry run by default; a real run needs the `plan_hash` and the typed
//!   phrase, then starts a tracked job (202) that reuses the h2kvm import path (Admin)
//! * `GET /discovery/jobs`, `GET /discovery/migrate/:id`   job list / status (Admin)
//! * `POST /discovery/migrate/:id/abort`    stop before the next VM; nothing created is deleted (Admin)
//! * `POST /discovery/migrate/:id/resume`   continue an `interrupted` or `aborted` job (Admin)
//!
//! Credentials are write-only (a Secret) and never returned or logged. Every response says
//! `verified: "fake-tested"`: tested with fakes, not against a real vCenter/Proxmox/Hyper-V.

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::import_events::{ClusterHooks, audit_batch};
use super::import_lifecycle::KubeStore;
use super::import_mappings::KubeMappingStore;
use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::discovery::audit as daudit;
use crate::discovery::jobs::{self, JobStore, KubeJobs};
use crate::discovery::model::SourceInput;
use crate::discovery::service::{self, ExecRequest, HttpsConnector, PlanRequest, SvcError};
use crate::discovery::store::KubeSources;
use crate::discovery::transport::DiscError;

type Failure = (StatusCode, Json<Value>);

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/discovery/sources", get(list_sources).post(create_source))
        .route("/discovery/sources/:name", delete(delete_source))
        .route("/discovery/sources/:name/test", post(test_source))
        .route("/discovery/scan", post(scan))
        .route("/discovery/plan", post(plan))
        .route("/discovery/migrate", post(migrate))
        .route("/discovery/jobs", get(list_jobs))
        .route("/discovery/migrate/:id", get(job_status))
        .route("/discovery/migrate/:id/abort", post(abort_job))
        .route("/discovery/migrate/:id/resume", post(resume_job))
        .with_state(state)
}

/// Status, tag and extra body fields for an error.
pub fn disc_failure(e: &DiscError) -> (StatusCode, &'static str) {
    match e {
        DiscError::Invalid(_) => (StatusCode::BAD_REQUEST, "INVALID_SOURCE"),
        DiscError::Refused(_) => (StatusCode::BAD_REQUEST, "TARGET_REFUSED"),
        DiscError::NotFound(_) => (StatusCode::NOT_FOUND, "SOURCE_NOT_FOUND"),
        DiscError::NotImplemented(_) => (StatusCode::NOT_IMPLEMENTED, "NOT_IMPLEMENTED"),
        DiscError::Upstream(_) => (StatusCode::BAD_GATEWAY, "SOURCE_UNAVAILABLE"),
        DiscError::Auth(_) => (StatusCode::BAD_GATEWAY, "SOURCE_AUTH_FAILED"),
        DiscError::Store(_) => (StatusCode::BAD_GATEWAY, "SOURCE_STORE_FAILED"),
        DiscError::Conflict(_) => (StatusCode::CONFLICT, "CONFLICT"),
    }
}

pub fn failure(e: SvcError) -> (StatusCode, Value) {
    match e {
        SvcError::Disc(d) => {
            let (code, tag) = disc_failure(&d);
            (code, json!({ "error": tag, "message": d.to_string() }))
        }
        SvcError::Stale(p) => (
            StatusCode::CONFLICT,
            json!({ "error": "PLAN_CHANGED",
                    "message": "the inventory changed since the plan you confirmed; review the new plan and confirm its plan_hash",
                    "plan": p }),
        ),
        SvcError::Confirm { expected } => (
            StatusCode::BAD_REQUEST,
            json!({ "error": "CONFIRMATION_REQUIRED",
                    "message": format!("type the confirmation phrase to run this for real: {expected}"),
                    "confirm_phrase": expected }),
        ),
        SvcError::Batch {
            status,
            code,
            message,
        } => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            json!({ "error": code, "message": message }),
        ),
    }
}

fn fail(e: SvcError) -> Failure {
    let (c, b) = failure(e);
    (c, Json(b))
}

fn dfail(e: DiscError) -> Failure {
    fail(SvcError::Disc(e))
}

async fn ctx(state: &SharedState) -> (kube::Client, String) {
    let s = state.read().await;
    (s.kube_client.client(), s.namespace.clone())
}

fn actor(auth: &Option<Extension<AuthContext>>) -> String {
    auth.as_ref()
        .map(|a| a.0.subject.clone())
        .unwrap_or_else(|| "unknown".into())
}

fn sources(client: &kube::Client, ns: &str) -> KubeSources {
    KubeSources {
        client: client.clone(),
        namespace: ns.to_string(),
    }
}

fn outcome<T>(r: &Result<T, Failure>) -> &'static str {
    if r.is_ok() { "success" } else { "failure" }
}

async fn list_sources(State(state): State<SharedState>) -> Result<Json<Value>, Failure> {
    let (client, ns) = ctx(&state).await;
    let views = service::list(&sources(&client, &ns)).await.map_err(dfail)?;
    Ok(Json(json!({
        "sources": views,
        "verified": crate::discovery::VERIFIED,
        "note": crate::discovery::VERIFIED_NOTE,
    })))
}

async fn create_source(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(input): Json<SourceInput>,
) -> Result<(StatusCode, Json<Value>), Failure> {
    let (client, ns) = ctx(&state).await;
    let by = actor(&auth);
    let (name, insecure, private) = (
        input.name.clone(),
        input.insecure_skip_tls_verify,
        input.allow_private,
    );
    let r = service::register(
        &sources(&client, &ns),
        input,
        &by,
        &chrono::Utc::now().to_rfc3339(),
    )
    .await
    .map(|v| (StatusCode::CREATED, Json(json!(v))))
    .map_err(dfail);
    let mut detail = String::new();
    if insecure {
        detail.push_str("TLS verification OFF; ");
    }
    if private {
        detail.push_str("private targets allowed");
    }
    audit_ev(
        &client,
        &ns,
        daudit::event(
            &by,
            "discovery.source.create",
            &name,
            outcome(&r),
            dispatch_severity(&r, insecure, private),
            &detail,
        ),
    )
    .await;
    r
}

fn dispatch_severity<T>(r: &Result<T, Failure>, insecure: bool, private: bool) -> &'static str {
    if r.is_ok() {
        daudit::source_severity(insecure, private)
    } else {
        "medium"
    }
}

async fn audit_ev(client: &kube::Client, ns: &str, ev: crate::soc::event::SecurityEvent) {
    daudit::emit(client, ns, ev).await;
}

async fn delete_source(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Failure> {
    use crate::discovery::store::SourceStore;
    let (client, ns) = ctx(&state).await;
    let by = actor(&auth);
    let r = sources(&client, &ns)
        .delete(&name)
        .await
        .map(|_| Json(json!({ "deleted": name })))
        .map_err(dfail);
    audit_ev(
        &client,
        &ns,
        dispatch_event(&by, "discovery.source.delete", &name, outcome(&r)),
    )
    .await;
    r
}

fn dispatch_event(
    by: &str,
    action: &str,
    name: &str,
    outcome: &str,
) -> crate::soc::event::SecurityEvent {
    daudit::event(by, action, name, outcome, "low", "")
}

async fn test_source(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Failure> {
    let (client, ns) = ctx(&state).await;
    let by = actor(&auth);
    let r = service::test_source(&sources(&client, &ns), &HttpsConnector, &name)
        .await
        .map(|t| Json(json!(t)))
        .map_err(dfail);
    let ok = r
        .as_ref()
        .map(|j| j.0["ok"].as_bool().unwrap_or(false))
        .unwrap_or(false);
    audit_ev(
        &client,
        &ns,
        dispatch_event(
            &by,
            "discovery.source.test",
            &name,
            if ok { "success" } else { "failure" },
        ),
    )
    .await;
    r
}

#[derive(Debug, Deserialize)]
pub struct ScanBody {
    pub source: String,
}

async fn scan(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(body): Json<ScanBody>,
) -> Result<Json<Value>, Failure> {
    let (client, ns) = ctx(&state).await;
    let by = actor(&auth);
    let r = service::scan(
        &sources(&client, &ns),
        &HttpsConnector,
        &body.source,
        &chrono::Utc::now().to_rfc3339(),
    )
    .await
    .map(|s| Json(json!(s)))
    .map_err(dfail);
    audit_ev(
        &client,
        &ns,
        dispatch_event(&by, "discovery.scan", &body.source, outcome(&r)),
    )
    .await;
    r
}

async fn plan(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<PlanRequest>,
) -> Result<Json<Value>, Failure> {
    let (client, ns) = ctx(&state).await;
    let by = actor(&auth);
    let r = service::make_plan(&sources(&client, &ns), &HttpsConnector, &req)
        .await
        .map(|p| Json(json!(p)))
        .map_err(dfail);
    audit_ev(
        &client,
        &ns,
        dispatch_event(&by, "discovery.plan", &req.source, outcome(&r)),
    )
    .await;
    r
}

async fn migrate(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<ExecRequest>,
) -> Result<(StatusCode, Json<Value>), Failure> {
    let (client, ns) = ctx(&state).await;
    let by = actor(&auth);
    let machines = KubeStore {
        client: client.clone(),
    };
    let mappings = KubeMappingStore {
        client: client.clone(),
        namespace: ns.clone(),
    };
    let (source, dry) = (req.source.clone(), req.dry_run);
    if !dry {
        return start_job(&client, &ns, &by, &source, req, &machines, &mappings).await;
    }
    let r = service::execute(
        &sources(&client, &ns),
        &HttpsConnector,
        &machines,
        &mappings,
        req,
    )
    .await;
    let (result, detail) = match r {
        Ok(out) => {
            let detail = format!(
                "{} importable, {} awaiting export, {} blocked",
                out.importable.len(),
                out.awaiting_export.len(),
                out.blocked.len()
            );
            (Ok((StatusCode::OK, Json(json!(out)))), detail)
        }
        Err(e) => {
            let (c, b) = failure(e);
            let d = format!("refused: {}", b["error"].as_str().unwrap_or("error"));
            (Err((c, Json(b))), d)
        }
    };
    audit_ev(
        &client,
        &ns,
        daudit::event(
            &by,
            "discovery.migrate.dry-run",
            &source,
            outcome(&result),
            "low",
            &detail,
        ),
    )
    .await;
    result
}

fn kube_jobs(client: &kube::Client, ns: &str) -> KubeJobs {
    KubeJobs {
        client: client.clone(),
        namespace: ns.to_string(),
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

async fn start_job(
    client: &kube::Client,
    ns: &str,
    by: &str,
    source: &str,
    req: ExecRequest,
    machines: &KubeStore,
    mappings: &KubeMappingStore,
) -> Result<(StatusCode, Json<Value>), Failure> {
    let r = service::start_migrate(
        &sources(client, ns),
        &HttpsConnector,
        machines,
        mappings,
        &kube_jobs(client, ns),
        req,
        by,
        jobs::RUNNER_API,
        &now(),
    )
    .await;
    let (result, detail) = match r {
        Ok(rec) => {
            let detail = format!("job {}: {} VMs", rec.id, rec.vms.len());
            spawn_runner(client.clone(), ns.to_string(), rec.id.clone());
            (
                Ok((
                    StatusCode::ACCEPTED,
                    Json(json!({
                        "job": rec.view(),
                        "verified": crate::discovery::VERIFIED,
                        "note": crate::discovery::VERIFIED_NOTE,
                    })),
                )),
                detail,
            )
        }
        Err(e) => {
            let (c, b) = failure(e);
            let d = format!("refused: {}", b["error"].as_str().unwrap_or("error"));
            (Err((c, Json(b))), d)
        }
    };
    audit_ev(
        client,
        ns,
        daudit::event(
            by,
            "discovery.migrate.start",
            source,
            outcome(&result),
            "medium",
            &detail,
        ),
    )
    .await;
    result
}

/// Run a job to its end in the background. The record is the source of truth: if this task dies
/// the job is left for `interrupted` handling, never auto-resumed.
pub fn spawn_runner(client: kube::Client, ns: String, id: String) {
    tokio::spawn(async move {
        run_job_kube(client, ns, id, "api").await;
    });
}

/// Work through a job and audit its end. Used by the API task and by the CLI (in the foreground).
pub async fn run_job_kube(client: kube::Client, ns: String, id: String, via: &str) {
    let store = kube_jobs(&client, &ns);
    let machines = KubeStore {
        client: client.clone(),
    };
    let mappings = KubeMappingStore {
        client: client.clone(),
        namespace: ns.clone(),
    };
    let Ok(rec) = store.get(&id).await else {
        return;
    };
    let by = rec.actor.clone();
    let res = jobs::run(&store, &machines, &mappings, &id, now, |rep| {
        let (c, n, a) = (client.clone(), ns.clone(), by.clone());
        async move { audit_report(&c, &n, &a, &rep).await }
    })
    .await;
    let (outcome, sev, detail) = match res {
        Ok(r) => (
            if r.state == jobs::FAILED {
                "failure"
            } else {
                "success"
            },
            if r.state == jobs::FAILED {
                "medium"
            } else {
                "low"
            },
            format!(
                "job {id} {} via {via}: {} done, {} failed, {} skipped, {} pending",
                r.state,
                r.count(jobs::V_DONE),
                r.count(jobs::V_FAILED),
                r.count(jobs::V_SKIPPED),
                r.count(jobs::PENDING)
            ),
        ),
        Err(e) => {
            let _ = jobs::interrupt(&store, &id, &now()).await;
            ("failure", "high", format!("job {id} interrupted: {e}"))
        }
    };
    audit_ev(
        &client,
        &ns,
        daudit::event(
            &by,
            "discovery.migrate.finish",
            &rec.source,
            outcome,
            sev,
            &detail,
        ),
    )
    .await;
}

/// At API start: jobs found `running` were cut off by the restart. Mark them `interrupted`; an
/// operator resumes them with `POST /discovery/migrate/:id/resume`. Nothing is resumed here.
pub fn spawn_boot_check(kube: crate::kube::KubeClient, ns: String) {
    tokio::spawn(async move {
        let client = kube.client();
        match jobs::mark_interrupted(&kube_jobs(&client, &ns), &now()).await {
            Ok(ids) => {
                for id in ids {
                    log::warn!("migrate job {id} was running at startup; marked interrupted");
                    audit_ev(
                        &client,
                        &ns,
                        daudit::event(
                            "veyron-api",
                            "discovery.migrate.interrupted",
                            &id,
                            "success",
                            "medium",
                            "running at API start; resume it explicitly",
                        ),
                    )
                    .await;
                }
            }
            Err(e) => log::warn!("could not check migrate jobs at startup: {e}"),
        }
    });
}

async fn list_jobs(State(state): State<SharedState>) -> Result<Json<Value>, Failure> {
    let (client, ns) = ctx(&state).await;
    let all = kube_jobs(&client, &ns).list().await.map_err(dfail)?;
    Ok(Json(json!({
        "jobs": all.iter().map(|j| j.view()).collect::<Vec<_>>(),
        "history_limit": jobs::MAX_JOBS,
        "verified": crate::discovery::VERIFIED,
        "note": crate::discovery::VERIFIED_NOTE,
    })))
}

async fn job_status(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Failure> {
    let (client, ns) = ctx(&state).await;
    let rec = kube_jobs(&client, &ns).get(&id).await.map_err(dfail)?;
    Ok(Json(json!({
        "job": rec.view(),
        "verified": crate::discovery::VERIFIED,
        "note": crate::discovery::VERIFIED_NOTE,
    })))
}

async fn abort_job(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Value>), Failure> {
    let (client, ns) = ctx(&state).await;
    let by = actor(&auth);
    let r = jobs::abort(&kube_jobs(&client, &ns), &id).await;
    let target = r
        .as_ref()
        .map(|j| j.source.clone())
        .unwrap_or_else(|_| id.clone());
    let result = r.map(|j| {
        (
            StatusCode::ACCEPTED,
            Json(json!({
                "job": j.view(),
                "message": "abort requested: the job stops before its next VM; machines already created are kept",
            })),
        )
    });
    let result = result.map_err(dfail);
    audit_ev(
        &client,
        &ns,
        daudit::event(
            &by,
            "discovery.migrate.abort",
            &target,
            outcome(&result),
            "medium",
            &format!("job {id}"),
        ),
    )
    .await;
    result
}

async fn resume_job(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Value>), Failure> {
    use crate::discovery::store::SourceStore;
    let (client, ns) = ctx(&state).await;
    let by = actor(&auth);
    let store = kube_jobs(&client, &ns);
    let r = async {
        let rec = store.get(&id).await?;
        // The source must still be registered; nothing is re-scanned (the stored requests are used).
        sources(&client, &ns).get(&rec.source).await?;
        jobs::resume(&store, &id, &now()).await
    }
    .await;
    let target = r
        .as_ref()
        .map(|j| j.source.clone())
        .unwrap_or_else(|_| id.clone());
    let result = match r {
        Ok(rec) => {
            spawn_runner(client.clone(), ns.clone(), rec.id.clone());
            Ok((
                StatusCode::ACCEPTED,
                Json(json!({ "job": rec.view(), "message": "resumed" })),
            ))
        }
        Err(e) => Err(dfail(e)),
    };
    audit_ev(
        &client,
        &ns,
        daudit::event(
            &by,
            "discovery.migrate.resume",
            &target,
            outcome(&result),
            "medium",
            &format!("job {id}"),
        ),
    )
    .await;
    result
}

/// One audit event per Machine a real run created or failed to create, like `/imports/batch`.
pub async fn audit_report(
    client: &kube::Client,
    ns: &str,
    actor: &str,
    report: &super::import_plans::BatchReport,
) {
    let hooks = ClusterHooks {
        client: client.clone(),
        namespace: ns.to_string(),
    };
    audit_batch(&hooks, actor, report).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::plan::{PlanOptions, build_plan};

    #[test]
    fn errors_map_to_clear_statuses() {
        let code = |e: DiscError| disc_failure(&e);
        assert_eq!(
            code(DiscError::NotImplemented("x".into())),
            (StatusCode::NOT_IMPLEMENTED, "NOT_IMPLEMENTED")
        );
        assert_eq!(
            code(DiscError::Refused("x".into())).0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            code(DiscError::NotFound("x".into())).0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            code(DiscError::Upstream("x".into())).0,
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            code(DiscError::Conflict("x".into())).0,
            StatusCode::CONFLICT
        );
    }

    #[test]
    fn a_stale_plan_is_a_409_that_carries_the_new_plan() {
        let p = build_plan("s", "vcenter", &Default::default(), &PlanOptions::default()).unwrap();
        let (c, b) = failure(SvcError::Stale(Box::new(p)));
        assert_eq!(c, StatusCode::CONFLICT);
        assert_eq!(b["error"], "PLAN_CHANGED");
        assert!(b["plan"]["plan_hash"].is_string());
    }

    #[test]
    fn a_missing_confirmation_says_what_to_type() {
        let (c, b) = failure(SvcError::Confirm {
            expected: "migrate 2 vms from dc1".into(),
        });
        assert_eq!(c, StatusCode::BAD_REQUEST);
        assert_eq!(b["confirm_phrase"], "migrate 2 vms from dc1");
    }
}
