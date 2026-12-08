// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! A checkpoint slower than the HTTP request timeout, through the real router. One local mock
//! answers as both the Kubernetes API (keeping ConfigMaps) and the kairon-node relay.
#![cfg(feature = "web")]
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::IntoFuture, sync::Arc, time::Duration};
use tokio::sync::{Mutex, RwLock};
use tower::ServiceExt;
use veyron::api::http_server::web::{WebState, build_router};

#[derive(Default)]
struct Cluster {
    configmaps: BTreeMap<String, Value>,
    saves: usize,
}

type Shared = Arc<Mutex<Cluster>>;

fn list(items: Vec<Value>) -> Response {
    Json(json!({"apiVersion": "v1", "kind": "List", "metadata": {}, "items": items}))
        .into_response()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"apiVersion":"v1","kind":"Status","status":"Failure","reason":"NotFound","message":"not found","code":404})),
    )
        .into_response()
}

async fn body_json(req: Request) -> Value {
    let bytes = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn mock(State(state): State<Shared>, req: Request) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let last = path.rsplit('/').next().unwrap_or_default().to_string();
    if let Some(call) = path.strip_prefix("/relay/") {
        if call.starts_with("vm-snapshot/") {
            state.lock().await.saves += 1;
            // Longer than the whole request timeout.
            tokio::time::sleep(Duration::from_secs(6)).await;
            return Json(json!({"ok": true})).into_response();
        }
        return Json(json!([])).into_response();
    }
    if path.contains("/configmaps") {
        if method == Method::POST {
            let made = body_json(req).await;
            let name = made["metadata"]["name"].as_str().unwrap().to_string();
            state.lock().await.configmaps.insert(name, made.clone());
            return Json(made).into_response();
        }
        if method == Method::PATCH {
            let patch = body_json(req).await;
            let mut cluster = state.lock().await;
            let Some(cm) = cluster.configmaps.get_mut(&last) else {
                return not_found();
            };
            for (k, v) in patch["data"].as_object().unwrap() {
                if v.is_null() {
                    cm["data"].as_object_mut().unwrap().remove(k);
                } else {
                    cm["data"][k] = v.clone();
                }
            }
            return Json(cm.clone()).into_response();
        }
        let cluster = state.lock().await;
        if last == "configmaps" {
            let checkpoints = cluster
                .configmaps
                .values()
                .filter(|c| c["metadata"]["labels"]["veyron.io/type"] == "kairon-vm-checkpoint");
            return list(checkpoints.cloned().collect());
        }
        return match cluster.configmaps.get(&last) {
            Some(cm) => Json(cm.clone()).into_response(),
            None => not_found(),
        };
    }
    if path.ends_with("/machines") || path.ends_with("/machines/web") {
        let machine = json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "ns", "uid": "u1"},
            "spec": {"image": {}},
            "status": {"phase": "Running", "nodeName": "n1", "runtimeID": "rt-web"},
        });
        return if last == "web" {
            Json(machine).into_response()
        } else {
            list(vec![machine])
        };
    }
    not_found()
}

async fn call(app: &Router, key: &str, method: &str, path: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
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

async fn listed(app: &Router, key: &str) -> Vec<(String, bool)> {
    let (status, body) = call(app, key, "GET", "/api/v1/snapshots/ns/web").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["status"].as_str().unwrap().to_string(),
                r["ready"].as_bool().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_slow_checkpoint_is_still_saving_not_failed_and_not_started_twice() {
    let cluster: Shared = Arc::default();
    let dir = std::env::temp_dir().join(format!("veyron-ckpt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let config = dir.join("kubeconfig");
    std::fs::write(
        &config,
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: t\nclusters:\n- name: t\n  cluster:\n    server: {base}\ncontexts:\n- name: t\n  context:\n    cluster: t\n    user: t\nusers:\n- name: t\n  user: {{}}\n"
        ),
    )
    .unwrap();
    let key = format!("test-admin-key-{}", std::process::id());
    // SAFETY: this is the only test in this binary and no other thread exists yet.
    unsafe {
        std::env::set_var("KUBECONFIG", &config);
        std::env::set_var("VEYRON_API_KEY", &key);
        std::env::set_var("KAIRON_NODE_CONSOLE_TOKEN", "test-relay-token");
        std::env::set_var("VEYRON_KAIRON_NODE_URL", format!("{base}/relay"));
        std::env::set_var("VEYRON_HTTP_REQUEST_TIMEOUT_SECS", "4");
    }

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let server = Router::new().fallback(mock).with_state(cluster.clone());
        tokio::spawn(axum::serve(listener, server).into_future());
        let state = WebState::new("veyron-test".into(), 0).await.unwrap();
        let app = build_router(Arc::new(RwLock::new(state)));
        let create = "/api/v1/snapshots/ns/web/create";

        let (status, body) = call(&app, &key, "POST", create).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["status"], "Saving", "{body}");
        let message = body["data"]["message"].as_str().unwrap();
        assert!(message.contains("still saving"), "{message}");
        assert_eq!(listed(&app, &key).await, [("Saving".to_string(), false)]);

        let (status, body) = call(&app, &key, "POST", create).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(cluster.lock().await.saves, 1);

        // The save finishes after the request that started it is long gone.
        tokio::time::sleep(Duration::from_secs(6)).await;
        let state = cluster.lock().await;
        let data = &state
            .configmaps
            .values()
            .find(|c| c["data"]["machine"] == "web")
            .unwrap()["data"];
        assert!(data.get("state").is_none(), "{data}");
    });
    let _ = std::fs::remove_dir_all(dir);
}
