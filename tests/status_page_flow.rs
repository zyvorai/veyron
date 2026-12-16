// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! The status page end to end through the real router: an admin builds, previews and publishes it,
//! the public reads it without a key, and what the public gets is only what was published.
//! The Kubernetes API is a local mock that keeps ConfigMaps in memory (labels honoured on list).
#![cfg(feature = "web")]
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::IntoFuture, sync::Arc};
use tokio::sync::{Mutex, RwLock};
use tower::ServiceExt;
use veyron::api::http_server::web::{WebState, build_router};
use veyron::timeline::{Body as FrameBody, Chunk, Entry, MachineRec, State as Fleet};

type Cms = Arc<Mutex<BTreeMap<String, Value>>>;

fn status(code: u16, reason: &str) -> Response {
    (
        StatusCode::from_u16(code).unwrap(),
        Json(json!({"apiVersion":"v1","kind":"Status","status":"Failure","reason":reason,"message":reason,"code":code})),
    )
        .into_response()
}

async fn kube(State(cms): State<Cms>, req: Request) -> Response {
    let (method, path, query) = (
        req.method().clone(),
        req.uri().path().to_string(),
        req.uri().query().unwrap_or_default().to_string(),
    );
    let Some(rest) = path.strip_prefix("/api/v1/namespaces/") else {
        return status(404, "NotFound");
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let (ns, name) = match parts.as_slice() {
        [ns, "configmaps"] => (*ns, None),
        [ns, "configmaps", name] => (*ns, Some(*name)),
        _ => return status(404, "NotFound"),
    };
    let key = |n: &str| format!("{ns}/{n}");
    match (method, name) {
        (Method::GET, None) => {
            let want = query
                .split('&')
                .find_map(|p| p.strip_prefix("labelSelector="))
                .map(|v| v.replace("%2F", "/").replace("%3D", "="))
                .and_then(|v| {
                    v.split_once('=')
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                });
            let items: Vec<Value> = cms
                .lock()
                .await
                .iter()
                .filter(|(k, v)| {
                    k.starts_with(&format!("{ns}/"))
                        && want
                            .as_ref()
                            .is_none_or(|(lk, lv)| v["metadata"]["labels"][lk] == json!(lv))
                })
                .map(|(_, v)| v.clone())
                .collect();
            Json(json!({"apiVersion":"v1","kind":"ConfigMapList","metadata":{"resourceVersion":"1"},"items":items})).into_response()
        }
        (Method::GET, Some(n)) => match cms.lock().await.get(&key(n)) {
            Some(v) => Json(v.clone()).into_response(),
            None => status(404, "NotFound"),
        },
        (Method::POST, None) => {
            let body = axum::body::to_bytes(req.into_body(), 1 << 20)
                .await
                .unwrap();
            let mut cm: Value = serde_json::from_slice(&body).unwrap();
            let n = cm["metadata"]["name"].as_str().unwrap().to_string();
            let mut map = cms.lock().await;
            if map.contains_key(&key(&n)) {
                return status(409, "AlreadyExists");
            }
            cm["metadata"]["namespace"] = json!(ns);
            cm["metadata"]["resourceVersion"] = json!("1");
            map.insert(key(&n), cm.clone());
            (StatusCode::CREATED, Json(cm)).into_response()
        }
        (Method::PUT, Some(n)) => {
            let body = axum::body::to_bytes(req.into_body(), 1 << 20)
                .await
                .unwrap();
            let mut cm: Value = serde_json::from_slice(&body).unwrap();
            cm["metadata"]["namespace"] = json!(ns);
            cm["metadata"]["resourceVersion"] = json!("2");
            cms.lock().await.insert(key(n), cm.clone());
            Json(cm).into_response()
        }
        _ => status(404, "NotFound"),
    }
}

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, HeaderMap, String) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, body.to_string().len());
    if let Some(b) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {b}"));
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, headers, String::from_utf8_lossy(&bytes).to_string())
}

fn json_of(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or(Value::Null)
}

fn sorted_keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

