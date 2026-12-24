// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Credential and access review (Admin only): who and what can act on this cluster, with the
//! things a reviewer asks about flagged. One report joins the persistent API keys with the local
//! user accounts and their second-factor state.
//!
//! * `GET /auth/access-review`              JSON: summary, key rows, user rows.
//! * `GET /auth/access-review?format=csv`   the same rows as CSV, for evidence.
//!
//! What it does not know, and says so in `basis`: when a key was last used (Veyron does not record
//! it, and the audit log keeps only the newest events, so "unused" cannot be judged), and users
//! that exist only through SCIM or single sign-on (their second factor is the identity provider's).

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::api::http_server::web::SharedState;
use crate::api::key_store::KeySummary;

/// A key older than this many days is flagged `long_lived` (`VEYRON_ACCESS_REVIEW_MAX_KEY_DAYS`).
pub const DEFAULT_MAX_KEY_DAYS: i64 = 180;

pub const BASIS: &str = "Built from the persistent API keys and the local user accounts with their second-factor state. Veyron does not record when a key was last used, so unused keys cannot be listed. Users that exist only through SCIM or single sign-on are not included: their second factor is the identity provider's.";

/// One local user as the review needs it.
#[derive(Debug, Clone)]
pub struct UserIn {
    pub username: String,
    pub role: String,
    pub mfa_enabled: bool,
    pub mfa_pending: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct KeyRow {
    pub id: String,
    pub name: String,
    pub role: String,
    pub scopes: Vec<String>,
    pub route_groups: Vec<String>,
    pub status: String,
    pub created_at: String,
    pub created_by: String,
    pub age_days: i64,
    pub expires_at: Option<String>,
    pub flags: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UserRow {
    pub username: String,
    pub role: String,
    pub mfa: &'static str,
    pub flags: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Summary {
    pub active_keys: usize,
    pub flagged_keys: usize,
    pub users: usize,
    pub flagged_users: usize,
    /// Active keys by flag, e.g. `no_expiry: 3`.
    pub by_flag: std::collections::BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Review {
    pub generated_at: String,
    pub max_key_days: i64,
    pub summary: Summary,
    pub keys: Vec<KeyRow>,
    pub users: Vec<UserRow>,
    pub basis: &'static str,
}

fn unrestricted(list: &[String]) -> bool {
    list.is_empty() || list.iter().any(|s| s == "*")
}

/// Flags a key. Only an active key can be a risk, so an expired or revoked one is listed
/// (with its status) but never flagged.
pub fn key_flags(k: &KeySummary, now: DateTime<Utc>, max_days: i64) -> Vec<&'static str> {
    let mut f = Vec::new();
    if k.status != "active" {
        return f;
    }
    if k.role == "admin" && unrestricted(&k.scopes) && k.route_groups.is_empty() {
        f.push("full_admin");
    }
    if crate::api::handlers::break_glass::is_break_glass(&k.name) {
        f.push("break_glass");
    }
    if k.expires_at.is_none() {
        f.push("no_expiry");
    }
    if max_days > 0 && (now - k.created_at).num_days() >= max_days {
        f.push("long_lived");
    }
    f
}

pub fn user_flags(u: &UserIn) -> Vec<&'static str> {
    let mut f = Vec::new();
    if u.role == "admin" && !u.mfa_enabled {
        f.push("admin_no_mfa");
    }
    if u.mfa_pending {
        f.push("mfa_enrolment_unfinished");
    }
    f
}

pub fn build(keys: &[KeySummary], users: &[UserIn], now: DateTime<Utc>, max_days: i64) -> Review {
    let mut summary = Summary::default();
    let mut key_rows: Vec<KeyRow> = keys
        .iter()
        .map(|k| {
            let flags = key_flags(k, now, max_days);
            if k.status == "active" {
                summary.active_keys += 1;
            }
            if !flags.is_empty() {
                summary.flagged_keys += 1;
            }
            for f in &flags {
                *summary.by_flag.entry((*f).to_string()).or_default() += 1;
            }
            KeyRow {
                id: k.id.clone(),
                name: k.name.clone(),
                role: k.role.clone(),
                scopes: k.scopes.clone(),
                route_groups: k.route_groups.clone(),
                status: k.status.clone(),
                created_at: k.created_at.to_rfc3339(),
                created_by: k.created_by.clone(),
                age_days: (now - k.created_at).num_days(),
                expires_at: k.expires_at.map(|e| e.to_rfc3339()),
                flags,
            }
        })
        .collect();
    // Flagged first, then the most flags, then the oldest; name keeps it deterministic.
    key_rows.sort_by(|a, b| {
        (b.flags.len(), b.age_days, &a.name).cmp(&(a.flags.len(), a.age_days, &b.name))
    });
    let mut user_rows: Vec<UserRow> = users
        .iter()
        .map(|u| {
            let flags = user_flags(u);
            summary.users += 1;
            if !flags.is_empty() {
                summary.flagged_users += 1;
            }
            for f in &flags {
                *summary.by_flag.entry((*f).to_string()).or_default() += 1;
            }
            UserRow {
                username: u.username.clone(),
                role: u.role.clone(),
                mfa: if u.mfa_enabled {
                    "enrolled"
                } else if u.mfa_pending {
                    "pending"
                } else {
                    "none"
                },
                flags,
            }
        })
        .collect();
    user_rows.sort_by(|a, b| (b.flags.len(), &a.username).cmp(&(a.flags.len(), &b.username)));
    Review {
        generated_at: now.to_rfc3339(),
        max_key_days: max_days,
        summary,
        keys: key_rows,
        users: user_rows,
        basis: BASIS,
    }
}

/// One CSV cell. A value that starts with `=`, `+`, `-`, `@`, tab or CR is prefixed with `'` so a
/// spreadsheet does not run it as a formula (key and user names are chosen by users).
fn cell(v: &str) -> String {
    let guarded = if v.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{v}")
    } else {
        v.to_string()
    };
    if guarded.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

pub fn to_csv(r: &Review) -> String {
    let mut out = String::from(
        "kind,name,role,status,scopes,route_groups,created_at,created_by,age_days,expires_at,mfa,flags\n",
    );
    for k in &r.keys {
        let row = [
            "api-key".to_string(),
            k.name.clone(),
            k.role.clone(),
            k.status.clone(),
            k.scopes.join(" "),
            k.route_groups.join(" "),
            k.created_at.clone(),
            k.created_by.clone(),
            k.age_days.to_string(),
            k.expires_at.clone().unwrap_or_default(),
            String::new(),
            k.flags.join(" "),
        ];
        out.push_str(&row.iter().map(|c| cell(c)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    for u in &r.users {
        let row = [
            "user".to_string(),
            u.username.clone(),
            u.role.clone(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            u.mfa.to_string(),
            u.flags.join(" "),
        ];
        out.push_str(&row.iter().map(|c| cell(c)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    out
}

pub fn max_key_days(env: &dyn Fn(&str) -> Option<String>) -> i64 {
    env("VEYRON_ACCESS_REVIEW_MAX_KEY_DAYS")
        .and_then(|v| v.trim().parse().ok())
        .filter(|d: &i64| *d >= 0)
        .unwrap_or(DEFAULT_MAX_KEY_DAYS)
}

#[derive(Deserialize, Default)]
struct Q {
    #[serde(default)]
    format: Option<String>,
}

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/auth/access-review", get(review))
        .with_state(state)
}

fn unavailable(what: &str, e: impl std::fmt::Display) -> Response {
    log::error!("access review: {what}: {e}");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": "UNAVAILABLE", "message": format!("{what} could not be read")})),
    )
        .into_response()
}

async fn review(State(state): State<SharedState>, Query(q): Query<Q>) -> Response {
    use crate::api::key_store::{KeyStore, Pepper};
    use crate::kube::api_key_store::KubeKeyBackend;

    let (client, ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let now = Utc::now();
    let home = client.home_or_self().await;
    let keys = match KeyStore::new(KubeKeyBackend::new(&home, &ns), Pepper::from_env())
        .list(true, now)
        .await
    {
        Ok(k) => k,
        Err(e) => return unavailable("The API keys", e),
    };
    let (accounts, mfa) = match (client.list_users(&ns).await, client.mfa_load(&ns).await) {
        (Ok(u), Ok(m)) => (u, m),
        (Err(e), _) | (_, Err(e)) => return unavailable("The user accounts", e),
    };
    let users: Vec<UserIn> = accounts
        .iter()
        .map(|u| {
            let m = mfa.users.get(&u.username);
            UserIn {
                username: u.username.clone(),
                role: u.role.clone(),
                mfa_enabled: m.is_some_and(|m| m.enabled),
                mfa_pending: m.is_some_and(|m| !m.enabled),
            }
        })
        .collect();
    let r = build(&keys, &users, now, max_key_days(&|k| std::env::var(k).ok()));
    match q.format.as_deref() {
        Some("csv") => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"access-review.csv\"",
                ),
            ],
            to_csv(&r),
        )
            .into_response(),
        Some("json") | None => (StatusCode::OK, Json(r)).into_response(),
        Some(_) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "INVALID_REQUEST", "message": "format must be json or csv"})),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap()
    }

    fn key(name: &str, role: &str, age: i64, expires_in: Option<i64>) -> KeySummary {
        KeySummary {
            id: format!("id-{name}"),
            name: name.into(),
            role: role.into(),
            scopes: vec![],
            route_groups: vec![],
            status: "active".into(),
            created_at: now() - chrono::Duration::days(age),
            created_by: "admin".into(),
            expires_at: expires_in.map(|d| now() + chrono::Duration::days(d)),
            revoked_at: None,
            pepper_matches: true,
        }
    }

    fn user(name: &str, role: &str, enabled: bool, pending: bool) -> UserIn {
        UserIn {
            username: name.into(),
            role: role.into(),
            mfa_enabled: enabled,
            mfa_pending: pending,
        }
    }

    #[test]
    fn a_full_admin_key_with_no_expiry_is_flagged_twice() {
        let f = key_flags(&key("ci", "admin", 10, None), now(), 180);
        assert_eq!(f, vec!["full_admin", "no_expiry"]);
    }

    #[test]
    fn an_active_break_glass_key_is_flagged_so_a_reviewer_sees_it() {
        let k = key("breakglass-alice-20261224t030405", "admin", 0, Some(1));
        assert_eq!(key_flags(&k, now(), 180), vec!["full_admin", "break_glass"]);
    }

    #[test]
    fn scoping_a_key_or_limiting_its_route_groups_removes_the_full_admin_flag() {
        let mut k = key("ci", "admin", 10, Some(30));
        assert_eq!(key_flags(&k, now(), 180), vec!["full_admin"]);
        k.scopes = vec!["prod".into()];
        assert!(key_flags(&k, now(), 180).is_empty());
        k.scopes = vec!["*".into()];
        assert_eq!(key_flags(&k, now(), 180), vec!["full_admin"]);
        k.route_groups = vec!["metrics".into()];
        assert!(key_flags(&k, now(), 180).is_empty());
    }

    #[test]
    fn an_old_key_is_long_lived_from_exactly_the_limit_and_zero_turns_it_off() {
        assert!(key_flags(&key("a", "write", 179, Some(9)), now(), 180).is_empty());
        assert_eq!(
            key_flags(&key("a", "write", 180, Some(9)), now(), 180),
            vec!["long_lived"]
        );
        assert!(key_flags(&key("a", "write", 900, Some(9)), now(), 0).is_empty());
    }

    #[test]
    fn expired_and_revoked_keys_are_listed_but_never_flagged() {
        let mut k = key("old", "admin", 400, None);
        k.status = "revoked".into();
        assert!(key_flags(&k, now(), 180).is_empty());
        k.status = "expired".into();
        assert!(key_flags(&k, now(), 180).is_empty());
    }

    #[test]
    fn only_admins_without_a_second_factor_are_flagged_and_unfinished_enrolment_is_noted() {
        assert_eq!(
            user_flags(&user("a", "admin", false, false)),
            vec!["admin_no_mfa"]
        );
        assert!(user_flags(&user("a", "admin", true, false)).is_empty());
        assert!(user_flags(&user("w", "write", false, false)).is_empty());
        assert_eq!(
            user_flags(&user("a", "admin", false, true)),
            vec!["admin_no_mfa", "mfa_enrolment_unfinished"]
        );
    }

    #[test]
    fn the_summary_counts_active_keys_and_flags_and_rows_sort_worst_first() {
        let mut revoked = key("gone", "admin", 500, None);
        revoked.status = "revoked".into();
        let r = build(
            &[
                key("fine", "readonly", 5, Some(30)),
                key("root", "admin", 300, None),
                key("nolimit", "write", 5, None),
                revoked,
            ],
            &[
                user("bob", "write", false, false),
                user("alice", "admin", false, false),
            ],
            now(),
            180,
        );
        assert_eq!(r.summary.active_keys, 3);
        assert_eq!(r.summary.flagged_keys, 2);
        assert_eq!((r.summary.users, r.summary.flagged_users), (2, 1));
        assert_eq!(r.summary.by_flag["no_expiry"], 2);
        assert_eq!(r.summary.by_flag["full_admin"], 1);
        assert_eq!(r.summary.by_flag["admin_no_mfa"], 1);
        assert_eq!(r.keys[0].name, "root", "three flags sort first");
        // Unflagged rows follow, oldest first: the revoked 500-day key, then the 5-day key.
        let order: Vec<&str> = r.keys.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(order, ["root", "nolimit", "gone", "fine"]);
        assert_eq!(r.users[0].username, "alice");
        assert_eq!(r.users[0].mfa, "none");
        assert!(r.basis.contains("last used"));
    }

    #[test]
    fn csv_quotes_commas_and_defuses_spreadsheet_formulas() {
        let mut k = key("=HYPERLINK(\"x\")", "admin", 10, None);
        k.created_by = "a,b".into();
        let r = build(&[k], &[user("+evil", "admin", false, false)], now(), 180);
        let csv = to_csv(&r);
        let lines: Vec<&str> = csv.lines().collect();
        assert!(lines[0].starts_with("kind,name,role"));
        assert!(
            lines[1].starts_with("api-key,\"'=HYPERLINK(\"\"x\"\")\",admin,active"),
            "{}",
            lines[1]
        );
        assert!(lines[1].contains("\"a,b\""));
        assert!(lines[2].starts_with("user,'+evil,admin,"), "{}", lines[2]);
        assert!(lines[2].ends_with("none,admin_no_mfa"));
    }

    #[test]
    fn the_key_age_limit_reads_the_environment_and_ignores_junk() {
        let none = |_: &str| None;
        assert_eq!(max_key_days(&none), DEFAULT_MAX_KEY_DAYS);
        let env = |v: &'static str| move |_: &str| Some(v.to_string());
        assert_eq!(max_key_days(&env(" 30 ")), 30);
        assert_eq!(max_key_days(&env("0")), 0);
        assert_eq!(max_key_days(&env("-5")), DEFAULT_MAX_KEY_DAYS);
        assert_eq!(max_key_days(&env("soon")), DEFAULT_MAX_KEY_DAYS);
    }
}
