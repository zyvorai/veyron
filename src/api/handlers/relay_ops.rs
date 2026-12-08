// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Per-VM routes backed by kairon-node's relay (FluxVM): incident diagnostics
//! bundles, host process freeze, quiesced snapshots, pressure/cpuset, network observability and
//! packet capture, egress checks and runtime capabilities. Kairon backend only.

// The Err side is a ready-to-send HTTP response, returned straight to the client.
#![allow(clippy::result_large_err)]

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::http_server::web::SharedState;
use crate::kairon::relay::RelayTarget;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/vms/:ns/:name/diagnostics", post(diag_start))
        .route(
            "/vms/:ns/:name/diagnostics/:token",
            get(diag_get).delete(diag_delete),
        )
        .route("/vms/:ns/:name/diagnostics/:token/:file", get(diag_file))
        .route("/vms/:ns/:name/freeze", post(freeze))
        .route("/vms/:ns/:name/thaw", post(thaw))
        .route("/vms/:ns/:name/frozen", get(frozen))
        .route("/vms/:ns/:name/quiesced-snapshot", post(quiesced_snapshot))
        .route("/vms/:ns/:name/pressure", get(pressure))
        .route("/vms/:ns/:name/cpuset", get(cpuset))
        .route("/vms/:ns/:name/network/effective", get(net_effective))
        .route("/vms/:ns/:name/network/stats", get(net_stats))
        .route("/vms/:ns/:name/network/flows", get(net_flows))
        .route("/vms/:ns/:name/network/drop-reasons", get(net_drop_reasons))
        .route("/vms/:ns/:name/network/drops", get(net_drops))
        .route(
            "/vms/:ns/:name/network/capture",
            post(capture_start).get(capture_list),
        )
        .route("/vms/:ns/:name/network/capture/:token", get(capture_file))
        .route("/vms/:ns/:name/egress-check", post(egress_check))
        .route("/vms/:ns/:name/runtime-capabilities", get(capabilities))
        .route("/vms/:ns/:name/fork/plan", post(fork_plan))
        .route("/vms/:ns/:name/runtime-events", get(vm_events))
        .route("/sandbox-templates", get(all_sandbox_templates))
        .route("/vms/:ns/:name/screenshot", get(vm_screenshot))
        .route("/vms/:ns/:name/input", post(vm_input))
        .route("/nodes/:name/runtime/memory", get(node_memory))
        .route(
            "/nodes/:name/sandbox-templates",
            get(node_sandbox_templates),
        )
        .route("/nodes/:name/runtime/topology", get(node_topology))
        .route("/nodes/:name/runtime/pressure", get(node_pressure))
        .route("/nodes/:name/egress-nftables", get(node_nftables))
        .route(
            "/vms/:ns/:name/runtime-events/stream",
            get(vm_events_stream),
        )
        .route(
            "/nodes/:name/branches/:id",
            axum::routing::delete(node_branch_delete),
        )
        .route("/nodes/:name/branches/:id/start", post(node_branch_start))
        .route("/nodes/:name/branches", get(node_branches))
        .route("/nodes/:name/branches/:a/diff/:b", get(node_branch_diff))
        .route(
            "/nodes/:name/branches/:id/start-plan",
            post(node_branch_start_plan),
        )
        .with_state(state)
}

type Reply = Result<Response, Response>;

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

/// Resolve the relay for a running Machine; 501 when the backend is not Kairon.
async fn target(state: &SharedState, ns: &str, name: &str) -> Result<RelayTarget, Response> {
    let kube = { state.read().await.kube_client.clone() };
    let m = kube::Api::<crate::kairon::Machine>::namespaced(kube.client(), ns)
        .get(name)
        .await
        .map_err(|e| err(StatusCode::NOT_FOUND, format!("VM {ns}/{name}: {e}")))?;
    RelayTarget::for_machine(&kube.client(), &m)
        .await
        .map_err(|e| err(StatusCode::SERVICE_UNAVAILABLE, format!("{e:#}")))
}

async fn json_call(
    t: &RelayTarget,
    method: Method,
    path: &str,
    segments: &[&str],
    query: &str,
    body: Option<&Value>,
) -> Reply {
    t.call_json(method, path, segments, query, body)
        .await
        .map(|v| Json(v).into_response())
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))
}

