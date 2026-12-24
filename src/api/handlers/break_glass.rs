// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Break-glass access (Admin only): a short-lived admin API key that needs a written reason, is
//! audited as a high-severity event and notified to the configured channels, and expires on its own.
//!
//! * `POST /auth/break-glass`  `{reason, minutes?}` issues a full-admin key for `minutes`
//!   (default 60, at most `VEYRON_BREAK_GLASS_MAX_MINUTES`, default 240, hard cap 1440). The key is in
//!   this response only. One active break-glass key per person.
//! * `GET  /auth/break-glass`  the break-glass keys that are active now (never a token).
//!
//! End one early with the existing `DELETE /auth/api-keys/:id`. The caller must already be an
//! Admin: this does not raise anyone's role. What it changes is how an incident credential is made:
//! time-boxed, justified, visible, instead of a long-lived admin key kept in a vault "just in case".

use axum::{Extension, Json, Router, extract::State, http::StatusCode, routing::get};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;

use crate::api::auth_context::AuthContext;
use crate::api::http_server::web::SharedState;
use crate::api::key_store::{
    CreateSpec, KeyError, KeyStore, KeySummary, MAX_EXPIRY_MINUTES, Pepper,
};
use crate::kube::api_key_store::KubeKeyBackend;

pub const NAME_PREFIX: &str = "breakglass-";
pub const DEFAULT_MINUTES: u32 = 60;
pub const DEFAULT_MAX_MINUTES: u32 = 240;
pub const MIN_REASON_CHARS: usize = 10;
pub const MAX_REASON_CHARS: usize = 300;

#[derive(Debug, Deserialize, Default)]
pub struct Request {
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub name: String,
    pub minutes: u32,
    pub reason: String,
}

pub fn max_minutes(env: &dyn Fn(&str) -> Option<String>) -> u32 {
    env("VEYRON_BREAK_GLASS_MAX_MINUTES")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|m| *m >= 1)
        .map(|m| m.min(MAX_EXPIRY_MINUTES))
        .unwrap_or(DEFAULT_MAX_MINUTES)
}

/// Key names allow `A-Z a-z 0-9 . _ -`; anything else in the actor becomes `-`.
fn slug(actor: &str) -> String {
    let s: String = actor
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let s = s.trim_matches('-');
    s.chars().take(32).collect()
}

/// Validates the request. A missing or short reason is refused: the reason is the point.
pub fn plan(req: &Request, actor: &str, now: DateTime<Utc>, max: u32) -> Result<Plan, String> {
    let reason = req.reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = reason.chars().count();
    if n < MIN_REASON_CHARS {
        return Err(format!(
            "give a reason of at least {MIN_REASON_CHARS} characters (what is broken, which ticket)"
        ));
    }
    if n > MAX_REASON_CHARS {
        return Err(format!(
            "the reason may be at most {MAX_REASON_CHARS} characters"
        ));
    }
    if reason.chars().any(char::is_control) {
        return Err("the reason may not contain control characters".into());
    }
    let minutes = req.minutes.unwrap_or(DEFAULT_MINUTES);
    if minutes == 0 || minutes > max {
        return Err(format!("minutes must be 1-{max}"));
    }
    let who = slug(actor);
    let who = if who.is_empty() {
        "admin".to_string()
    } else {
        who
    };
    Ok(Plan {
        name: format!("{NAME_PREFIX}{who}-{}", now.format("%Y%m%dt%H%M%S")),
        minutes,
        reason,
    })
}

pub fn is_break_glass(name: &str) -> bool {
    name.starts_with(NAME_PREFIX)
}

/// The caller's own active break-glass key, if any (one at a time).
pub fn active_for<'a>(keys: &'a [KeySummary], actor: &str) -> Option<&'a KeySummary> {
    keys.iter()
        .find(|k| k.status == "active" && is_break_glass(&k.name) && k.created_by == actor)
}

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/auth/break-glass", get(list).post(issue))
        .with_state(state)
}

type Reply = (StatusCode, Json<serde_json::Value>);

fn err(status: StatusCode, code: &str, message: impl Into<String>) -> Reply {
    (
        status,
        Json(json!({"error": code, "message": message.into()})),
    )
}

