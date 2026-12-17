// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! SLA dashboard and the public status page builder.
//!
//! Behind the API key (see [`crate::sla`] for what the numbers mean):
//! * `GET /sla/report`, `GET /sla/targets`, `PUT /sla/targets` (admin)
//! * `GET/PUT /status-page`, `POST /status-page/preview|publish|unpublish`,
//!   `PUT/DELETE /status-page/components/:id/override`: all admin, reads included, because the
//!   editor shows which machines stand behind each component.
//!
//! Without a key, and only these two exact paths, GET/HEAD only (see
//! [`crate::api::dashboard_paths::is_public_status_route`]):
//! * `GET /api/v1/public/status.json`
//! * `GET /api/v1/public/status.html`
//!
//! Both answer 404 until an admin publishes the page. They show only what
//! [`crate::sla::status_page::build_public`] allows, are cached for 15 seconds, capped at 120
//! requests a minute over all callers (on top of the per-address limiter), and answer a generic
//! error when the cluster cannot be read.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::{DateTime, Utc};
use k8s_openapi::api::core::v1::ConfigMap;
use kube::api::{Api, ObjectMeta, PostParams};
use once_cell::sync::Lazy;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::auth_context::AuthContext;
use crate::api::handlers::{machine_groups as mg, tenants};
use crate::api::http_server::web::SharedState;
use crate::kube::KubeClient;
use crate::sla::status_page::{self as sp, PageError, PublicPage, StatusPage};
use crate::sla::{self, GroupDef, Targets, TenantDef};
use crate::timeline::record::Config;
use crate::timeline::store::{KubeStore, Store};

pub const PUBLIC_JSON: &str = "/api/v1/public/status.json";
pub const PUBLIC_HTML: &str = "/api/v1/public/status.html";
const CACHE_TTL: Duration = Duration::from_secs(15);
const MAX_MACHINES: usize = 300;

type Reply = (StatusCode, Json<Value>);

fn reply(code: StatusCode, msg: impl ToString) -> Reply {
    (code, Json(json!({ "error": msg.to_string() })))
}

impl From<PageError> for ApiErr {
    fn from(e: PageError) -> Self {
        match e {
            PageError::Invalid(m) => ApiErr(StatusCode::BAD_REQUEST, m),
            PageError::Conflict(m) => ApiErr(StatusCode::CONFLICT, m),
        }
    }
}

#[derive(Debug)]
pub struct ApiErr(pub StatusCode, pub String);

impl std::fmt::Display for ApiErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for ApiErr {}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        reply(self.0, self.1).into_response()
    }
}

fn cluster(what: &str, e: impl std::fmt::Display) -> ApiErr {
    log::error!("sla: {what}: {e}");
    ApiErr(StatusCode::BAD_GATEWAY, format!("{what}: {e}"))
}

// ------------------------------------------------------------------ ConfigMap storage

async fn read_cm(client: &kube::Client, ns: &str, name: &str) -> Result<Option<ConfigMap>, ApiErr> {
    Api::<ConfigMap>::namespaced(client.clone(), ns)
        .get_opt(name)
        .await
        .map_err(|e| cluster("could not read the ConfigMap", e))
}

/// Writes one ConfigMap. With `rv` the write fails (409) when somebody else wrote since.
async fn write_cm(
    client: &kube::Client,
    ns: &str,
    name: &str,
    type_value: &str,
    data: BTreeMap<String, String>,
    existing: Option<ConfigMap>,
    check_version: bool,
) -> Result<(), ApiErr> {
    let api: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
    let conflict = || {
        ApiErr(
            StatusCode::CONFLICT,
            "Somebody else changed this since you loaded it: reload and try again".into(),
        )
    };
    match existing {
        Some(mut cm) => {
            cm.data = Some(data);
            if !check_version {
                cm.metadata.resource_version = None;
            }
            match api.replace(name, &PostParams::default(), &cm).await {
                Ok(_) => Ok(()),
                Err(kube::Error::Api(e)) if e.code == 409 => Err(conflict()),
                Err(e) => Err(cluster("could not write the ConfigMap", e)),
            }
        }
        None => {
            let cm = ConfigMap {
                metadata: ObjectMeta {
                    name: Some(name.to_string()),
                    namespace: Some(ns.to_string()),
                    labels: Some(BTreeMap::from([(
                        "veyron.io/type".to_string(),
                        type_value.to_string(),
                    )])),
                    ..Default::default()
                },
                data: Some(data),
                ..Default::default()
            };
            match api.create(&PostParams::default(), &cm).await {
                Ok(_) => Ok(()),
                Err(kube::Error::Api(e)) if e.code == 409 => Err(conflict()),
                Err(e) => Err(cluster("could not write the ConfigMap", e)),
            }
        }
    }
}