#[derive(Debug, Deserialize)]
struct LimitQuery {
    limit: Option<u32>,
}

impl LimitQuery {
    fn query(&self) -> String {
        self.limit
            .map(|l| format!("limit={}", l.min(5000)))
            .unwrap_or_default()
    }
}

// --- diagnostics bundles ----------------------------------------------------

async fn diag_start(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Reply {
    let t = target(&state, &ns, &name).await?;
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    json_call(&t, Method::POST, "diagnostics", &[], "", Some(&body)).await
}

async fn diag_get(
    State(state): State<SharedState>,
    Path((ns, name, token)): Path<(String, String, String)>,
) -> Reply {
    let t = target(&state, &ns, &name).await?;
    json_call(&t, Method::GET, "diagnostics", &[&token], "", None).await
}

async fn diag_delete(
    State(state): State<SharedState>,
    Path((ns, name, token)): Path<(String, String, String)>,
) -> Reply {
    let t = target(&state, &ns, &name).await?;
    json_call(&t, Method::DELETE, "diagnostics", &[&token], "", None).await
}

/// Streams a finished bundle or its memory dump (the latter is Admin-only, see
/// `auth_context::min_role_for_route`).
async fn diag_file(
    State(state): State<SharedState>,
    Path((ns, name, token, file)): Path<(String, String, String, String)>,
) -> Reply {
    if file != "bundle" && file != "memory-dump" {
        return Err(err(
            StatusCode::NOT_FOUND,
            "file must be bundle or memory-dump",
        ));
    }
    let t = target(&state, &ns, &name).await?;
    let resp = t
        .call(Method::GET, "diagnostics", &[&token, &file], "", None, None)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(stream_response(resp))
}

/// Pass a relay body through, keeping its content type/disposition.
fn stream_response(resp: reqwest::Response) -> Response {
    let mut out = Response::builder().status(StatusCode::OK);
    for h in [header::CONTENT_TYPE, header::CONTENT_DISPOSITION] {
        if let Some(v) = resp.headers().get(&h).and_then(|v| v.to_str().ok())
            && let Ok(v) = HeaderValue::from_str(v)
        {
            out = out.header(h, v);
        }
    }
    out.body(Body::from_stream(resp.bytes_stream()))
        .unwrap_or_else(|_| err(StatusCode::BAD_GATEWAY, "relay stream"))
}

// --- host process freeze ----------------------------------------------------
//
// FluxVM's cgroup-v2 freezer: it suspends the whole VMM process, so the VM and its QMP socket
// stop responding. It does not flush or freeze guest filesystems and gives a snapshot no
// consistency. Admin only (`auth_context::min_role_for_route`).

async fn freeze(State(s): State<SharedState>, Path((ns, n)): Path<(String, String)>) -> Reply {
    let t = target(&s, &ns, &n).await?;
    json_call(&t, Method::POST, "freeze", &[], "", None).await
}

async fn thaw(State(s): State<SharedState>, Path((ns, n)): Path<(String, String)>) -> Reply {
    let t = target(&s, &ns, &n).await?;
    json_call(&t, Method::POST, "thaw", &[], "", None).await
}

async fn frozen(State(s): State<SharedState>, Path((ns, n)): Path<(String, String)>) -> Reply {
    let t = target(&s, &ns, &n).await?;
    json_call(&t, Method::GET, "frozen", &[], "", None).await
}

// --- quiesced snapshot ------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct QuiescedSnapshot {
    name: Option<String>,
}