fn timeline_cm() -> Value {
    // Two minutes ago: fresh (inside two intervals) and long enough to cover measurable time.
    let now = chrono::Utc::now().timestamp() - 120;
    let machine = |name: &str, phase: &str| MachineRec {
        ns: "prod-internal".into(),
        name: name.into(),
        phase: phase.into(),
        node: Some("node-secret-1".into()),
        cpu: "2".into(),
        mem: "4096Mi".into(),
        conds: String::new(),
        restarts: 0,
        health: Some(100),
    };
    let fleet = Fleet {
        machines: [machine("web-7f3a", "Running")]
            .into_iter()
            .map(|m| (format!("{}/{}", m.ns, m.name), m))
            .collect(),
        nodes: BTreeMap::new(),
    };
    let chunk = Chunk {
        seq: 1,
        entries: vec![Entry {
            t: now,
            iv: 300,
            body: FrameBody::Full(fleet),
            events: vec![],
            events_ok: true,
        }],
    };
    json!({
        "apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": "veyron-timeline-0000000001", "namespace": "veyron-test",
                     "labels": {"veyron.io/type": "timeline"}, "resourceVersion": "1"},
        "data": {"chunk.json": serde_json::to_string(&chunk).unwrap()},
    })
}

const PUBLIC_JSON: &str = "/api/v1/public/status.json";
const PUBLIC_HTML: &str = "/api/v1/public/status.html";

