// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;
#[cfg(feature = "web")]
use crate::soc::{asm, collect, hunts, playbooks, store};
use crate::soc::{detections, event::SecurityEvent, export};

#[cfg(feature = "web")]
use super::namespace_scope::{self, DashboardNamespaceQuery};

#[derive(Debug, Clone, Deserialize)]
pub struct SocEventsQuery {
    pub namespace: Option<String>,
    pub severity: Option<String>,
    pub category: Option<String>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SocDetectionsQuery {
    pub namespace: Option<String>,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AckDetectionRequest {
    pub acked_by: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SocEventsResponse {
    pub events: Vec<SecurityEvent>,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SocDetectionsResponse {
    pub detections: Vec<detections::SocDetection>,
    pub open_count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SocExportStatusResponse {
    pub exporters: Vec<export::SocExportStatus>,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/soc/events", get(list_soc_events).post(sync_soc_events))
        .route("/soc/audit", get(query_soc_audit))
        .route("/soc/audit/verify", get(verify_soc_audit))
        .route("/soc/detections", get(list_soc_detections))
        .route("/soc/detections/:id", get(get_soc_detection))
        .route("/soc/detections/:id/ack", post(ack_soc_detection))
        .route("/soc/export/status", get(soc_export_status))
        .route("/soc/hunts", get(list_soc_hunts))
        .route("/soc/hunts/run", post(run_soc_hunt))
        .route("/soc/attack-surface", get(attack_surface))
        .route("/soc/playbooks", get(list_soc_playbooks))
        .route("/soc/playbooks/trigger", post(trigger_soc_playbook))
        .with_state(state)
}

#[cfg(feature = "web")]
async fn soc_namespace(state: &SharedState, q_ns: Option<String>) -> (String, kube::Client) {
    let s = state.read().await;
    let ns = namespace_scope::resolve_opt(q_ns, &s.namespace);
    let client = s.client().client();
    (ns, client)
}

#[cfg(feature = "web")]
async fn list_soc_events(
    State(state): State<SharedState>,
    Query(q): Query<SocEventsQuery>,
) -> Json<SocEventsResponse> {
    let (ns, k8s) = soc_namespace(&state, q.namespace.clone()).await;
    let mut events = store::load_events(&k8s, &ns).await;
    if q.refresh || events.is_empty() {
        let kube_client = state.read().await.client().clone();
        let collected = collect::collect_from_cluster(&kube_client, &ns).await;
        store::append_events(&k8s, &ns, collected).await;
        events = store::load_events(&k8s, &ns).await;
    }
    if let Some(ref sev) = q.severity {
        let s = sev.to_lowercase();
        events.retain(|e| e.severity.to_lowercase() == s);
    }
    if let Some(ref cat) = q.category {
        let c = cat.to_lowercase();
        events.retain(|e| e.category.to_lowercase() == c);
    }
    events.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    let limit = q.limit.unwrap_or(200).min(500);
    let total = events.len();
    events.truncate(limit);
    Json(SocEventsResponse { events, total })
}

/// `GET /soc/audit`: filtered, time-bounded query and export of the API audit trail.
/// Read-only over the stored event log; it never collects or writes.
#[cfg(feature = "web")]
async fn query_soc_audit(
    State(state): State<SharedState>,
    Query(raw): Query<crate::soc::audit_query::AuditQuery>,
) -> axum::response::Response {
    use crate::soc::audit_query::{AuditFilter, Format, to_csv, to_ndjson};
    use axum::http::header;
    use axum::response::IntoResponse;

    let filter = match AuditFilter::parse(raw) {
        Ok(f) => f,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // Audit events are always written to Veyron's own namespace, so that is the only log read;
    // `?namespace=` here filters on the event's namespace field.
    let (ns, k8s) = soc_namespace(&state, None).await;
    let events = store::load_events(&k8s, &ns).await;
    let (total, page) = filter.apply(&events);
    match filter.format {
        Format::Json => Json(serde_json::json!({
            "events": page,
            "matched": total,
            "returned": page.len(),
        }))
        .into_response(),
        Format::Ndjson => (
            [
                (header::CONTENT_TYPE, "application/x-ndjson"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"veyron-audit.ndjson\"",
                ),
            ],
            to_ndjson(&page),
        )
            .into_response(),
        Format::Csv => (
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"veyron-audit.csv\"",
                ),
            ],
            to_csv(&page),
        )
            .into_response(),
    }
}

#[cfg(feature = "web")]
async fn sync_soc_events(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<SocEventsResponse> {
    let (ns, k8s) = soc_namespace(&state, q.namespace.clone()).await;
    let kube_client = state.read().await.client().clone();
    let collected = collect::collect_from_cluster(&kube_client, &ns).await;
    store::append_events(&k8s, &ns, collected).await;
    let events = store::load_events(&k8s, &ns).await;
    let total = events.len();
    Json(SocEventsResponse { events, total })
}

#[cfg(feature = "web")]
async fn list_soc_detections(
    State(state): State<SharedState>,
    Query(q): Query<SocDetectionsQuery>,
) -> Json<SocDetectionsResponse> {
    let (ns, k8s) = soc_namespace(&state, q.namespace.clone()).await;
    let kube_client = state.read().await.client().clone();
    let stored = store::load_detections(&k8s, &ns).await;
    let fresh = detections::evaluate_detections(&kube_client, &ns).await;
    let old_ids: std::collections::HashSet<String> = stored.iter().map(|d| d.id.clone()).collect();
    let merged = detections::merge_detections(fresh, &stored);
    store::save_detections(&k8s, &ns, &merged).await;

    for d in merged.iter().filter(|d| d.status == "open") {
        let ev = detections::detection_to_event(d);
        store::append_events(&k8s, &ns, vec![ev]).await;
        if !old_ids.contains(&d.id) {
            let det_json = serde_json::to_value(d).unwrap_or_default();
            playbooks::fire_detection_webhooks("detection.fired", &det_json).await;
        }
    }
    export::push_events_batch(
        &store::load_events(&k8s, &ns)
            .await
            .iter()
            .rev()
            .take(20)
            .cloned()
            .collect::<Vec<_>>(),
    )
    .await;

    let open_count = merged.iter().filter(|d| d.status == "open").count() as u32;
    Json(SocDetectionsResponse {
        detections: merged,
        open_count,
    })
}

#[cfg(feature = "web")]
async fn get_soc_detection(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Result<Json<detections::SocDetection>, StatusCode> {
    let (ns, k8s) = soc_namespace(&state, q.namespace).await;
    let list = store::load_detections(&k8s, &ns).await;
    list.into_iter()
        .find(|d| d.id == id)
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

#[cfg(feature = "web")]
async fn ack_soc_detection(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Query(q): Query<DashboardNamespaceQuery>,
    Json(body): Json<AckDetectionRequest>,
) -> Result<Json<detections::SocDetection>, StatusCode> {
    let (ns, k8s) = soc_namespace(&state, q.namespace).await;
    let mut list = store::load_detections(&k8s, &ns).await;
    let det = list
        .iter_mut()
        .find(|d| d.id == id)
        .ok_or(StatusCode::NOT_FOUND)?;
    det.status = "acknowledged".to_string();
    det.acked_by = body.acked_by.or(Some("analyst".into()));
    det.acked_at = Some(chrono::Utc::now().to_rfc3339());
    let out = det.clone();
    store::save_detections(&k8s, &ns, &list).await;
    let ev = detections::detection_to_event(&out);
    store::append_events(&k8s, &ns, vec![ev]).await;
    Ok(Json(out))
}

/// `GET /soc/audit/verify`: recompute the hash chain over the stored audit log.
#[cfg(feature = "web")]
async fn verify_soc_audit(
    State(state): State<SharedState>,
) -> Json<crate::soc::chain::ChainReport> {
    let (ns, k8s) = soc_namespace(&state, None).await;
    Json(crate::soc::chain::verify(
        &store::load_events(&k8s, &ns).await,
    ))
}

#[cfg(feature = "web")]
async fn soc_export_status() -> Json<SocExportStatusResponse> {
    Json(SocExportStatusResponse {
        exporters: export::export_status_all(),
    })
}

#[cfg(feature = "web")]
async fn list_soc_hunts(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<Vec<hunts::SavedHunt>> {
    let (ns, k8s) = soc_namespace(&state, q.namespace).await;
    Json(hunts::list_saved_hunts(&k8s, &ns).await)
}

#[cfg(feature = "web")]
async fn run_soc_hunt(
    Json(req): Json<hunts::RunHuntRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    hunts::run_hunt(&req).await.map(Json).map_err(|e| {
        log::warn!("soc hunt: {e}");
        StatusCode::BAD_GATEWAY
    })
}

#[cfg(feature = "web")]
async fn attack_surface(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<asm::AttackSurfaceReport> {
    let s = state.read().await;
    let scope = namespace_scope::resolve_opt(q.namespace, &s.namespace);
    Json(asm::scan_attack_surface(s.client(), &scope).await)
}

#[cfg(feature = "web")]
async fn list_soc_playbooks(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<Vec<playbooks::SocPlaybook>> {
    let (ns, k8s) = soc_namespace(&state, q.namespace).await;
    Json(playbooks::list_playbooks(&k8s, &ns).await)
}

#[cfg(feature = "web")]
async fn trigger_soc_playbook(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
    Json(req): Json<playbooks::TriggerPlaybookRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let (ns, k8s) = soc_namespace(&state, q.namespace).await;
    let pbs = playbooks::list_playbooks(&k8s, &ns).await;
    playbooks::trigger_playbook(&req, &pbs)
        .await
        .map(Json)
        .map_err(|e| {
            log::warn!("soc playbook: {e}");
            StatusCode::BAD_GATEWAY
        })
}

/// Record API audit from middleware (public to http_server).
#[cfg(feature = "web")]
pub async fn record_api_audit(
    state: &SharedState,
    actor: &str,
    method: &str,
    path: &str,
    outcome: &str,
    subject: Option<crate::soc::collect::AuditSubject>,
    client_ip: &str,
) {
    if !is_soc_audit_path(path, method) {
        return;
    }
    let s = state.read().await;
    let ns = s.namespace.clone();
    let k8s = s.client().client();
    drop(s);
    let outcome = match &subject {
        Some(s) if s.failed => "failure",
        _ => outcome,
    };
    let mut ev = collect::api_audit_event(actor, method, path, outcome, None);
    if !client_ip.is_empty() && client_ip != "unknown" {
        ev.labels.insert("client_ip".into(), client_ip.to_string());
    }
    if let Some(s) = &subject {
        ev = ev.with_audit_subject(s);
    }
    store::append_events(&k8s, &ns, vec![ev]).await;
}

/// Audit an agent (plan) event with the real caller and the originating prompt.
/// Unlike `record_api_audit` this is not path-filtered: plan lifecycle events
/// (`/experience/copilot/plans/*`) would otherwise never be recorded.
#[cfg(feature = "web")]
#[allow(clippy::too_many_arguments)]
pub async fn record_agent_audit(
    state: &SharedState,
    actor: &str,
    action: &str,
    target: &str,
    namespace: &str,
    vm: Option<&str>,
    outcome: &str,
    plan_id: &str,
    prompt: &str,
) {
    let s = state.read().await;
    let ns = s.namespace.clone();
    let k8s = s.client().client();
    drop(s);
    let severity = if outcome == "success" {
        "low"
    } else {
        "medium"
    };
    let mut ev = crate::soc::event::SecurityEvent::new(
        "audit",
        severity,
        "veyron-agent",
        format!("agent {action} {target} — {outcome} (plan {plan_id})"),
    )
    .with_actor(actor)
    .with_action(action)
    .with_target(target)
    .with_outcome(outcome);
    if !namespace.is_empty() {
        ev = ev.with_namespace(namespace);
    }
    if let Some(v) = vm {
        ev = ev.with_vm(v);
    }
    ev.labels.insert("plan_id".into(), plan_id.into());
    ev.labels.insert("via".into(), "copilot-agent".into());
    ev.labels
        .insert("prompt".into(), prompt.chars().take(200).collect());
    store::append_events(&k8s, &ns, vec![ev]).await;
}

/// First path segments under `/api/v1` whose mutating calls change something and so belong in the audit log.
#[cfg(feature = "web")]
const AUDITED_AREAS: &[&str] = &[
    "ai",
    "atlas",
    "auth",
    "autoscaler",
    "backup-schedules",
    "backups",
    "catalog",
    "clusters",
    "containers",
    "costs",
    "crds",
    "egress",
    "gitops",
    "health",
    "image-captures",
    "image-store",
    "imports",
    "import-mappings",
    "instance-types",
    "kairon",
    "kryton",
    "limit-ranges",
    "machine-images",
    "network",
    "nodes",
    "pods",
    "quotas",
    "sandboxes",
    "self-healing",
    "setup",
    "sla",
    "snapshot-schedules",
    "snapshots",
    "soc",
    "status-page",
    "storage",
    "tenants",
    "velero",
    "vms",
    "webhooks",
];

/// POSTs that only compute an answer, and signing in: recording them would push real changes out of the log.
#[cfg(feature = "web")]
const NOT_CHANGES: &[&str] = &[
    "explain",
    "egress-check",
    "plan",
    "start-plan",
    "validate",
    "csv-to-json",
    "login",
    "token",
    "chat",
    "intent",
    "search",
    "ask",
];

#[cfg(feature = "web")]
fn is_soc_audit_path(path: &str, method: &str) -> bool {
    if method == "GET" || method == "HEAD" || method == "OPTIONS" {
        return false;
    }
    let Some(rest) = path
        .strip_prefix("/api/v1/veyron/")
        .or_else(|| path.strip_prefix("/api/v1/"))
    else {
        return false;
    };
    let area = rest.split('/').next().unwrap_or_default();
    // `path.contains` keeps routes outside these areas that were audited before (e.g. guest agent, expose).
    let audited = AUDITED_AREAS.contains(&area)
        || ["/expose", "/rdp-expose", "/guest-agent", "/sandboxes"]
            .iter()
            .any(|p| path.contains(p));
    // `/ai/proposals` and `/ai/models` change things; the rest of `/ai` is conversation.
    if area == "ai" && !(rest.starts_with("ai/proposals") || rest.starts_with("ai/models")) {
        return false;
    }
    let last = rest.rsplit('/').next().unwrap_or_default();
    // A machine may be named `search` or `plan`: only exclude a trailing verb, never `vms/<ns>/<name>`.
    let named_vm = area == "vms" && rest.split('/').count() == 3;
    audited && (named_vm || !NOT_CHANGES.contains(&last))
}

#[cfg(all(test, feature = "web"))]
mod audit_path_tests {
    use super::is_soc_audit_path;

    #[test]
    fn changes_are_audited() {
        for (m, p) in [
            ("POST", "/api/v1/vms"),
            ("POST", "/api/v1/veyron/vms"),
            ("DELETE", "/api/v1/vms/default/web"),
            ("DELETE", "/api/v1/vms/default/plan"),
            ("POST", "/api/v1/vms/default/web/clone"),
            ("POST", "/api/v1/vms/bulk"),
            ("POST", "/api/v1/backups"),
            ("DELETE", "/api/v1/backup-schedules/default/web-backup"),
            ("POST", "/api/v1/snapshot-schedules"),
            ("DELETE", "/api/v1/storage/pvcs/default/data"),
            ("POST", "/api/v1/nodes/n1/cordon"),
            ("POST", "/api/v1/auth/users"),
        ] {
            assert!(is_soc_audit_path(p, m), "{m} {p}");
        }
    }

    #[test]
    fn reads_sign_ins_and_questions_are_not() {
        for (m, p) in [
            ("GET", "/api/v1/vms"),
            ("POST", "/api/v1/auth/login"),
            ("POST", "/api/v1/ws/ticket"),
            ("POST", "/api/v1/notifications/read"),
            ("POST", "/api/v1/vms/default/web/egress/explain"),
            ("POST", "/api/v1/ai/chat"),
            ("POST", "/mcp"),
        ] {
            assert!(!is_soc_audit_path(p, m), "{m} {p}");
        }
    }
}