/// Creates a MachineSnapshot only when Kairon will request a guest-agent filesystem freeze for
/// it, with `spec.requireQuiesce`; Kairon's controller then freezes, snapshots and thaws.
/// `consistency` is what the new object's status says; poll `GET /snapshots/:ns/:vm` for later
/// values. `require_quiesce` is false when the cluster's CRD dropped the field.
async fn quiesced_snapshot(
    State(state): State<SharedState>,
    auth: Option<axum::Extension<crate::api::auth_context::AuthContext>>,
    Path((ns, vm)): Path<(String, String)>,
    body: Option<Json<QuiescedSnapshot>>,
) -> Reply {
    let (kube, soc_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let actor = auth.map(|a| a.0.subject).unwrap_or_default();
    let name = body.and_then(|Json(b)| b.name);
    let made = crate::api::kairon_ops::create_snapshot_with(
        &kube,
        &ns,
        &vm,
        name.as_deref().filter(|n| !n.trim().is_empty()),
        true,
        None,
    )
    .await;
    let (outcome, detail) = match &made {
        Ok(rec) => ("success", format!("quiesced '{}' of {ns}/{vm}", rec.name)),
        Err(e) => ("failure", format!("quiesced {ns}/{vm}: {e:#}")),
    };
    crate::api::kairon_ops::audit(&kube, &soc_ns, &actor, "snapshot.create", outcome, detail).await;
    match made {
        Ok(rec) => Ok(Json(json!({
            "consistency": rec.consistency,
            "require_quiesce": rec.require_quiesce.is_some(),
            "note": quiesce_note(rec.require_quiesce.is_some()),
            "snapshot": rec,
        }))
        .into_response()),
        Err(e) => Err(snapshot_failure(&e)),
    }
}

fn quiesce_note(required: bool) -> &'static str {
    if required {
        "Kairon takes this snapshot in the background and was told to fail it if the guest filesystems \
         cannot be frozen. Only a final consistency of quiesced shows that they were."
    } else {
        "Kairon takes this snapshot in the background and requests a guest filesystem freeze first. This \
         cluster's MachineSnapshot CRD does not support requiring it, so the snapshot may be \
         crash-consistent. Only a final consistency of quiesced shows that it was frozen."
    }
}

fn snapshot_failure(e: &anyhow::Error) -> Response {
    if let Some(r) = e.downcast_ref::<crate::api::kairon_ops::SnapshotRefusal>() {
        let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::CONFLICT);
        return err(status, r.message());
    }
    let msg = format!("{e:#}");
    let lower = msg.to_lowercase();
    let status = if lower.contains("already exists") {
        StatusCode::CONFLICT
    } else if lower.contains("not found") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_GATEWAY
    };
    err(status, format!("snapshot: {msg}"))
}

async fn pressure(State(s): State<SharedState>, Path((ns, n)): Path<(String, String)>) -> Reply {
    let t = target(&s, &ns, &n).await?;
    json_call(&t, Method::GET, "pressure", &[], "", None).await
}

async fn cpuset(State(s): State<SharedState>, Path((ns, n)): Path<(String, String)>) -> Reply {
    let t = target(&s, &ns, &n).await?;
    json_call(&t, Method::GET, "cpuset", &[], "", None).await
}

// --- network observability ----------------------------------------------------

macro_rules! net_get {
    ($fn:ident, $path:literal, limited) => {
        async fn $fn(
            State(s): State<SharedState>,
            Path((ns, n)): Path<(String, String)>,
            Query(q): Query<LimitQuery>,
        ) -> Reply {
            let t = target(&s, &ns, &n).await?;
            json_call(&t, Method::GET, $path, &[], &q.query(), None).await
        }
    };
    ($fn:ident, $path:literal) => {
        async fn $fn(State(s): State<SharedState>, Path((ns, n)): Path<(String, String)>) -> Reply {
            let t = target(&s, &ns, &n).await?;
            json_call(&t, Method::GET, $path, &[], "", None).await
        }
    };
}

net_get!(net_effective, "network-effective");
net_get!(net_stats, "network-stats");
net_get!(net_flows, "network-flows", limited);
net_get!(net_drop_reasons, "network-drop-reasons", limited);
net_get!(net_drops, "network-drops", limited);
net_get!(capture_list, "network-capture");

async fn capture_start(
    State(s): State<SharedState>,
    Path((ns, n)): Path<(String, String)>,
    Json(session): Json<Value>,
) -> Reply {
    let t = target(&s, &ns, &n).await?;
    json_call(&t, Method::POST, "network-capture", &[], "", Some(&session)).await
}

async fn capture_file(
    State(s): State<SharedState>,
    Path((ns, n, token)): Path<(String, String, String)>,
) -> Reply {
    let t = target(&s, &ns, &n).await?;
    let resp = t
        .call(Method::GET, "network-capture", &[&token], "", None, None)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(stream_response(resp))
}

// --- node-level diagnostics (resolved through the VM's node) -------------------

#[derive(Debug, Deserialize)]
struct EgressCheck {
    host: String,
}

