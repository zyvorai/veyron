// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Machine groups: a named set of Machines in one namespace, chosen by a label selector and/or by name,
//! with bulk start, stop, restart, snapshot and delete over the set.
//!
//! (Not the user groups of access control, which live under `/groups`.)
//!
//! A group is one labelled ConfigMap in Veyron's namespace; Veyron keeps no database. The members are
//! worked out each time from the Machines that exist, so a Machine that gains a label joins the group.
//! Every action is a dry run unless the request says `"dryRun": false`; stop, restart and delete then also
//! need the group's name typed in `confirm`. Each Machine gets its own result, at most `concurrency` run at
//! once, and each real outcome is audited. Delete never touches a Machine labelled protected
//! ([`PROTECTED_LABEL`]).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const TYPE_VALUE: &str = "machine-group";
/// A Machine with this label set to anything but `false` is left alone by bulk delete and by the lease reaper.
pub const PROTECTED_LABEL: &str = "veyron.io/protected";
pub const DEFAULT_CONCURRENCY: usize = 4;
pub const MAX_CONCURRENCY: usize = 16;
const MAX_NAMES: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MachineGroup {
    pub name: String,
    /// The namespace the member Machines are in.
    pub namespace: String,
    /// Machines carrying all of these labels are members.
    #[serde(default)]
    pub selector: BTreeMap<String, String>,
    /// Machines named here are members too.
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub description: String,
    pub concurrency: usize,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GroupInput {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub namespace: String,
    #[serde(default)]
    pub selector: BTreeMap<String, String>,
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub concurrency: Option<usize>,
}

pub fn is_dns_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
}

fn label_ok(s: &str, allow_empty: bool) -> bool {
    (allow_empty || !s.is_empty())
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

/// Checks a request and turns it into a group. `now` stamps a new group; an update keeps the old stamp.
pub fn validate(i: &GroupInput, now: DateTime<Utc>) -> Result<MachineGroup, String> {
    if !is_dns_name(&i.name) || i.name.len() > 40 {
        return Err("The group name is 1 to 40 lowercase letters, digits, '-' or '.'".into());
    }
    if !is_dns_name(&i.namespace) || i.namespace == "all" {
        return Err("Give the namespace the machines are in".into());
    }
    let mut names: Vec<String> = i.names.iter().map(|n| n.trim().to_string()).collect();
    names.sort();
    names.dedup();
    if names.iter().any(|n| !is_dns_name(n)) {
        return Err("Machine names are lowercase letters, digits, '-' or '.'".into());
    }
    if names.len() > MAX_NAMES {
        return Err(format!(
            "At most {MAX_NAMES} named machines; use a label selector"
        ));
    }
    for (k, v) in &i.selector {
        if !label_ok(k, false) || !label_ok(v, true) {
            return Err(format!("'{k}={v}' is not a valid label"));
        }
    }
    if i.selector.is_empty() && names.is_empty() {
        return Err("Give a label selector, machine names, or both".into());
    }
    let concurrency = i.concurrency.unwrap_or(DEFAULT_CONCURRENCY);
    if !(1..=MAX_CONCURRENCY).contains(&concurrency) {
        return Err(format!("Concurrency is 1 to {MAX_CONCURRENCY}"));
    }
    if i.description.len() > 300 {
        return Err("The description is at most 300 characters".into());
    }
    Ok(MachineGroup {
        name: i.name.clone(),
        namespace: i.namespace.clone(),
        selector: i.selector.clone(),
        names,
        description: i.description.trim().to_string(),
        concurrency,
        created_at: now.to_rfc3339(),
    })
}

/// Parses `a=b,c=d` (a bare `a` means `a=`).
pub fn parse_selector(s: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        out.insert(k.trim().to_string(), v.trim().to_string());
    }
    Ok(out)
}

pub fn cm_name(group: &str) -> String {
    format!("veyron-mgroup-{group}")
}

pub fn to_data(g: &MachineGroup) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("name".to_string(), g.name.clone()),
        ("namespace".to_string(), g.namespace.clone()),
        (
            "selector".to_string(),
            serde_json::to_string(&g.selector).unwrap_or_default(),
        ),
        (
            "names".to_string(),
            serde_json::to_string(&g.names).unwrap_or_default(),
        ),
        ("description".to_string(), g.description.clone()),
        ("concurrency".to_string(), g.concurrency.to_string()),
        ("created-at".to_string(), g.created_at.clone()),
    ])
}