async fn store(state: &SharedState) -> (crate::kube::KubeClient, String, KeyStore<KubeKeyBackend>) {
    let (client, ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let home = client.home_or_self().await;
    let ks = KeyStore::new(KubeKeyBackend::new(&home, &ns), Pepper::from_env());
    (client, ns, ks)
}

fn key_error(e: KeyError) -> Reply {
    match e {
        KeyError::NoPepper => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "KEY_STORE_NOT_CONFIGURED",
            "API keys are not configured",
        ),
        KeyError::Full => err(
            StatusCode::CONFLICT,
            "KEY_STORE_FULL",
            "the key store is full",
        ),
        KeyError::Conflict | KeyError::Duplicate(_) => {
            err(StatusCode::CONFLICT, "CONFLICT", "try again")
        }
        KeyError::Invalid(m) => err(StatusCode::BAD_REQUEST, "INVALID_REQUEST", m),
        other => {
            log::error!("break-glass key store: {other}");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "API key store unavailable",
            )
        }
    }
}

async fn list(State(state): State<SharedState>) -> Reply {
    let (_c, _ns, ks) = store(&state).await;
    match ks.list(false, Utc::now()).await {
        Ok(keys) => {
            let active: Vec<&KeySummary> =
                keys.iter().filter(|k| is_break_glass(&k.name)).collect();
            (StatusCode::OK, Json(json!({ "active": active })))
        }
        Err(e) => key_error(e),
    }
}

async fn issue(
    State(state): State<SharedState>,
    Extension(ctx): Extension<AuthContext>,
    Json(req): Json<Request>,
) -> Reply {
    let now = Utc::now();
    let max = max_minutes(&|k| std::env::var(k).ok());
    let plan = match plan(&req, &ctx.subject, now, max) {
        Ok(p) => p,
        Err(m) => return err(StatusCode::BAD_REQUEST, "INVALID_REQUEST", m),
    };
    let (client, ns, ks) = store(&state).await;
    match ks.list(false, now).await {
        Ok(keys) => {
            if let Some(k) = active_for(&keys, &ctx.subject) {
                return err(
                    StatusCode::CONFLICT,
                    "BREAK_GLASS_ACTIVE",
                    format!(
                        "you already have an active break-glass key ({}); revoke it first with DELETE /auth/api-keys/{}",
                        k.name, k.id
                    ),
                );
            }
        }
        Err(e) => return key_error(e),
    }
    let spec = CreateSpec {
        name: plan.name.clone(),
        role: "admin".into(),
        scopes: vec![],
        route_groups: vec![],
        expires_in_days: None,
        expires_in_minutes: Some(plan.minutes),
    };
    let (summary, token) = match ks.create(spec, &ctx.subject, now).await {
        Ok(x) => x,
        Err(e) => return key_error(e),
    };
    let until = now + Duration::minutes(i64::from(plan.minutes));
    audit_and_notify(&client, &ns, &ctx.subject, &summary, &plan, until).await;
    let mut body = json!(summary);
    body["key"] = token.into();
    body["reason"] = plan.reason.clone().into();
    body["expires_in_minutes"] = plan.minutes.into();
    body["note"] = "Store this key now; it is not shown again. It stops working on its own at expires_at. End it early with DELETE /auth/api-keys/<id>.".into();
    (StatusCode::CREATED, Json(body))
}