/// Drops credential material FluxVM may echo (e.g. `inject_authorization` carries
/// a real vault secret); kairon-node relays it verbatim, so Veyron is the boundary.
/// Replaces such fields with a `<key>_present` boolean.
pub(crate) fn redact_secrets(v: &mut Value) {
    match v {
        Value::Object(map) => {
            let sensitive: Vec<String> = map
                .keys()
                .filter(|k| {
                    let k = k.to_ascii_lowercase();
                    ["authoriz", "secret", "token", "password", "credential"]
                        .iter()
                        .any(|s| k.contains(s))
                })
                .cloned()
                .collect();
            for k in sensitive {
                let present = match map.remove(&k) {
                    Some(Value::String(s)) => !s.is_empty(),
                    Some(Value::Null) | None => false,
                    Some(_) => true,
                };
                map.insert(format!("{k}_present"), Value::Bool(present));
            }
            map.values_mut().for_each(redact_secrets);
        }
        Value::Array(a) => a.iter_mut().for_each(redact_secrets),
        _ => {}
    }
}

async fn egress_check(
    State(s): State<SharedState>,
    Path((ns, n)): Path<(String, String)>,
    Json(req): Json<EgressCheck>,
) -> Reply {
    if req.host.trim().is_empty() || req.host.len() > 253 {
        return Err(err(StatusCode::BAD_REQUEST, "host is required"));
    }
    let t = target(&s, &ns, &n).await?;
    let mut v = t
        .call_node(
            Method::POST,
            "egress-check",
            "",
            Some(&json!({ "host": req.host })),
        )
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    redact_secrets(&mut v);
    Ok(Json(v).into_response())
}

async fn capabilities(
    State(s): State<SharedState>,
    Path((ns, n)): Path<(String, String)>,
) -> Reply {
    let t = target(&s, &ns, &n).await?;
    t.call_node(Method::GET, "capabilities", "", None)
        .await
        .map(|v| Json(v).into_response())
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))
}

// --- fork planning, events, host memory, branches ---------------------------

/// Body fields FluxVM's `ForkSpec` accepts (it rejects unknown ones).
const FORK_SPEC_KEYS: &[&str] = &[
    "count",
    "name_prefix",
    "namePrefix",
    "identity",
    "network",
    "parallelism",
    "commands",
];

/// Validate a fork/branch-start plan body before it reaches FluxVM.
fn fork_plan_body(body: Option<Value>, max: u32) -> Result<Value, String> {
    let mut v = body.unwrap_or_else(|| json!({}));
    let obj = v.as_object_mut().ok_or("body must be a JSON object")?;
    if let Some(k) = obj.keys().find(|k| !FORK_SPEC_KEYS.contains(&k.as_str())) {
        return Err(format!("unknown field '{k}'"));
    }
    let count = obj.get("count").and_then(Value::as_u64).unwrap_or(1);
    if count == 0 || count > max as u64 {
        return Err(format!("count must be 1-{max}"));
    }
    Ok(v)
}

/// Dry run of `POST /vms/:ns/:name/fork`: what FluxVM would refuse and what a fork costs.
async fn fork_plan(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Reply {
    let body = fork_plan_body(body.map(|Json(v)| v), 32)
        .map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, m))?;
    let t = target(&state, &ns, &name).await?;
    json_call(&t, Method::POST, "fork-plan", &[], "", Some(&body)).await
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    since: Option<String>,
    event: Option<String>,
    limit: Option<u32>,
}

/// Query for FluxVM's event log, always scoped to one runtime id.
fn events_query(runtime_id: &str, q: &EventsQuery) -> String {
    let mut scratch = reqwest::Url::parse("http://relay/").expect("static url");
    {
        let mut ser = scratch.query_pairs_mut();
        ser.append_pair("vm", runtime_id);
        if let Some(v) = q.since.as_deref().filter(|v| !v.is_empty()) {
            ser.append_pair("since", v);
        }
        if let Some(v) = q.event.as_deref().filter(|v| !v.is_empty()) {
            ser.append_pair("event", v);
        }
        ser.append_pair("limit", &q.limit.unwrap_or(200).clamp(1, 2000).to_string());
    }
    scratch.query().unwrap_or_default().to_string()
}

