// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A power cycle must finish although the request that asked for it does not.

use super::http_server::web::{WebState, build_router};
use super::power_test_support::fake;
use axum::body::Body;
use axum::http::{Method, Request};
use std::time::Duration;
use tower::ServiceExt;

fn app(client: crate::kube::KubeClient) -> axum::Router {
    let mut st = WebState::for_router_test();
    st.api_key = Some("k-primary".into());
    st.kube_client = client;
    build_router(std::sync::Arc::new(tokio::sync::RwLock::new(st)))
}

fn post(uri: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("x-api-key", "k-primary")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
}

/// Seen on a live host: the guest took 38 s to stop, the 30 s request timeout dropped the
/// handler and the machine stayed Halted.
#[tokio::test(start_paused = true)]
async fn a_restart_slower_than_the_request_timeout_still_powers_on() {
    let (client, state) = fake("slow-stop", Duration::from_secs(38));
    let resp = app(client)
        .oneshot(post("/api/v1/vms/default/slow-stop/restart", ""))
        .await
        .expect("response");
    let status = resp.status().as_u16();
    tokio::time::sleep(Duration::from_secs(60)).await;
    let f = state.lock().unwrap();
    assert_eq!(
        f.power(),
        "Running",
        "answered {status}; {:?}",
        f.power_writes
    );
    assert_eq!(status, 202, "the reply says it is still restarting");
}

#[tokio::test(start_paused = true)]
async fn a_restart_survives_a_client_that_disconnects() {
    let (client, state) = fake("hung-up", Duration::from_secs(8));
    let request = app(client).oneshot(post("/api/v1/vms/default/hung-up/restart", ""));
    assert!(
        tokio::time::timeout(Duration::from_secs(2), request)
            .await
            .is_err(),
        "the client gave up first"
    );
    tokio::time::sleep(Duration::from_secs(30)).await;
    let f = state.lock().unwrap();
    assert_eq!(f.power(), "Running", "{:?}", f.power_writes);
}

#[tokio::test(start_paused = true)]
async fn a_cold_resize_slower_than_the_request_timeout_still_powers_on() {
    let (client, state) = fake("slow-resize", Duration::from_secs(38));
    app(client)
        .oneshot(post(
            "/api/v1/vms/default/slow-resize/resize",
            r#"{"cpus":4,"mode":"cold"}"#,
        ))
        .await
        .expect("response");
    tokio::time::sleep(Duration::from_secs(60)).await;
    let f = state.lock().unwrap();
    assert_eq!(f.power(), "Running", "{:?}", f.power_writes);
    assert_eq!(f.machine["spec"]["resources"]["cpu"], "4");
}

#[tokio::test(start_paused = true)]
async fn a_bulk_restart_slower_than_the_request_timeout_still_powers_on() {
    let (client, state) = fake("bulk-slow", Duration::from_secs(38));
    app(client)
        .oneshot(post(
            "/api/v1/vms/bulk",
            r#"{"action":"restart","namespace":"default","names":["bulk-slow"]}"#,
        ))
        .await
        .expect("response");
    tokio::time::sleep(Duration::from_secs(60)).await;
    let f = state.lock().unwrap();
    assert_eq!(f.power(), "Running", "{:?}", f.power_writes);
}

use super::power::{self, Work};
use crate::api::vm_backend::VmBackend;

#[tokio::test(start_paused = true)]
async fn a_later_stop_wins_over_a_restart() {
    let (client, state) = fake("stop-wins", Duration::from_secs(20));
    let running = power::begin(&client, "default", "stop-wins", Work::Restart)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    VmBackend::for_client(&client)
        .stop("default", "stop-wins")
        .await
        .unwrap();
    let why = running.wait().await.unwrap_err();
    assert!(why.contains("later request took over"), "{why}");
    tokio::time::sleep(Duration::from_secs(60)).await;
    let f = state.lock().unwrap();
    assert_eq!(f.power(), "Halted");
    assert_eq!(f.power_writes, ["Halted", "Halted"], "never powered on");
    assert!(f.machine["metadata"]["annotations"][power::ANNOTATION].is_null());
}

#[tokio::test(start_paused = true)]
async fn a_second_restart_joins_and_a_start_waits_for_the_first() {
    let (client, state) = fake("twice", Duration::from_secs(20));
    let first = power::begin(&client, "default", "twice", Work::Restart)
        .await
        .unwrap();
    let second = power::begin(&client, "default", "twice", Work::Restart)
        .await
        .unwrap();
    assert!(second.joined && !first.joined);
    // Powering on while the stop is in flight would strand the machine.
    assert!(!power::start(&client, "default", "twice").await.unwrap());
    let resize = Work::Resize {
        cpu: "4".into(),
        memory: "4Gi".into(),
        hold: None,
    };
    let refused = power::begin(&client, "default", "twice", resize).await;
    assert!(refused.err().unwrap().to_string().ends_with("(conflict)"));
    assert_eq!(first.wait().await, Ok(()));
    assert_eq!(second.wait().await, Ok(()));
    assert_eq!(state.lock().unwrap().power_writes, ["Halted", "Running"]);
}

