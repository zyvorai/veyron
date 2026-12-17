// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Maintenance windows: when disruptive changes (stop, delete, migrate, restore, fence) are meant to
//! happen, and the question "is a change allowed now?".
//!
//! * `GET/POST /maintenance-windows`, `GET/PUT/DELETE /maintenance-windows/:name`
//! * `GET /maintenance-windows/check?namespace=&node=&label=k=v`: allowed now? the open windows and the next one
//! * `GET/PUT /maintenance-windows/policy`: `advisory` (default) or `enforce`
//!
//! A window is one labelled ConfigMap in Veyron's namespace; the policy is the ConfigMap
//! `veyron-window-policy`. Windows are recurring (weekday list, start time, duration, an IANA time zone,
//! so daylight saving is followed) or one-off (two instants). Scope is optional and narrows a window to
//! namespaces, machine labels and/or nodes; an empty scope covers everything.
//!
//! Rule: a change is **allowed** when no enabled window covers its scope (nothing restricts it), or when at
//! least one covering window is open now. With the policy on `advisory` nothing is ever refused, the answer
//! only warns. With `enforce`, the disruptive API actions listed in [`super::window_guard`] answer 409 with
//! the next window when they fall outside every covering window. Not verified on hardware.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::machine_groups as mg;

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const TYPE_VALUE: &str = "maintenance-window";
pub const POLICY_CM: &str = "veyron-window-policy";
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const MAX_MINUTES: u32 = 7 * 24 * 60;
const MAX_ONEOFF_DAYS: i64 = 30;
const MAX_LIST: usize = 50;
const MAX_TEXT: usize = 300;

pub const NOTICE: &str = "Not verified on hardware: tested against a fake cluster. In advisory mode (the default) nothing is refused; in enforce mode the stop, delete, migrate, restore and fence actions answer 409 outside a window.";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Advisory,
    Enforce,
}

impl Mode {
    pub fn word(self) -> &'static str {
        match self {
            Mode::Advisory => "advisory",
            Mode::Enforce => "enforce",
        }
    }
    pub fn parse(s: &str) -> Option<Mode> {
        match s.trim() {
            "advisory" => Some(Mode::Advisory),
            "enforce" => Some(Mode::Enforce),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scope {
    #[serde(default)]
    pub namespaces: Vec<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub nodes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `recurring` or `oneoff`.
    pub kind: String,
    pub enabled: bool,
    /// IANA zone the recurring start time is read in, e.g. `Asia/Kolkata`.
    pub timezone: String,
    /// Recurring: lowercase three-letter weekdays the window opens on.
    #[serde(default)]
    pub days: Vec<String>,
    /// Recurring: `HH:MM` in `timezone`.
    #[serde(default)]
    pub start_time: String,
    /// Recurring: how long it stays open. May run past midnight.
    #[serde(default)]
    pub duration_minutes: u32,
    /// One-off: RFC 3339 instants (UTC).
    #[serde(default)]
    pub starts_at: String,
    #[serde(default)]
    pub ends_at: String,
    #[serde(default)]
    pub scope: Scope,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowInput {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub timezone: String,
    #[serde(default)]
    pub days: Vec<String>,
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub duration_minutes: u32,
    /// One-off: RFC 3339 with an offset, or `YYYY-MM-DDTHH:MM` read in `timezone`.
    #[serde(default)]
    pub starts_at: String,
    #[serde(default)]
    pub ends_at: String,
    #[serde(default)]
    pub scope: Scope,
}

fn label_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

pub fn parse_tz(s: &str) -> Result<Tz, String> {
    let s = if s.trim().is_empty() { "UTC" } else { s.trim() };
    s.parse::<Tz>().map_err(|_| {
        format!("'{s}' is not a time zone name; use an IANA name such as Asia/Kolkata or UTC")
    })
}

/// A local wall-clock time in `tz` as an instant. A time skipped by a clock change moves an hour on;
/// a repeated one takes the first.
fn local_to_utc(tz: Tz, naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    tz.from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            tz.from_local_datetime(&(naive + Duration::hours(1)))
                .earliest()
        })
        .map(|d| d.with_timezone(&Utc))
}

fn parse_instant(s: &str, tz: Tz) -> Result<DateTime<Utc>, String> {
    let s = s.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Ok(d.with_timezone(&Utc));
    }
    for f in ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, f) {
            return local_to_utc(tz, n).ok_or_else(|| format!("'{s}' does not exist in {tz}"));
        }
    }
    Err(format!(
        "'{s}' is not a time; use 2026-01-31T22:00 (in the window's time zone) or an RFC 3339 time with an offset"
    ))
}