#[test]
fn an_admin_publishes_and_the_public_sees_only_what_was_published() {
    let cms: Cms = Arc::default();
    let dir = std::env::temp_dir().join(format!("veyron-status-flow-{}", std::process::id()));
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
    let admin = format!("flow-admin-key-{}", std::process::id());
    // SAFETY: this is the only test in this binary and no other thread exists yet.
    unsafe {
        std::env::set_var("KUBECONFIG", &config);
        std::env::set_var("VEYRON_API_KEY", &admin);
        std::env::set_var(
            "VEYRON_JWT_SECRET",
            "status-flow-test-signing-secret-0123456789",
        );
        std::env::set_var("VEYRON_JWT_ISSUER", "status-flow-test");
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        cms.lock()
            .await
            .insert("veyron-test/veyron-timeline-0000000001".into(), timeline_cm());
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        tokio::spawn(axum::serve(listener, Router::new().fallback(kube).with_state(cms.clone())).into_future());
        let state = WebState::new("veyron-test".into(), 0).await.unwrap();
        let app = build_router(Arc::new(RwLock::new(state)));
        let a = Some(admin.as_str());

        // Off by default: nothing exists yet, so the public gets a plain 404 and learns nothing.
        for p in [PUBLIC_JSON, PUBLIC_HTML] {
            let (s, _, body) = send(&app, "GET", p, None, Value::Null).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{p}");
            assert_eq!(json_of(&body)["error"], "not found");
        }
        let (s, _, body) = send(&app, "GET", "/api/v1/status-page", a, Value::Null).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert_eq!(json_of(&body)["page"]["enabled"], false);

        // The admin saves a page. Saving never publishes it.
        let draft = json!({
            "title": "Acme <b>status</b>",
            "description": "Live status",
            "components": [
                {"name": "Website", "source": {"kind": "machine", "namespace": "prod-internal", "name": "web-7f3a"}},
                {"name": "Billing", "source": {"kind": "machine", "namespace": "prod-internal", "name": "billing-1"}, "exposeSource": true},
            ],
            "incidents": [{
                "title": "Slow site <script>alert(1)</script>",
                "body": "web-7f3a is slow \"><img src=x onerror=alert(2)>",
                "status": "investigating",
                "componentIds": ["website"],
            }],
        });
        let (s, _, body) = send(&app, "PUT", "/api/v1/status-page", a, draft.clone()).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        let saved = json_of(&body);
        assert_eq!(saved["page"]["enabled"], false);
        assert_eq!(saved["page"]["components"][0]["id"], "website");
        assert!(saved["warnings"].to_string().contains("web-7f3a"), "{saved}");
        let (s, _, _) = send(&app, "GET", PUBLIC_JSON, None, Value::Null).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "saved is not published");

        // Preview: real data, a plan hash, and no change to the public.
        let (s, _, body) = send(&app, "POST", "/api/v1/status-page/preview", a, json!({})).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        let prev = json_of(&body);
        let hash = prev["planHash"].as_str().unwrap().to_string();
        assert_eq!(prev["public"]["components"][0]["status"], "operational");
        // Billing has no recorded machine: unknown, never operational.
        assert_eq!(prev["public"]["components"][1]["status"], "unknown");
        assert_eq!(prev["public"]["overall"], "unknown");
        assert!(prev["warnings"].to_string().contains("web-7f3a"));
        let (s, _, _) = send(&app, "GET", PUBLIC_JSON, None, Value::Null).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "a preview is not a publication");

        // Publishing needs the right title and the plan hash of what was saved.
        let publish = |hash: &str, confirm: &str| json!({"planHash": hash, "confirm": confirm});
        let title = "Acme <b>status</b>";
        let (s, _, b) = send(&app, "POST", "/api/v1/status-page/publish", a, publish(&hash, "Acme")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        let (s, _, b) = send(&app, "POST", "/api/v1/status-page/publish", a, publish("0000", title)).await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        let (s, _, _) = send(&app, "GET", PUBLIC_JSON, None, Value::Null).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "refused publishes publish nothing");
        let (s, _, b) = send(&app, "POST", "/api/v1/status-page/publish", a, publish(&hash, title)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(json_of(&b)["page"]["enabled"], true);
        let (s, _, b) = send(&app, "POST", "/api/v1/status-page/publish", a, publish(&hash, title)).await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");

        // The public JSON: only the published fields, and nothing internal.
        let (s, h, body) = send(&app, "GET", PUBLIC_JSON, None, Value::Null).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert_eq!(h[header::CONTENT_TYPE], "application/json");
        assert_eq!(h["x-content-type-options"], "nosniff");
        let v = json_of(&body);
        assert_eq!(sorted_keys(&v), ["components", "description", "generatedAt", "incidents", "overall", "title"]);
        assert_eq!(sorted_keys(&v["components"][0]), ["lastUpdate", "name", "status"]);
        // Billing opted in to showing its source: kind and name, never the namespace.
        assert_eq!(sorted_keys(&v["components"][1]), ["lastUpdate", "name", "source", "status"]);
        assert_eq!(v["components"][1]["source"], "machine billing-1");
        assert_eq!(sorted_keys(&v["incidents"][0]), ["components", "status", "text", "title", "updatedAt"]);
        for secret in ["prod-internal", "node-secret-1", "flow-admin", "api-key", "createdBy", "revision", "planHash", "reason"] {
            assert!(!body.contains(secret), "{secret} leaked: {body}");
        }
        assert_eq!(v["components"][0]["status"], "operational");

        // The public HTML: escaped, script-free, with its own locked-down CSP.
        let (s, h, html) = send(&app, "GET", PUBLIC_HTML, None, Value::Null).await;
        assert_eq!(s, StatusCode::OK);
        assert!(h[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
        assert_eq!(h[header::CONTENT_SECURITY_POLICY], veyron::sla::status_page::HTML_CSP);
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        assert!(!html.contains("<b>"), "{html}");
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{html}");
        assert!(html.contains("Acme &lt;b&gt;status&lt;/b&gt;"), "{html}");
        for secret in ["prod-internal", "node-secret-1", "flow-admin"] {
            assert!(!html.contains(secret), "{secret} leaked");
        }

        // A manual status shows at once, with who/when kept privately.
        let (s, _, b) = send(
            &app,
            "PUT",
            "/api/v1/status-page/components/website/override",
            a,
            json!({"status": "major_outage", "reason": "private reason text", "expiresInMinutes": 30}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let ov = &json_of(&b)["page"]["components"][0]["override"];
        assert_eq!(ov["status"], "major_outage");
        assert!(!ov["by"].as_str().unwrap().is_empty(), "who is recorded");
        assert!(!ov["at"].as_str().unwrap().is_empty(), "when is recorded");
        let (_, _, body) = send(&app, "GET", PUBLIC_JSON, None, Value::Null).await;
        assert_eq!(json_of(&body)["components"][0]["status"], "major_outage");
        assert!(!body.contains("private reason text"));
        // A client cannot forge an override through the page edit.
        let mut forged = draft.clone();
        forged["components"][1]["override"] = json!({"status": "operational", "reason": "x", "by": "mallory", "at": "2020-01-01T00:00:00Z"});
        let (s, _, b) = send(&app, "PUT", "/api/v1/status-page", a, forged).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(json_of(&b)["page"]["components"][1]["override"].is_null());
        assert_eq!(json_of(&b)["page"]["enabled"], true, "an edit does not unpublish");
        // Bad override input is refused.
        let (s, _, _) = send(&app, "PUT", "/api/v1/status-page/components/website/override", a, json!({"status": "great", "reason": "x"})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _, _) = send(&app, "PUT", "/api/v1/status-page/components/website/override", a, json!({"status": "maintenance", "reason": " "})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _, _) = send(&app, "DELETE", "/api/v1/status-page/components/website/override", a, Value::Null).await;
        assert_eq!(s, StatusCode::OK);
        let (_, _, body) = send(&app, "GET", PUBLIC_JSON, None, Value::Null).await;
        assert_eq!(json_of(&body)["components"][0]["status"], "operational");

        // The page edits go out after the change, not before: bad input never reaches the public.
        let mut bad = draft.clone();
        bad["title"] = json!("\u{0}");
        let (s, _, _) = send(&app, "PUT", "/api/v1/status-page", a, bad).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        // SLA: readable with a key, refused without one.
        let (s, _, b) = send(&app, "GET", "/api/v1/sla/report", a, Value::Null).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let report = json_of(&b);
        assert!(report["recorder"]["summary"].as_str().unwrap().contains("frame"));
        assert_eq!(report["machines"][0]["windows"]["24h"]["status"], "low_coverage");
        let (s, _, _) = send(&app, "GET", "/api/v1/sla/report", None, Value::Null).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _, b) = send(&app, "PUT", "/api/v1/sla/targets", a, json!({"default": 100.0})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        let (s, _, b) = send(&app, "PUT", "/api/v1/sla/targets", a, json!({"default": 99.5, "groups": {"web": 99.95}})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let (_, _, b) = send(&app, "GET", "/api/v1/sla/targets", a, Value::Null).await;
        assert_eq!(json_of(&b)["targets"]["groups"]["web"], 99.95);

        // Unpublishing takes effect at once.
        let (s, _, _) = send(&app, "POST", "/api/v1/status-page/unpublish", a, json!({})).await;
        assert_eq!(s, StatusCode::OK);
        for p in [PUBLIC_JSON, PUBLIC_HTML] {
            let (s, _, _) = send(&app, "GET", p, None, Value::Null).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{p}");
        }

        // Publish again so the throttle is exercised against a live page: 120 a minute over everyone.
        let (_, _, b) = send(&app, "POST", "/api/v1/status-page/preview", a, json!({})).await;
        let hash = json_of(&b)["planHash"].as_str().unwrap().to_string();
        let (s, _, b) = send(&app, "POST", "/api/v1/status-page/publish", a, publish(&hash, title)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let mut limited = None;
        for _ in 0..140 {
            let (s, h, _) = send(&app, "GET", PUBLIC_JSON, None, Value::Null).await;
            if s == StatusCode::TOO_MANY_REQUESTS {
                limited = Some(h);
                break;
            }
            assert_eq!(s, StatusCode::OK);
        }
        let h = limited.expect("the public endpoint is rate limited");
        assert!(h.contains_key(header::RETRY_AFTER));
        // Rate limited callers learn nothing else.
        let (s, _, body) = send(&app, "GET", PUBLIC_HTML, None, Value::Null).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
        assert!(!body.contains("Acme"));
    });
    let _ = std::fs::remove_dir_all(dir);
}