#[tokio::test(start_paused = true)]
async fn a_machine_that_never_stops_is_reported_off_with_the_reason() {
    power::set_audit_namespace("veyron-system");
    let (client, state) = fake("never-stops", Duration::from_secs(100_000));
    let why = VmBackend::for_client(&client)
        .restart("default", "never-stops")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        why.contains("did not report stopped within 300 seconds"),
        "{why}"
    );
    {
        let f = state.lock().unwrap();
        assert_eq!(f.power(), "Halted");
        assert!(
            f.configmaps
                .iter()
                .any(|c| c.contains("did not report stopped")),
            "the audit log carries the reason: {:?}",
            f.configmaps
        );
    }
    let shown = crate::api::vm_backend::VmBackend::for_client(&client)
        .list("default")
        .await
        .unwrap()
        .remove(0)
        .power_operation
        .expect("the list says so");
    assert_eq!(
        (shown.operation.as_str(), shown.phase.as_str()),
        ("restart", "failed")
    );
    assert!(shown.reason.unwrap().contains("did not report stopped"));
    // Start is the way out and clears the record.
    assert!(
        power::start(&client, "default", "never-stops")
            .await
            .unwrap()
    );
    let f = state.lock().unwrap();
    assert_eq!(f.power(), "Running");
    assert!(f.machine["metadata"]["annotations"][power::ANNOTATION].is_null());
}

/// What a `veyron-api` that died mid-restart leaves behind.
fn interrupted(state: &std::sync::Mutex<super::power_test_support::Fake>, age_secs: i64) {
    let since = chrono::Utc::now() - chrono::Duration::seconds(age_secs);
    let mut f = state.lock().unwrap();
    f.machine["spec"]["powerState"] = "Halted".into();
    f.machine["metadata"]["annotations"] = serde_json::json!({
        power::ANNOTATION: serde_json::json!({
            "id": "dead", "op": "restart", "phase": "stopping", "off": "Halted",
            "since": since.to_rfc3339(),
        })
        .to_string()
    });
}

#[tokio::test(start_paused = true)]
async fn a_new_process_finishes_a_recent_interrupted_restart() {
    let (client, state) = fake("resumed", Duration::ZERO);
    interrupted(&state, 30);
    state.lock().unwrap().stopped_already();
    power::resume_interrupted(&client, Duration::ZERO).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(state.lock().unwrap().power(), "Running");
}

#[tokio::test(start_paused = true)]
async fn an_old_interrupted_restart_is_reported_not_resumed() {
    let (client, state) = fake("stale", Duration::ZERO);
    interrupted(&state, 3600);
    power::resume_interrupted(&client, Duration::ZERO).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    let f = state.lock().unwrap();
    assert_eq!(f.power(), "Halted");
    let record = f.machine["metadata"]["annotations"][power::ANNOTATION]
        .as_str()
        .unwrap();
    assert!(record.contains("\"failed\""), "{record}");
}

#[tokio::test(start_paused = true)]
async fn a_refused_resize_starts_the_machine_again() {
    let (client, state) = fake("refused", Duration::from_secs(3));
    state.lock().unwrap().refuse_resources = Some("denied by policy".into());
    let work = Work::Resize {
        cpu: "64".into(),
        memory: "4Gi".into(),
        hold: None,
    };
    let why = power::begin(&client, "default", "refused", work)
        .await
        .unwrap()
        .wait()
        .await
        .unwrap_err();
    assert!(
        why.contains("denied by policy") && why.contains("started again"),
        "{why}"
    );
    let f = state.lock().unwrap();
    assert_eq!(f.power(), "Running");
    assert_eq!(f.machine["spec"]["resources"]["cpu"], "2");
    let record = f.machine["metadata"]["annotations"][power::ANNOTATION]
        .as_str()
        .unwrap();
    assert!(record.contains("denied by policy"), "{record}");
}

#[tokio::test]
async fn a_failed_request_is_audited_with_its_reason() {
    use axum::response::IntoResponse;
    let failed = (
        axum::http::StatusCode::BAD_GATEWAY,
        axum::Json(serde_json::json!({"error": {"message": "node n1 is unreachable"}})),
    )
        .into_response();
    let (response, reason) = super::http_server::web::failure_reason(failed).await;
    assert_eq!(reason, "node n1 is unreachable");
    let kept = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&kept).contains("unreachable"));
    let subject = crate::soc::collect::AuditSubject {
        reason,
        ..Default::default()
    };
    let event = crate::soc::collect::api_audit_event(
        "ops",
        "POST",
        "/api/v1/vms/default/a/restart",
        "failure",
        None,
    )
    .with_audit_subject(&subject);
    assert!(
        event.message.ends_with("failure: node n1 is unreachable"),
        "{}",
        event.message
    );
    assert_eq!(event.labels["reason"], "node n1 is unreachable");
}

/// Every other handler that writes more than once (a thaw, a timed network change, a node
/// cordon before its reboot) relies on this.
#[tokio::test(start_paused = true)]
async fn the_request_timeout_ends_the_wait_not_the_work() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let app = axum::Router::new()
        .route(
            "/two-writes",
            axum::routing::post(move || async move {
                tokio::time::sleep(Duration::from_secs(60)).await;
                flag.store(true, Ordering::SeqCst);
            }),
        )
        .layer(axum::middleware::from_fn(
            super::http_server::web::finish_mutations,
        ))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            axum::http::StatusCode::REQUEST_TIMEOUT,
            Duration::from_secs(30),
        ));
    let response = app.oneshot(post("/two-writes", "")).await.unwrap();
    assert_eq!(response.status().as_u16(), 408);
    assert!(!done.load(Ordering::SeqCst));
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(done.load(Ordering::SeqCst));
}
