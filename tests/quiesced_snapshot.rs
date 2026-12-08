// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! The quiesced-snapshot route through the real router. One local mock answers as both the
//! Kubernetes API and the kairon-node relay.
#![cfg(feature = "web")]
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{future::IntoFuture, sync::Arc};
use tokio::sync::{Mutex, RwLock};
use tower::ServiceExt;
use veyron::api::http_server::web::{WebState, build_router};

/// Every MachineSnapshot created and every relay path called.
#[derive(Default)]
struct Seen {
    created: Vec<String>,
    relay: Vec<String>,
    required: Vec<bool>,
    old_crd: bool,
}

type Log = Arc<Mutex<Seen>>;

fn machine(name: &str) -> Value {
    let volumes = if name == "image" {
        json!([])
    } else {
        json!([{"name": "root", "claimName": "root-pvc"}])
    };
    json!({
        "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
        "metadata": {"name": name, "namespace": "ns"},
        "spec": {"image": {}, "volumes": volumes, "guestAgent": {"enabled": name != "noagent"}},
        "status": {"phase": "Running", "nodeName": "n1", "runtimeID": format!("rt-{name}")},
    })
}

fn list(items: Value) -> Response {
    Json(json!({"apiVersion": "v1", "kind": "List", "metadata": {}, "items": items}))
        .into_response()
}

async fn mock(State(log): State<Log>, req: Request) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    if let Some(call) = path.strip_prefix("/relay/") {
        log.lock().await.relay.push(call.to_string());
        return match call {
            "qga-fsfreeze-status/rt-ok" => Json(json!({"status": "thawed"})).into_response(),
            _ => (StatusCode::BAD_GATEWAY, "agent not responding").into_response(),
        };
    }
    if method == Method::POST && path.ends_with("/machinesnapshots") {
        let bytes = axum::body::to_bytes(req.into_body(), 1 << 20)
            .await
            .unwrap();
        let mut made: Value = serde_json::from_slice(&bytes).unwrap();
        let name = made["spec"]["machineName"].as_str().unwrap().to_string();
        let mut seen = log.lock().await;
        seen.created.push(name);
        seen.required
            .push(made["spec"]["requireQuiesce"] == json!(true));
        if seen.old_crd {
            // An API server prunes fields its CRD does not know.
            made["spec"]
                .as_object_mut()
                .unwrap()
                .remove("requireQuiesce");
        }
        return Json(made).into_response();
    }
    if let Some((_, name)) = path.split_once("/machines/") {
        return Json(machine(name)).into_response();
    }
    if path.contains("/customresourcedefinitions/") {
        return Json(json!({
            "apiVersion": "apiextensions.k8s.io/v1", "kind": "CustomResourceDefinition",
            "metadata": {"name": "x"},
            "spec": {"group": "g", "scope": "Cluster", "names": {"kind": "K", "plural": "k"}, "versions": []},
        }))
        .into_response();
    }
    if path.ends_with("/storageclasses") {
        return list(json!([{"metadata": {"name": "lh"}, "provisioner": "driver.longhorn.io"}]));
    }
    if path.ends_with("/volumesnapshotclasses") {
        return list(json!([{
            "apiVersion": "snapshot.storage.k8s.io/v1", "kind": "VolumeSnapshotClass",
            "metadata": {"name": "lh"}, "driver": "driver.longhorn.io",
        }]));
    }
    if path.ends_with("/deployments") {
        return list(json!([{"metadata": {"name": "snapshot-controller"}}]));
    }
    if path.ends_with("/persistentvolumeclaims") {
        return list(json!([{
            "metadata": {"name": "root-pvc", "namespace": "ns"},
            "spec": {"storageClassName": "lh"},
        }]));
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({"apiVersion":"v1","kind":"Status","status":"Failure","reason":"NotFound","message":"not found","code":404})),
    )
        .into_response()
}

async fn post(app: &Router, key: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .header(header::CONTENT_TYPE, "application/json")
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
fn quiesced_snapshot_refuses_or_requests_and_never_freezes_the_host() {
    let log: Log = Arc::default();
    let dir = std::env::temp_dir().join(format!("veyron-quiesce-{}", std::process::id()));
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
    }

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let server = Router::new().fallback(mock).with_state(log.clone());
        tokio::spawn(axum::serve(listener, server).into_future());
        let state = WebState::new("veyron-test".into(), 0).await.unwrap();
        let app = build_router(Arc::new(RwLock::new(state)));

        for (vm, why) in [
            ("noagent", "no guest agent"),
            ("deadagent", "not answering"),
            ("image", "does not freeze guest filesystems"),
        ] {
            let path = format!("/api/v1/vms/ns/{vm}/quiesced-snapshot");
            let (status, body) = post(&app, &key, &path, json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{vm}: {body}");
            let error = body["error"].as_str().unwrap_or_default();
            assert!(error.contains(why), "{vm}: {body}");
        }
        // The two create routes refuse the same way when consistency is required.
        for (path, body) in [
            (
                "/api/v1/snapshots",
                json!({"namespace": "ns", "vm_name": "noagent", "app_consistent": true}),
            ),
            (
                "/api/v1/snapshots/ns/noagent/create",
                json!({"app_consistent": true}),
            ),
        ] {
            let (status, reply) = post(&app, &key, path, body).await;
            assert_eq!(status, StatusCode::CONFLICT, "{path}: {reply}");
        }
        assert!(
            log.lock().await.created.is_empty(),
            "a refusal created a snapshot"
        );

        let (status, body) =
            post(&app, &key, "/api/v1/vms/ns/ok/quiesced-snapshot", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["consistency"], "pending", "{body}");
        assert_eq!(body["snapshot"]["kind"], "disk", "{body}");

        assert_eq!(body["require_quiesce"], true, "{body}");

        log.lock().await.old_crd = true;
        let (status, body) =
            post(&app, &key, "/api/v1/vms/ns/ok/quiesced-snapshot", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["require_quiesce"], false, "{body}");
        let note = body["note"].as_str().unwrap();
        assert!(note.contains("may be crash-consistent"), "{note}");

        let seen = log.lock().await;
        assert_eq!(seen.created, ["ok", "ok"]);
        assert_eq!(seen.required, [true, true]);
        assert!(
            seen.relay
                .iter()
                .all(|c| c.starts_with("qga-fsfreeze-status/")),
            "only the read-only agent probe may reach the relay: {:?}",
            seen.relay
        );
    });
    let _ = std::fs::remove_dir_all(dir);
}