/// The stored page (an empty, unpublished one when none exists) and the ConfigMap it came from.
pub async fn load_page(
    client: &kube::Client,
    ns: &str,
) -> Result<(StatusPage, Option<ConfigMap>), ApiErr> {
    let cm = read_cm(client, ns, sp::CM_NAME).await?;
    let page = match &cm {
        None => StatusPage::default(),
        Some(c) => c
            .data
            .as_ref()
            .and_then(sp::from_data)
            .ok_or_else(|| cluster("the stored status page", "it cannot be read"))?,
    };
    Ok((page, cm))
}

pub async fn save_page(
    client: &kube::Client,
    ns: &str,
    page: &StatusPage,
    existing: Option<ConfigMap>,
) -> Result<(), ApiErr> {
    write_cm(
        client,
        ns,
        sp::CM_NAME,
        sp::TYPE_VALUE,
        sp::to_data(page),
        existing,
        true,
    )
    .await?;
    invalidate();
    Ok(())
}

pub async fn load_targets(client: &kube::Client, ns: &str) -> Result<Targets, ApiErr> {
    match read_cm(client, ns, sla::TARGETS_CM).await? {
        None => Ok(Targets::default()),
        Some(cm) => cm
            .data
            .as_ref()
            .and_then(sla::targets_from_data)
            .ok_or_else(|| cluster("the stored SLA targets", "they cannot be read")),
    }
}

pub async fn save_targets(client: &kube::Client, ns: &str, t: &Targets) -> Result<(), ApiErr> {
    t.validate()
        .map_err(|m| ApiErr(StatusCode::BAD_REQUEST, m))?;
    let existing = read_cm(client, ns, sla::TARGETS_CM).await?;
    write_cm(
        client,
        ns,
        sla::TARGETS_CM,
        sla::TARGETS_TYPE,
        sla::targets_to_data(t),
        existing,
        false,
    )
    .await
}

// ------------------------------------------------------------------ data the figures need

async fn load_chunks(
    client: &kube::Client,
    ns: &str,
) -> Result<Vec<crate::timeline::Chunk>, ApiErr> {
    KubeStore::new(client.clone(), ns)
        .load()
        .await
        .map_err(|e| cluster("the recording could not be read", e))
}

/// `ns/name` keys of the machines in each group, and every machine key (for tenants).
async fn group_members(
    kube: &KubeClient,
    ns: &str,
    machines: &[crate::kairon::Machine],
) -> Result<Vec<GroupDef>, ApiErr> {
    let groups = mg::list_groups(kube.client(), ns)
        .await
        .map_err(|e| cluster("machine groups could not be read", e))?;
    Ok(groups
        .iter()
        .map(|g| {
            let (members, _) = mg::members(g, machines);
            GroupDef {
                name: g.name.clone(),
                members: members
                    .into_iter()
                    .map(|m| format!("{}/{}", m.namespace, m.name))
                    .collect(),
            }
        })
        .collect())
}

pub async fn build_sla_report(
    kube: &KubeClient,
    ns: &str,
    machine_limit: usize,
) -> Result<sla::Report, ApiErr> {
    let client = kube.client();
    let chunks = load_chunks(&client, ns).await?;
    let targets = load_targets(&client, ns).await?;
    let mut notes = Vec::new();
    let machines = match crate::api::vm_backend::list_machines(kube, "all").await {
        Ok(m) => m,
        Err(e) => {
            log::warn!("sla: machines could not be listed: {e:#}");
            notes
                .push("Machines could not be listed, so machine groups are not shown.".to_string());
            Vec::new()
        }
    };
    let groups = if machines.is_empty() {
        Vec::new()
    } else {
        group_members(kube, ns, &machines)
            .await
            .unwrap_or_else(|e| {
                notes.push(format!("Machine groups are not shown: {e}"));
                Vec::new()
            })
    };
    let tenant_defs: Vec<TenantDef> = match tenants::list_tenants_core(client.clone()).await {
        Ok(t) => t
            .into_iter()
            .map(|t| TenantDef {
                id: t.id,
                namespaces: t.namespaces,
            })
            .collect(),
        Err(e) => {
            log::warn!("sla: tenants could not be listed: {e}");
            notes.push("Tenants could not be read, so tenant figures are not shown.".to_string());
            Vec::new()
        }
    };
    let mut report = sla::build_report(
        &chunks,
        &Config::from_env(),
        Utc::now().timestamp(),
        &groups,
        &tenant_defs,
        &targets,
        machine_limit,
    );
    report.notes.extend(notes);
    Ok(report)
}

