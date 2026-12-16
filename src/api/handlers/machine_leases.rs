// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Machine leases: a machine that is only needed for a while carries an expiry on its Machine object, and
//! a background reaper stops (or, if explicitly allowed, deletes) it once that time has passed.
//!
//! * `veyron.io/expires-at`: RFC 3339 time the lease ends.
//! * `veyron.io/lease-action`: `stop` (default) or `delete`. Delete is opt-in twice: setting it needs an
//!   admin and an explicit confirmation, and the reaper only deletes when the operator has set
//!   `VEYRON_LEASE_ALLOW_DELETE=true` on veyron-api; otherwise it stops the machine instead and says so.
//!
//! The reaper runs in the leader-guarded loop that also runs self-healing and power schedules, so one
//! replica acts. Before it touches a machine it writes `veyron.io/lease-last-reaped` on it (the claim),
//! and it will not try again for [`RETRY_AFTER_MINUTES`], so a failing stop is not retried every minute.
//! It never acts on a machine labelled protected, nor in a namespace listed in `VEYRON_LEASE_SKIP_NAMESPACES`
//! (comma-separated; infrastructure namespaces such as `fresh-1` belong there) or one of the built-in
//! system namespaces. A reaped lease is audited and sent to the notification channels.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const EXPIRES_ANNOTATION: &str = "veyron.io/expires-at";
pub const ACTION_ANNOTATION: &str = "veyron.io/lease-action";
pub const REAPED_ANNOTATION: &str = "veyron.io/lease-last-reaped";
/// Same label as machine groups use: a protected machine is never reaped.
pub const PROTECTED_LABEL: &str = "veyron.io/protected";
pub const RETRY_AFTER_MINUTES: i64 = 10;
/// Namespaces the reaper never touches, whatever the environment says.
const BUILT_IN_SKIP: &[&str] = &["kube-system", "kube-public", "kube-node-lease"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeaseAction {
    Stop,
    Delete,
}

impl LeaseAction {
    pub fn word(self) -> &'static str {
        match self {
            LeaseAction::Stop => "stop",
            LeaseAction::Delete => "delete",
        }
    }
    pub fn parse(s: &str) -> Option<LeaseAction> {
        match s.trim() {
            "stop" => Some(LeaseAction::Stop),
            "delete" => Some(LeaseAction::Delete),
            _ => None,
        }
    }
}

/// What the reaper may do. Read from the environment once per tick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub skip_namespaces: BTreeSet<String>,
    pub allow_delete: bool,
}

impl Config {
    pub fn from_values(
        skip: Option<&str>,
        allow_delete: Option<&str>,
        api_namespace: &str,
    ) -> Config {
        let mut skip_namespaces: BTreeSet<String> =
            BUILT_IN_SKIP.iter().map(|s| s.to_string()).collect();
        skip_namespaces.insert(api_namespace.to_string());
        skip_namespaces.extend(
            skip.unwrap_or("")
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        );
        Config {
            skip_namespaces,
            allow_delete: matches!(
                allow_delete
                    .map(|v| v.trim().to_ascii_lowercase())
                    .as_deref(),
                Some("1" | "true" | "yes")
            ),
        }
    }

    pub fn from_env(api_namespace: &str) -> Config {
        Config::from_values(
            std::env::var("VEYRON_LEASE_SKIP_NAMESPACES")
                .ok()
                .as_deref(),
            std::env::var("VEYRON_LEASE_ALLOW_DELETE").ok().as_deref(),
            api_namespace,
        )
    }
}

/// How often the reaper runs: `VEYRON_LEASE_REAP_INTERVAL_SECS`, default 60, `0` turns it off. It runs in
/// the 60-second leader loop, so a shorter interval than 60 is not honoured.
pub fn reap_interval_secs(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse().ok()).unwrap_or(60)
}

/// The time source, so the reaper can be tested without waiting.
pub trait Clock: Sync {
    fn now(&self) -> DateTime<Utc>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// What the reaper needs to know about a Machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineView {
    pub namespace: String,
    pub name: String,
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
    /// Powered off already (`Stopped` or `Halted`).
    pub off: bool,
}

pub fn view_of(m: &crate::kairon::Machine) -> MachineView {
    MachineView {
        namespace: m.namespace().to_string(),
        name: m.name().to_string(),
        labels: m.metadata.labels.clone().unwrap_or_default(),
        annotations: m.metadata.annotations.clone().unwrap_or_default(),
        off: m.is_stopped(),
    }
}

pub fn is_protected(labels: &BTreeMap<String, String>) -> bool {
    labels
        .get(PROTECTED_LABEL)
        .is_some_and(|v| !matches!(v.to_ascii_lowercase().as_str(), "false" | "0" | "no" | ""))
}

