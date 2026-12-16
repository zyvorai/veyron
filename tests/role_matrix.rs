// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! Role checks through the real router, with accounts created by the real handlers.
//! The Kubernetes API is a local mock that only keeps Secrets; every other read is 404.
#![cfg(feature = "web")]
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::IntoFuture, sync::Arc};
use tokio::sync::{Mutex, RwLock};
use tower::ServiceExt;
use veyron::api::http_server::web::{WebState, build_router};

type Secrets = Arc<Mutex<BTreeMap<String, Value>>>;

async fn kube(State(secrets): State<Secrets>, req: Request) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    if path.contains("/secrets") {
        if matches!(method, Method::POST | Method::PUT | Method::PATCH) {
            let body = axum::body::to_bytes(req.into_body(), 1 << 20)
                .await
                .unwrap();
            let mut secret: Value = serde_json::from_slice(&body).unwrap();
            // The API server folds stringData into data.
            if let Some(plain) = secret["stringData"].as_object().cloned() {
                use base64::Engine;
                for (k, v) in plain {
                    let enc = base64::engine::general_purpose::STANDARD.encode(v.as_str().unwrap());
                    secret["data"][k] = json!(enc);
                }
                secret.as_object_mut().unwrap().remove("stringData");
            }
            // A merge patch carries only what changes and names the object in the path.
            if method == Method::PATCH {
                let name = path.rsplit('/').next().unwrap();
                let mut stored = secrets.lock().await[name].clone();
                for (k, v) in secret["data"].as_object().cloned().unwrap_or_default() {
                    stored["data"][k] = v;
                }
                secret = stored;
            }
            secret["metadata"]["resourceVersion"] = json!("1");
            let name = secret["metadata"]["name"].as_str().unwrap().to_string();
            secrets.lock().await.insert(name, secret.clone());
            return Json(secret).into_response();
        }
        let name = path.rsplit('/').next().unwrap_or_default();
        if let Some(found) = secrets.lock().await.get(name) {
            return Json(found.clone()).into_response();
        }
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({"apiVersion":"v1","kind":"Status","status":"Failure","reason":"NotFound","message":"not found","code":404})),
    )
        .into_response()
}