/// FluxVM's event log for this VM, scoped by runtime id server-side.
async fn vm_events(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Query(q): Query<EventsQuery>,
) -> Reply {
    let t = target(&state, &ns, &name).await?;
    let query = events_query(&t.runtime_id, &q);
    // Node-level relay route; the event log is filtered to this VM by `vm=<runtime id>`.
    t.call_node(Method::GET, "events", &query, None)
        .await
        .map(|v| Json(v).into_response())
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))
}

async fn node_target(state: &SharedState, node: &str) -> Result<RelayTarget, Response> {
    if node.is_empty() || node.len() > 253 {
        return Err(err(StatusCode::BAD_REQUEST, "invalid node name"));
    }
    let kube = { state.read().await.kube_client.clone() };
    RelayTarget::for_node(&kube.client(), node)
        .await
        .map_err(|e| err(StatusCode::SERVICE_UNAVAILABLE, format!("{e:#}")))
}

async fn node_call(
    state: &SharedState,
    node: &str,
    method: Method,
    path: &str,
    body: Option<&Value>,
) -> Reply {
    let t = node_target(state, node).await?;
    t.call_node(method, path, "", body)
        .await
        .map(|v| Json(v).into_response())
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))
}

/// Host memory and memory PSI as FluxVM sees it (feeds capacity / pressure views).
async fn node_memory(State(state): State<SharedState>, Path(node): Path<String>) -> Reply {
    node_call(&state, &node, Method::GET, "host-memory", None).await
}

/// Template names found in a node's `{"items": [...]}` reply (entries may be strings or objects).
fn template_names(reply: &Value) -> Vec<String> {
    reply
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().or_else(|| i.get("name").and_then(Value::as_str)))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Templates are per node: ask every Kairon-capable node and report which node has which.
/// `templates` is the union; pick one when creating a sandbox (`template`) and Kairon schedules
/// it only where it exists.
async fn all_sandbox_templates(State(state): State<SharedState>) -> Reply {
    use k8s_openapi::api::core::v1::Node;
    let kube = { state.read().await.kube_client.clone() };
    let nodes = kube::Api::<Node>::all(kube.client())
        .list(&kube::api::ListParams::default().labels("kairon.zyvor.dev/capable=true"))
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let mut per_node = Vec::new();
    let mut union = std::collections::BTreeSet::new();
    for n in nodes.items {
        let Some(name) = n.metadata.name else {
            continue;
        };
        let entry = match RelayTarget::for_node(&kube.client(), &name).await {
            Ok(t) => match t.call_node(Method::GET, "templates", "", None).await {
                Ok(v) => {
                    let names = template_names(&v);
                    union.extend(names.iter().cloned());
                    json!({"node": name, "templates": names})
                }
                Err(e) => json!({"node": name, "error": format!("{e:#}")}),
            },
            Err(e) => json!({"node": name, "error": format!("{e:#}")}),
        };
        per_node.push(entry);
    }
    Ok(Json(json!({"templates": union, "nodes": per_node})).into_response())
}

/// Prebaked sandbox templates the node can start in well under a second.
async fn node_sandbox_templates(
    State(state): State<SharedState>,
    Path(node): Path<String>,
) -> Reply {
    node_call(&state, &node, Method::GET, "templates", None).await
}

async fn node_topology(State(state): State<SharedState>, Path(node): Path<String>) -> Reply {
    node_call(&state, &node, Method::GET, "host-topology", None).await
}

async fn node_pressure(State(state): State<SharedState>, Path(node): Path<String>) -> Reply {
    node_call(&state, &node, Method::GET, "host-pressure", None).await
}

/// The nftables redirect rules FluxVM expects on the host, as `{"snippet": "..."}`.
async fn node_nftables(State(state): State<SharedState>, Path(node): Path<String>) -> Reply {
    node_call(&state, &node, Method::GET, "egress-nftables", None).await
}

/// Start a VM from a saved branch (Admin). Same body as fork: `count`, `name_prefix`, ...
async fn node_branch_start(
    State(state): State<SharedState>,
    Path((node, id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Reply {
    if !branch_id_ok(&id) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid branch id"));
    }
    let body = fork_plan_body(body.map(|Json(v)| v), 32)
        .map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, m))?;
    node_call(
        &state,
        &node,
        Method::POST,
        &format!("branches/{id}/start"),
        Some(&body),
    )
    .await
}