/// Where a machine's lease stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    NoLease,
    Active {
        expires_at: DateTime<Utc>,
    },
    /// The annotations cannot be read; the reaper leaves the machine alone.
    Invalid(String),
    /// Expired, but this machine is exempt, or already off, or tried a moment ago.
    Skip(String),
    /// Expired: do this. `downgraded` when delete was asked for but is not enabled.
    Act {
        action: LeaseAction,
        downgraded: bool,
    },
}

pub fn expiry_of(annotations: &BTreeMap<String, String>) -> Result<Option<DateTime<Utc>>, String> {
    match annotations.get(EXPIRES_ANNOTATION).map(|s| s.trim()) {
        None | Some("") => Ok(None),
        Some(v) => DateTime::parse_from_rfc3339(v)
            .map(|t| Some(t.with_timezone(&Utc)))
            .map_err(|_| format!("{EXPIRES_ANNOTATION} '{v}' is not an RFC 3339 time")),
    }
}

pub fn action_of(annotations: &BTreeMap<String, String>) -> Result<LeaseAction, String> {
    match annotations.get(ACTION_ANNOTATION) {
        None => Ok(LeaseAction::Stop),
        Some(v) if v.trim().is_empty() => Ok(LeaseAction::Stop),
        Some(v) => LeaseAction::parse(v)
            .ok_or_else(|| format!("{ACTION_ANNOTATION} '{v}' is not stop or delete")),
    }
}

pub fn decide(now: DateTime<Utc>, m: &MachineView, cfg: &Config) -> Decision {
    let expires_at = match expiry_of(&m.annotations) {
        Ok(None) => return Decision::NoLease,
        Ok(Some(t)) => t,
        Err(e) => return Decision::Invalid(e),
    };
    let action = match action_of(&m.annotations) {
        Ok(a) => a,
        Err(e) => return Decision::Invalid(e),
    };
    if now < expires_at {
        return Decision::Active { expires_at };
    }
    if is_protected(&m.labels) {
        return Decision::Skip(format!("labelled {PROTECTED_LABEL}"));
    }
    if cfg.skip_namespaces.contains(&m.namespace) {
        return Decision::Skip(format!("namespace {} is not reaped", m.namespace));
    }
    if let Some(last) = m
        .annotations
        .get(REAPED_ANNOTATION)
        .and_then(|v| v.split('|').next())
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        && now - last.with_timezone(&Utc) < Duration::minutes(RETRY_AFTER_MINUTES)
    {
        return Decision::Skip("tried a moment ago".into());
    }
    let (action, downgraded) = match action {
        LeaseAction::Delete if !cfg.allow_delete => (LeaseAction::Stop, true),
        a => (a, false),
    };
    if action == LeaseAction::Stop && m.off {
        return Decision::Skip("already stopped".into());
    }
    Decision::Act { action, downgraded }
}

/// What the reaper did to one machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaped {
    pub namespace: String,
    pub name: String,
    pub action: LeaseAction,
    pub downgraded: bool,
    pub expired_at: DateTime<Utc>,
    pub result: Result<(), String>,
}

/// One pass over `machines`: every expired, non-exempt machine is handed to `act`, in order. Pure apart
/// from `act`, so a test can drive it with a fake clock and a fake executor.
pub async fn reap<F, Fut>(
    machines: &[MachineView],
    clock: &dyn Clock,
    cfg: &Config,
    act: F,
) -> Vec<Reaped>
where
    F: Fn(MachineView, LeaseAction) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let now = clock.now();
    let mut out = Vec::new();
    for m in machines {
        let Decision::Act { action, downgraded } = decide(now, m, cfg) else {
            continue;
        };
        let expired_at = expiry_of(&m.annotations).ok().flatten().unwrap_or(now);
        let result = act(m.clone(), action).await;
        out.push(Reaped {
            namespace: m.namespace.clone(),
            name: m.name.clone(),
            action,
            downgraded,
            expired_at,
            result,
        });
    }
    out
}

// ------------------------------------------------------------------ lease edits

/// A change to a machine's lease.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseRequest {
    /// An RFC 3339 time. Or `hours` / `minutes` from now (or, for extend, from the current expiry).
    pub expires_at: Option<String>,
    pub hours: Option<f64>,
    pub minutes: Option<i64>,
    /// `stop` (default) or `delete`.
    pub action: Option<String>,
    /// Must be true to ask for `delete`.
    #[serde(default)]
    pub confirm_delete: bool,
}

pub const MAX_LEASE_DAYS: i64 = 366;