/// Every POST, PUT, PATCH and DELETE route the server declares. Add new ones here.
const MUTATING: &[(&str, &str)] = &[
    ("POST", "/api/v1/agent-sessions/:ns"),
    ("DELETE", "/api/v1/agent-sessions/:ns/:name"),
    ("POST", "/api/v1/agent-sessions/:ns/:name/ops/*rest"),
    ("POST", "/api/v1/ai/chat"),
    ("POST", "/api/v1/ai/chat/stream"),
    ("POST", "/api/v1/ai/intent/vm"),
    ("POST", "/api/v1/ai/investigations/run"),
    ("PUT", "/api/v1/ai/mcp-servers"),
    ("POST", "/api/v1/ai/mcp-servers/:server/call"),
    ("POST", "/api/v1/ai/models"),
    ("DELETE", "/api/v1/ai/models/:ns/:name"),
    ("POST", "/api/v1/ai/policies/draft"),
    ("POST", "/api/v1/ai/policies/preview"),
    ("POST", "/api/v1/ai/proposals/:id/approve"),
    ("POST", "/api/v1/ai/proposals/:id/reject"),
    ("POST", "/api/v1/ai/search"),
    ("PUT", "/api/v1/ai/settings/llm"),
    ("DELETE", "/api/v1/alert-rules/:name"),
    ("POST", "/api/v1/alerts"),
    ("PUT", "/api/v1/alerts/:id/resolve"),
    ("DELETE", "/api/v1/atlas/snapshots/:id"),
    ("POST", "/api/v1/atlas/snapshots/:id/clone"),
    ("POST", "/api/v1/atlas/snapshots/:id/restore"),
    ("POST", "/api/v1/atlas/vms/:ns/:name/ceph-backup"),
    ("POST", "/api/v1/atlas/vms/:ns/:name/ceph-snapshot"),
    ("POST", "/api/v1/atlas/volumes/:id/backup"),
    ("POST", "/api/v1/atlas/volumes/:id/snapshot"),
    ("POST", "/api/v1/auth/api-keys"),
    ("DELETE", "/api/v1/auth/api-keys/:id"),
    ("POST", "/api/v1/auth/login"),
    ("POST", "/api/v1/auth/oidc/token"),
    ("POST", "/api/v1/auth/users"),
    ("DELETE", "/api/v1/auth/users/:username"),
    ("POST", "/api/v1/auth/users/:username/password"),
    ("POST", "/api/v1/auth/users/:username/role"),
    ("POST", "/api/v1/groups"),
    ("DELETE", "/api/v1/groups/:name"),
    ("POST", "/api/v1/groups/:name/members"),
    ("DELETE", "/api/v1/groups/:name/members/:user"),
    ("POST", "/api/v1/automation/rules"),
    ("DELETE", "/api/v1/automation/rules/:name"),
    ("POST", "/api/v1/automation/rules/:name/enabled"),
    ("POST", "/api/v1/automation/rules/:name/run"),
    ("POST", "/api/v1/automation/workflows"),
    ("DELETE", "/api/v1/automation/workflows/:name"),
    ("POST", "/api/v1/automation/workflows/:name/run"),
    ("POST", "/api/v1/autoscaler/policies"),
    ("PUT", "/api/v1/autoscaler/policies/:name"),
    ("DELETE", "/api/v1/autoscaler/policies/:name"),
    ("POST", "/api/v1/autoscaler/policies/:name/pause"),
    ("POST", "/api/v1/backups"),
    ("DELETE", "/api/v1/backups/:id"),
    ("POST", "/api/v1/backups/:id/restore"),
    ("POST", "/api/v1/catalog/sync"),
    ("POST", "/api/v1/clusters/:name/activate"),
    ("POST", "/api/v1/containers"),
    ("DELETE", "/api/v1/containers/:ns/:name"),
    ("POST", "/api/v1/costs/budgets"),
    ("PUT", "/api/v1/costs/budgets/:name"),
    ("DELETE", "/api/v1/costs/budgets/:name"),
    ("POST", "/api/v1/costs/budgets/evaluate"),
    ("POST", "/api/v1/crds/actions"),
    ("DELETE", "/api/v1/crds/actions/:ns/:name"),
    ("POST", "/api/v1/crds/actions/:ns/:name/approve"),
    ("POST", "/api/v1/crds/blueprints"),
    ("DELETE", "/api/v1/crds/blueprints/:ns/:name"),
    ("PUT", "/api/v1/crds/blueprints/:ns/:name"),
    ("DELETE", "/api/v1/crds/insights/:ns/:name"),
    ("POST", "/api/v1/crds/policies"),
    ("DELETE", "/api/v1/crds/policies/:ns/:name"),
    ("POST", "/api/v1/crds/profiles"),
    ("POST", "/api/v1/crds/templates"),
    ("DELETE", "/api/v1/crds/templates/:name"),
    ("POST", "/api/v1/crds/veyronvms"),
    ("DELETE", "/api/v1/crds/veyronvms/:ns/:name"),
    ("POST", "/api/v1/egress/apply"),
    ("POST", "/api/v1/enterprise/assess/fleet"),
    ("POST", "/api/v1/enterprise/assess/gpu"),
    ("POST", "/api/v1/enterprise/assess/maintenance"),
    ("POST", "/api/v1/enterprise/assess/migration"),
    ("POST", "/api/v1/enterprise/assess/recovery"),
    ("POST", "/api/v1/enterprise/blueprints/validate"),
    ("POST", "/api/v1/enterprise/operations"),
    ("POST", "/api/v1/enterprise/operations/:id/cancel"),
    ("POST", "/api/v1/enterprise/placement"),
    ("POST", "/api/v1/experience/copilot/ask"),
    ("POST", "/api/v1/experience/copilot/chat"),
    ("POST", "/api/v1/experience/copilot/gitops/export"),
    ("DELETE", "/api/v1/experience/copilot/plans/:id"),
    ("POST", "/api/v1/experience/copilot/plans/:id/approve"),
    ("POST", "/api/v1/experience/copilot/plans/:id/execute"),
    ("POST", "/api/v1/experience/copilot/plans/:id/undo"),
    ("POST", "/api/v1/experience/copilot/recommend"),
    ("POST", "/api/v1/experience/copilot/yaml/preview"),
    ("POST", "/api/v1/experience/errors/translate"),
    ("POST", "/api/v1/gitops/sync"),
    ("POST", "/api/v1/health/fix/:id"),
    ("DELETE", "/api/v1/image-captures/:image"),
    ("DELETE", "/api/v1/image-store/:name"),
    ("PUT", "/api/v1/image-store/:name"),
    ("POST", "/api/v1/import-mappings"),
    ("DELETE", "/api/v1/import-mappings/:name"),
    ("PUT", "/api/v1/import-mappings/:name"),
    ("POST", "/api/v1/imports"),
    ("DELETE", "/api/v1/imports/:ns/:name"),
    ("POST", "/api/v1/imports/:ns/:name/retry"),
    ("POST", "/api/v1/imports/batch"),
    ("POST", "/api/v1/imports/csv-to-json"),
    ("POST", "/api/v1/imports/validate"),
    ("POST", "/api/v1/instance-types"),
    ("DELETE", "/api/v1/instance-types/:name"),
    ("POST", "/api/v1/instance-types/seed"),
    ("POST", "/api/v1/balancer/settings"),
    ("POST", "/api/v1/balancer/suggestions/:id/apply"),
    ("POST", "/api/v1/kairon/advice/migrations/apply"),
    ("POST", "/api/v1/kairon/fleet/:kind"),
    ("DELETE", "/api/v1/kairon/fleet/:kind/:ns/:name"),
    ("POST", "/api/v1/kryton/golden/:id/bootstrap"),
    ("POST", "/api/v1/kryton/machines"),
    ("DELETE", "/api/v1/kryton/machines/:id"),
    ("POST", "/api/v1/kryton/machines/:id/snapshots"),
    ("POST", "/api/v1/kryton/machines/:id/start"),
    ("POST", "/api/v1/kryton/machines/:id/stop"),
    ("POST", "/api/v1/limit-ranges/:ns"),
    ("DELETE", "/api/v1/limit-ranges/:ns/:name"),
    ("PUT", "/api/v1/limit-ranges/:ns/:name"),
    ("PUT", "/api/v1/machines/:ns/:name/lease"),
    ("DELETE", "/api/v1/machines/:ns/:name/lease"),
    ("POST", "/api/v1/machines/:ns/:name/lease/extend"),
    ("POST", "/api/v1/dr/plans"),
    ("PUT", "/api/v1/dr/plans/:name"),
    ("DELETE", "/api/v1/dr/plans/:name"),
    ("POST", "/api/v1/dr/plans/:name/test"),
    ("POST", "/api/v1/patch-center/plan"),
    ("POST", "/api/v1/patch-center/apply"),
    ("POST", "/api/v1/patch-center/machines/:ns/:name/check"),
    ("POST", "/api/v1/patch-center/machines/:ns/:name/plan"),
    ("POST", "/api/v1/machine-groups"),
    ("PUT", "/api/v1/machine-groups/:name"),
    ("DELETE", "/api/v1/machine-groups/:name"),
    ("POST", "/api/v1/machine-groups/:name/actions/:action"),
    ("POST", "/api/v1/machine-images"),
    ("DELETE", "/api/v1/machine-images/:name"),
    ("POST", "/api/v1/network/nads"),
    ("DELETE", "/api/v1/network/nads/:ns/:name"),
    ("DELETE", "/api/v1/nodes/:name/branches/:id"),
    ("POST", "/api/v1/nodes/:name/branches/:id/start"),
    ("POST", "/api/v1/nodes/:name/branches/:id/start-plan"),
    ("POST", "/api/v1/nodes/:name/cordon"),
    ("PUT", "/api/v1/nodes/:name/egress-defaults"),
    ("POST", "/api/v1/nodes/:name/maintenance"),
    ("POST", "/api/v1/migrations/batch"),
    ("POST", "/api/v1/restore/preview"),
    ("POST", "/api/v1/restore/start"),
    ("POST", "/api/v1/restore/runs/:id/abort"),
    ("POST", "/api/v1/migrations/batch/plan"),
    ("POST", "/api/v1/migrations/batch/:id/abort"),
    ("POST", "/api/v1/state-backup"),
    ("POST", "/api/v1/state-backup/preview"),
    ("POST", "/api/v1/state-backup/restore"),
    ("POST", "/api/v1/fencing/nodes/:node/plan"),
    ("POST", "/api/v1/fencing/nodes/:node/fence"),
    ("POST", "/api/v1/fencing/nodes/:node/unfence"),
    ("POST", "/api/v1/nodes/:name/maintenance/exit"),
    ("POST", "/api/v1/nodes/:name/reboot"),
    ("POST", "/api/v1/nodes/:name/uncordon"),
    ("POST", "/api/v1/notification-channels"),
    ("DELETE", "/api/v1/notification-channels/:name"),
    ("PUT", "/api/v1/notification-channels/:name"),
    ("POST", "/api/v1/notification-channels/:name/test"),
    ("POST", "/api/v1/notifications/read"),
    ("POST", "/api/v1/notifications/test"),
    ("DELETE", "/api/v1/pods/:ns/:name"),
    ("POST", "/api/v1/quotas/:ns"),
    ("DELETE", "/api/v1/quotas/:ns/:name"),
    ("PUT", "/api/v1/quotas/:ns/:name"),
    ("POST", "/api/v1/sandboxes"),
    ("DELETE", "/api/v1/sandboxes/:id"),
    ("DELETE", "/api/v1/sandboxes/:id/egress"),
    ("PUT", "/api/v1/sandboxes/:id/egress"),
    ("POST", "/api/v1/sandboxes/:id/exec"),
    ("PUT", "/api/v1/sandboxes/:id/files"),
    ("POST", "/api/v1/sandboxes/:id/fork"),
    ("POST", "/api/v1/sandboxes/:id/pick"),
    ("POST", "/api/v1/sandboxes/:id/pin"),
    ("POST", "/api/v1/sandboxes/:id/undo"),
    ("POST", "/api/v1/self-healing/policy"),
    ("POST", "/api/v1/self-healing/run"),
    ("POST", "/api/v1/setup/admin"),
    ("POST", "/api/v1/setup/backup"),
    ("POST", "/api/v1/setup/backup/test"),
    ("POST", "/api/v1/setup/complete"),
    ("POST", "/api/v1/setup/organization"),
    ("POST", "/api/v1/setup/verify"),
    ("POST", "/api/v1/snapshot-schedules"),
    ("DELETE", "/api/v1/snapshot-schedules/:ns/:cm_name"),
    ("PUT", "/api/v1/snapshot-schedules/:ns/:cm_name"),
    ("POST", "/api/v1/snapshot-schedules/:ns/:cm_name/run"),
    ("POST", "/api/v1/snapshots"),
    ("POST", "/api/v1/snapshots/:ns/:name/delete"),
    ("POST", "/api/v1/snapshots/:ns/:name/restore"),
    ("POST", "/api/v1/snapshots/:ns/:vm/create"),
    ("POST", "/api/v1/soc/detections/:id/ack"),
    ("POST", "/api/v1/soc/events"),
    ("POST", "/api/v1/soc/hunts/run"),
    ("POST", "/api/v1/soc/playbooks/trigger"),
    ("DELETE", "/api/v1/storage/orphans"),
    ("POST", "/api/v1/storage/pvcs"),
    ("DELETE", "/api/v1/storage/pvcs/:ns/:name"),
    ("PATCH", "/api/v1/storage/pvcs/:ns/:name"),
    ("POST", "/api/v1/tenants"),
    ("DELETE", "/api/v1/tenants/:id"),
    ("POST", "/api/v1/velero/backups"),
    ("POST", "/api/v1/velero/restores"),
    ("POST", "/api/v1/vms"),
    ("DELETE", "/api/v1/vms/:ns/:name"),
    ("PUT", "/api/v1/vms/:ns/:name"),
    ("POST", "/api/v1/vms/:ns/:name/:verb"),
    ("POST", "/api/v1/vms/:ns/:name/capture"),
    ("POST", "/api/v1/vms/:ns/:name/cdroms/:cdrom/eject"),
    ("POST", "/api/v1/vms/:ns/:name/clone"),
    ("POST", "/api/v1/vms/:ns/:name/diagnostics"),
    ("DELETE", "/api/v1/vms/:ns/:name/diagnostics/:token"),
    ("POST", "/api/v1/vms/:ns/:name/disks/reclaim"),
    ("DELETE", "/api/v1/vms/:ns/:name/egress"),
    ("PUT", "/api/v1/vms/:ns/:name/egress"),
    ("POST", "/api/v1/vms/:ns/:name/egress-check"),
    ("POST", "/api/v1/vms/:ns/:name/egress/explain"),
    ("DELETE", "/api/v1/vms/:ns/:name/egress/grant"),
    ("POST", "/api/v1/vms/:ns/:name/egress/suggest"),
    ("DELETE", "/api/v1/vms/:ns/:name/expose"),
    ("PUT", "/api/v1/vms/:ns/:name/expose"),
    ("POST", "/api/v1/vms/:ns/:name/files/get"),
    ("POST", "/api/v1/vms/:ns/:name/files/put"),
    ("POST", "/api/v1/vms/:ns/:name/fork"),
    ("POST", "/api/v1/vms/:ns/:name/fork/plan"),
    ("POST", "/api/v1/vms/:ns/:name/freeze"),
    ("POST", "/api/v1/vms/:ns/:name/guest-agent/disable-rdp"),
    ("POST", "/api/v1/vms/:ns/:name/guest-agent/enable-rdp"),
    ("POST", "/api/v1/vms/:ns/:name/guest/exec"),
    ("POST", "/api/v1/vms/:ns/:name/guest/patch"),
    ("POST", "/api/v1/vms/:ns/:name/hotplug"),
    ("POST", "/api/v1/vms/:ns/:name/input"),
    ("PUT", "/api/v1/vms/:ns/:name/lifecycle"),
    ("POST", "/api/v1/vms/:ns/:name/migrate"),
    ("POST", "/api/v1/vms/:ns/:name/migrations/:mig/recovery"),
    ("DELETE", "/api/v1/vms/:ns/:name/migrations/:migname"),
    ("DELETE", "/api/v1/vms/:ns/:name/network-policy"),
    ("PUT", "/api/v1/vms/:ns/:name/network-policy"),
    ("POST", "/api/v1/vms/:ns/:name/network/capture"),
    ("DELETE", "/api/v1/vms/:ns/:name/network/internet"),
    ("PUT", "/api/v1/vms/:ns/:name/network/internet"),
    ("POST", "/api/v1/vms/:ns/:name/pause"),
    ("PUT", "/api/v1/vms/:ns/:name/placement"),
    ("POST", "/api/v1/vms/:ns/:name/quiesced-snapshot"),
    ("DELETE", "/api/v1/vms/:ns/:name/rdp-expose"),
    ("PUT", "/api/v1/vms/:ns/:name/rdp-expose"),
    ("POST", "/api/v1/vms/:ns/:name/resize"),
    ("POST", "/api/v1/vms/:ns/:name/restart"),
    ("PUT", "/api/v1/vms/:ns/:name/run-strategy"),
    ("POST", "/api/v1/vms/:ns/:name/start"),
    ("POST", "/api/v1/vms/:ns/:name/stop"),
    ("POST", "/api/v1/vms/:ns/:name/thaw"),
    ("POST", "/api/v1/vms/:ns/:name/unpause"),
    ("POST", "/api/v1/vms/:ns/:name/volumes/hotplug"),
    ("POST", "/api/v1/vms/:ns/:name/volumes/hotremove"),
    ("PUT", "/api/v1/vms/:ns/:name/yaml"),
    ("POST", "/api/v1/vms/batch"),
    ("POST", "/api/v1/vms/bulk"),
    ("POST", "/api/v1/webhooks"),
    ("POST", "/api/v1/webhooks/:id/test"),
    ("POST", "/api/v1/ws/ticket"),
    ("DELETE", "/mcp"),
    ("POST", "/mcp"),
    ("DELETE", "/api/v1/backup-schedules/:ns/:name"),
    ("POST", "/api/v1/backup-schedules"),
];