async fn node_branch_delete(
    State(state): State<SharedState>,
    Path((node, id)): Path<(String, String)>,
) -> Reply {
    if !branch_id_ok(&id) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid branch id"));
    }
    node_call(
        &state,
        &node,
        Method::DELETE,
        &format!("branches/{id}"),
        None,
    )
    .await
}

/// Live FluxVM event feed for one VM as server-sent events.
async fn vm_events_stream(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Query(q): Query<EventsQuery>,
) -> Reply {
    let t = target(&state, &ns, &name).await?;
    let query = events_query(&t.runtime_id, &q);
    let resp = t
        .stream_node("events/stream", &query)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let mut out = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache");
    out = out.header("X-Accel-Buffering", "no");
    Ok(out
        .body(Body::from_stream(resp.bytes_stream()))
        .unwrap_or_else(|_| err(StatusCode::BAD_GATEWAY, "relay stream")))
}

#[derive(Debug, Deserialize)]
struct ScreenshotQuery {
    max_width: Option<u32>,
}

/// PNG of a running `vz` VM's display (Mac FluxVM hosts). Admin: the screen can show anything the
/// guest does. Width, height and the blank flag ride along as `x-fluxvm-screen-*` headers.
async fn vm_screenshot(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Query(q): Query<ScreenshotQuery>,
) -> Reply {
    let t = target(&state, &ns, &name).await?;
    let query = q
        .max_width
        .map(|w| format!("max_width={}", w.clamp(64, 4096)))
        .unwrap_or_default();
    let resp = t
        .call(
            Method::GET,
            "vm-screenshot",
            &[],
            &query,
            None,
            Some(std::time::Duration::from_secs(30)),
        )
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let mut out = Response::builder()
        .status(StatusCode::OK)
        .header(header::CACHE_CONTROL, "no-store");
    for h in [
        "content-type",
        "x-fluxvm-screen-width",
        "x-fluxvm-screen-height",
        "x-fluxvm-screen-blank",
    ] {
        if let Some(v) = resp.headers().get(h) {
            out = out.header(h, v.clone());
        }
    }
    Ok(out
        .body(Body::from_stream(resp.bytes_stream()))
        .unwrap_or_else(|_| err(StatusCode::BAD_GATEWAY, "relay stream")))
}

const INPUT_MAX_ACTIONS: usize = 100;

/// Bound a screen-input request without second-guessing FluxVM's action vocabulary: one action
/// object or `{"actions": [...]}`, every action naming itself in snake_case, typed text bounded.
fn input_body(body: Value) -> Result<Value, String> {
    fn action_ok(a: &Value) -> Result<(), String> {
        let obj = a.as_object().ok_or("each action must be an object")?;
        let name = obj
            .get("action")
            .and_then(Value::as_str)
            .ok_or("each action needs an \"action\" name")?;
        if name.is_empty()
            || name.len() > 32
            || !name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        {
            return Err(format!("invalid action name '{name}'"));
        }
        if obj
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|t| t.len() > 4096)
        {
            return Err("typed text is limited to 4096 bytes per action".into());
        }
        Ok(())
    }
    match body.get("actions") {
        Some(Value::Array(list)) => {
            if list.is_empty() || list.len() > INPUT_MAX_ACTIONS {
                return Err(format!("actions must hold 1-{INPUT_MAX_ACTIONS} entries"));
            }
            body.as_object()
                .filter(|o| o.len() == 1)
                .ok_or("with \"actions\", no other field is allowed")?;
            list.iter().try_for_each(action_ok)?;
        }
        Some(_) => return Err("actions must be an array".into()),
        None => action_ok(&body)?,
    }
    Ok(body)
}

/// Keyboard and mouse input for a running `vz` VM's display (Admin).
async fn vm_input(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Reply {
    let body = input_body(body).map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, m))?;
    let t = target(&state, &ns, &name).await?;
    json_call(&t, Method::POST, "vm-input", &[], "", Some(&body)).await
}

async fn node_branches(State(state): State<SharedState>, Path(node): Path<String>) -> Reply {
    node_call(&state, &node, Method::GET, "branches", None).await
}

/// Branch ids are FluxVM UUIDs; anything else never reaches the relay path.
fn branch_id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