/// The new expiry. `base` is `now` for a new lease and the later of now and the old expiry for an extension.
pub fn new_expiry(
    req: &LeaseRequest,
    now: DateTime<Utc>,
    base: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    let t = if let Some(at) = req.expires_at.as_deref().filter(|s| !s.is_empty()) {
        DateTime::parse_from_rfc3339(at)
            .map_err(|_| "expiresAt is an RFC 3339 time, such as 2026-12-20T18:00:00Z".to_string())?
            .with_timezone(&Utc)
    } else {
        let mins = match (req.hours, req.minutes) {
            (Some(h), None) if h > 0.0 && h.is_finite() => (h * 60.0).round() as i64,
            (None, Some(m)) if m > 0 => m,
            _ => return Err("Give expiresAt, or a positive number of hours or minutes".into()),
        };
        base + Duration::minutes(mins)
    };
    if t <= now {
        return Err("That time has already passed".into());
    }
    if t - now > Duration::days(MAX_LEASE_DAYS) {
        return Err(format!("A lease is at most {MAX_LEASE_DAYS} days"));
    }
    Ok(t)
}

/// The annotation patch for a set or extend. `None` values are removed.
pub fn lease_patch(expiry: DateTime<Utc>, action: Option<LeaseAction>) -> serde_json::Value {
    let mut a = serde_json::Map::new();
    a.insert(
        EXPIRES_ANNOTATION.into(),
        expiry
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            .into(),
    );
    match action {
        Some(LeaseAction::Delete) => a.insert(ACTION_ANNOTATION.into(), "delete".into()),
        Some(LeaseAction::Stop) => a.insert(ACTION_ANNOTATION.into(), "stop".into()),
        None => None,
    };
    // A new expiry starts a fresh attempt.
    a.insert(REAPED_ANNOTATION.into(), serde_json::Value::Null);
    serde_json::json!({ "metadata": { "annotations": a } })
}

pub fn clear_patch() -> serde_json::Value {
    serde_json::json!({ "metadata": { "annotations": {
        EXPIRES_ANNOTATION: null, ACTION_ANNOTATION: null, REAPED_ANNOTATION: null
    } } })
}

/// One machine's lease as the API and console show it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LeaseView {
    pub namespace: String,
    pub name: String,
    pub expires_at: Option<String>,
    pub action: String,
    /// `active`, `expired`, `invalid`.
    pub state: String,
    pub seconds_left: Option<i64>,
    pub protected: bool,
    /// Why an expired lease is not acted on (protected, skipped namespace, already stopped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reaped: Option<String>,
}

/// The lease on `m`, or `None` when it has no expiry annotation at all.
pub fn lease_view(now: DateTime<Utc>, m: &MachineView, cfg: &Config) -> Option<LeaseView> {
    let raw = m.annotations.get(EXPIRES_ANNOTATION)?;
    let (state, note, left, action) = match decide(now, m, cfg) {
        Decision::NoLease => return None,
        Decision::Active { expires_at } => {
            ("active", None, Some((expires_at - now).num_seconds()), None)
        }
        Decision::Invalid(e) => ("invalid", Some(e), None, None),
        Decision::Skip(why) => ("expired", Some(why), Some(0), None),
        Decision::Act { action, downgraded } => (
            "expired",
            downgraded
                .then(|| "Delete is not enabled on this server: it will be stopped".to_string()),
            Some(0),
            Some(action),
        ),
    };
    Some(LeaseView {
        namespace: m.namespace.clone(),
        name: m.name.clone(),
        expires_at: Some(raw.clone()),
        action: action_of(&m.annotations)
            .map(|a| a.word())
            .unwrap_or(action.map_or("stop", |a| a.word()))
            .to_string(),
        state: state.into(),
        seconds_left: left,
        protected: is_protected(&m.labels),
        note,
        last_reaped: m.annotations.get(REAPED_ANNOTATION).cloned(),
    })
}

#[cfg(feature = "web")]
pub use http::{clear_lease, list_leases, reaper_tick, router, set_lease};

#[cfg(feature = "web")]
mod http {
    use super::*;
    use crate::api::auth_context::AuthContext;
    use crate::api::http_server::web::{ApiRole, SharedState};
    use crate::kairon::Machine;
    use crate::kube::KubeClient;
    use axum::{
        Extension, Json, Router,
        extract::{Path, Query, State},
        http::StatusCode,
        routing::{get, post},
    };
    use kube::api::{Api, Patch, PatchParams};
    use serde_json::{Value, json};