/// Component id -> `ns/name` keys of the machines behind it, as of now.
async fn component_members(
    kube: &KubeClient,
    ns: &str,
    page: &StatusPage,
) -> Result<BTreeMap<String, BTreeSet<String>>, ApiErr> {
    let client = kube.client();
    let needs_machines = page.components.iter().any(|c| c.source.kind != "machine");
    let machines = if needs_machines {
        crate::api::vm_backend::list_machines(kube, "all")
            .await
            .map_err(|e| cluster("machines could not be listed", format!("{e:#}")))?
    } else {
        Vec::new()
    };
    let groups: BTreeMap<String, BTreeSet<String>> =
        if page.components.iter().any(|c| c.source.kind == "group") {
            group_members(kube, ns, &machines)
                .await?
                .into_iter()
                .map(|g| (g.name, g.members))
                .collect()
        } else {
            BTreeMap::new()
        };
    let tenant_ns: BTreeMap<String, Vec<String>> =
        if page.components.iter().any(|c| c.source.kind == "tenant") {
            tenants::list_tenants_core(client)
                .await
                .map_err(|e| cluster("tenants could not be read", e))?
                .into_iter()
                .map(|t| (t.id, t.namespaces))
                .collect()
        } else {
            BTreeMap::new()
        };
    let mut out = BTreeMap::new();
    for c in &page.components {
        let keys: BTreeSet<String> = match c.source.kind.as_str() {
            "machine" => BTreeSet::from([format!("{}/{}", c.source.namespace, c.source.name)]),
            "group" => groups.get(&c.source.name).cloned().unwrap_or_default(),
            _ => {
                let nss = tenant_ns.get(&c.source.name);
                machines
                    .iter()
                    .filter(|m| nss.is_some_and(|n| n.iter().any(|x| x == m.namespace())))
                    .map(|m| format!("{}/{}", m.namespace(), m.name()))
                    .collect()
            }
        };
        out.insert(c.id.clone(), keys);
    }
    Ok(out)
}

pub async fn compute_public(
    kube: &KubeClient,
    ns: &str,
    page: &StatusPage,
    now: DateTime<Utc>,
) -> Result<PublicPage, ApiErr> {
    let chunks = load_chunks(&kube.client(), ns).await?;
    let members = component_members(kube, ns, page).await?;
    let derived = sp::derive(&chunks, now.timestamp(), &members);
    Ok(sp::build_public(page, &derived, now))
}

// ------------------------------------------------------------------ public endpoints

enum View {
    Off,
    On { json: String, html: String },
}

struct Cached {
    at: Instant,
    view: Arc<View>,
}

static CACHE: Lazy<Mutex<Option<Cached>>> = Lazy::new(|| Mutex::new(None));
static THROTTLE: sp::Throttle = sp::Throttle::new(120, 60);

/// Forget the cached public view (called on every change to the page).
pub fn invalidate() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

async fn public_view(state: &SharedState) -> Result<Arc<View>, ()> {
    if let Some(c) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && c.at.elapsed() < CACHE_TTL
    {
        return Ok(c.view.clone());
    }
    let (kube, ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let built = async {
        let (page, _) = load_page(&kube.client(), &ns).await?;
        if !page.enabled {
            return Ok::<_, ApiErr>(View::Off);
        }
        let public = compute_public(&kube, &ns, &page, Utc::now()).await?;
        Ok(View::On {
            json: serde_json::to_string(&public).unwrap_or_default(),
            html: sp::render_html(&public),
        })
    }
    .await;
    match built {
        Ok(v) => {
            let v = Arc::new(v);
            *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Cached {
                at: Instant::now(),
                view: v.clone(),
            });
            Ok(v)
        }
        Err(e) => {
            // Details stay in the log; the caller learns nothing about the cluster.
            log::warn!("status page: {e}");
            Err(())
        }
    }
}

fn throttled() -> Option<Response> {
    THROTTLE.check_at(Utc::now().timestamp()).err().map(|wait| {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, wait.to_string())],
            Json(json!({ "error": "too many requests" })),
        )
            .into_response()
    })
}

fn public_response(html: bool, view: Result<Arc<View>, ()>) -> Response {
    match view {
        Err(()) => reply(
            StatusCode::SERVICE_UNAVAILABLE,
            "status temporarily unavailable",
        )
        .into_response(),
        Ok(v) => match &*v {
            View::Off => reply(StatusCode::NOT_FOUND, "not found").into_response(),
            View::On { json, html: page } => {
                if html {
                    (
                        [
                            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                            (header::CONTENT_SECURITY_POLICY, sp::HTML_CSP),
                        ],
                        page.clone(),
                    )
                        .into_response()
                } else {
                    ([(header::CONTENT_TYPE, "application/json")], json.clone()).into_response()
                }
            }
        },
    }
}