/// POSTs a viewer may send: signing in, and requests that only read or draft.
const OPEN_TO_VIEWERS: &[&str] = &[
    "/api/v1/auth/login",
    "/api/v1/auth/oidc/token",
    "/api/v1/enterprise/assess/",
    "/api/v1/enterprise/placement",
    "/api/v1/enterprise/blueprints/validate",
    "/api/v1/ai/chat",
    "/api/v1/ai/search",
    "/api/v1/ai/intent/vm",
    "/api/v1/ai/policies/draft",
    "/api/v1/experience/copilot/ask",
    "/api/v1/experience/copilot/chat",
    "/mcp",
];

/// Routes an operator (write) must be refused.
const ADMIN_ONLY: &[(&str, &str)] = &[
    ("POST", "/api/v1/dr/plans/x/test"),
    ("POST", "/api/v1/patch-center/apply"),
    ("DELETE", "/api/v1/dr/plans/x"),
    ("POST", "/api/v1/machine-groups/x/actions/delete"),
    ("POST", "/api/v1/auth/users/x/role"),
    ("POST", "/api/v1/groups"),
    ("DELETE", "/api/v1/groups/x"),
    ("POST", "/api/v1/groups/x/members"),
    ("DELETE", "/api/v1/groups/x/members/y"),
    ("POST", "/api/v1/automation/rules"),
    ("DELETE", "/api/v1/automation/rules/x"),
    ("POST", "/api/v1/automation/rules/x/run"),
    ("POST", "/api/v1/automation/workflows"),
    ("DELETE", "/api/v1/automation/workflows/x"),
    ("GET", "/api/v1/groups"),
    ("GET", "/api/v1/groups/x"),
    ("POST", "/api/v1/vms/x/x/freeze"),
    ("POST", "/api/v1/vms/x/x/thaw"),
    ("POST", "/api/v1/backup-schedules"),
    ("DELETE", "/api/v1/backup-schedules/x/x"),
    ("GET", "/api/v1/auth/users"),
    ("POST", "/api/v1/migrations/batch"),
    ("POST", "/api/v1/migrations/batch/x/abort"),
    ("GET", "/api/v1/state-backup"),
    ("POST", "/api/v1/state-backup"),
    ("POST", "/api/v1/state-backup/preview"),
    ("POST", "/api/v1/state-backup/restore"),
    ("POST", "/api/v1/fencing/nodes/x/fence"),
    ("POST", "/api/v1/fencing/nodes/x/unfence"),
    ("POST", "/api/v1/restore/start"),
    ("POST", "/api/v1/restore/runs/x/abort"),
    ("GET", "/api/v1/notification-channels"),
    ("POST", "/api/v1/notification-channels"),
    ("PUT", "/api/v1/notification-channels/x"),
    ("DELETE", "/api/v1/notification-channels/x"),
    ("POST", "/api/v1/notification-channels/x/test"),
    ("POST", "/api/v1/autoscaler/policies"),
    ("PUT", "/api/v1/autoscaler/policies/x"),
    ("DELETE", "/api/v1/autoscaler/policies/x"),
    ("POST", "/api/v1/autoscaler/policies/x/pause"),
    ("POST", "/api/v1/auth/users"),
    ("DELETE", "/api/v1/auth/users/x"),
    ("POST", "/api/v1/auth/api-keys"),
    ("POST", "/api/v1/nodes/x/cordon"),
    ("POST", "/api/v1/nodes/x/uncordon"),
    ("POST", "/api/v1/nodes/x/reboot"),
    ("POST", "/api/v1/nodes/x/maintenance"),
    ("POST", "/api/v1/balancer/settings"),
    ("POST", "/api/v1/balancer/suggestions/x/apply"),
    ("PUT", "/api/v1/vms/x/x/egress"),
    ("PUT", "/api/v1/vms/x/x/network-policy"),
    ("DELETE", "/api/v1/vms/x/x/network-policy"),
    ("DELETE", "/api/v1/vms/x/x/network/internet"),
    ("POST", "/api/v1/vms/x/x/capture"),
    ("POST", "/api/v1/vms/x/x/screenshot"),
    ("POST", "/api/v1/vms/x/x/input"),
    ("POST", "/api/v1/snapshots/x/x/restore"),
    ("POST", "/api/v1/velero/restores"),
    ("DELETE", "/api/v1/storage/orphans"),
    ("POST", "/api/v1/quotas/x"),
    ("POST", "/api/v1/tenants"),
    ("POST", "/api/v1/catalog/sync"),
];

