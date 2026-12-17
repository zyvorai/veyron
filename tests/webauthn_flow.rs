// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! WebAuthn passkeys through the real router and handlers, against a SOFTWARE fake authenticator
//! (not a real device: not verified on hardware). The Kubernetes API is a local mock.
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

static CLIENT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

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
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, body.to_string().len())
        .body(Body::from(body.to_string()))
        .unwrap();
    // Each sign-in uses its own client address: the login rate limiter allows 10 per client and user.
    let ip = CLIENT.load(std::sync::atomic::Ordering::Relaxed);
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [10, 0, 0, ip],
            5555,
        ))));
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

// ---------- a software authenticator following the WebAuthn byte layouts ----------
// NOT a real device. It shows that the server agrees with the specification's formats.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ring::digest;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

const RP: &str = "veyron.test";
const ORIGIN: &str = "https://veyron.test";

fn sha(b: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, b).as_ref().to_vec()
}
fn head(major: u8, n: usize) -> Vec<u8> {
    let m = major << 5;
    if n < 24 {
        vec![m | n as u8]
    } else if n < 256 {
        vec![m | 24, n as u8]
    } else {
        vec![m | 25, (n >> 8) as u8, n as u8]
    }
}
fn bstr(b: &[u8]) -> Vec<u8> {
    [head(2, b.len()), b.to_vec()].concat()
}
fn tstr(s: &str) -> Vec<u8> {
    [head(3, s.len()), s.as_bytes().to_vec()].concat()
}
fn int(i: i64) -> Vec<u8> {
    if i >= 0 {
        head(0, i as usize)
    } else {
        head(1, (-1 - i) as usize)
    }
}

struct Authenticator {
    pair: EcdsaKeyPair,
    cred_id: Vec<u8>,
}

impl Authenticator {
    fn new() -> Self {
        Self::with_tag("first")
    }
    fn with_tag(tag: &str) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        Self {
            pair: EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
                .unwrap(),
            cred_id: sha(format!("cred-{tag}-{}", std::process::id()).as_bytes())[..20].to_vec(),
        }
    }
    fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"type": kind, "challenge": challenge, "origin": origin}))
            .unwrap()
    }
    fn auth_data(&self, rp: &str, flags: u8, counter: u32, attested: bool) -> Vec<u8> {
        let mut d = sha(rp.as_bytes());
        d.push(flags);
        d.extend(counter.to_be_bytes());
        if attested {
            let p = self.pair.public_key().as_ref();
            d.extend([0u8; 16]);
            d.extend((self.cred_id.len() as u16).to_be_bytes());
            d.extend(&self.cred_id);
            d.extend(head(5, 5));
            for part in [
                int(1),
                int(2),
                int(3),
                int(-7),
                int(-1),
                int(1),
                int(-2),
                bstr(&p[1..33]),
                int(-3),
                bstr(&p[33..65]),
            ] {
                d.extend(part);
            }
        }
        d
    }
    fn attestation(&self, rp: &str) -> Vec<u8> {
        [
            head(5, 3),
            tstr("fmt"),
            tstr("none"),
            tstr("attStmt"),
            head(5, 0),
            tstr("authData"),
            bstr(&self.auth_data(rp, 0x41, 0, true)),
        ]
        .concat()
    }
    /// `fmt: "packed"` self attestation: a signature by the credential key itself.
    fn attestation_packed_self(&self, rp: &str, cd: &[u8]) -> Vec<u8> {
        let ad = self.auth_data(rp, 0x41, 0, true);
        let sig = self
            .pair
            .sign(&SystemRandom::new(), &[ad.clone(), sha(cd)].concat())
            .unwrap();
        [
            head(5, 3),
            tstr("fmt"),
            tstr("packed"),
            tstr("attStmt"),
            head(5, 2),
            tstr("alg"),
            int(-7),
            tstr("sig"),
            bstr(sig.as_ref()),
            tstr("authData"),
            bstr(&ad),
        ]
        .concat()
    }
    fn sign(&self, rp: &str, flags: u8, cd: &[u8], counter: u32) -> (Vec<u8>, Vec<u8>) {
        let ad = self.auth_data(rp, flags, counter, false);
        let msg = [ad.clone(), sha(cd)].concat();
        let sig = self.pair.sign(&SystemRandom::new(), &msg).unwrap();
        (ad, sig.as_ref().to_vec())
    }
}