async fn audit_and_notify(
    client: &crate::kube::KubeClient,
    ns: &str,
    actor: &str,
    k: &KeySummary,
    plan: &Plan,
    until: DateTime<Utc>,
) {
    log::warn!(
        "audit: {actor} issued break-glass key id={} name={} for {} min",
        k.id,
        k.name,
        plan.minutes
    );
    let mut ev = crate::soc::event::SecurityEvent::new(
        "audit",
        "high",
        "veyron",
        format!(
            "break-glass admin key {} issued for {} min: {}",
            k.name, plan.minutes, plan.reason
        ),
    )
    .with_actor(actor)
    .with_action("break-glass")
    .with_target(format!("api-key/{}", k.id))
    .with_outcome("success");
    ev.labels.insert("key_name".into(), k.name.clone());
    ev.labels.insert("reason".into(), plan.reason.clone());
    crate::soc::store::append_events(&client.client(), ns, vec![ev]).await;

    use crate::notifications::{channels, worker};
    let event = channels::Event {
        id: format!("break-glass/{}", k.id),
        name: "Break-glass admin access".into(),
        severity: "warning".into(),
        message: format!(
            "{actor} issued an admin key until {} UTC ({} min). Reason: {}",
            until.format("%Y-%m-%d %H:%M"),
            plan.minutes,
            plan.reason
        ),
        object_kind: "ApiKey".into(),
        object_name: k.name.clone(),
        namespace: ns.to_string(),
        source: "veyron-break-glass".into(),
        fired_at: Utc::now().to_rfc3339(),
    };
    let records = worker::recipients(&client.client(), ns).await;
    worker::dispatch(
        &client.client(),
        ns,
        &records,
        &worker::Transition::Triggered(event),
        channels::NetPolicy::from_env(),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 24, 3, 4, 5).unwrap()
    }
    fn req(reason: &str, minutes: Option<u32>) -> Request {
        Request {
            reason: reason.into(),
            minutes,
        }
    }

    #[test]
    fn a_reason_is_required_and_trimmed_and_bounded() {
        assert!(plan(&req("", None), "alice", now(), 240).is_err());
        assert!(plan(&req("too short", None), "alice", now(), 240).is_err());
        assert!(plan(&req("   db down,   INC-4821  ", None), "alice", now(), 240).is_ok());
        let p = plan(
            &req("   db   down,   INC-4821  ", None),
            "alice",
            now(),
            240,
        )
        .unwrap();
        assert_eq!(p.reason, "db down, INC-4821");
        assert!(plan(&req(&"x".repeat(301), None), "alice", now(), 240).is_err());
        assert!(plan(&req(&"x".repeat(300), None), "alice", now(), 240).is_ok());
        assert!(
            plan(
                &req("bad \u{7} control char here", None),
                "alice",
                now(),
                240
            )
            .is_err()
        );
    }

    #[test]
    fn minutes_default_to_an_hour_and_stop_at_the_limit() {
        assert_eq!(
            plan(&req("db down INC-1", None), "a", now(), 240)
                .unwrap()
                .minutes,
            60
        );
        assert_eq!(
            plan(&req("db down INC-1", Some(240)), "a", now(), 240)
                .unwrap()
                .minutes,
            240
        );
        assert!(plan(&req("db down INC-1", Some(241)), "a", now(), 240).is_err());
        assert!(plan(&req("db down INC-1", Some(0)), "a", now(), 240).is_err());
        assert!(plan(&req("db down INC-1", Some(30)), "a", now(), 20).is_err());
    }

    #[test]
    fn the_name_is_a_valid_key_name_that_carries_who_and_when() {
        let p = plan(&req("db down INC-1", None), "Alice@Corp.com", now(), 240).unwrap();
        assert_eq!(p.name, "breakglass-alice-corp-com-20261224t030405");
        assert!(p.name.len() <= 64);
        assert!(
            p.name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        );
        let long = plan(&req("db down INC-1", None), &"a".repeat(200), now(), 240).unwrap();
        assert!(long.name.len() <= 64, "{}", long.name);
        let odd = plan(&req("db down INC-1", None), "@@@", now(), 240).unwrap();
        assert!(odd.name.starts_with("breakglass-admin-"), "{}", odd.name);
    }

    #[test]
    fn the_limit_reads_the_environment_and_never_exceeds_a_day() {
        let none = |_: &str| None;
        assert_eq!(max_minutes(&none), DEFAULT_MAX_MINUTES);
        let env = |v: &'static str| move |_: &str| Some(v.to_string());
        assert_eq!(max_minutes(&env("30")), 30);
        assert_eq!(max_minutes(&env("99999")), MAX_EXPIRY_MINUTES);
        assert_eq!(max_minutes(&env("0")), DEFAULT_MAX_MINUTES);
        assert_eq!(max_minutes(&env("soon")), DEFAULT_MAX_MINUTES);
    }

    fn key(name: &str, by: &str, status: &str) -> KeySummary {
        KeySummary {
            id: format!("id-{name}"),
            name: name.into(),
            role: "admin".into(),
            scopes: vec![],
            route_groups: vec![],
            status: status.into(),
            created_at: now(),
            created_by: by.into(),
            expires_at: Some(now() + Duration::hours(1)),
            revoked_at: None,
            pepper_matches: true,
        }
    }

    #[test]
    fn one_active_break_glass_key_per_person() {
        let keys = vec![
            key("breakglass-alice-1", "alice", "active"),
            key("breakglass-bob-1", "bob", "revoked"),
            key("ci", "bob", "active"),
        ];
        assert_eq!(
            active_for(&keys, "alice").unwrap().name,
            "breakglass-alice-1"
        );
        assert!(
            active_for(&keys, "bob").is_none(),
            "revoked and ordinary keys do not count"
        );
        assert!(active_for(&keys, "carol").is_none());
    }
}