async fn public_json(State(state): State<SharedState>) -> Response {
    if let Some(r) = throttled() {
        return r;
    }
    public_response(false, public_view(&state).await)
}

async fn public_html(State(state): State<SharedState>) -> Response {
    if let Some(r) = throttled() {
        return r;
    }
    public_response(true, public_view(&state).await)
}

/// The two unauthenticated routes. Mounted once, at the canonical path only (the `/veyron` alias
/// does not carry them, so it stays behind the API key).
pub fn public_router(state: SharedState) -> Router {
    Router::new()
        .route(PUBLIC_JSON, get(public_json))
        .route(PUBLIC_HTML, get(public_html))
        .with_state(state)
}

// ------------------------------------------------------------------ authenticated endpoints

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/sla/report", get(report))
        .route("/sla/targets", get(targets_get).put(targets_put))
        .route("/status-page", get(page_get).put(page_put))
        .route("/status-page/preview", post(page_preview))
        .route("/status-page/publish", post(page_publish))
        .route("/status-page/unpublish", post(page_unpublish))
        .route(
            "/status-page/components/:id/override",
            put(override_set).delete(override_clear),
        )
        .with_state(state)
}

async fn context(state: &SharedState) -> (KubeClient, String) {
    let s = state.read().await;
    (s.kube_client.clone(), s.namespace.clone())
}