#[test]
fn passkey_registration_sign_in_replay_clone_lockout_and_removal() {
    let secrets: Secrets = Arc::default();
    let dir = std::env::temp_dir().join(format!("veyron-wa-flow-{}", std::process::id()));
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
    let admin_key = format!("wa-test-admin-key-{}", std::process::id());
    // SAFETY: this is the only test in this binary and no other thread exists yet.
    unsafe {
        std::env::set_var("KUBECONFIG", &config);
        std::env::set_var("VEYRON_API_KEY", &admin_key);
        std::env::set_var(
            "VEYRON_JWT_SECRET",
            "wa-flow-test-signing-secret-0123456789",
        );
        std::env::set_var("VEYRON_JWT_ISSUER", "wa-flow-test");
        std::env::set_var("VEYRON_WEBAUTHN_RP_ID", RP);
        std::env::set_var("VEYRON_WEBAUTHN_ORIGINS", ORIGIN);
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let mock = Router::new().fallback(kube).with_state(secrets.clone());
        tokio::spawn(axum::serve(listener, mock).into_future());
        let state = WebState::new("veyron-test".into(), 0).await.unwrap();
        let app = build_router(Arc::new(RwLock::new(state)));
        call(&app, "GET", "/api/v1/setup/status", "", Value::Null).await;
        let (s, b) = call(
            &app,
            "POST",
            "/api/v1/auth/users",
            &admin_key,
            json!({"username": "ann", "password": "ann-local-password", "role": "write"}),
        )
        .await;
        assert!(s.is_success(), "{s} {b}");
        let login = || {
            let app = app.clone();
            async move {
                call(
                    &app,
                    "POST",
                    "/api/v1/auth/login",
                    "",
                    json!({"username": "ann", "password": "ann-local-password"}),
                )
                .await
            }
        };
        let (_, b) = login().await;
        let ann = b["token"].as_str().unwrap().to_string();

        // A passkey is added next to TOTP, never instead of it.
        let (s, b) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/webauthn/register/begin",
            &ann,
            json!({"code": "123456"}),
        )
        .await;
        assert_eq!((s, b["error"].clone()), (StatusCode::CONFLICT, json!("MFA_TOTP_REQUIRED")));

        let (_, b) = call(&app, "POST", "/api/v1/auth/mfa/totp/begin", &ann, json!({})).await;
        let key = decode_secret(b["secret"].as_str().unwrap()).unwrap();
        let t0 = now();
        let (s, b) = call(
            &app,
            "POST",
            "/api/v1/auth/mfa/totp/confirm",
            &ann,
            json!({"code": totp_code(&key, t0)}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let recovery: Vec<String> = b["recovery_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap().to_string())
            .collect();

        // Registration needs a current second-factor code (step-up); a bad one is refused.
        let begin = "/api/v1/auth/mfa/webauthn/register/begin";
        let (s, _) = call(&app, "POST", begin, &ann, json!({"code": "000000"})).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        // The confirm code was step N; the next step's code is accepted once (clock skew window).
        let (s, b) = call(
            &app,
            "POST",
            begin,
            &ann,
            json!({"code": totp_code(&key, t0 + 30)}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["public_key"]["rp"]["id"], RP);
        assert_eq!(b["public_key"]["attestation"], "none");
        let (chal_id, challenge) = (
            b["challenge_id"].as_str().unwrap().to_string(),
            b["public_key"]["challenge"].as_str().unwrap().to_string(),
        );
        let dev = Authenticator::new();
        let finish = "/api/v1/auth/mfa/webauthn/register/finish";
        let reg_body = |chal: &str, origin: &str| {
            json!({
                "challenge_id": chal_id, "name": "Test key",
                "clientDataJSON": B64.encode(Authenticator::client_data("webauthn.create", chal, origin)),
                "attestationObject": B64.encode(dev.attestation(RP)),
            })
        };
        // wrong origin is refused, and burns the challenge (single use)
        let (s, b) = call(&app, "POST", finish, &ann, reg_body(&challenge, "https://evil.test")).await;
        assert_eq!((s, b["error"].clone()), (StatusCode::BAD_REQUEST, json!("WEBAUTHN_ORIGIN_MISMATCH")), "{b}");
        let (s, b) = call(&app, "POST", finish, &ann, reg_body(&challenge, ORIGIN)).await;
        assert_eq!((s, b["error"].clone()), (StatusCode::BAD_REQUEST, json!("WEBAUTHN_CHALLENGE_INVALID")), "{b}");

        // a fresh challenge works; the stored credential is public information only
        let (_, b) = call(&app, "POST", begin, &ann, json!({"code": recovery[1]})).await;
        let (chal_id2, challenge2) = (
            b["challenge_id"].as_str().unwrap().to_string(),
            b["public_key"]["challenge"].as_str().unwrap().to_string(),
        );
        let body = json!({
            "challenge_id": chal_id2, "name": "Test key",
            "clientDataJSON": B64.encode(Authenticator::client_data("webauthn.create", &challenge2, ORIGIN)),
            "attestationObject": B64.encode(dev.attestation(RP)),
        });
        let (s, b) = call(&app, "POST", finish, &ann, body.clone()).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["credential"]["attestation"], "none");
        assert!(b["credential"]["attestation_label"].as_str().unwrap().contains("not verified"));
        assert_eq!(b["credential"]["attestation_chain_validated"], false);
        assert_eq!(b["credential"]["algorithm"], "ES256");
        assert!(b["note"].as_str().unwrap().contains("Not verified on hardware"));
        let cred_id = b["credential"]["id"].as_str().unwrap().to_string();
        assert_eq!(cred_id, B64.encode(&dev.cred_id));
        // the same response again: challenge already used
        let (s, _) = call(&app, "POST", finish, &ann, body).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (_, b) = call(&app, "GET", "/api/v1/auth/mfa/webauthn", &ann, Value::Null).await;
        assert_eq!(b["credentials"].as_array().unwrap().len(), 1, "{b}");
        assert_eq!(b["verified_on_hardware"], false);

        // Sign in with the passkey.
        let sign_in = |counter: u32, flags: u8, origin: &'static str, sigflip: bool| {
            let (app, dev) = (app.clone(), &dev);
            let cred_id = cred_id.clone();
            async move {
                CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let (_, b) = login().await;
                assert_eq!(b["mfa_required"], true, "{b}");
                assert!(b["methods"].as_array().unwrap().iter().any(|m| m == "webauthn"));
                let tok = b["mfa_token"].as_str().unwrap().to_string();
                let (s, b) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/begin", "", json!({"mfa_token": tok})).await;
                assert_eq!(s, StatusCode::OK, "{b}");
                assert_eq!(b["public_key"]["allowCredentials"][0]["id"], cred_id);
                let ch = b["public_key"]["challenge"].as_str().unwrap().to_string();
                let chid = b["challenge_id"].as_str().unwrap().to_string();
                let cd = Authenticator::client_data("webauthn.get", &ch, origin);
                let (ad, mut sig) = dev.sign(RP, flags, &cd, counter);
                if sigflip {
                    let n = sig.len() - 1;
                    sig[n] ^= 1;
                }
                let req = json!({
                    "mfa_token": tok, "challenge_id": chid, "id": cred_id,
                    "clientDataJSON": B64.encode(&cd), "authenticatorData": B64.encode(&ad),
                    "signature": B64.encode(&sig),
                });
                let r = call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/finish", "", req.clone()).await;
                (r, req)
            }
        };
        let ((s, b), req) = sign_in(7, 0x01, ORIGIN, false).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let token = b["token"].as_str().unwrap().to_string();
        assert_eq!(b["method"], "webauthn");
        let (s, _) = call(&app, "GET", "/api/v1/auth/mfa/status", &token, Value::Null).await;
        assert_eq!(s, StatusCode::OK, "the session works");
        // replaying the captured finish request: its challenge is gone
        let (s, _) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/finish", "", req).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        // (a failed answer counts toward the lockout; a good one resets the count)
        let ((s, b), _) = sign_in(8, 0x01, ORIGIN, false).await;
        assert_eq!(s, StatusCode::OK, "{b}");

        // bad signature / origin / missing user presence / cloned counter: no session
        for (counter, flags, origin, flip, code) in [
            (9, 0x01, ORIGIN, true, "WEBAUTHN_SIGNATURE_INVALID"),
            (9, 0x01, "https://evil.test", false, "WEBAUTHN_ORIGIN_MISMATCH"),
            (9, 0x00, ORIGIN, false, "WEBAUTHN_USER_NOT_PRESENT"),
            (8, 0x01, ORIGIN, false, "WEBAUTHN_COUNTER_REGRESSION"),
        ] {
            let ((s, b), _) = sign_in(counter, flags, origin, flip).await;
            assert!(!s.is_success() && b.get("token").is_none(), "{code}: {s} {b}");
            assert_eq!(b["error"], code, "{b}");
        }
        // the counter moves forward again
        let ((s, b), _) = sign_in(10, 0x01, ORIGIN, false).await;
        assert_eq!(s, StatusCode::OK, "{b}");

        // One passkey sign-in is ONE attempt (login + one slot shared by begin and finish = 2 of the
        // 10 per client and user), so five fit in the window where three used to. A failed finish
        // still spends an extra slot. Fixed client address 200 for the successes.
        CLIENT.store(200, std::sync::atomic::Ordering::Relaxed);
        let fixed_ip_sign_in = |counter: u32, flip: bool| {
            let (app, dev, cred_id) = (app.clone(), &dev, cred_id.clone());
            async move {
                let (s, b) = call(&app, "POST", "/api/v1/auth/login", "", json!({"username": "ann", "password": "ann-local-password"})).await;
                if s != StatusCode::OK {
                    return s;
                }
                let tok = b["mfa_token"].as_str().unwrap().to_string();
                let (s, b) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/begin", "", json!({"mfa_token": tok})).await;
                if s != StatusCode::OK {
                    return s;
                }
                let ch = b["public_key"]["challenge"].as_str().unwrap().to_string();
                let cd = Authenticator::client_data("webauthn.get", &ch, ORIGIN);
                let (ad, mut sig) = dev.sign(RP, 0x01, &cd, counter);
                if flip {
                    let n = sig.len() - 1;
                    sig[n] ^= 1;
                }
                let req = json!({
                    "mfa_token": tok, "challenge_id": b["challenge_id"], "id": cred_id,
                    "clientDataJSON": B64.encode(&cd), "authenticatorData": B64.encode(&ad),
                    "signature": B64.encode(&sig),
                });
                call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/finish", "", req).await.0
            }
        };
        for counter in 11..16 {
            assert_eq!(fixed_ip_sign_in(counter, false).await, StatusCode::OK, "sign-in {counter}");
        }
        assert_eq!(
            fixed_ip_sign_in(16, false).await,
            StatusCode::TOO_MANY_REQUESTS,
            "the sixth passkey sign-in in the window is limited"
        );
        // Two failed finishes (3 slots each), then room for exactly two successful sign-ins.
        CLIENT.store(201, std::sync::atomic::Ordering::Relaxed);
        for _ in 0..2 {
            assert_eq!(fixed_ip_sign_in(16, true).await, StatusCode::UNAUTHORIZED);
        }
        assert_eq!(fixed_ip_sign_in(16, false).await, StatusCode::OK);
        assert_eq!(fixed_ip_sign_in(17, false).await, StatusCode::OK);
        assert_eq!(fixed_ip_sign_in(18, false).await, StatusCode::TOO_MANY_REQUESTS, "failed finishes were counted");
        CLIENT.store(210, std::sync::atomic::Ordering::Relaxed);

        // Admin policy `require_attestation` (default off): registration then asks for a direct
        // attestation and refuses a statement without a checked certificate signature.
        let policy = "/api/v1/auth/mfa/admin/policy";
        let (_, b) = call(&app, "GET", policy, &admin_key, Value::Null).await;
        assert_eq!(b["policy"]["require_attestation"], false, "{b}");
        let (s, b) = call(&app, "PUT", policy, &admin_key, json!({"require_roles": [], "require_attestation": true})).await;
        assert_eq!((s, b["require_attestation"].clone()), (StatusCode::OK, json!(true)), "{b}");
        let (s, b) = call(&app, "POST", begin, &ann, json!({"code": recovery[5]})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["public_key"]["attestation"], "direct");
        assert_eq!(b["public_key"]["pubKeyCredParams"].as_array().unwrap().len(), 3);
        let (cid, ch) = (b["challenge_id"].clone(), b["public_key"]["challenge"].as_str().unwrap().to_string());
        let dev2 = Authenticator::with_tag("second");
        let cd = Authenticator::client_data("webauthn.create", &ch, ORIGIN);
        let (s, b) = call(&app, "POST", finish, &ann, json!({
            "challenge_id": cid, "name": "k2", "clientDataJSON": B64.encode(&cd),
            "attestationObject": B64.encode(dev2.attestation_packed_self(RP, &cd)),
        })).await;
        assert_eq!((s, b["error"].clone()), (StatusCode::BAD_REQUEST, json!("WEBAUTHN_ATTESTATION_REQUIRED")), "{b}");
        // an absent field keeps the setting; an explicit false turns it off again
        let (s, _) = call(&app, "PUT", policy, &admin_key, json!({"require_roles": []})).await;
        assert_eq!(s, StatusCode::OK);
        let (_, b) = call(&app, "GET", policy, &admin_key, Value::Null).await;
        assert_eq!(b["policy"]["require_attestation"], true, "an absent field keeps the setting: {b}");
        let (s, _) = call(&app, "PUT", policy, &admin_key, json!({"require_roles": [], "require_attestation": false})).await;
        assert_eq!(s, StatusCode::OK);
        let (_, b) = call(&app, "GET", policy, &admin_key, Value::Null).await;
        assert_eq!(b["policy"]["require_attestation"], false, "{b}");
        let (_, b) = call(&app, "POST", begin, &ann, json!({"code": recovery[6]})).await;
        assert_eq!(b["public_key"]["attestation"], "none");
        let (cid, ch) = (b["challenge_id"].clone(), b["public_key"]["challenge"].as_str().unwrap().to_string());
        let cd = Authenticator::client_data("webauthn.create", &ch, ORIGIN);
        let mut statement = dev2.attestation_packed_self(RP, &cd);
        // a statement with a bad signature is refused, not stored as unverified
        let sig_at = statement.windows(3).position(|w| w == b"sig").unwrap() + 5;
        statement[sig_at] ^= 1;
        let (s, b) = call(&app, "POST", finish, &ann, json!({
            "challenge_id": cid, "name": "k2", "clientDataJSON": B64.encode(&cd),
            "attestationObject": B64.encode(&statement),
        })).await;
        assert_eq!((s, b["error"].clone()), (StatusCode::BAD_REQUEST, json!("WEBAUTHN_ATTESTATION_INVALID")), "{b}");
        let (_, b) = call(&app, "POST", begin, &ann, json!({"code": recovery[7]})).await;
        let (cid, ch) = (b["challenge_id"].clone(), b["public_key"]["challenge"].as_str().unwrap().to_string());
        let cd = Authenticator::client_data("webauthn.create", &ch, ORIGIN);
        let (s, b) = call(&app, "POST", finish, &ann, json!({
            "challenge_id": cid, "name": "k2", "clientDataJSON": B64.encode(&cd),
            "attestationObject": B64.encode(dev2.attestation_packed_self(RP, &cd)),
        })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["credential"]["attestation"], "packed-self");
        assert!(b["credential"]["attestation_label"].as_str().unwrap().contains("no device identity"));
        let dev2_id = b["credential"]["id"].as_str().unwrap().to_string();
        let (s, _) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/remove", &ann, json!({"id": dev2_id, "code": recovery[8]})).await;
        assert_eq!(s, StatusCode::OK);

        // Without the password step there is no challenge to answer.
        let (s, _) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/begin", "", json!({"mfa_token": "x.y"})).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);

        // Removal needs a recovery/TOTP code; the key then no longer signs in.
        let (s, _) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/remove", &ann, json!({"id": cred_id, "code": "000000"})).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, b) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/remove", &ann, json!({"id": cred_id, "code": recovery[2]})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (_, b) = login().await;
        let tok = b["mfa_token"].as_str().unwrap().to_string();
        let (s, b) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/begin", "", json!({"mfa_token": tok})).await;
        assert_eq!((s, b["error"].clone()), (StatusCode::CONFLICT, json!("WEBAUTHN_NO_CREDENTIALS")));

        // Failed passkey attempts share the TOTP lockout (5 wrong answers).
        let (s, b) = call(&app, "POST", begin, &ann, json!({"code": recovery[3]})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let (chal_id3, challenge3) = (
            b["challenge_id"].as_str().unwrap().to_string(),
            b["public_key"]["challenge"].as_str().unwrap().to_string(),
        );
        let (s, b) = call(&app, "POST", finish, &ann, json!({
            "challenge_id": chal_id3, "name": "again",
            "clientDataJSON": B64.encode(Authenticator::client_data("webauthn.create", &challenge3, ORIGIN)),
            "attestationObject": B64.encode(dev.attestation(RP)),
        })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let mut last = StatusCode::OK;
        for i in 0..6 {
            CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (_, b) = login().await;
            let tok = b["mfa_token"].as_str().unwrap().to_string();
            let (s, b) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/begin", "", json!({"mfa_token": tok})).await;
            assert_eq!(s, StatusCode::OK, "{i} {b}");
            let req = json!({
                "mfa_token": tok, "challenge_id": b["challenge_id"], "id": cred_id,
                "clientDataJSON": B64.encode("{}"), "authenticatorData": B64.encode([0u8; 40]),
                "signature": B64.encode([0u8; 8]),
            });
            let (s, _) = call(&app, "POST", "/api/v1/auth/mfa/webauthn/assert/finish", "", req).await;
            last = s;
        }
        assert_eq!(last, StatusCode::TOO_MANY_REQUESTS, "locked after repeated failures");
    });
    let _ = std::fs::remove_dir_all(dir);
}