    type Reply = (StatusCode, Json<Value>);

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/machines/leases", get(list))
            .route(
                "/machines/:ns/:name/lease",
                axum::routing::put(set).delete(clear),
            )
            .route("/machines/:ns/:name/lease/extend", post(extend))
            .with_state(state)
    }

    fn err(code: StatusCode, msg: impl ToString) -> Reply {
        (code, Json(json!({ "error": msg.to_string() })))
    }

    #[derive(Debug)]
    pub enum LeaseError {
        BadRequest(String),
        NotFound(String),
        Forbidden(String),
        Cluster(String),
    }

    impl std::fmt::Display for LeaseError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let (LeaseError::BadRequest(m)
            | LeaseError::NotFound(m)
            | LeaseError::Forbidden(m)
            | LeaseError::Cluster(m)) = self;
            f.write_str(m)
        }
    }

    impl std::error::Error for LeaseError {}

    impl LeaseError {
        fn reply(&self) -> Reply {
            let code = match self {
                LeaseError::BadRequest(_) => StatusCode::BAD_REQUEST,
                LeaseError::NotFound(_) => StatusCode::NOT_FOUND,
                LeaseError::Forbidden(_) => StatusCode::FORBIDDEN,
                LeaseError::Cluster(_) => StatusCode::BAD_GATEWAY,
            };
            err(code, self)
        }
    }

    async fn get_machine(
        client: &kube::Client,
        ns: &str,
        name: &str,
    ) -> Result<Machine, LeaseError> {
        match Api::<Machine>::namespaced(client.clone(), ns)
            .get_opt(name)
            .await
        {
            Ok(Some(m)) => Ok(m),
            Ok(None) => Err(LeaseError::NotFound(format!("No machine {ns}/{name}"))),
            Err(e) => Err(LeaseError::Cluster(e.to_string())),
        }
    }

    async fn patch(
        client: &kube::Client,
        ns: &str,
        name: &str,
        body: &Value,
    ) -> Result<(), LeaseError> {
        Api::<Machine>::namespaced(client.clone(), ns)
            .patch(name, &PatchParams::default(), &Patch::Merge(body))
            .await
            .map(|_| ())
            .map_err(|e| LeaseError::Cluster(e.to_string()))
    }

    /// Sets (or with `extend`, lengthens) a machine's lease. `may_delete` is whether the caller may ask for
    /// the delete action (an admin, or the CLI with `--allow-delete`).
    pub async fn set_lease(
        client: &kube::Client,
        ns: &str,
        name: &str,
        req: &LeaseRequest,
        extend: bool,
        may_delete: bool,
    ) -> Result<LeaseView, LeaseError> {
        let now = Utc::now();
        let m = get_machine(client, ns, name).await?;
        let view = view_of(&m);
        let action = match req.action.as_deref().filter(|s| !s.is_empty()) {
            None => None,
            Some(a) => Some(
                LeaseAction::parse(a)
                    .ok_or_else(|| LeaseError::BadRequest("The action is stop or delete".into()))?,
            ),
        };
        if action == Some(LeaseAction::Delete) {
            if !req.confirm_delete {
                return Err(LeaseError::BadRequest(
                    "A delete lease deletes the machine and its disk when it ends: send confirmDelete: true".into(),
                ));
            }
            if !may_delete {
                return Err(LeaseError::Forbidden(
                    "Only an admin may set a lease that deletes".into(),
                ));
            }
        }
        // Whoever extends cannot sneak a delete in: the existing action stays unless one is given.
        let base = if extend {
            match expiry_of(&view.annotations).map_err(LeaseError::BadRequest)? {
                Some(t) if t > now => t,
                Some(_) => now,
                None => {
                    return Err(LeaseError::BadRequest(
                        "That machine has no lease to extend".into(),
                    ));
                }
            }
        } else {
            now
        };
        let expiry = new_expiry(req, now, base).map_err(LeaseError::BadRequest)?;
        patch(client, ns, name, &lease_patch(expiry, action)).await?;
        let mut after = view;
        after.annotations.insert(
            EXPIRES_ANNOTATION.into(),
            expiry.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        );
        if let Some(a) = action {
            after
                .annotations
                .insert(ACTION_ANNOTATION.into(), a.word().into());
        }
        after.annotations.remove(REAPED_ANNOTATION);
        Ok(lease_view(now, &after, &Config::from_env("")).expect("a lease was just set"))
    }

    pub async fn clear_lease(
        client: &kube::Client,
        ns: &str,
        name: &str,
    ) -> Result<(), LeaseError> {
        get_machine(client, ns, name).await?;
        patch(client, ns, name, &clear_patch()).await
    }

    /// Every machine that has a lease annotation, soonest first.
    pub async fn list_leases(
        kube: &KubeClient,
        scope: &str,
        api_ns: &str,
    ) -> Result<Vec<LeaseView>, LeaseError> {
        let machines = crate::api::vm_backend::list_machines(kube, scope)
            .await
            .map_err(|e| LeaseError::Cluster(format!("{e:#}")))?;
        let (now, cfg) = (Utc::now(), Config::from_env(api_ns));
        let mut out: Vec<LeaseView> = machines
            .iter()
            .filter_map(|m| lease_view(now, &view_of(m), &cfg))
            .collect();
        out.sort_by_key(|l| {
            (
                l.seconds_left.unwrap_or(i64::MAX),
                l.namespace.clone(),
                l.name.clone(),
            )
        });
        Ok(out)
    }

    #[derive(Deserialize)]
    struct Q {
        namespace: Option<String>,
    }

    async fn list(State(state): State<SharedState>, Query(q): Query<Q>) -> Reply {
        let (kube, api_ns) = {
            let s = state.read().await;
            (s.kube_client.clone(), s.namespace.clone())
        };
        let scope = crate::api::handlers::namespace_scope::resolve_opt(q.namespace, "all");
        match list_leases(&kube, &scope, &api_ns).await {
            Ok(l) => (StatusCode::OK, Json(json!({ "leases": l }))),
            Err(e) => e.reply(),
        }
    }

    async fn set(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Path((ns, name)): Path<(String, String)>,
        Json(req): Json<LeaseRequest>,
    ) -> Reply {
        let client = state.read().await.kube_client.client();
        match set_lease(
            &client,
            &ns,
            &name,
            &req,
            false,
            ctx.allows(&ApiRole::Admin),
        )
        .await
        {
            Ok(l) => (StatusCode::OK, Json(json!({ "lease": l }))),
            Err(e) => e.reply(),
        }
    }

    async fn extend(
        State(state): State<SharedState>,
        Extension(ctx): Extension<AuthContext>,
        Path((ns, name)): Path<(String, String)>,
        Json(req): Json<LeaseRequest>,
    ) -> Reply {
        let client = state.read().await.kube_client.client();
        match set_lease(&client, &ns, &name, &req, true, ctx.allows(&ApiRole::Admin)).await {
            Ok(l) => (StatusCode::OK, Json(json!({ "lease": l }))),
            Err(e) => e.reply(),
        }
    }

    async fn clear(
        State(state): State<SharedState>,
        Path((ns, name)): Path<(String, String)>,
    ) -> Reply {
        let client = state.read().await.kube_client.client();
        match clear_lease(&client, &ns, &name).await {
            Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
            Err(e) => e.reply(),
        }
    }

    // ------------------------------------------------------------------ the reaper

    static LAST_RUN: std::sync::Mutex<Option<DateTime<Utc>>> = std::sync::Mutex::new(None);

    /// One reaper pass. Called from the leader's loop every minute; it does nothing when the interval
    /// (`VEYRON_LEASE_REAP_INTERVAL_SECS`) has not passed since its last run, or is `0`.
    pub async fn reaper_tick(kube: KubeClient, api_ns: String) -> anyhow::Result<()> {
        let secs = reap_interval_secs(
            std::env::var("VEYRON_LEASE_REAP_INTERVAL_SECS")
                .ok()
                .as_deref(),
        );
        if secs == 0 {
            return Ok(());
        }
        let now = Utc::now();
        {
            let mut last = LAST_RUN.lock().unwrap_or_else(|p| p.into_inner());
            // The 60 second loop ticks a little early now and then.
            if last.is_some_and(|l| (now - l).num_seconds() + 2 < secs as i64) {
                return Ok(());
            }
            *last = Some(now);
        }
        let machines = crate::api::vm_backend::list_machines(&kube, "all").await?;
        let views: Vec<MachineView> = machines
            .iter()
            .map(view_of)
            .filter(|v| v.annotations.contains_key(EXPIRES_ANNOTATION))
            .collect();
        if views.is_empty() {
            return Ok(());
        }
        let cfg = Config::from_env(&api_ns);
        let client = kube.client();
        let reaped = reap(&views, &SystemClock, &cfg, |m, action| {
            let (kube, client) = (kube.clone(), client.clone());
            async move {
                // Claim it first, so a failure or a change of leader does not repeat it at once.
                let claim = json!({ "metadata": { "annotations": {
                    REAPED_ANNOTATION: format!("{}|{}", Utc::now().to_rfc3339(), action.word())
                } } });
                if let Err(e) = patch(&client, &m.namespace, &m.name, &claim).await {
                    return Err(format!("could not claim it: {e}"));
                }
                match action {
                    LeaseAction::Stop => crate::api::power::stop(&kube, &m.namespace, &m.name)
                        .await
                        .map_err(|e| format!("{e:#}")),
                    LeaseAction::Delete => crate::api::vm_backend::VmBackend::for_client(&kube)
                        .delete(&m.namespace, &m.name)
                        .await
                        .map_err(|e| format!("{e:#}")),
                }
            }
        })
        .await;
        for r in &reaped {
            announce(&kube, &client, &api_ns, r).await;
        }
        Ok(())
    }

    /// Audit the outcome, and tell the notification channels when it worked (or failed).
    async fn announce(kube: &KubeClient, client: &kube::Client, api_ns: &str, r: &Reaped) {
        let word = format!("lease-{}", r.action.word());
        let why = match (&r.result, r.downgraded) {
            (Ok(()), true) => format!(
                "lease ended {}; delete is not enabled (VEYRON_LEASE_ALLOW_DELETE), so it was stopped",
                r.expired_at.to_rfc3339()
            ),
            (Ok(()), false) => format!("lease ended {}", r.expired_at.to_rfc3339()),
            (Err(e), _) => e.clone(),
        };
        crate::api::power::report(
            kube,
            &r.namespace,
            &r.name,
            &word,
            if r.result.is_ok() {
                "success"
            } else {
                "failure"
            },
            Some(&why),
        )
        .await;
        use crate::notifications::{channels, worker};
        let ev = channels::Event {
            id: format!(
                "lease/{}/{}/{}",
                r.namespace,
                r.name,
                r.expired_at.timestamp()
            ),
            name: format!(
                "Machine lease ended: {}",
                match (&r.result, r.action) {
                    (Err(_), _) => "could not act on it",
                    (_, LeaseAction::Stop) => "machine stopped",
                    (_, LeaseAction::Delete) => "machine deleted",
                }
            ),
            severity: if r.result.is_ok() {
                "warning"
            } else {
                "critical"
            }
            .into(),
            message: format!("{}/{}: {why}", r.namespace, r.name),
            object_kind: "Machine".into(),
            object_name: r.name.clone(),
            namespace: r.namespace.clone(),
            source: "veyron-lease".into(),
            fired_at: Utc::now().to_rfc3339(),
        };
        let records = worker::recipients(client, api_ns).await;
        worker::dispatch(
            client,
            api_ns,
            &records,
            &worker::Transition::Triggered(ev),
            channels::NetPolicy::from_env(),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::Mutex;

    fn at(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, h, m, 0).unwrap()
    }

    /// A clock the test moves by hand.
    struct FakeClock(Mutex<DateTime<Utc>>);
    impl FakeClock {
        fn at(t: DateTime<Utc>) -> FakeClock {
            FakeClock(Mutex::new(t))
        }
        fn set(&self, t: DateTime<Utc>) {
            *self.0.lock().unwrap() = t;
        }
    }
    impl Clock for FakeClock {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock().unwrap()
        }
    }

    fn machine(
        ns: &str,
        name: &str,
        ann: &[(&str, &str)],
        labels: &[(&str, &str)],
        off: bool,
    ) -> MachineView {
        let own = |p: &[(&str, &str)]| {
            p.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        MachineView {
            namespace: ns.into(),
            name: name.into(),
            labels: own(labels),
            annotations: own(ann),
            off,
        }
    }

    fn cfg() -> Config {
        Config::from_values(Some("fresh-1, infra"), None, "veyron-system")
    }

    #[test]
    fn a_machine_without_an_expiry_has_no_lease_and_a_bad_one_is_left_alone() {
        let m = machine("dev", "a", &[], &[], false);
        assert_eq!(decide(at(12, 0), &m, &cfg()), Decision::NoLease);
        let bad = machine("dev", "a", &[(EXPIRES_ANNOTATION, "tomorrow")], &[], false);
        assert!(matches!(
            decide(at(12, 0), &bad, &cfg()),
            Decision::Invalid(_)
        ));
        let bad_action = machine(
            "dev",
            "a",
            &[
                (EXPIRES_ANNOTATION, "2026-12-20T10:00:00Z"),
                (ACTION_ANNOTATION, "reboot"),
            ],
            &[],
            false,
        );
        assert!(matches!(
            decide(at(12, 0), &bad_action, &cfg()),
            Decision::Invalid(_)
        ));
    }

    #[test]
    fn an_expired_lease_stops_by_default_and_not_before_it_ends() {
        let m = machine(
            "dev",
            "a",
            &[(EXPIRES_ANNOTATION, "2026-12-20T12:00:00Z")],
            &[],
            false,
        );
        assert_eq!(
            decide(at(11, 59), &m, &cfg()),
            Decision::Active {
                expires_at: at(12, 0)
            }
        );
        assert_eq!(
            decide(at(12, 0), &m, &cfg()),
            Decision::Act {
                action: LeaseAction::Stop,
                downgraded: false
            }
        );
    }

    #[test]
    fn delete_needs_the_operator_to_allow_it_and_otherwise_stops() {
        let m = machine(
            "dev",
            "a",
            &[
                (EXPIRES_ANNOTATION, "2026-12-20T12:00:00Z"),
                (ACTION_ANNOTATION, "delete"),
            ],
            &[],
            false,
        );
        assert_eq!(
            decide(at(13, 0), &m, &cfg()),
            Decision::Act {
                action: LeaseAction::Stop,
                downgraded: true
            }
        );
        let allow = Config::from_values(None, Some("true"), "veyron-system");
        assert_eq!(
            decide(at(13, 0), &m, &allow),
            Decision::Act {
                action: LeaseAction::Delete,
                downgraded: false
            }
        );
        // Already stopped does not stop a delete.
        let off = MachineView { off: true, ..m };
        assert_eq!(
            decide(at(13, 0), &off, &allow),
            Decision::Act {
                action: LeaseAction::Delete,
                downgraded: false
            }
        );
    }

    #[test]
    fn protected_machines_and_infra_namespaces_are_never_touched() {
        let ann = [
            (EXPIRES_ANNOTATION, "2026-12-20T10:00:00Z"),
            (ACTION_ANNOTATION, "delete"),
        ];
        let allow = Config::from_values(Some("fresh-1"), Some("true"), "veyron-system");
        for (ns, labels) in [
            ("dev", vec![(PROTECTED_LABEL, "true")]),
            ("fresh-1", vec![]),
            ("kube-system", vec![]),
            ("veyron-system", vec![]),
        ] {
            let m = machine(ns, "a", &ann, &labels, false);
            assert!(
                matches!(decide(at(23, 0), &m, &allow), Decision::Skip(_)),
                "{ns} {labels:?}"
            );
        }
        // protected=false is not protected
        let m = machine("dev", "a", &ann, &[(PROTECTED_LABEL, "false")], false);
        assert!(matches!(
            decide(at(23, 0), &m, &allow),
            Decision::Act { .. }
        ));
    }

    #[test]
    fn an_already_stopped_machine_is_left_and_a_recent_attempt_is_not_repeated() {
        let off = machine(
            "dev",
            "a",
            &[(EXPIRES_ANNOTATION, "2026-12-20T10:00:00Z")],
            &[],
            true,
        );
        assert_eq!(
            decide(at(12, 0), &off, &cfg()),
            Decision::Skip("already stopped".into())
        );
        let tried = machine(
            "dev",
            "a",
            &[
                (EXPIRES_ANNOTATION, "2026-12-20T10:00:00Z"),
                (REAPED_ANNOTATION, "2026-12-20T11:55:00+00:00|stop"),
            ],
            &[],
            false,
        );
        assert!(matches!(
            decide(at(12, 0), &tried, &cfg()),
            Decision::Skip(_)
        ));
        assert!(
            matches!(decide(at(12, 6), &tried, &cfg()), Decision::Act { .. }),
            "after the retry wait"
        );
    }

    #[tokio::test]
    async fn the_reaper_acts_once_a_lease_ends_as_the_clock_moves() {
        let machines = vec![
            machine(
                "dev",
                "short",
                &[(EXPIRES_ANNOTATION, "2026-12-20T12:00:00Z")],
                &[],
                false,
            ),
            machine(
                "dev",
                "long",
                &[(EXPIRES_ANNOTATION, "2026-12-21T12:00:00Z")],
                &[],
                false,
            ),
            machine("dev", "none", &[], &[], false),
            machine(
                "dev",
                "kept",
                &[(EXPIRES_ANNOTATION, "2026-12-20T09:00:00Z")],
                &[(PROTECTED_LABEL, "true")],
                false,
            ),
            machine(
                "fresh-1",
                "infra",
                &[(EXPIRES_ANNOTATION, "2026-12-20T09:00:00Z")],
                &[],
                false,
            ),
            machine(
                "dev",
                "gone",
                &[(EXPIRES_ANNOTATION, "2026-12-20T09:00:00Z")],
                &[],
                true,
            ),
        ];
        let clock = FakeClock::at(at(11, 0));
        let calls: Mutex<Vec<String>> = Mutex::default();
        let run = || async {
            reap(&machines, &clock, &cfg(), |m, a| {
                calls
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}", m.name, a.word()));
                async { Ok(()) }
            })
            .await
        };
        assert!(run().await.is_empty(), "nothing has ended at 11:00");
        clock.set(at(12, 0));
        let r = run().await;
        assert_eq!(r.len(), 1);
        assert_eq!(
            (r[0].name.as_str(), r[0].action, r[0].expired_at),
            ("short", LeaseAction::Stop, at(12, 0))
        );
        assert!(r[0].result.is_ok());
        clock.set(at(23, 0) + Duration::days(1));
        let r = run().await;
        let names: Vec<_> = r.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            names,
            ["short", "long"],
            "protected, infra, off and lease-less machines are never handed over"
        );
        assert_eq!(
            *calls.lock().unwrap(),
            ["short:stop", "short:stop", "long:stop"]
        );
    }

    #[tokio::test]
    async fn a_failed_stop_is_reported_not_hidden() {
        let machines = vec![machine(
            "dev",
            "a",
            &[(EXPIRES_ANNOTATION, "2026-12-20T10:00:00Z")],
            &[],
            false,
        )];
        let clock = FakeClock::at(at(12, 0));
        let r = reap(&machines, &clock, &cfg(), |_, _| async {
            Err("boom".to_string())
        })
        .await;
        assert_eq!(r[0].result, Err("boom".into()));
    }

    #[test]
    fn environment_settings_are_read() {
        let c = Config::from_values(Some(" fresh-1 ,, infra"), Some("TRUE"), "veyron-system");
        assert!(c.allow_delete);
        for ns in ["fresh-1", "infra", "kube-system", "veyron-system"] {
            assert!(c.skip_namespaces.contains(ns), "{ns}");
        }
        assert!(!Config::from_values(None, Some("no"), "x").allow_delete);
        assert_eq!(reap_interval_secs(None), 60);
        assert_eq!(reap_interval_secs(Some("120")), 120);
        assert_eq!(reap_interval_secs(Some("0")), 0);
        assert_eq!(reap_interval_secs(Some("soon")), 60);
    }

    #[test]
    fn new_expiries_are_checked() {
        let now = at(12, 0);
        let hours = |h: f64| LeaseRequest {
            hours: Some(h),
            ..Default::default()
        };
        assert_eq!(new_expiry(&hours(2.0), now, now), Ok(at(14, 0)));
        assert_eq!(
            new_expiry(&hours(2.0), now, at(20, 0)),
            Ok(at(22, 0)),
            "extension adds to the old expiry"
        );
        assert_eq!(
            new_expiry(
                &LeaseRequest {
                    minutes: Some(30),
                    ..Default::default()
                },
                now,
                now
            ),
            Ok(at(12, 30))
        );
        assert_eq!(
            new_expiry(
                &LeaseRequest {
                    expires_at: Some("2026-12-20T18:00:00+02:00".into()),
                    ..Default::default()
                },
                now,
                now
            ),
            Ok(at(16, 0))
        );
        assert!(new_expiry(&hours(0.0), now, now).is_err());
        assert!(new_expiry(&hours(-1.0), now, now).is_err());
        assert!(new_expiry(&LeaseRequest::default(), now, now).is_err());
        assert!(
            new_expiry(
                &LeaseRequest {
                    expires_at: Some("2026-12-19T00:00:00Z".into()),
                    ..Default::default()
                },
                now,
                now
            )
            .is_err()
        );
        assert!(new_expiry(&hours(24.0 * 400.0), now, now).is_err());
        assert!(
            new_expiry(
                &LeaseRequest {
                    expires_at: Some("later".into()),
                    ..Default::default()
                },
                now,
                now
            )
            .is_err()
        );
    }

    #[test]
    fn patches_set_and_clear_the_annotations() {
        let p = lease_patch(at(14, 0), Some(LeaseAction::Delete));
        let a = &p["metadata"]["annotations"];
        assert_eq!(a[EXPIRES_ANNOTATION], "2026-12-20T14:00:00Z");
        assert_eq!(a[ACTION_ANNOTATION], "delete");
        assert!(a[REAPED_ANNOTATION].is_null());
        assert!(
            lease_patch(at(14, 0), None)["metadata"]["annotations"]
                .get(ACTION_ANNOTATION)
                .is_none()
        );
        let c = clear_patch();
        for k in [EXPIRES_ANNOTATION, ACTION_ANNOTATION, REAPED_ANNOTATION] {
            assert!(
                c["metadata"]["annotations"][k].is_null()
                    && c["metadata"]["annotations"].get(k).is_some()
            );
        }
    }

    #[test]
    fn the_lease_view_says_what_will_happen() {
        let m = machine(
            "dev",
            "a",
            &[(EXPIRES_ANNOTATION, "2026-12-20T14:00:00Z")],
            &[],
            false,
        );
        let v = lease_view(at(12, 0), &m, &cfg()).unwrap();
        assert_eq!(
            (v.state.as_str(), v.seconds_left, v.action.as_str()),
            ("active", Some(7200), "stop")
        );
        let v = lease_view(at(15, 0), &m, &cfg()).unwrap();
        assert_eq!((v.state.as_str(), v.seconds_left), ("expired", Some(0)));
        let kept = machine(
            "dev",
            "a",
            &[(EXPIRES_ANNOTATION, "2026-12-20T14:00:00Z")],
            &[(PROTECTED_LABEL, "true")],
            false,
        );
        let v = lease_view(at(15, 0), &kept, &cfg()).unwrap();
        assert!(v.protected && v.note.unwrap().contains("protected"));
        assert!(lease_view(at(15, 0), &machine("dev", "a", &[], &[], false), &cfg()).is_none());
    }
}