pub fn validate(i: &WindowInput, actor: &str, now: DateTime<Utc>) -> Result<Window, String> {
    let name = i.name.trim().to_string();
    if !mg::is_dns_name(&name) || name.len() > 40 {
        return Err(
            "The window name must be 1 to 40 characters: lowercase letters, digits, '-' or '.', not at the ends"
                .into(),
        );
    }
    if i.description.chars().count() > MAX_TEXT {
        return Err(format!(
            "The description is longer than {MAX_TEXT} characters"
        ));
    }
    if matches!(name.as_str(), "check" | "policy") {
        return Err("'check' and 'policy' are reserved names".into());
    }
    let tz = parse_tz(&i.timezone)?;
    let sc = &i.scope;
    if sc.namespaces.len() > MAX_LIST || sc.nodes.len() > MAX_LIST || sc.labels.len() > MAX_LIST {
        return Err(format!(
            "A scope lists at most {MAX_LIST} namespaces, nodes and labels each"
        ));
    }
    if let Some(n) = sc.namespaces.iter().find(|n| !mg::is_dns_name(n)) {
        return Err(format!("'{n}' is not a namespace name"));
    }
    if let Some(n) = sc.nodes.iter().find(|n| !mg::is_dns_name(n)) {
        return Err(format!("'{n}' is not a node name"));
    }
    for (k, v) in &sc.labels {
        if !label_ok(k) || (!v.is_empty() && !label_ok(v)) {
            return Err(format!("The label '{k}={v}' is not valid"));
        }
    }
    let mut w = Window {
        name,
        description: i.description.trim().to_string(),
        kind: i.kind.trim().to_string(),
        enabled: i.enabled.unwrap_or(true),
        timezone: tz.name().to_string(),
        days: Vec::new(),
        start_time: String::new(),
        duration_minutes: 0,
        starts_at: String::new(),
        ends_at: String::new(),
        scope: sc.clone(),
        created_by: actor.to_string(),
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
    };
    match w.kind.as_str() {
        "recurring" => {
            let mut days: Vec<String> = if i.days.is_empty() {
                DAYS.iter().map(|d| d.to_string()).collect()
            } else {
                i.days.iter().map(|d| d.trim().to_lowercase()).collect()
            };
            if let Some(d) = days.iter().find(|d| !DAYS.contains(&d.as_str())) {
                return Err(format!(
                    "'{d}' is not a weekday; use mon, tue, wed, thu, fri, sat or sun"
                ));
            }
            days.sort_by_key(|d| DAYS.iter().position(|x| x == d));
            days.dedup();
            w.days = days;
            let t = NaiveTime::parse_from_str(i.start_time.trim(), "%H:%M")
                .map_err(|_| "startTime must be HH:MM, such as 22:00".to_string())?;
            w.start_time = t.format("%H:%M").to_string();
            if i.duration_minutes == 0 || i.duration_minutes > MAX_MINUTES {
                return Err(format!(
                    "durationMinutes must be 1 to {MAX_MINUTES} (one week)"
                ));
            }
            w.duration_minutes = i.duration_minutes;
        }
        "oneoff" => {
            let a = parse_instant(&i.starts_at, tz)?;
            let b = parse_instant(&i.ends_at, tz)?;
            if b <= a {
                return Err("endsAt must be after startsAt".into());
            }
            if b - a > Duration::days(MAX_ONEOFF_DAYS) {
                return Err(format!(
                    "A one-off window lasts at most {MAX_ONEOFF_DAYS} days"
                ));
            }
            w.starts_at = a.to_rfc3339();
            w.ends_at = b.to_rfc3339();
        }
        _ => return Err("kind must be 'recurring' or 'oneoff'".into()),
    }
    Ok(w)
}