pub fn from_data(d: &BTreeMap<String, String>) -> Option<MachineGroup> {
    Some(MachineGroup {
        name: d.get("name")?.clone(),
        namespace: d.get("namespace")?.clone(),
        selector: serde_json::from_str(d.get("selector")?).ok()?,
        names: serde_json::from_str(d.get("names")?).ok()?,
        description: d.get("description").cloned().unwrap_or_default(),
        concurrency: d.get("concurrency")?.parse().ok()?,
        created_at: d.get("created-at").cloned().unwrap_or_default(),
    })
}

// ------------------------------------------------------------------ members

/// What the plan needs to know about a Machine.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub name: String,
    pub namespace: String,
    pub status: String,
    pub running: bool,
    pub stopped: bool,
    pub protected: bool,
}

pub fn is_protected(labels: Option<&BTreeMap<String, String>>) -> bool {
    labels
        .and_then(|l| l.get(PROTECTED_LABEL))
        .is_some_and(|v| !matches!(v.to_ascii_lowercase().as_str(), "false" | "0" | "no" | ""))
}

fn member_of(m: &crate::kairon::Machine) -> Member {
    Member {
        name: m.name().to_string(),
        namespace: m.namespace().to_string(),
        status: m.printable_status(),
        running: m.is_running(),
        stopped: m.is_stopped(),
        protected: is_protected(m.metadata.labels.as_ref()),
    }
}

/// The group's members among `machines`, and the explicitly named ones that do not exist.
pub fn members(
    g: &MachineGroup,
    machines: &[crate::kairon::Machine],
) -> (Vec<Member>, Vec<String>) {
    let in_ns = machines.iter().filter(|m| m.namespace() == g.namespace);
    let mut out: Vec<Member> = in_ns
        .clone()
        .filter(|m| {
            let labels = m.metadata.labels.as_ref();
            let by_selector = !g.selector.is_empty()
                && g.selector
                    .iter()
                    .all(|(k, v)| labels.and_then(|l| l.get(k)).is_some_and(|x| x == v));
            by_selector || g.names.iter().any(|n| n == m.name())
        })
        .map(member_of)
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    let missing = g
        .names
        .iter()
        .filter(|n| !in_ns.clone().any(|m| m.name() == n.as_str()))
        .cloned()
        .collect();
    (out, missing)
}

// ------------------------------------------------------------------ actions

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Restart,
    Snapshot,
    Delete,
}

impl Action {
    pub fn parse(s: &str) -> Option<Action> {
        Some(match s {
            "start" => Action::Start,
            "stop" => Action::Stop,
            "restart" => Action::Restart,
            "snapshot" => Action::Snapshot,
            "delete" => Action::Delete,
            _ => return None,
        })
    }
    pub fn word(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
            Action::Snapshot => "snapshot",
            Action::Delete => "delete",
        }
    }
    /// Interrupts or removes what runs: the group's name must be typed to confirm.
    pub fn destructive(self) -> bool {
        matches!(self, Action::Stop | Action::Restart | Action::Delete)
    }
}

/// One Machine's line in a plan or a result.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MachineResult {
    pub namespace: String,
    pub name: String,
    /// `planned`, `skipped`, `ok`, `in-progress` or `failed`.
    pub outcome: String,
    pub message: String,
}

fn line(ns: &str, name: &str, outcome: &str, message: impl Into<String>) -> MachineResult {
    MachineResult {
        namespace: ns.into(),
        name: name.into(),
        outcome: outcome.into(),
        message: message.into(),
    }
}

/// What the action would do to each member: `planned`, or `skipped` with the reason.
pub fn plan(
    action: Action,
    members: &[Member],
    missing: &[String],
    ns: &str,
) -> Vec<MachineResult> {
    let mut out: Vec<MachineResult> = members
        .iter()
        .map(|m| {
            let skip = match action {
                Action::Start if m.running => Some("Already running"),
                Action::Stop if m.stopped => Some("Already stopped"),
                Action::Delete if m.protected => {
                    Some("Labelled protected: remove the label first to delete it")
                }
                _ => None,
            };
            match skip {
                Some(why) => line(&m.namespace, &m.name, "skipped", why),
                None => line(
                    &m.namespace,
                    &m.name,
                    "planned",
                    format!("Would {} (now {})", action.word(), m.status),
                ),
            }
        })
        .collect();
    out.extend(
        missing
            .iter()
            .map(|n| line(ns, n, "skipped", "No such machine in the namespace")),
    );
    out
}