async fn node_branch_diff(
    State(state): State<SharedState>,
    Path((node, a, b)): Path<(String, String, String)>,
) -> Reply {
    if !branch_id_ok(&a) || !branch_id_ok(&b) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid branch id"));
    }
    node_call(
        &state,
        &node,
        Method::GET,
        &format!("branches/{a}/diff/{b}"),
        None,
    )
    .await
}

async fn node_branch_start_plan(
    State(state): State<SharedState>,
    Path((node, id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Reply {
    if !branch_id_ok(&id) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid branch id"));
    }
    let body = fork_plan_body(body.map(|Json(v)| v), 32)
        .map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, m))?;
    node_call(
        &state,
        &node,
        Method::POST,
        &format!("branches/{id}/start-plan"),
        Some(&body),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_nested_credentials() {
        let mut v = json!({
            "allowed": true,
            "inject_authorization": "Bearer abc",
            "rule": {"api_token": "", "host": "x.dev"},
            "list": [{"password": "p"}]
        });
        redact_secrets(&mut v);
        assert_eq!(v["inject_authorization_present"], true);
        assert!(v.get("inject_authorization").is_none());
        assert_eq!(v["rule"]["api_token_present"], false);
        assert_eq!(v["rule"]["host"], "x.dev");
        assert_eq!(v["list"][0]["password_present"], true);
        assert!(!v.to_string().contains("abc"));
    }

    #[test]
    fn limit_is_capped() {
        assert_eq!(LimitQuery { limit: Some(99999) }.query(), "limit=5000");
        assert_eq!(LimitQuery { limit: None }.query(), "");
    }

    #[test]
    fn fork_plan_body_whitelists_fields_and_bounds_count() {
        assert!(fork_plan_body(None, 32).is_ok());
        assert!(fork_plan_body(Some(json!({"count": 3, "identity": "x"})), 32).is_ok());
        assert!(fork_plan_body(Some(json!({"count": 0})), 32).is_err());
        assert!(fork_plan_body(Some(json!({"count": 33})), 32).is_err());
        assert!(fork_plan_body(Some(json!({"bogus": 1})), 32).is_err());
        assert!(fork_plan_body(Some(json!([1])), 32).is_err());
    }

    #[test]
    fn events_query_is_always_scoped_and_encoded() {
        let q = EventsQuery {
            since: Some("2026-01-01T00:00:00Z".into()),
            event: Some("vm.".into()),
            limit: Some(99_999),
        };
        let s = events_query("rt-1", &q);
        assert!(s.starts_with("vm=rt-1&"));
        assert!(s.contains("limit=2000"));
        assert!(s.contains("since=2026-01-01T00%3A00%3A00Z"));
        let evil = EventsQuery {
            since: None,
            event: Some("a&vm=other".into()),
            limit: None,
        };
        assert!(events_query("rt-1", &evil).contains("event=a%26vm%3Dother"));
    }

    #[test]
    fn input_body_accepts_one_action_or_a_bounded_batch() {
        assert!(input_body(json!({"action": "click", "x": 1, "y": 2})).is_ok());
        assert!(input_body(json!({"actions": [{"action": "type", "text": "hi"}, {"action": "double_click", "x": 1, "y": 2}]})).is_ok());
        assert!(input_body(json!({"actions": []})).is_err());
        let many: Vec<Value> = (0..101)
            .map(|_| json!({"action": "move", "x": 0, "y": 0}))
            .collect();
        assert!(input_body(json!({ "actions": many })).is_err());
        assert!(input_body(json!({"actions": [{"action": "click"}], "extra": 1})).is_err());
        assert!(input_body(json!({"x": 1})).is_err());
        assert!(input_body(json!({"action": "Click; rm"})).is_err());
        assert!(input_body(json!({"action": "type", "text": "a".repeat(5000)})).is_err());
        assert!(input_body(json!([1])).is_err());
    }

    #[test]
    fn template_names_reads_strings_and_objects() {
        let v = json!({"items": ["alpine-agent", {"name": "python"}, {"id": "x"}, 7]});
        assert_eq!(template_names(&v), ["alpine-agent", "python"]);
        assert!(template_names(&json!({})).is_empty());
    }

    #[test]
    fn branch_ids_cannot_escape_the_relay_path() {
        assert!(branch_id_ok("3f2a-91bc"));
        assert!(!branch_id_ok("../etc"));
        assert!(!branch_id_ok("a/b"));
        assert!(!branch_id_ok(""));
    }
}