/// One opening of a window.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Occurrence {
    pub window: String,
    pub starts_at: String,
    pub ends_at: String,
    #[serde(skip)]
    pub start: DateTime<Utc>,
    #[serde(skip)]
    pub end: DateTime<Utc>,
}

fn occ(w: &Window, start: DateTime<Utc>, end: DateTime<Utc>) -> Occurrence {
    Occurrence {
        window: w.name.clone(),
        starts_at: start.to_rfc3339(),
        ends_at: end.to_rfc3339(),
        start,
        end,
    }
}

/// The window's openings that can matter around `now`: the last 8 days (a window may run a week) and
/// the next 8.
pub fn occurrences(w: &Window, now: DateTime<Utc>) -> Vec<Occurrence> {
    match w.kind.as_str() {
        "oneoff" => {
            let (Ok(a), Ok(b)) = (
                DateTime::parse_from_rfc3339(&w.starts_at),
                DateTime::parse_from_rfc3339(&w.ends_at),
            ) else {
                return Vec::new();
            };
            vec![occ(w, a.with_timezone(&Utc), b.with_timezone(&Utc))]
        }
        "recurring" => {
            let Ok(tz) = w.timezone.parse::<Tz>() else {
                return Vec::new();
            };
            let Ok(t) = NaiveTime::parse_from_str(&w.start_time, "%H:%M") else {
                return Vec::new();
            };
            let today: NaiveDate = now.with_timezone(&tz).date_naive();
            let mut out = Vec::new();
            for off in -8..=8i64 {
                let date = today + Duration::days(off);
                let day = DAYS[date.weekday().num_days_from_monday() as usize];
                if !w.days.iter().any(|d| d == day) {
                    continue;
                }
                if let Some(start) = local_to_utc(tz, date.and_time(t)) {
                    out.push(occ(
                        w,
                        start,
                        start + Duration::minutes(w.duration_minutes as i64),
                    ));
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// What a change is about. Unknown parts stay empty: a scope that needs them does not cover the change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub namespace: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub node: Option<String>,
}

pub fn covers(w: &Window, t: &Target) -> bool {
    let s = &w.scope;
    if !s.namespaces.is_empty()
        && !t
            .namespace
            .as_ref()
            .is_some_and(|n| s.namespaces.contains(n))
    {
        return false;
    }
    if !s.nodes.is_empty() && !t.node.as_ref().is_some_and(|n| s.nodes.contains(n)) {
        return false;
    }
    s.labels
        .iter()
        .all(|(k, v)| t.labels.get(k).is_some_and(|x| v.is_empty() || x == v))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    /// True when a change may go ahead: nothing covers it, or a covering window is open.
    pub allowed: bool,
    /// At least one enabled window covers the change's scope.
    pub covered: bool,
    pub mode: Mode,
    /// Would the change be refused right now? `!allowed && mode == enforce`.
    pub would_block: bool,
    pub open: Vec<Occurrence>,
    pub next: Option<Occurrence>,
    pub reason: String,
}

pub fn evaluate(windows: &[Window], t: &Target, mode: Mode, now: DateTime<Utc>) -> Decision {
    let covering: Vec<&Window> = windows
        .iter()
        .filter(|w| w.enabled && covers(w, t))
        .collect();
    let mut open = Vec::new();
    let mut next: Option<Occurrence> = None;
    for w in &covering {
        for o in occurrences(w, now) {
            if o.start <= now && now < o.end {
                open.push(o);
            } else if o.start > now && next.as_ref().is_none_or(|n| o.start < n.start) {
                next = Some(o);
            }
        }
    }
    open.sort_by_key(|a| a.end);
    let covered = !covering.is_empty();
    let allowed = !covered || !open.is_empty();
    let reason = if !covered {
        "No maintenance window covers this change, so nothing restricts it.".to_string()
    } else if let Some(o) = open.first() {
        format!("Window '{}' is open until {}.", o.window, o.ends_at)
    } else if let Some(n) = &next {
        format!(
            "Outside every maintenance window that covers it. The next one, '{}', opens {}.",
            n.window, n.starts_at
        )
    } else {
        "Outside every maintenance window that covers it, and none is scheduled in the coming week."
            .to_string()
    };
    Decision {
        allowed,
        covered,
        mode,
        would_block: !allowed && mode == Mode::Enforce,
        open,
        next,
        reason,
    }
}

pub fn to_data(w: &Window) -> BTreeMap<String, String> {
    BTreeMap::from([(
        "window".to_string(),
        serde_json::to_string(w).unwrap_or_default(),
    )])
}

pub fn from_data(d: &BTreeMap<String, String>) -> Option<Window> {
    serde_json::from_str(d.get("window")?).ok()
}

pub fn cm_name(name: &str) -> String {
    format!("veyron-window-{name}")
}

pub use web::{
    WindowError, delete_window, get_mode, list_windows, router, save_window, set_mode,
    window_decision,
};

mod web {
    use super::*;
    use crate::api::auth_context::AuthContext;
    use crate::api::http_server::web::SharedState;
    use axum::{
        Extension, Json, Router,
        extract::{Path, Query, State},
        http::StatusCode,
        routing::get,
    };
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, ListParams, ObjectMeta, PostParams};
    use serde_json::{Value, json};

    type Reply = (StatusCode, Json<Value>);

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/maintenance-windows", get(list).post(create))
            .route("/maintenance-windows/check", get(check))
            .route(
                "/maintenance-windows/policy",
                get(policy_get).put(policy_put),
            )
            .route(
                "/maintenance-windows/:name",
                get(show).put(update).delete(remove),
            )
            .with_state(state)
    }

    #[derive(Debug)]
    pub enum WindowError {
        BadRequest(String),
        NotFound(String),
        Conflict(String),
        Cluster(String),
    }

    impl std::fmt::Display for WindowError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                WindowError::BadRequest(m)
                | WindowError::NotFound(m)
                | WindowError::Conflict(m)
                | WindowError::Cluster(m) => f.write_str(m),
            }
        }
    }

    impl std::error::Error for WindowError {}

    impl WindowError {
        pub fn reply(&self) -> Reply {
            let code = match self {
                WindowError::BadRequest(_) => StatusCode::BAD_REQUEST,
                WindowError::NotFound(_) => StatusCode::NOT_FOUND,
                WindowError::Conflict(_) => StatusCode::CONFLICT,
                WindowError::Cluster(_) => StatusCode::BAD_GATEWAY,
            };
            (code, Json(json!({ "error": self.to_string() })))
        }
    }

    fn cluster(e: impl std::fmt::Display) -> WindowError {
        WindowError::Cluster(e.to_string())
    }

    pub async fn list_windows(client: kube::Client, ns: &str) -> Result<Vec<Window>, WindowError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        let lp = ListParams::default().labels(&format!("{TYPE_LABEL}={TYPE_VALUE}"));
        let mut out: Vec<Window> = cms
            .list(&lp)
            .await
            .map_err(cluster)?
            .items
            .iter()
            .filter_map(|cm| from_data(cm.data.as_ref()?))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn get_window(client: kube::Client, ns: &str, name: &str) -> Result<Window, WindowError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        match cms.get_opt(&cm_name(name)).await {
            Ok(Some(cm)) => cm
                .data
                .as_ref()
                .and_then(from_data)
                .ok_or_else(|| cluster(format!("Maintenance window '{name}' is unreadable"))),
            Ok(None) => Err(WindowError::NotFound(format!(
                "No maintenance window named '{name}'"
            ))),
            Err(e) => Err(cluster(e)),
        }
    }

    pub async fn save_window(
        client: kube::Client,
        ns: &str,
        input: &WindowInput,
        actor: &str,
        replace: bool,
    ) -> Result<Window, WindowError> {
        let mut w = validate(input, actor, Utc::now()).map_err(WindowError::BadRequest)?;
        let cms: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
        if replace {
            let old = get_window(client, ns, &w.name).await?;
            w.created_at = old.created_at;
            w.created_by = old.created_by;
            let patch = json!({ "data": to_data(&w) });
            cms.patch(
                &cm_name(&w.name),
                &kube::api::PatchParams::default(),
                &kube::api::Patch::Merge(&patch),
            )
            .await
            .map_err(cluster)?;
            return Ok(w);
        }
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(cm_name(&w.name)),
                namespace: Some(ns.to_string()),
                labels: Some(BTreeMap::from([(
                    TYPE_LABEL.to_string(),
                    TYPE_VALUE.to_string(),
                )])),
                ..Default::default()
            },
            data: Some(to_data(&w)),
            ..Default::default()
        };
        match cms.create(&PostParams::default(), &cm).await {
            Ok(_) => Ok(w),
            Err(kube::Error::Api(e)) if e.code == 409 => Err(WindowError::Conflict(format!(
                "A maintenance window named '{}' already exists",
                w.name
            ))),
            Err(e) => Err(cluster(e)),
        }
    }

    pub async fn delete_window(
        client: kube::Client,
        ns: &str,
        name: &str,
    ) -> Result<(), WindowError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        match cms.delete(&cm_name(name), &Default::default()).await {
            Ok(_) => Ok(()),
            Err(kube::Error::Api(e)) if e.code == 404 => Err(WindowError::NotFound(format!(
                "No maintenance window named '{name}'"
            ))),
            Err(e) => Err(cluster(e)),
        }
    }

    /// The policy; absent means advisory. An unreadable policy is an error, never a silent default.
    pub async fn get_mode(client: kube::Client, ns: &str) -> Result<(Mode, Value), WindowError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        match cms.get_opt(POLICY_CM).await {
            Ok(Some(cm)) => {
                let d = cm.data.unwrap_or_default();
                let mode = d
                    .get("mode")
                    .and_then(|m| Mode::parse(m))
                    .ok_or_else(|| cluster(format!("ConfigMap {POLICY_CM} has no valid mode")))?;
                Ok((
                    mode,
                    json!({ "updatedBy": d.get("updated-by"), "updatedAt": d.get("updated-at") }),
                ))
            }
            Ok(None) => Ok((
                Mode::Advisory,
                json!({ "updatedBy": null, "updatedAt": null }),
            )),
            Err(e) => Err(cluster(e)),
        }
    }

    pub async fn set_mode(
        client: kube::Client,
        ns: &str,
        mode: Mode,
        actor: &str,
    ) -> Result<(), WindowError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        let data = BTreeMap::from([
            ("mode".to_string(), mode.word().to_string()),
            ("updated-by".to_string(), actor.to_string()),
            ("updated-at".to_string(), Utc::now().to_rfc3339()),
        ]);
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(POLICY_CM.to_string()),
                namespace: Some(ns.to_string()),
                ..Default::default()
            },
            data: Some(data.clone()),
            ..Default::default()
        };
        match cms.create(&PostParams::default(), &cm).await {
            Ok(_) => Ok(()),
            Err(kube::Error::Api(e)) if e.code == 409 => {
                let patch = json!({ "data": data });
                cms.patch(
                    POLICY_CM,
                    &kube::api::PatchParams::default(),
                    &kube::api::Patch::Merge(&patch),
                )
                .await
                .map(|_| ())
                .map_err(cluster)
            }
            Err(e) => Err(cluster(e)),
        }
    }

    /// The answer to "may this change happen now?" for a target.
    pub async fn window_decision(
        client: kube::Client,
        ns: &str,
        t: &Target,
        now: DateTime<Utc>,
    ) -> Result<Decision, WindowError> {
        let (mode, _) = get_mode(client.clone(), ns).await?;
        let windows = list_windows(client, ns).await?;
        Ok(evaluate(&windows, t, mode, now))
    }

    async fn context(state: &SharedState) -> (kube::Client, String) {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    }

    async fn list(State(state): State<SharedState>) -> Reply {
        let (c, ns) = context(&state).await;
        let (mode, meta) = match get_mode(c.clone(), &ns).await {
            Ok(m) => m,
            Err(e) => return e.reply(),
        };
        match list_windows(c, &ns).await {
            Ok(ws) => {
                let now = Utc::now();
                let rows: Vec<Value> = ws
                    .iter()
                    .map(|w| {
                        let occ = occurrences(w, now);
                        let open = occ.iter().find(|o| o.start <= now && now < o.end);
                        let next = occ.iter().filter(|o| o.start > now).min_by_key(|o| o.start);
                        json!({ "window": w, "openNow": open.is_some() && w.enabled,
                                "current": open, "next": next })
                    })
                    .collect();
                (
                    StatusCode::OK,
                    Json(
                        json!({ "windows": rows, "mode": mode, "policy": meta, "notice": NOTICE, "now": now.to_rfc3339() }),
                    ),
                )
            }
            Err(e) => e.reply(),
        }
    }

    fn actor(ctx: &AuthContext) -> String {
        ctx.subject.clone()
    }

    async fn create(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Json(input): Json<WindowInput>,
    ) -> Reply {
        let (c, ns) = context(&state).await;
        match save_window(c, &ns, &input, &actor(&ctx), false).await {
            Ok(w) => (StatusCode::CREATED, Json(json!({ "window": w }))),
            Err(e) => e.reply(),
        }
    }

    async fn show(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (c, ns) = context(&state).await;
        match get_window(c, &ns, &name).await {
            Ok(w) => (StatusCode::OK, Json(json!({ "window": w }))),
            Err(e) => e.reply(),
        }
    }

    async fn update(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Path(name): Path<String>,
        Json(mut input): Json<WindowInput>,
    ) -> Reply {
        input.name = name;
        let (c, ns) = context(&state).await;
        match save_window(c, &ns, &input, &actor(&ctx), true).await {
            Ok(w) => (StatusCode::OK, Json(json!({ "window": w }))),
            Err(e) => e.reply(),
        }
    }

    async fn remove(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (c, ns) = context(&state).await;
        match delete_window(c, &ns, &name).await {
            Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
            Err(e) => e.reply(),
        }
    }

    #[derive(Debug, Deserialize, Default)]
    struct CheckQuery {
        namespace: Option<String>,
        node: Option<String>,
        /// Repeatable `k=v`; read from the raw query because serde_urlencoded does not repeat keys.
        #[serde(default)]
        label: Option<String>,
    }

    pub fn parse_labels(raw: Option<&str>) -> Result<BTreeMap<String, String>, String> {
        let mut out = BTreeMap::new();
        for part in raw
            .unwrap_or_default()
            .split(',')
            .filter(|p| !p.trim().is_empty())
        {
            let (k, v) = part
                .split_once('=')
                .ok_or_else(|| format!("label '{part}' must be key=value"))?;
            out.insert(k.trim().to_string(), v.trim().to_string());
        }
        Ok(out)
    }

    async fn check(State(state): State<SharedState>, Query(q): Query<CheckQuery>) -> Reply {
        let labels = match parse_labels(q.label.as_deref()) {
            Ok(l) => l,
            Err(e) => return WindowError::BadRequest(e).reply(),
        };
        let t = Target {
            namespace: q.namespace.filter(|s| !s.is_empty()),
            node: q.node.filter(|s| !s.is_empty()),
            labels,
        };
        let (c, ns) = context(&state).await;
        match window_decision(c, &ns, &t, Utc::now()).await {
            Ok(d) => (
                StatusCode::OK,
                Json(json!({ "decision": d, "notice": NOTICE })),
            ),
            Err(e) => e.reply(),
        }
    }

    async fn policy_get(State(state): State<SharedState>) -> Reply {
        let (c, ns) = context(&state).await;
        match get_mode(c, &ns).await {
            Ok((m, meta)) => (
                StatusCode::OK,
                Json(json!({ "mode": m, "policy": meta, "notice": NOTICE })),
            ),
            Err(e) => e.reply(),
        }
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PolicyBody {
        mode: String,
    }

    async fn policy_put(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Json(b): Json<PolicyBody>,
    ) -> Reply {
        let Some(mode) = Mode::parse(&b.mode) else {
            return WindowError::BadRequest("mode must be 'advisory' or 'enforce'".into()).reply();
        };
        let (c, ns) = context(&state).await;
        match set_mode(c, &ns, mode, &actor(&ctx)).await {
            Ok(()) => (
                StatusCode::OK,
                Json(json!({ "mode": mode, "notice": NOTICE })),
            ),
            Err(e) => e.reply(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn recurring(name: &str, tz: &str, days: &[&str], start: &str, minutes: u32) -> Window {
        validate(
            &WindowInput {
                name: name.into(),
                kind: "recurring".into(),
                timezone: tz.into(),
                days: days.iter().map(|d| d.to_string()).collect(),
                start_time: start.into(),
                duration_minutes: minutes,
                ..Default::default()
            },
            "alice",
            at("2026-01-01T00:00:00Z"),
        )
        .unwrap()
    }

    #[test]
    fn a_recurring_window_is_read_in_its_own_time_zone() {
        // Saturday 22:00 India time is 16:30 UTC; two hours long.
        let w = recurring("sat-night", "Asia/Kolkata", &["sat"], "22:00", 120);
        let d = |now| {
            evaluate(
                std::slice::from_ref(&w),
                &Target::default(),
                Mode::Enforce,
                at(now),
            )
        };
        // 2026-01-03 is a Saturday.
        assert!(d("2026-01-03T16:45:00Z").allowed);
        assert!(!d("2026-01-03T16:15:00Z").allowed);
        assert!(!d("2026-01-03T18:31:00Z").allowed);
        assert!(d("2026-01-03T16:15:00Z").would_block);
        assert_eq!(
            d("2026-01-03T16:15:00Z").next.unwrap().starts_at,
            "2026-01-03T16:30:00+00:00"
        );
    }

    #[test]
    fn a_window_may_run_past_midnight() {
        let w = recurring("fri-late", "UTC", &["fri"], "23:00", 180);
        let d = |now| {
            evaluate(
                std::slice::from_ref(&w),
                &Target::default(),
                Mode::Enforce,
                at(now),
            )
            .allowed
        };
        // 2026-01-02 is a Friday; the window runs into Saturday 02:00.
        assert!(d("2026-01-03T01:30:00Z"));
        assert!(!d("2026-01-03T02:00:00Z"));
    }

    #[test]
    fn daylight_saving_moves_the_utc_time() {
        let w = recurring("ny", "America/New_York", &["sun"], "02:30", 60);
        let start = |now| {
            evaluate(
                std::slice::from_ref(&w),
                &Target::default(),
                Mode::Enforce,
                at(now),
            )
            .next
            .unwrap()
            .starts_at
        };
        // Winter Sunday 2026-01-04: UTC-5. Summer Sunday 2026-07-05: UTC-4.
        assert_eq!(start("2026-01-03T00:00:00Z"), "2026-01-04T07:30:00+00:00");
        assert_eq!(start("2026-07-04T00:00:00Z"), "2026-07-05T06:30:00+00:00");
    }

    #[test]
    fn a_one_off_window_takes_a_local_time_or_an_instant() {
        let mk = |a: &str, b: &str| {
            validate(
                &WindowInput {
                    name: "once".into(),
                    kind: "oneoff".into(),
                    timezone: "Europe/Berlin".into(),
                    starts_at: a.into(),
                    ends_at: b.into(),
                    ..Default::default()
                },
                "alice",
                at("2026-01-01T00:00:00Z"),
            )
        };
        let w = mk("2026-02-01T22:00", "2026-02-02T02:00").unwrap();
        assert_eq!(w.starts_at, "2026-02-01T21:00:00+00:00");
        let w2 = mk("2026-02-01T22:00:00+05:30", "2026-02-02T02:00:00+05:30").unwrap();
        assert_eq!(w2.starts_at, "2026-02-01T16:30:00+00:00");
        assert!(mk("2026-02-02T02:00", "2026-02-01T22:00").is_err());
        assert!(mk("2026-02-01T00:00", "2026-04-01T00:00").is_err());
        assert!(mk("nonsense", "2026-02-01T00:00").is_err());
    }

    #[test]
    fn nothing_covering_a_change_means_nothing_restricts_it() {
        let mut w = recurring("prod-only", "UTC", &["sat"], "22:00", 60);
        w.scope.namespaces = vec!["prod".into()];
        let t = |ns: &str| Target {
            namespace: Some(ns.into()),
            ..Default::default()
        };
        let now = at("2026-01-05T12:00:00Z"); // a Monday
        let dev = evaluate(std::slice::from_ref(&w), &t("dev"), Mode::Enforce, now);
        assert!(dev.allowed && !dev.covered && !dev.would_block);
        let prod = evaluate(&[w], &t("prod"), Mode::Enforce, now);
        assert!(!prod.allowed && prod.covered && prod.would_block);
        assert!(prod.next.is_some());
    }

    #[test]
    fn advisory_mode_never_blocks() {
        let w = recurring("sat", "UTC", &["sat"], "22:00", 60);
        let d = evaluate(
            &[w],
            &Target::default(),
            Mode::Advisory,
            at("2026-01-05T12:00:00Z"),
        );
        assert!(!d.allowed);
        assert!(!d.would_block);
    }

    #[test]
    fn scope_matches_labels_and_nodes() {
        let mut w = recurring("db", "UTC", &[], "00:00", 60);
        w.scope.labels = BTreeMap::from([("tier".into(), "db".into())]);
        w.scope.nodes = vec!["n1".into()];
        let mut t = Target {
            node: Some("n1".into()),
            labels: BTreeMap::from([("tier".into(), "db".into())]),
            ..Default::default()
        };
        assert!(covers(&w, &t));
        t.node = Some("n2".into());
        assert!(!covers(&w, &t));
        t.node = None;
        assert!(!covers(&w, &t));
        t.node = Some("n1".into());
        t.labels.insert("tier".into(), "web".into());
        assert!(!covers(&w, &t));
    }

    #[test]
    fn a_disabled_window_covers_nothing() {
        let mut w = recurring("sat", "UTC", &["sat"], "22:00", 60);
        w.enabled = false;
        let d = evaluate(
            &[w],
            &Target::default(),
            Mode::Enforce,
            at("2026-01-05T12:00:00Z"),
        );
        assert!(d.allowed && !d.covered);
    }

    #[test]
    fn bad_input_is_refused() {
        let base = || WindowInput {
            name: "w".into(),
            kind: "recurring".into(),
            start_time: "22:00".into(),
            duration_minutes: 60,
            ..Default::default()
        };
        let now = at("2026-01-01T00:00:00Z");
        assert!(validate(&base(), "a", now).is_ok());
        let mut i = base();
        i.timezone = "Mars/Olympus".into();
        assert!(validate(&i, "a", now).is_err());
        let mut i = base();
        i.start_time = "25:00".into();
        assert!(validate(&i, "a", now).is_err());
        let mut i = base();
        i.duration_minutes = 0;
        assert!(validate(&i, "a", now).is_err());
        let mut i = base();
        i.days = vec!["funday".into()];
        assert!(validate(&i, "a", now).is_err());
        let mut i = base();
        i.name = "Bad Name".into();
        assert!(validate(&i, "a", now).is_err());
        let mut i = base();
        i.kind = "weekly".into();
        assert!(validate(&i, "a", now).is_err());
    }

    #[test]
    fn data_round_trips() {
        let w = recurring("rt", "Asia/Tokyo", &["mon", "wed"], "01:15", 30);
        assert_eq!(from_data(&to_data(&w)), Some(w));
    }

    #[test]
    fn modes_parse() {
        assert_eq!(Mode::parse("enforce"), Some(Mode::Enforce));
        assert_eq!(Mode::parse(" advisory "), Some(Mode::Advisory));
        assert_eq!(Mode::parse("strict"), None);
        assert_eq!(Mode::default(), Mode::Advisory);
    }
}