/// Refuses a request that is not allowed to run for real.
pub fn check_request(
    group: &str,
    action: Action,
    dry_run: bool,
    confirm: Option<&str>,
) -> Result<(), String> {
    if !dry_run && action.destructive() && confirm != Some(group) {
        return Err(format!(
            "{} changes running machines: type the group name '{group}' in `confirm` to run it, or leave dryRun on",
            action.word()
        ));
    }
    Ok(())
}

/// What one machine's action came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Ok(String),
    InProgress(String),
    Skipped(String),
}

/// Runs `f` for every `planned` line, at most `concurrency` at a time, and fills in each outcome. Lines
/// keep their order. A machine's failure is its own line; it does not stop the others.
#[cfg(feature = "web")]
pub async fn execute<F, Fut>(
    lines: Vec<MachineResult>,
    concurrency: usize,
    f: F,
) -> Vec<MachineResult>
where
    F: Fn(String, String) -> Fut,
    Fut: std::future::Future<Output = Result<Done, String>>,
{
    use futures_util::stream::{self, StreamExt};
    let f = &f;
    let mut done: Vec<(usize, MachineResult)> = stream::iter(lines.into_iter().enumerate())
        .map(|(i, mut l)| async move {
            if l.outcome == "planned" {
                match f(l.namespace.clone(), l.name.clone()).await {
                    Ok(Done::Ok(m)) => (l.outcome, l.message) = ("ok".into(), m),
                    Ok(Done::InProgress(m)) => (l.outcome, l.message) = ("in-progress".into(), m),
                    Ok(Done::Skipped(m)) => (l.outcome, l.message) = ("skipped".into(), m),
                    Err(e) => (l.outcome, l.message) = ("failed".into(), e),
                }
            }
            (i, l)
        })
        .buffer_unordered(concurrency.clamp(1, MAX_CONCURRENCY))
        .collect()
        .await;
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, l)| l).collect()
}

/// The report of one action over one group.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    pub group: String,
    pub action: String,
    pub dry_run: bool,
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub skipped: usize,
    pub results: Vec<MachineResult>,
}

pub fn report(
    group: &str,
    action: Action,
    dry_run: bool,
    results: Vec<MachineResult>,
) -> RunReport {
    let count = |o: &[&str]| {
        results
            .iter()
            .filter(|r| o.contains(&r.outcome.as_str()))
            .count()
    };
    RunReport {
        group: group.into(),
        action: action.word().into(),
        dry_run,
        total: results.len(),
        succeeded: count(&["ok", "in-progress"]),
        failed: count(&["failed"]),
        skipped: count(&["skipped"]),
        results,
    }
}

#[cfg(feature = "web")]
pub use http::{RunError, delete_group, get_group, list_groups, router, run_action, save_group};