fn concrete(path: &str) -> String {
    path.split('/')
        .map(|s| {
            if s.starts_with(':') || s.starts_with('*') {
                "x"
            } else {
                s
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    bearer: &str,
    body: Value,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/json")
        // As browsers send it, so the audit trail reads the body and must hand it on intact.
        .header(header::CONTENT_LENGTH, body.to_string().len())
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[test]
fn viewers_cannot_change_anything_and_operators_stay_out_of_admin_routes() {
    let secrets: Secrets = Arc::default();
    let dir = std::env::temp_dir().join(format!("veyron-role-matrix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = dir.join("kubeconfig");
    std::fs::write(
        &config,
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: t\nclusters:\n- name: t\n  cluster:\n    server: http://{}\ncontexts:\n- name: t\n  context:\n    cluster: t\n    user: t\nusers:\n- name: t\n  user: {{}}\n",
            listener.local_addr().unwrap()
        ),
    )
    .unwrap();
    let admin_key = format!("test-admin-key-{}", std::process::id());
    // SAFETY: this is the only test in this binary and no other thread exists yet.
    unsafe {
        std::env::set_var("KUBECONFIG", &config);
        std::env::set_var("VEYRON_API_KEY", &admin_key);
        std::env::set_var(
            "VEYRON_JWT_SECRET",
            "role-matrix-test-signing-secret-0123456789",
        );
        std::env::set_var("VEYRON_JWT_ISSUER", "role-matrix-test");
    }

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let mock = Router::new().fallback(kube).with_state(secrets);
        tokio::spawn(axum::serve(listener, mock).into_future());
        let state = WebState::new("veyron-test".into(), 0).await.unwrap();
        let app = build_router(Arc::new(RwLock::new(state)));

        // No setup code was issued, so this install counts as set up and the wizard routes close,
        // as they do on a running server. (While setup is open they are guarded by the setup code.)
        let (_, setup) = call(&app, "GET", "/api/v1/setup/status", "", Value::Null).await;
        assert_eq!(setup["completed"], true, "{setup}");

        let mut tokens = BTreeMap::new();
        for role in ["readonly", "write"] {
            let (user, password) = (format!("test-{role}"), format!("local-only-{role}-pw"));
            let (status, body) = call(
                &app,
                "POST",
                "/api/v1/auth/users",
                &admin_key,
                json!({"username": user, "password": password, "role": role}),
            )
            .await;
            assert!(status.is_success(), "create {role}: {status} {body}");
            let (status, body) = call(
                &app,
                "POST",
                "/api/v1/auth/login",
                "",
                json!({"username": user, "password": password}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "login {role}: {body}");
            tokens.insert(role, body["token"].as_str().unwrap().to_string());
        }
        let (viewer, operator) = (&tokens["readonly"], &tokens["write"]);

        // The viewer token is good: a refusal below is about the role, not the credential.
        let (status, _) = call(&app, "GET", "/api/v1/vms", viewer, Value::Null).await;
        assert!(
            status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
            "{status}"
        );

        // The two fleet reports only read, so a viewer may call them.
        for path in [
            "/api/v1/failover/headroom",
            "/api/v1/reports/protection",
            "/api/v1/timeline/frames",
            "/api/v1/timeline/at?time=1h",
            "/api/v1/timeline/diff?from=2h&to=now",
            "/api/v1/timeline/machines/default/web-1",
            "/api/v1/dr/plans",
            "/api/v1/dr/plans/x/readiness",
            "/api/v1/dr/plans/x/runbook",
            "/api/v1/dr/plans/x/runs",
            "/api/v1/patch-center/status",
            "/api/v1/upgrade-check",
        ] {
            let (status, _) = call(&app, "GET", path, viewer, Value::Null).await;
            assert!(
                status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
                "{path}: {status}"
            );
        }

        let mut allowed = Vec::new();
        for (method, route) in MUTATING {
            if OPEN_TO_VIEWERS.iter().any(|open| route.starts_with(open)) {
                continue;
            }
            let path = concrete(route);
            let mut paths = vec![path.clone()];
            if let Some(rest) = path.strip_prefix("/api/v1/") {
                paths.push(format!("/api/v1/veyron/{rest}"));
            }
            for path in paths {
                let (status, _) = call(&app, method, &path, viewer, json!({})).await;
                if status != StatusCode::FORBIDDEN {
                    allowed.push(format!("{method} {path} -> {status}"));
                }
            }
        }
        assert!(
            allowed.is_empty(),
            "a viewer was not refused:\n{}",
            allowed.join("\n")
        );

        for (method, path) in ADMIN_ONLY {
            let alias = path.replacen("/api/v1/", "/api/v1/veyron/", 1);
            for path in [path.to_string(), alias] {
                let (status, _) = call(&app, method, &path, operator, json!({})).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "write on {method} {path}");
            }
        }

        // A stored key limited to route groups and a namespace: the role still applies, and
        // anything outside its groups or namespaces is refused before the handler runs.
        let make = |name: &'static str, role: &'static str, groups: Value, scopes: Value| {
            let app = app.clone();
            let admin_key = admin_key.clone();
            async move {
                let (status, body) = call(
                    &app,
                    "POST",
                    "/api/v1/auth/api-keys",
                    &admin_key,
                    json!({"name": name, "role": role, "route_groups": groups.clone(),
                           "scopes": scopes, "expires_in_days": 30}),
                )
                .await;
                assert_eq!(status, StatusCode::CREATED, "create key {name}: {body}");
                assert_eq!(body["route_groups"], groups, "{body}");
                body["key"].as_str().unwrap().to_string()
            }
        };
        let costs_key = make("costs-only", "write", json!(["costs"]), json!([])).await;
        let vm_reader = make("vm-reader", "write", json!(["vms:read"]), json!([])).await;
        let ns_key = make("team-a", "write", json!([]), json!(["team-a"])).await;
        let refused = |status: StatusCode| status == StatusCode::FORBIDDEN;
        let (s, b) = call(&app, "GET", "/api/v1/vms/x/x", &costs_key, Value::Null).await;
        assert!(refused(s), "costs key on vms: {s} {b}");
        assert!(b.to_string().contains("route group"), "{b}");
        let (s, _) = call(
            &app,
            "GET",
            "/api/v1/costs/budgets",
            &costs_key,
            Value::Null,
        )
        .await;
        assert!(
            s != StatusCode::FORBIDDEN && s != StatusCode::UNAUTHORIZED,
            "{s}"
        );
        let (s, _) = call(&app, "GET", "/api/v1/auth/users", &costs_key, Value::Null).await;
        assert!(refused(s), "grouped key on users: {s}");
        let (s, _) = call(&app, "GET", "/api/v1/vms/x/x", &vm_reader, Value::Null).await;
        assert!(
            s != StatusCode::FORBIDDEN && s != StatusCode::UNAUTHORIZED,
            "{s}"
        );
        let (s, _) = call(&app, "POST", "/api/v1/vms/x/x/start", &vm_reader, json!({})).await;
        assert!(refused(s), "vms:read key started a VM: {s}");
        // The role still applies inside the group: a viewer-role key cannot write in vms:write.
        let ro_writer = make("ro-writer", "readonly", json!(["vms:write"]), json!([])).await;
        let (s, _) = call(&app, "POST", "/api/v1/vms/x/x/start", &ro_writer, json!({})).await;
        assert!(refused(s), "readonly role in vms:write: {s}");
        let (s, _) = call(&app, "GET", "/api/v1/vms/team-b/x", &ns_key, Value::Null).await;
        assert!(refused(s), "namespace-scoped key in another namespace: {s}");
        // A malformed group is a 4xx, not a silently unrestricted key.
        let (s, _) = call(
            &app,
            "POST",
            "/api/v1/auth/api-keys",
            &admin_key,
            json!({"name": "bad", "role": "write", "route_groups": ["everything"]}),
        )
        .await;
        assert!(s.is_client_error(), "{s}");
        // A stored key cannot mint keys, whatever its groups.
        let (s, _) = call(
            &app,
            "POST",
            "/api/v1/auth/api-keys",
            &costs_key,
            json!({"name":"x"}),
        )
        .await;
        assert!(refused(s), "{s}");

        // Interactive consoles are GETs, and still not for viewers.
        for tail in ["vnc", "serial", "tunnel"] {
            let (status, _) = call(
                &app,
                "GET",
                &format!("/api/v1/vms/x/x/{tail}"),
                viewer,
                Value::Null,
            )
            .await;
            assert!(
                matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED),
                "viewer on {tail}: {status}"
            );
        }
    });
    let _ = std::fs::remove_dir_all(dir);
}
