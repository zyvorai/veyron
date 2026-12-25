// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! The blast radius route against a fake API server that refuses some reads: a refused read is
//! reported as such, the route changes nothing and reads no Secrets.
#![cfg(feature = "web")]
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde_json::{Value, json};
use std::{
    future::IntoFuture,
    sync::{Arc, Mutex},
};
use tokio::sync::RwLock;
use tower::ServiceExt;
use veyron::api::http_server::web::{WebState, build_router};

type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn status(code: u16, reason: &str) -> axum::response::Response {
    let body = json!({"apiVersion":"v1","kind":"Status","status":"Failure","reason":reason,"message":reason,"code":code});
    (StatusCode::from_u16(code).unwrap(), Json(body)).into_response()
}

async fn kube(State(seen): State<Seen>, req: Request) -> axum::response::Response {
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    seen.lock().unwrap().push((method, path.clone()));
    if path.ends_with("/deployments/web") {
        return Json(json!({"apiVersion":"apps/v1","kind":"Deployment",
            "metadata":{"name":"web","namespace":"shop","uid":"d1"},
            "spec":{"replicas":1,"selector":{"matchLabels":{"app":"web"}},
                "template":{"metadata":{"labels":{"app":"web"}},"spec":{"containers":[{"name":"c"}]}}}}))
        .into_response();
    }
    // Services may not be listed here.
    if path.ends_with("/services") {
        return status(403, "Forbidden");
    }
    if path.ends_with("/pods/gone") {
        return status(404, "NotFound");
    }
    Json(json!({"apiVersion":"v1","kind":"List","metadata":{},"items":[]})).into_response()
}

#[test]
fn a_refused_read_is_reported_and_nothing_is_changed() {
    let seen: Seen = Arc::default();
    let dir = std::env::temp_dir().join(format!("veyron-blast-{}", std::process::id()));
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
        std::env::set_var("VEYRON_API_KEY", "blast-admin");
        std::env::set_var("VEYRON_API_KEYS", "viewer:blast-viewer:readonly");
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let mock = Router::new().fallback(kube).with_state(seen.clone());
        tokio::spawn(axum::serve(listener, mock).into_future());
        let state = WebState::new("veyron-test".into(), 0).await.unwrap();
        let app = build_router(Arc::new(RwLock::new(state)));
        let get = async |path: &str| -> (StatusCode, Value) {
            let req = Request::builder()
                .uri(path)
                .header(header::AUTHORIZATION, "Bearer blast-viewer")
                .body(Body::empty())
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            let code = res.status();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap();
            (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
        };
        seen.lock().unwrap().clear();
        let (code, body) = get("/api/v1/blast-radius/shop/deployment/web?action=stop").await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(
            body["sections"][0]["could_not_check"],
            json!(["Services: not permitted"]),
            "{body}"
        );
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .all(|(m, p)| m == "GET" && !p.contains("/secrets")),
            "{:?}",
            seen.lock().unwrap()
        );

        let (code, _) = get("/api/v1/blast-radius/shop/pod/gone?action=delete").await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = get("/api/v1/blast-radius/shop/pod/web?action=stop").await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, _) = get("/api/v1/blast-radius/shop/deployment/web?action=scale").await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        let (code, _) = get("/api/v1/blast-radius/shop/pod/a%2Fb?action=delete").await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    });
}

#[test]
fn keys_limited_to_namespaces_or_route_groups_cannot_call_it() {
    let path = "/api/v1/blast-radius/shop/pod/web";
    assert!(!veyron::api::key_store::scopes_allow_path(
        &["shop".to_string()],
        path
    ));
    assert!(!veyron::api::route_groups::groups_allow(
        &["vms:read".to_string()],
        &axum::http::Method::GET,
        path
    ));
}