#[cfg(feature = "web")]
mod http {
    use super::*;
    use crate::api::http_server::web::SharedState;
    use crate::kube::KubeClient;
    use axum::{
        Json, Router,
        extract::{Path, State},
        http::StatusCode,
        response::IntoResponse,
        routing::{get, post},
    };
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, ListParams, ObjectMeta, PostParams};
    use serde_json::{Value, json};

    type Reply = (StatusCode, Json<Value>);

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/machine-groups", get(list).post(create))
            .route(
                "/machine-groups/:name",
                get(show).put(update).delete(remove),
            )
            .route("/machine-groups/:name/actions/:action", post(act))
            .with_state(state)
    }

    fn err(code: StatusCode, msg: impl ToString) -> Reply {
        (code, Json(json!({ "error": msg.to_string() })))
    }

    #[derive(Debug)]
    pub enum RunError {
        BadRequest(String),
        NotFound(String),
        Cluster(String),
    }

    impl std::fmt::Display for RunError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                RunError::BadRequest(m) | RunError::NotFound(m) | RunError::Cluster(m) => {
                    f.write_str(m)
                }
            }
        }
    }

    impl std::error::Error for RunError {}

    impl RunError {
        fn reply(&self) -> Reply {
            let code = match self {
                RunError::BadRequest(_) => StatusCode::BAD_REQUEST,
                RunError::NotFound(_) => StatusCode::NOT_FOUND,
                RunError::Cluster(_) => StatusCode::BAD_GATEWAY,
            };
            err(code, self)
        }
    }

    fn cluster(e: impl std::fmt::Display) -> RunError {
        RunError::Cluster(e.to_string())
    }

    pub async fn list_groups(
        client: kube::Client,
        ns: &str,
    ) -> Result<Vec<MachineGroup>, RunError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        let lp = ListParams::default().labels(&format!("{TYPE_LABEL}={TYPE_VALUE}"));
        let mut out: Vec<MachineGroup> = cms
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

    pub async fn get_group(
        client: kube::Client,
        ns: &str,
        name: &str,
    ) -> Result<MachineGroup, RunError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        match cms.get_opt(&cm_name(name)).await {
            Ok(Some(cm)) => cm
                .data
                .as_ref()
                .and_then(from_data)
                .ok_or_else(|| cluster(format!("machine group '{name}' is unreadable"))),
            Ok(None) => Err(RunError::NotFound(format!(
                "No machine group named '{name}'"
            ))),
            Err(e) => Err(cluster(e)),
        }
    }

    /// Creates the group, or with `replace` rewrites an existing one (keeping when it was made).
    pub async fn save_group(
        client: kube::Client,
        ns: &str,
        input: &GroupInput,
        replace: bool,
    ) -> Result<MachineGroup, RunError> {
        let mut g = validate(input, Utc::now()).map_err(RunError::BadRequest)?;
        let cms: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
        if replace {
            let old = get_group(client, ns, &g.name).await?;
            g.created_at = old.created_at;
            let patch = serde_json::json!({ "data": to_data(&g) });
            cms.patch(
                &cm_name(&g.name),
                &kube::api::PatchParams::default(),
                &kube::api::Patch::Merge(&patch),
            )
            .await
            .map_err(cluster)?;
            return Ok(g);
        }
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(cm_name(&g.name)),
                namespace: Some(ns.to_string()),
                labels: Some(BTreeMap::from([(
                    TYPE_LABEL.to_string(),
                    TYPE_VALUE.to_string(),
                )])),
                ..Default::default()
            },
            data: Some(to_data(&g)),
            ..Default::default()
        };
        match cms.create(&PostParams::default(), &cm).await {
            Ok(_) => Ok(g),
            Err(kube::Error::Api(e)) if e.code == 409 => Err(RunError::BadRequest(format!(
                "A machine group named '{}' already exists",
                g.name
            ))),
            Err(e) => Err(cluster(e)),
        }
    }

    pub async fn delete_group(client: kube::Client, ns: &str, name: &str) -> Result<(), RunError> {
        let cms: Api<ConfigMap> = Api::namespaced(client, ns);
        match cms.delete(&cm_name(name), &Default::default()).await {
            Ok(_) => Ok(()),
            Err(kube::Error::Api(e)) if e.code == 404 => Err(RunError::NotFound(format!(
                "No machine group named '{name}'"
            ))),
            Err(e) => Err(cluster(e)),
        }
    }

    async fn context(state: &SharedState) -> (KubeClient, String) {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    }

    async fn list(State(state): State<SharedState>) -> Reply {
        let (kube, ns) = context(&state).await;
        match list_groups(kube.client(), &ns).await {
            Ok(g) => (StatusCode::OK, Json(json!({ "groups": g }))),
            Err(e) => e.reply(),
        }
    }

    async fn create(State(state): State<SharedState>, Json(input): Json<GroupInput>) -> Reply {
        let (kube, ns) = context(&state).await;
        match save_group(kube.client(), &ns, &input, false).await {
            Ok(g) => (StatusCode::CREATED, Json(json!({ "group": g }))),
            Err(e) => e.reply(),
        }
    }

    async fn update(
        State(state): State<SharedState>,
        Path(name): Path<String>,
        Json(mut input): Json<GroupInput>,
    ) -> Reply {
        input.name = name;
        let (kube, ns) = context(&state).await;
        match save_group(kube.client(), &ns, &input, true).await {
            Ok(g) => (StatusCode::OK, Json(json!({ "group": g }))),
            Err(e) => e.reply(),
        }
    }

    async fn remove(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (kube, ns) = context(&state).await;
        match delete_group(kube.client(), &ns, &name).await {
            Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
            Err(e) => e.reply(),
        }
    }

    /// The group and the machines that are in it right now.
    async fn show(State(state): State<SharedState>, Path(name): Path<String>) -> Reply {
        let (kube, ns) = context(&state).await;
        let g = match get_group(kube.client(), &ns, &name).await {
            Ok(g) => g,
            Err(e) => return e.reply(),
        };
        match crate::api::vm_backend::list_machines(&kube, &g.namespace).await {
            Ok(machines) => {
                let (members, missing) = members(&g, &machines);
                (
                    StatusCode::OK,
                    Json(json!({ "group": g, "members": members, "missing": missing })),
                )
            }
            Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
        }
    }

    #[derive(Debug, Deserialize, Default)]
    #[serde(rename_all = "camelCase")]
    struct ActionBody {
        /// Defaults to true: nothing changes unless this is sent as false.
        dry_run: Option<bool>,
        confirm: Option<String>,
    }

    async fn act(
        State(state): State<SharedState>,
        Path((name, action)): Path<(String, String)>,
        body: Option<Json<ActionBody>>,
    ) -> axum::response::Response {
        let body = body.map(|b| b.0).unwrap_or_default();
        let (kube, ns) = context(&state).await;
        let dry_run = body.dry_run.unwrap_or(true);
        match run_action(&kube, &ns, &name, &action, dry_run, body.confirm.as_deref()).await {
            Ok(r) => {
                let subject = crate::soc::collect::AuditSubject {
                    namespace: String::new(),
                    name: format!("machine group {name}"),
                    detail: format!("{}{}", r.action, if dry_run { " (dry run)" } else { "" }),
                    failed: r.failed > 0,
                    reason: r
                        .results
                        .iter()
                        .filter(|l| l.outcome == "failed")
                        .map(|l| format!("{}: {}", l.name, l.message))
                        .collect::<Vec<_>>()
                        .join("; "),
                };
                let mut resp = (StatusCode::OK, Json(json!(r))).into_response();
                resp.extensions_mut().insert(subject);
                resp
            }
            Err(e) => e.reply().into_response(),
        }
    }

    fn snapshot_name(machine: &str, group: &str) -> String {
        let stamp = Utc::now().format("%m%d%H%M");
        let mut n = format!("{machine}-{group}-{stamp}");
        n.truncate(63);
        n.trim_end_matches(['-', '.']).to_string()
    }

    async fn one(
        kube: &KubeClient,
        action: Action,
        group: &str,
        ns: &str,
        name: &str,
        deadline: tokio::time::Instant,
    ) -> Result<Done, String> {
        let fail = |e: anyhow::Error| format!("{e:#}");
        match action {
            Action::Start => crate::api::power::start(kube, ns, name)
                .await
                .map(|started| {
                    if started {
                        Done::Ok("Started".into())
                    } else {
                        Done::Skipped("A restart is already powering it on".into())
                    }
                })
                .map_err(fail),
            Action::Stop => crate::api::power::stop(kube, ns, name)
                .await
                .map(|_| Done::Ok("Stopped".into()))
                .map_err(fail),
            Action::Restart => crate::api::power::restart_by(kube, ns, name, deadline)
                .await
                .map(|done| {
                    if done {
                        Done::Ok("Restarted".into())
                    } else {
                        Done::InProgress("Restart accepted and still running".into())
                    }
                })
                .map_err(fail),
            Action::Snapshot => crate::api::kairon_ops::create_snapshot_with(
                kube,
                ns,
                name,
                Some(&snapshot_name(name, group)),
                false,
                Some(crate::api::kairon_ops::checkpoint_reply_window()),
            )
            .await
            .map(|r| Done::Ok(format!("Snapshot {} ({})", r.name, r.status)))
            .map_err(fail),
            Action::Delete => crate::api::vm_backend::VmBackend::for_client(kube)
                .delete(ns, name)
                .await
                .map(|_| Done::Ok("Deleted".into()))
                .map_err(fail),
        }
    }

    /// Plans, and unless `dry_run` runs, `action` over the group `name` stored in `store_ns`.
    pub async fn run_action(
        kube: &KubeClient,
        store_ns: &str,
        name: &str,
        action: &str,
        dry_run: bool,
        confirm: Option<&str>,
    ) -> Result<RunReport, RunError> {
        let act = Action::parse(action).ok_or_else(|| {
            RunError::BadRequest(format!(
                "Unknown action '{action}': start, stop, restart, snapshot or delete"
            ))
        })?;
        check_request(name, act, dry_run, confirm).map_err(RunError::BadRequest)?;
        let g = get_group(kube.client(), store_ns, name).await?;
        let machines = crate::api::vm_backend::list_machines(kube, &g.namespace)
            .await
            .map_err(|e| cluster(format!("{e:#}")))?;
        let (found, missing) = members(&g, &machines);
        let lines = plan(act, &found, &missing, &g.namespace);
        if dry_run {
            return Ok(report(name, act, true, lines));
        }
        let deadline = crate::api::power::reply_deadline();
        let results = execute(lines, g.concurrency, |ns, machine| {
            let kube = kube.clone();
            let group = g.name.clone();
            async move { one(&kube, act, &group, &ns, &machine, deadline).await }
        })
        .await;
        for r in results.iter().filter(|r| r.outcome != "skipped") {
            let why = format!("machine group {name}: {}", r.message);
            crate::api::power::report(
                kube,
                &r.namespace,
                &r.name,
                act.word(),
                if r.outcome == "failed" {
                    "failure"
                } else {
                    "success"
                },
                Some(&why),
            )
            .await;
        }
        Ok(report(name, act, false, results))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{Machine, MachineSpec, MachineStatus};
    use chrono::TimeZone;

    fn machine(ns: &str, name: &str, labels: &[(&str, &str)], phase: &str) -> Machine {
        let mut m = Machine::new(name, MachineSpec::default());
        m.metadata.namespace = Some(ns.into());
        m.metadata.labels = Some(
            labels
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        m.status = Some(MachineStatus {
            phase: Some(phase.into()),
            ..Default::default()
        });
        m
    }

    fn group(selector: &[(&str, &str)], names: &[&str]) -> MachineGroup {
        validate(
            &GroupInput {
                name: "web".into(),
                namespace: "prod".into(),
                selector: selector
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                names: names.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            },
            Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap(),
        )
        .unwrap()
    }

    fn fleet() -> Vec<Machine> {
        vec![
            machine("prod", "web-1", &[("tier", "web")], "Running"),
            machine("prod", "web-2", &[("tier", "web")], "Stopped"),
            machine("prod", "db-1", &[("tier", "db")], "Running"),
            machine(
                "prod",
                "web-3",
                &[("tier", "web"), (PROTECTED_LABEL, "true")],
                "Running",
            ),
            machine("other", "web-9", &[("tier", "web")], "Running"),
        ]
    }

    #[test]
    fn members_come_from_the_selector_and_the_names_in_the_groups_namespace() {
        let g = group(&[("tier", "web")], &["db-1", "ghost"]);
        let (m, missing) = members(&g, &fleet());
        let names: Vec<_> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            ["db-1", "web-1", "web-2", "web-3"],
            "web-9 is in another namespace"
        );
        assert_eq!(missing, ["ghost"]);
        // A selector with no labels matches nothing by itself.
        let (m, _) = members(&group(&[], &["web-1"]), &fleet());
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn a_group_needs_a_selector_or_names_and_valid_settings() {
        let ok = GroupInput {
            name: "web".into(),
            namespace: "prod".into(),
            names: vec!["web-1".into()],
            ..Default::default()
        };
        assert!(validate(&ok, Utc::now()).is_ok());
        let bad = |f: fn(&mut GroupInput)| {
            let mut i = ok.clone_for_test();
            f(&mut i);
            validate(&i, Utc::now()).is_err()
        };
        assert!(bad(|i| i.names.clear()));
        assert!(bad(|i| i.name = "Web".into()));
        assert!(bad(|i| i.namespace = "Bad NS".into()));
        assert!(bad(|i| i.concurrency = Some(0)));
        assert!(bad(|i| i.concurrency = Some(17)));
        assert!(bad(|i| i.names = vec!["Not Valid".into()]));
        assert!(bad(|i| {
            i.selector.insert("bad key!".into(), "x".into());
        }));
    }

    impl GroupInput {
        fn clone_for_test(&self) -> GroupInput {
            GroupInput {
                name: self.name.clone(),
                namespace: self.namespace.clone(),
                selector: self.selector.clone(),
                names: self.names.clone(),
                description: self.description.clone(),
                concurrency: self.concurrency,
            }
        }
    }

    #[test]
    fn selectors_parse() {
        let s = parse_selector("tier=web, env=prod").unwrap();
        assert_eq!(s["tier"], "web");
        assert_eq!(s["env"], "prod");
        assert!(parse_selector("").unwrap().is_empty());
    }

    #[test]
    fn a_group_survives_a_round_trip_through_its_config_map() {
        let g = group(&[("tier", "web")], &["db-1"]);
        assert_eq!(from_data(&to_data(&g)), Some(g));
        assert_eq!(from_data(&BTreeMap::new()), None);
    }

    #[test]
    fn plans_skip_what_the_action_would_not_change() {
        let g = group(&[("tier", "web")], &["ghost"]);
        let (m, missing) = members(&g, &fleet());
        let outcomes = |a| -> Vec<(String, String)> {
            plan(a, &m, &missing, "prod")
                .into_iter()
                .map(|l| (l.name, l.outcome))
                .collect()
        };
        let o = |n: &str, s: &str| (n.to_string(), s.to_string());
        assert_eq!(
            outcomes(Action::Start),
            [
                o("web-1", "skipped"),
                o("web-2", "planned"),
                o("web-3", "skipped"),
                o("ghost", "skipped")
            ]
        );
        assert_eq!(outcomes(Action::Stop)[1], o("web-2", "skipped"));
        // Protected machines are only spared by delete.
        assert_eq!(
            outcomes(Action::Delete),
            [
                o("web-1", "planned"),
                o("web-2", "planned"),
                o("web-3", "skipped"),
                o("ghost", "skipped")
            ]
        );
        assert_eq!(outcomes(Action::Restart)[2], o("web-3", "planned"));
    }

    #[test]
    fn destructive_actions_need_the_group_name_unless_it_is_a_dry_run() {
        for a in [Action::Stop, Action::Restart, Action::Delete] {
            assert!(
                check_request("web", a, true, None).is_ok(),
                "dry run is free"
            );
            assert!(check_request("web", a, false, None).is_err());
            assert!(check_request("web", a, false, Some("wrong")).is_err());
            assert!(check_request("web", a, false, Some("web")).is_ok());
        }
        for a in [Action::Start, Action::Snapshot] {
            assert!(check_request("web", a, false, None).is_ok());
        }
        assert!(Action::parse("reboot").is_none());
    }

    #[test]
    fn the_protected_label_means_protected_unless_it_says_false() {
        let l = |v: &str| BTreeMap::from([(PROTECTED_LABEL.to_string(), v.to_string())]);
        assert!(is_protected(Some(&l("true"))));
        assert!(is_protected(Some(&l("yes"))));
        assert!(!is_protected(Some(&l("false"))));
        assert!(!is_protected(Some(&BTreeMap::new())));
        assert!(!is_protected(None));
    }

    #[cfg(feature = "web")]
    #[tokio::test(start_paused = true)]
    async fn the_concurrency_cap_holds_and_one_failure_does_not_stop_the_rest() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let lines: Vec<_> = (0..10)
            .map(|i| line("prod", &format!("m{i}"), "planned", ""))
            .chain([line("prod", "gone", "skipped", "No such machine")])
            .collect();
        let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let out = execute(lines, 3, |_ns, name| {
            let (now, peak) = (&now, &peak);
            async move {
                let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(n, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                now.fetch_sub(1, Ordering::SeqCst);
                match name.as_str() {
                    "m3" => Err("boom".to_string()),
                    "m4" => Ok(Done::InProgress("still going".into())),
                    _ => Ok(Done::Ok("done".into())),
                }
            }
        })
        .await;
        assert_eq!(peak.load(Ordering::SeqCst), 3);
        let names: Vec<_> = out.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names[0], "m0");
        assert_eq!(names[10], "gone", "order is kept");
        assert_eq!(out[3].outcome, "failed");
        assert_eq!(out[3].message, "boom");
        assert_eq!(out[4].outcome, "in-progress");
        assert_eq!(out[10].outcome, "skipped", "skipped lines are not run");
        let r = report("web", Action::Stop, false, out);
        assert_eq!((r.total, r.succeeded, r.failed, r.skipped), (11, 9, 1, 1));
    }
}
