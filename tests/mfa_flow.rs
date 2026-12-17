// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! Second-factor sign-in through the real router and real handlers. The Kubernetes API is a
//! local mock that keeps only Secrets. TOTP is exercised with real codes; WebAuthn is in tests/webauthn_flow.rs.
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
use veyron::api::mfa_core::{decode_secret, totp_code};

type Secrets = Arc<Mutex<BTreeMap<String, Value>>>;

async fn kube(State(secrets): State<Secrets>, req: Request) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    if path.contains("/secrets") || path.contains("/configmaps") {
        if matches!(method, Method::POST | Method::PUT | Method::PATCH) {
            let body = axum::body::to_bytes(req.into_body(), 1 << 20)
                .await
                .unwrap();
            let mut secret: Value = serde_json::from_slice(&body).unwrap();
            if let Some(plain) = secret["stringData"].as_object().cloned() {
                use base64::Engine;
                for (k, v) in plain {
                    let enc = base64::engine::general_purpose::STANDARD.encode(v.as_str().unwrap());
                    secret["data"][k] = json!(enc);
                }
                secret.as_object_mut().unwrap().remove("stringData");
            }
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

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[test]
fn totp_enrolment_sign_in_recovery_lockout_policy_and_reset() {
    let secrets: Secrets = Arc::default();
    let dir = std::env::temp_dir().join(format!("veyron-mfa-flow-{}", std::process::id()));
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
    let admin_key = format!("mfa-test-admin-key-{}", std::process::id());
    // SAFETY: this is the only test in this binary and no other thread exists yet.
    unsafe {
        std::env::set_var("KUBECONFIG", &config);
        std::env::set_var("VEYRON_API_KEY", &admin_key);
        std::env::set_var(
            "VEYRON_JWT_SECRET",
            "mfa-flow-test-signing-secret-0123456789",
        );
        std::env::set_var("VEYRON_JWT_ISSUER", "mfa-flow-test");
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let mock = Router::new().fallback(kube).with_state(secrets.clone());
        tokio::spawn(axum::serve(listener, mock).into_future());
        let state = WebState::new("veyron-test".into(), 0).await.unwrap();
        let app = build_router(Arc::new(RwLock::new(state)));
        call(&app, "GET", "/api/v1/setup/status", "", Value::Null).await;

        for (u, role) in [("ann", "write"), ("lee", "readonly"), ("bob", "write")] {
            let (s, b) = call(
                &app,
                "POST",
                "/api/v1/auth/users",
                &admin_key,
                json!({"username": u, "password": format!("{u}-local-password"), "role": role}),
            )
            .await;
            assert!(s.is_success(), "{u}: {s} {b}");
        }
        let login = |u: &'static str| {
            let app = app.clone();
            async move {
                call(
                    &app,
                    "POST",
                    "/api/v1/auth/login",
                    "",
                    json!({"username": u, "password": format!("{u}-local-password")}),
                )
                .await
            }
        };

        // Default policy is off: sign-in works with a password alone.
        let (_, p) = call(
            &app,
            "GET",
            "/api/v1/auth/mfa/admin/policy",
            &admin_key,
            Value::Null,
        )
        .await;
        assert_eq!(p["policy"]["require_roles"], json!([]), "{p}");
        let (s, b) = login("ann").await;
        assert_eq!(s, StatusCode::OK);
        let ann = b["token"].as_str().unwrap().to_string();

        // Enrol: seed once, nothing active until a good code, 10 recovery codes once.
        let (s, b) = call(&app, "GET", "/api/v1/auth/mfa/status", &ann, Value::Null).await;
        assert_eq!((s, &b["enabled"]), (StatusCode::OK, &json!(false)), "{b}");
        let (s, b) = call(&app, "POST", "/api/v1/auth/mfa/totp/begin", &ann, json!({})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let secret = b["secret"].as_str().unwrap().to_string();
        assert!(
            b["otpauth_uri"]
                .as_str()
                .unwrap()
                .starts_with("otpauth://totp/Veyron:ann?secret=")
        );
        assert!(b["qr_svg"].as_str().unwrap().contains("<svg"));
        let key = decode_secret(&secret).unwrap();
        let (s, _) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/totp/confirm",
            &ann,
            json!({"code": "000000"}),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (_, b) = call(&app, "GET", "/api/v1/auth/mfa/status", &ann, Value::Null).await;
        assert_eq!(b["enabled"], false, "a bad code must not enable MFA");
        let (s, b) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/totp/confirm",
            &ann,
            json!({"code": totp_code(&key, now())}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let recovery: Vec<String> = b["recovery_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap().to_string())
            .collect();
        assert_eq!(recovery.len(), 10);
        let (_, b) = call(&app, "GET", "/api/v1/auth/mfa/status", &ann, Value::Null).await;
        assert_eq!(
            (b["enabled"].clone(), b["recovery_codes_remaining"].clone()),
            (json!(true), json!(10))
        );
        assert_eq!(b["webauthn"]["built"], true);
        assert_eq!(b["webauthn"]["verified_on_hardware"], false);

        // The seed and recovery plaintext are never stored or returned again.
        let stored = {
            use base64::Engine;
            let m = secrets.lock().await;
            let raw = m["veyron-mfa"]["data"]["mfa.json"].as_str().unwrap();
            String::from_utf8(
                base64::engine::general_purpose::STANDARD
                    .decode(raw)
                    .unwrap(),
            )
            .unwrap()
        };
        assert!(!stored.contains(&recovery[0]));
        assert!(!stored.contains(&secret), "the TOTP seed is sealed at rest");
        assert!(stored.contains("enc1:"), "{stored}");

        // Sign-in now needs the second step; no session token before it.
        let (s, b) = login("ann").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b["mfa_required"], true, "{b}");
        assert!(b.get("token").is_none());
        let mfa_token = b["mfa_token"].as_str().unwrap().to_string();
        let verify = |t: String, code: String| {
            let app = app.clone();
            async move {
                call(
                    &app,
                    "POST",
                    "/api/v1/auth/mfa/verify",
                    "",
                    json!({"mfa_token": t, "code": code}),
                )
                .await
            }
        };
        let (s, _) = verify(mfa_token.clone(), "000000".into()).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _) = verify("garbage".into(), "000000".into()).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        // next time step (still inside the +-1 window, newer than the enrolment code)
        let code = totp_code(&key, now() + 30);
        let (s, b) = verify(mfa_token.clone(), code.clone()).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(b["token"].as_str().is_some_and(|t| !t.is_empty()));
        // Replay: the same code is refused.
        let (s, _) = verify(mfa_token, code).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "TOTP replay must be refused");

        // Recovery code: works once.
        let (_, b) = login("ann").await;
        let t = b["mfa_token"].as_str().unwrap().to_string();
        let (s, b) = verify(t.clone(), recovery[0].clone()).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["recovery_codes_remaining"], 9);
        let (s, _) = verify(t, recovery[0].clone()).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "recovery code reuse");

        // Lockout: five wrong codes lock the account; a correct code is then refused too.
        let (_, b) = login("lee").await;
        let lee = b["token"].as_str().unwrap().to_string();
        let (_, b) = call(&app, "POST", "/api/v1/auth/mfa/totp/begin", &lee, json!({})).await;
        let lee_key = decode_secret(b["secret"].as_str().unwrap()).unwrap();
        let (s, _) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/totp/confirm",
            &lee,
            json!({"code": totp_code(&lee_key, now())}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, b) = login("lee").await;
        let t = b["mfa_token"].as_str().unwrap().to_string();
        for _ in 0..5 {
            let (s, _) = verify(t.clone(), "000000".into()).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
        }
        let (s, b) = verify(t.clone(), totp_code(&lee_key, now() + 30)).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
        assert_eq!(b["error"], "MFA_LOCKED");
        let (_, b) = call(
            &app,
            "GET",
            "/api/v1/auth/mfa/admin/users",
            &admin_key,
            Value::Null,
        )
        .await;
        let lee_row = b["users"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["username"] == "lee")
            .unwrap()
            .clone();
        assert_eq!(lee_row["locked"], true);

        // Policy: an admin cannot require MFA for admins without having it; roles are validated.
        let (s, b) = call(
            &app,
            "PUT",
            "/api/v1/auth/mfa/admin/policy",
            &admin_key,
            json!({"require_roles": ["admin"]}),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        let (s, _) = call(
            &app,
            "PUT",
            "/api/v1/auth/mfa/admin/policy",
            &admin_key,
            json!({"require_roles": ["root"]}),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = call(
            &app,
            "PUT",
            "/api/v1/auth/mfa/admin/policy",
            &ann,
            json!({"require_roles": ["write"]}),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "a write user cannot set policy");
        let (s, b) = call(
            &app,
            "PUT",
            "/api/v1/auth/mfa/admin/policy",
            &admin_key,
            json!({"require_roles": ["write"]}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");

        // bob (write, no MFA) is made to enrol at sign-in instead of being locked out.
        let (s, b) = login("bob").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b["mfa_enrol_required"], true, "{b}");
        assert!(b.get("token").is_none());
        let et = b["mfa_token"].as_str().unwrap().to_string();
        let (s, _) = verify(et.clone(), "123456".into()).await;
        assert_eq!(
            s,
            StatusCode::CONFLICT,
            "an enrol challenge cannot be used to verify"
        );
        let (s, b) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/enrol/begin",
            "",
            json!({"mfa_token": et}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let bob_key = decode_secret(b["secret"].as_str().unwrap()).unwrap();
        let (s, _) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/enrol/confirm",
            "",
            json!({"mfa_token": et, "code": "000000"}),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, b) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/enrol/confirm",
            "",
            json!({"mfa_token": et, "code": totp_code(&bob_key, now())}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(
            b["token"].as_str().is_some() && b["recovery_codes"].as_array().unwrap().len() == 10
        );

        // Required by policy: ann cannot switch it off.
        let (s, b) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/disable",
            &ann,
            json!({"code": "000000"}),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");

        // API keys are not affected by MFA, and have no MFA of their own.
        let (s, _) = call(&app, "GET", "/api/v1/auth/users", &admin_key, Value::Null).await;
        assert_eq!(s, StatusCode::OK);
        let (s, b) = call(
            &app,
            "GET",
            "/api/v1/auth/mfa/status",
            &admin_key,
            Value::Null,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");

        // Admin reset: dry run by default, typed confirmation to apply, then a lost device recovers.
        let url = "/api/v1/auth/mfa/admin/users/lee/reset";
        let (s, b) = call(&app, "POST", url, &admin_key, json!({})).await;
        assert_eq!((s, &b["dry_run"]), (StatusCode::OK, &json!(true)), "{b}");
        let (_, b) = call(
            &app,
            "GET",
            "/api/v1/auth/mfa/admin/users",
            &admin_key,
            Value::Null,
        )
        .await;
        assert!(
            b["users"]
                .as_array()
                .unwrap()
                .iter()
                .any(|u| u["username"] == "lee" && u["enabled"] == true)
        );
        let (s, _) = call(
            &app,
            "POST",
            url,
            &admin_key,
            json!({"dry_run": false, "confirm": "nope"}),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = call(
            &app,
            "POST",
            url,
            &ann,
            json!({"dry_run": false, "confirm": "lee"}),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, b) = call(
            &app,
            "POST",
            url,
            &admin_key,
            json!({"dry_run": false, "confirm": "lee"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let (s, b) = login("lee").await;
        assert_eq!(
            (s, b["token"].as_str().is_some()),
            (StatusCode::OK, true),
            "lee is readonly: policy does not cover it, so password only again"
        );

        // WebAuthn is built but off until configured, and labelled as not verified on hardware.
        let (s, b) = call(&app, "GET", "/api/v1/auth/mfa/webauthn", &ann, Value::Null).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            (b["built"].clone(), b["configured"].clone()),
            (json!(true), json!(false))
        );
        assert!(
            b["note"]
                .as_str()
                .unwrap()
                .contains("Not verified on hardware")
        );
        let (s, b) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/webauthn/register/begin",
            &ann,
            json!({"code": "000000"}),
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
        assert_eq!(b["error"], "WEBAUTHN_NOT_CONFIGURED");

        // Fail closed: an unreadable MFA document must not switch second factors off.
        {
            use base64::Engine;
            let mut m = secrets.lock().await;
            m.get_mut("veyron-mfa").unwrap()["data"]["mfa.json"] =
                json!(base64::engine::general_purpose::STANDARD.encode("{corrupt"));
        }
        let (s, b) = login("ann").await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
        assert!(b.get("token").is_none());
    });
    let _ = std::fs::remove_dir_all(dir);
}
