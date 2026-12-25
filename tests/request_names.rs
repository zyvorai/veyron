// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! Names are validated through the real router before anything is sent to the Kubernetes API,
//! and pod delete leaves the platform namespaces alone and writes to the audit log.
#![cfg(feature = "web")]
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde_json::json;
use std::{
    future::IntoFuture,
    sync::{Arc, Mutex},
};
use tokio::sync::RwLock;
use tower::ServiceExt;
use veyron::api::http_server::web::{WebState, build_router};

/// Every request the fake API server got: method, path, body.
type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

async fn kube(State(seen): State<Seen>, req: Request) -> axum::response::Response {
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    // No stored ConfigMaps yet, so the audit log is created by its first write.
    let missing = method == "GET" && path.contains("/configmaps/");
    let body = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    seen.lock()
        .unwrap()
        .push((method, path, String::from_utf8_lossy(&body).into_owned()));
    if missing {
        let status = json!({"apiVersion":"v1","kind":"Status","status":"Failure","reason":"NotFound","message":"not found","code":404});
        return (StatusCode::NOT_FOUND, Json(status)).into_response();
    }
    let pod = json!({"apiVersion":"v1","kind":"Pod","metadata":{"name":"web"}});
    (StatusCode::OK, Json(pod)).into_response()
}

#[test]
fn names_are_validated_and_pod_delete_is_guarded_and_audited() {
    let seen: Seen = Arc::default();
    let dir = std::env::temp_dir().join(format!("veyron-request-names-{}", std::process::id()));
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
    // SAFETY: this is the only test in this binary and no other thread exists yet.
    unsafe {
        std::env::set_var("KUBECONFIG", &config);
        std::env::set_var("VEYRON_API_KEY", "request-names-admin");
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let mock = Router::new().fallback(kube).with_state(seen.clone());
        tokio::spawn(axum::serve(listener, mock).into_future());
        let state = WebState::new("veyron-test".into(), 0).await.unwrap();
        let app = build_router(Arc::new(RwLock::new(state)));
        let send = async |method: &str, path: &str| {
            let req = Request::builder()
                .method(method)
                .uri(path)
                .header(header::AUTHORIZATION, "Bearer request-names-admin")
                .body(Body::empty())
                .unwrap();
            app.clone().oneshot(req).await.unwrap().status()
        };
        // Requests about objects, leaving aside Veyron's own bookkeeping in its namespace.
        let about = |ns: &str| {
            let part = format!("/namespaces/{ns}/pods");
            seen.lock()
                .unwrap()
                .iter()
                .filter(|(_, p, _)| p.contains(&part))
                .count()
        };

        for (method, path) in [
            ("DELETE", "/api/v1/pods/shop/web%3Fx"),
            ("DELETE", "/api/v1/pods/shop/web%23x"),
            ("DELETE", "/api/v1/pods/shop/a%2Fb"),
            ("DELETE", "/api/v1/pods/shop/%2E%2E"),
            ("DELETE", "/api/v1/pods/shop/a%20b"),
            ("DELETE", "/api/v1/pods/shop%2Fx/web"),
            ("POST", "/api/v1/veyron/pods/shop/a%2Fb/restart"),
            ("POST", "/api/v1/pods/shop/a%2Fb/restart"),
            ("POST", "/api/v1/vms/shop/a%2Fb/stop"),
            ("GET", "/api/v1/pods/web/logs?namespace=a%2Fb"),
            ("GET", "/api/v1/pods?namespace=a%3Fb"),
        ] {
            seen.lock().unwrap().clear();
            assert_eq!(
                send(method, path).await,
                StatusCode::BAD_REQUEST,
                "{method} {path}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let sent: Vec<_> = seen
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, p, _)| !p.contains("/namespaces/veyron-test/"))
                .cloned()
                .collect();
            assert!(sent.is_empty(), "{method} {path} reached the API: {sent:?}");
        }

        for ns in ["kube-system", "veyron-system", "kairon-system"] {
            seen.lock().unwrap().clear();
            let status = send("DELETE", &format!("/api/v1/pods/{ns}/web")).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{ns}");
            assert_eq!(about(ns), 0, "{ns}");
        }

        // A dotted name is legitimate.
        seen.lock().unwrap().clear();
        assert_eq!(
            send("DELETE", "/api/v1/pods/shop/web.v2-1").await,
            StatusCode::OK
        );
        assert_eq!(about("shop"), 1);
        let audited = || {
            seen.lock().unwrap().iter().any(|(m, p, b)| {
                m != "GET" && p.contains("/namespaces/veyron-test/") && b.contains("pod.delete")
            })
        };
        assert!(
            audited(),
            "no pod.delete audit entry: {:?}",
            seen.lock().unwrap()
        );
    });
}