fn actor(auth: &Option<Extension<AuthContext>>) -> String {
    auth.as_ref()
        .map(|a| a.0.subject.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn audited(body: Value, detail: &str) -> Response {
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    resp.extensions_mut()
        .insert(crate::soc::collect::AuditSubject {
            namespace: String::new(),
            name: "status page".to_string(),
            detail: detail.to_string(),
            failed: false,
            reason: String::new(),
        });
    resp
}

#[derive(Debug, Default, Deserialize)]
struct ReportQuery {
    limit: Option<usize>,
}

async fn report(
    State(state): State<SharedState>,
    Query(q): Query<ReportQuery>,
) -> Result<Json<sla::Report>, ApiErr> {
    let (kube, ns) = context(&state).await;
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_MACHINES);
    build_sla_report(&kube, &ns, limit).await.map(Json)
}

async fn targets_get(State(state): State<SharedState>) -> Result<Json<Value>, ApiErr> {
    let (kube, ns) = context(&state).await;
    let t = load_targets(&kube.client(), &ns).await?;
    Ok(Json(json!({
        "targets": t,
        "defaultTarget": sla::DEFAULT_TARGET,
        "note": "A target is a percentage above 50 and below 100. A group or tenant without its own uses the default; machines use the default.",
    })))
}

async fn targets_put(
    State(state): State<SharedState>,
    Json(t): Json<Targets>,
) -> Result<Response, ApiErr> {
    let (kube, ns) = context(&state).await;
    save_targets(&kube.client(), &ns, &t).await?;
    let mut resp = (StatusCode::OK, Json(json!({ "targets": t }))).into_response();
    resp.extensions_mut()
        .insert(crate::soc::collect::AuditSubject {
            name: "sla targets".into(),
            detail: format!("default {}", t.default),
            ..Default::default()
        });
    Ok(resp)
}

fn page_body(page: &StatusPage) -> Value {
    json!({
        "page": page,
        "configHash": sp::config_hash(page),
        "warnings": sp::leak_warnings(page),
        "statuses": sp::STATUSES,
        "incidentStatuses": sp::INCIDENT_STATUSES,
        "urls": { "json": PUBLIC_JSON, "html": PUBLIC_HTML },
        "note": sp::NOTE,
    })
}

async fn page_get(State(state): State<SharedState>) -> Result<Json<Value>, ApiErr> {
    let (kube, ns) = context(&state).await;
    let (page, _) = load_page(&kube.client(), &ns).await?;
    Ok(Json(page_body(&page)))
}

async fn page_put(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(input): Json<sp::EditInput>,
) -> Result<Response, ApiErr> {
    let (kube, ns) = context(&state).await;
    let client = kube.client();
    let (old, cm) = load_page(&client, &ns).await?;
    let page = sp::apply_edit(&old, input, &actor(&auth), Utc::now())?;
    save_page(&client, &ns, &page, cm).await?;
    Ok(audited(page_body(&page), "edit"))
}

#[derive(Debug, Default, Deserialize)]
struct PreviewBody {
    /// A draft to preview without saving it. Without it the saved page is previewed.
    draft: Option<sp::EditInput>,
}

async fn page_preview(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    body: Option<Json<PreviewBody>>,
) -> Result<Json<Value>, ApiErr> {
    let (kube, ns) = context(&state).await;
    let (saved, _) = load_page(&kube.client(), &ns).await?;
    let now = Utc::now();
    let (page, is_saved) = match body.and_then(|b| b.0.draft) {
        Some(d) => (sp::apply_edit(&saved, d, &actor(&auth), now)?, false),
        None => (saved.clone(), true),
    };
    let public = compute_public(&kube, &ns, &page, now).await?;
    let hash = sp::config_hash(&page);
    Ok(Json(json!({
        "enabled": saved.enabled,
        "draft": !is_saved,
        // True when the previewed content is what is stored, so publishing it would use this hash.
        "matchesSaved": hash == sp::config_hash(&saved),
        "planHash": hash,
        "public": public,
        "html": sp::render_html(&public),
        "warnings": sp::leak_warnings(&page),
        "note": sp::NOTE,
        "urls": { "json": PUBLIC_JSON, "html": PUBLIC_HTML },
    })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishBody {
    #[serde(default)]
    plan_hash: String,
    #[serde(default)]
    confirm: String,
}

async fn page_publish(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Json(b): Json<PublishBody>,
) -> Result<Response, ApiErr> {
    let (kube, ns) = context(&state).await;
    let client = kube.client();
    let (old, cm) = load_page(&client, &ns).await?;
    let page = sp::publish(&old, &b.plan_hash, &b.confirm, &actor(&auth), Utc::now())?;
    save_page(&client, &ns, &page, cm).await?;
    Ok(audited(page_body(&page), "publish"))
}

async fn page_unpublish(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
) -> Result<Response, ApiErr> {
    let (kube, ns) = context(&state).await;
    let client = kube.client();
    let (old, cm) = load_page(&client, &ns).await?;
    let page = sp::unpublish(&old, &actor(&auth), Utc::now())?;
    save_page(&client, &ns, &page, cm).await?;
    Ok(audited(page_body(&page), "unpublish"))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverrideBody {
    #[serde(default)]
    status: String,
    #[serde(default)]
    reason: String,
    expires_in_minutes: Option<i64>,
}

async fn override_set(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Json(b): Json<OverrideBody>,
) -> Result<Response, ApiErr> {
    let (kube, ns) = context(&state).await;
    let client = kube.client();
    let (old, cm) = load_page(&client, &ns).await?;
    let page = sp::set_override(
        &old,
        &id,
        &b.status,
        &b.reason,
        b.expires_in_minutes,
        &actor(&auth),
        Utc::now(),
    )?;
    save_page(&client, &ns, &page, cm).await?;
    Ok(audited(
        page_body(&page),
        &format!("override {id} {}", b.status),
    ))
}

async fn override_clear(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Result<Response, ApiErr> {
    let (kube, ns) = context(&state).await;
    let client = kube.client();
    let (old, cm) = load_page(&client, &ns).await?;
    let page = sp::clear_override(&old, &id, &actor(&auth), Utc::now())?;
    save_page(&client, &ns, &page, cm).await?;
    Ok(audited(page_body(&page), &format!("clear override {id}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(json: &str, html: &str) -> Result<Arc<View>, ()> {
        Ok(Arc::new(View::On {
            json: json.into(),
            html: html.into(),
        }))
    }

    #[test]
    fn an_unpublished_page_is_a_plain_404_and_a_failure_reveals_nothing() {
        let off = public_response(false, Ok(Arc::new(View::Off)));
        assert_eq!(off.status(), StatusCode::NOT_FOUND);
        let broken = public_response(true, Err(()));
        assert_eq!(broken.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn the_html_goes_out_with_a_locked_down_csp_and_the_json_as_json() {
        let h = public_response(true, view("{}", "<html></html>"));
        assert_eq!(h.status(), StatusCode::OK);
        assert_eq!(h.headers()[header::CONTENT_SECURITY_POLICY], sp::HTML_CSP);
        assert!(
            h.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        assert!(sp::HTML_CSP.contains("default-src 'none'"));
        assert!(!sp::HTML_CSP.contains("script-src"));
        let j = public_response(false, view("{}", "<html></html>"));
        assert_eq!(j.headers()[header::CONTENT_TYPE], "application/json");
        assert!(j.headers().get(header::CONTENT_SECURITY_POLICY).is_none());
    }
}
