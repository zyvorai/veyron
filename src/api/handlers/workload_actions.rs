// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Lifecycle actions for running workloads, so an operator does not need kubectl for the everyday ones.
//!
//! * `POST /workloads/:ns/:kind/:name/restart` (Write): rolling restart of a Deployment, StatefulSet or DaemonSet.
//! * `POST /workloads/:ns/:kind/:name/scale` `{replicas}` (Write): Deployment or StatefulSet, 0 to 100.
//! * `POST /workloads/:ns/:kind/:name/stop` (Write): scale to 0 and remember the old count in an annotation.
//! * `POST /workloads/:ns/:kind/:name/start` (Write): back to the remembered count (1 if none).
//! * `POST /pods/:ns/:name/restart` (Write): delete a pod that a controller owns, so it is replaced.
//! * `POST /containers/:ns/:name/{stop,start,restart}` (Write): power for a Kairon container Machine.
//!
//! * `GET /workloads/:ns/:kind/:name/command?verb=&replicas=` (ReadOnly): the kubectl equivalent of one of the
//!   actions above, from the same patch it would apply. Changes nothing. Action replies carry it as `command`.
//!
//! Workloads in `kube-*`, `veyron-system` and `kairon-system` are refused: stopping those takes the platform down.
//! Every action is written to the audit log. The planning is pure and unit tested; nothing here has run on a cluster
//! until it is deployed and tried.

use crate::api::auth_context::AuthContext;
use crate::api::handlers::show_command;
use crate::api::http_server::web::SharedState;
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, StatefulSet};
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{ObjectMeta, OwnerReference};
use kube::api::{Api, DeleteParams, Patch, PatchParams};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_REPLICAS: i64 = 100;
pub const STOPPED_ANNOTATION: &str = "veyron.io/stopped-replicas";
/// What the last scale, stop or start changed, so Undo can put it back.
pub const LAST_CHANGE_ANNOTATION: &str = "veyron.io/last-change";
const PROTECTED: &[&str] = &["veyron-system", "kairon-system"];

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/workloads/:ns/:kind/:name/restart", post(restart))
        .route("/workloads/:ns/:kind/:name/scale", post(scale))
        .route("/workloads/:ns/:kind/:name/stop", post(stop))
        .route("/workloads/:ns/:kind/:name/start", post(start))
        .route("/workloads/:ns/:kind/:name/undo", post(undo))
        .route("/workloads/:ns/:kind/:name/command", get(command))
        .route("/pods/:ns/:name/restart", post(restart_pod))
        .route("/containers/:ns/:name/stop", post(container_stop))
        .route("/containers/:ns/:name/start", post(container_start))
        .route("/containers/:ns/:name/restart", post(container_restart))
        .with_state(state)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Deployment,
    StatefulSet,
    DaemonSet,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        match s.to_ascii_lowercase().as_str() {
            "deployment" | "deployments" => Some(Kind::Deployment),
            "statefulset" | "statefulsets" => Some(Kind::StatefulSet),
            "daemonset" | "daemonsets" => Some(Kind::DaemonSet),
            _ => None,
        }
    }
    /// The name kubectl uses.
    pub fn resource(self) -> &'static str {
        match self {
            Kind::Deployment => "deployment",
            Kind::StatefulSet => "statefulset",
            Kind::DaemonSet => "daemonset",
        }
    }
    pub fn scalable(self) -> bool {
        self != Kind::DaemonSet
    }
}

pub fn protected_namespace(ns: &str) -> bool {
    ns.starts_with("kube-") || PROTECTED.contains(&ns)
}

pub fn check_replicas(n: i64) -> Result<i32, String> {
    if (0..=MAX_REPLICAS).contains(&n) {
        Ok(n as i32)
    } else {
        Err(format!("replicas must be between 0 and {MAX_REPLICAS}"))
    }
}

pub fn restart_patch(now: &str) -> Value {
    json!({"spec": {"template": {"metadata": {"annotations": {"kubectl.kubernetes.io/restartedAt": now}}}}})
}

pub fn scale_patch(replicas: i32) -> Value {
    json!({"spec": {"replicas": replicas}})
}

/// Scale to zero, keeping the count that was running so Start can bring it back.
pub fn stop_patch(current: i32) -> Value {
    json!({"metadata": {"annotations": {STOPPED_ANNOTATION: current.to_string()}}, "spec": {"replicas": 0}})
}

/// The count Start restores: what Stop remembered, else 1.
pub fn start_target(remembered: Option<&str>) -> i32 {
    remembered
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|n| (1..=MAX_REPLICAS as i32).contains(n))
        .unwrap_or(1)
}

pub fn start_patch(target: i32) -> Value {
    json!({"metadata": {"annotations": {STOPPED_ANNOTATION: null}}, "spec": {"replicas": target}})
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastChange {
    pub action: String,
    pub from: i32,
    pub to: i32,
    pub by: String,
    pub at: String,
}

/// Adds the Undo record to a patch that changes the replica count. A patch that does not (a restart) is left alone.
pub fn with_record(mut patch: Value, action: &str, from: i32, by: &str, at: &str) -> Value {
    let Some(to) = patch["spec"]["replicas"].as_i64() else {
        return patch;
    };
    // Setting the count it already has changes nothing, so keep the earlier record.
    if to == i64::from(from) {
        return patch;
    }
    let rec = LastChange {
        action: action.trim_start_matches("workload.").to_string(),
        from,
        to: to as i32,
        by: by.to_string(),
        at: at.to_string(),
    };
    patch["metadata"]["annotations"][LAST_CHANGE_ANNOTATION] =
        Value::String(serde_json::to_string(&rec).unwrap_or_default());
    patch
}

/// The patch that puts the replica count back, or why it is not safe to.
/// `current` is the count now: if someone changed it since, Undo must not overwrite that.
pub fn undo_plan(rec: &LastChange, current: i32) -> Result<Value, String> {
    if current != rec.to {
        return Err(format!(
            "it has been changed since ({} now, {} after the {}), so Undo would overwrite that",
            current, rec.to, rec.action
        ));
    }
    check_replicas(rec.from as i64)?;
    let stopped = if rec.from == 0 {
        Value::String(rec.to.to_string())
    } else {
        Value::Null
    };
    Ok(json!({
        "metadata": {"annotations": {LAST_CHANGE_ANNOTATION: null, STOPPED_ANNOTATION: stopped}},
        "spec": {"replicas": rec.from},
    }))
}

/// One line for the list: "scale 3 to 1 by alice".
pub fn undo_summary(
    meta: &k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta,
) -> Option<String> {
    let raw = meta.annotations.as_ref()?.get(LAST_CHANGE_ANNOTATION)?;
    let r: LastChange = serde_json::from_str(raw).ok()?;
    Some(format!("{} {} to {} by {}", r.action, r.from, r.to, r.by))
}

/// A pod may be restarted by deleting it only when something will recreate it.
pub fn pod_restartable(owners: &[OwnerReference]) -> Result<(), String> {
    let Some(o) = owners.iter().find(|o| o.controller == Some(true)) else {
        return Err("this pod has no controller, so deleting it would remove it for good; delete it from the list if that is what you want".into());
    };
    if o.kind == "Node" {
        return Err("this is a static pod managed by the node; restart it from the node".into());
    }
    if o.kind == "Job" {
        return Err("this pod belongs to a Job, which does not restart finished pods".into());
    }
    Ok(())
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn kube_err(e: kube::Error) -> Response {
    match &e {
        kube::Error::Api(ae) => {
            let code = match ae.code {
                404 => StatusCode::NOT_FOUND,
                409 => StatusCode::CONFLICT,
                403 => StatusCode::FORBIDDEN,
                400 | 422 => StatusCode::UNPROCESSABLE_ENTITY,
                _ => StatusCode::BAD_GATEWAY,
            };
            err(code, ae.message.clone())
        }
        _ => err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

pub(crate) fn who(auth: &Option<Extension<AuthContext>>) -> String {
    auth.as_ref()
        .map(|a| a.0.subject.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

pub(crate) async fn audit(
    state: &SharedState,
    actor: &str,
    action: &str,
    outcome: &str,
    detail: String,
) {
    let (client, ns) = {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    };
    let ev = crate::soc::SecurityEvent::new(
        "audit",
        "low",
        "veyron",
        format!("{action} {outcome}: {detail}"),
    )
    .with_actor(actor.to_string())
    .with_action(action.to_string())
    .with_outcome(outcome.to_string());
    crate::soc::store::append_events(&client, &ns, vec![ev]).await;
}

/// The checks every workload action shares.
fn target(ns: &str, kind: &str, name: &str) -> Result<Kind, Response> {
    let Some(k) = Kind::parse(kind) else {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "kind must be Deployment, StatefulSet or DaemonSet",
        ));
    };
    if protected_namespace(ns) {
        return Err(err(
            StatusCode::FORBIDDEN,
            format!("{ns} runs the platform itself; its workloads are not changed from here"),
        ));
    }
    // Nothing from the URL may reach another API path.
    if !crate::apps::valid_dns_label(ns) || !super::why_stuck::valid_name(name) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid namespace or name"));
    }
    Ok(k)
}

/// The replica count and the annotations the actions read.
async fn current(c: &kube::Client, k: Kind, ns: &str, name: &str) -> kube::Result<Now> {
    fn pick(r: Option<i32>, meta: &ObjectMeta) -> Now {
        let a = meta.annotations.as_ref();
        Now {
            replicas: r.unwrap_or(1),
            remembered: a.and_then(|a| a.get(STOPPED_ANNOTATION).cloned()),
            last: a
                .and_then(|a| a.get(LAST_CHANGE_ANNOTATION))
                .and_then(|v| serde_json::from_str(v).ok()),
        }
    }
    match k {
        Kind::Deployment => {
            let d = Api::<Deployment>::namespaced(c.clone(), ns)
                .get(name)
                .await?;
            Ok(pick(d.spec.and_then(|s| s.replicas), &d.metadata))
        }
        Kind::StatefulSet => {
            let d = Api::<StatefulSet>::namespaced(c.clone(), ns)
                .get(name)
                .await?;
            Ok(pick(d.spec.and_then(|s| s.replicas), &d.metadata))
        }
        Kind::DaemonSet => Ok(Now {
            replicas: 1,
            remembered: None,
            last: None,
        }),
    }
}

async fn apply(c: &kube::Client, k: Kind, ns: &str, name: &str, body: &Value) -> kube::Result<()> {
    let pp = PatchParams::default();
    let p = Patch::Merge(body);
    match k {
        Kind::Deployment => {
            Api::<Deployment>::namespaced(c.clone(), ns)
                .patch(name, &pp, &p)
                .await?;
        }
        Kind::StatefulSet => {
            Api::<StatefulSet>::namespaced(c.clone(), ns)
                .patch(name, &pp, &p)
                .await?;
        }
        Kind::DaemonSet => {
            Api::<DaemonSet>::namespaced(c.clone(), ns)
                .patch(name, &pp, &p)
                .await?;
        }
    }
    Ok(())
}

/// A refusal: the status and what to tell the user.
type Refusal = (StatusCode, String);

/// The workload as it is now.
pub struct Now {
    pub replicas: i32,
    pub remembered: Option<String>,
    pub last: Option<LastChange>,
}

/// What one action would do: the patch it applies and the reply it gives. The action routes and the
/// command preview both call this, so what is shown is what is done.
pub fn plan_action(
    verb: &str,
    k: Kind,
    name: &str,
    now: &Now,
    want: Option<i64>,
    by: &str,
    at: &str,
) -> Result<(Value, Value), Refusal> {
    let refuse = |status, msg: &str| Err((status, msg.to_string()));
    let had = now.replicas;
    let (patch, reply) = match verb {
        "restart" => (
            restart_patch(at),
            json!({"name": name, "restarting": true, "note": "Rolling restart started; pods are replaced one at a time."}),
        ),
        "scale" => {
            let Some(want) = want else {
                return refuse(StatusCode::UNPROCESSABLE_ENTITY, "replicas required");
            };
            let want = check_replicas(want).map_err(|m| (StatusCode::UNPROCESSABLE_ENTITY, m))?;
            if !k.scalable() {
                return refuse(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "a DaemonSet runs one pod per node and has no replica count; restart it instead",
                );
            }
            (
                scale_patch(want),
                json!({"name": name, "from": had, "replicas": want}),
            )
        }
        "stop" => {
            if !k.scalable() {
                return refuse(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "a DaemonSet cannot be stopped by scaling; delete it to stop it",
                );
            }
            if had == 0 {
                return Err((StatusCode::CONFLICT, format!("{name} is already stopped")));
            }
            (
                stop_patch(had),
                json!({"name": name, "stopped": true, "was": had, "note": format!("Scaled to 0. Start brings back {had}.")}),
            )
        }
        "start" => {
            if !k.scalable() {
                return refuse(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "a DaemonSet is always running",
                );
            }
            if had > 0 {
                return Err((
                    StatusCode::CONFLICT,
                    format!("{name} is already running {had}"),
                ));
            }
            let to = start_target(now.remembered.as_deref());
            (
                start_patch(to),
                json!({"name": name, "started": true, "replicas": to}),
            )
        }
        "undo" => {
            if !k.scalable() {
                return refuse(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "a DaemonSet has no replica count to undo",
                );
            }
            let Some(rec) = &now.last else {
                return refuse(
                    StatusCode::NOT_FOUND,
                    "nothing to undo: no scale, stop or start is recorded",
                );
            };
            let patch =
                undo_plan(rec, had).map_err(|m| (StatusCode::CONFLICT, format!("{name}: {m}")))?;
            // Undo clears the record rather than writing a new one.
            return Ok((
                patch,
                json!({"name": name, "undone": rec.action, "replicas": rec.from}),
            ));
        }
        _ => {
            return refuse(
                StatusCode::BAD_REQUEST,
                "verb must be restart, scale, stop, start or undo",
            );
        }
    };
    Ok((
        with_record(patch, &format!("workload.{verb}"), had, by, at),
        reply,
    ))
}

async fn run(
    state: &SharedState,
    auth: &Option<Extension<AuthContext>>,
    verb: &str,
    (ns, kind, name): (String, String, String),
    want: Option<i64>,
) -> Response {
    let k = match target(&ns, &kind, &name) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let actor = who(auth);
    let c = state.read().await.kube_client.client();
    let now = match current(&c, k, &ns, &name).await {
        Ok(v) => v,
        Err(e) => return kube_err(e),
    };
    let at = chrono::Utc::now().to_rfc3339();
    let (patch, mut reply) = match plan_action(verb, k, &name, &now, want, &actor, &at) {
        Ok(v) => v,
        Err((status, m)) => return err(status, m),
    };
    let action = format!("workload.{verb}");
    let what = format!("{ns}/{kind}/{name}");
    if let Err(e) = apply(&c, k, &ns, &name, &patch).await {
        audit(state, &actor, &action, "failure", format!("{what}: {e}")).await;
        return kube_err(e);
    }
    let detail = match (&now.last, verb) {
        (Some(rec), "undo") => format!("{what}: {} {} back to {}", rec.action, rec.to, rec.from),
        _ => what,
    };
    audit(state, &actor, &action, "success", detail).await;
    reply["command"] = json!(show_command::workload(
        verb,
        k.resource(),
        &ns,
        &name,
        &patch
    ));
    (StatusCode::ACCEPTED, Json(reply)).into_response()
}

#[derive(Deserialize)]
struct CommandQuery {
    verb: String,
    replicas: Option<i64>,
}

/// What an action would run, without running it.
async fn command(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, kind, name)): Path<(String, String, String)>,
    Query(q): Query<CommandQuery>,
) -> Response {
    let k = match target(&ns, &kind, &name) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let c = state.read().await.kube_client.client();
    let now = match current(&c, k, &ns, &name).await {
        Ok(v) => v,
        Err(e) => return kube_err(e),
    };
    let at = chrono::Utc::now().to_rfc3339();
    match plan_action(&q.verb, k, &name, &now, q.replicas, &who(&auth), &at) {
        Ok((patch, _)) => Json(show_command::workload(
            &q.verb,
            k.resource(),
            &ns,
            &name,
            &patch,
        ))
        .into_response(),
        Err((status, m)) => err(status, m),
    }
}

async fn restart(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(path): Path<(String, String, String)>,
) -> Response {
    run(&state, &auth, "restart", path, None).await
}

#[derive(Deserialize)]
struct ScaleBody {
    replicas: i64,
}

async fn scale(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(path): Path<(String, String, String)>,
    Json(body): Json<ScaleBody>,
) -> Response {
    // Checked before anything is read, so a bad count is refused even for a missing workload.
    if let Err(m) = check_replicas(body.replicas) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, m);
    }
    run(&state, &auth, "scale", path, Some(body.replicas)).await
}

async fn stop(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(path): Path<(String, String, String)>,
) -> Response {
    run(&state, &auth, "stop", path, None).await
}

async fn start(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(path): Path<(String, String, String)>,
) -> Response {
    run(&state, &auth, "start", path, None).await
}

async fn undo(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path(path): Path<(String, String, String)>,
) -> Response {
    run(&state, &auth, "undo", path, None).await
}

async fn restart_pod(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    if protected_namespace(&ns) {
        return err(
            StatusCode::FORBIDDEN,
            format!("{ns} runs the platform itself; its pods are not restarted from here"),
        );
    }
    let actor = who(&auth);
    let c = state.read().await.kube_client.client();
    let api: Api<Pod> = Api::namespaced(c, &ns);
    let pod = match api.get(&name).await {
        Ok(p) => p,
        Err(e) => return kube_err(e),
    };
    let owners = pod.metadata.owner_references.clone().unwrap_or_default();
    if let Err(m) = pod_restartable(&owners) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, m);
    }
    let what = format!("{ns}/{name}");
    match api.delete(&name, &DeleteParams::default()).await {
        Ok(_) => {
            audit(&state, &actor, "pod.restart", "success", what).await;
            (
                StatusCode::ACCEPTED,
                Json(json!({
                    "name": name,
                    "restarting": true,
                    "note": "The pod is deleted; its controller starts a replacement.",
                    "command": show_command::pod_restart(&ns, &name),
                })),
            )
                .into_response()
        }
        Err(e) => {
            audit(
                &state,
                &actor,
                "pod.restart",
                "failure",
                format!("{what}: {e}"),
            )
            .await;
            kube_err(e)
        }
    }
}

/// Only Machines that are containers are handled here; a VM goes through its own routes.
async fn container_machine(
    state: &SharedState,
    ns: &str,
    name: &str,
) -> Result<crate::kube::KubeClient, Response> {
    let kc = state.read().await.kube_client.clone();
    match Api::<crate::kairon::Machine>::namespaced(kc.client(), ns)
        .get(name)
        .await
    {
        Ok(m)
            if m.spec
                .sandbox
                .as_ref()
                .and_then(|s| s.oci.as_ref())
                .is_some() =>
        {
            Ok(kc)
        }
        Ok(_) => Err(err(StatusCode::NOT_FOUND, "not a container Machine")),
        Err(e) => Err(kube_err(e)),
    }
}

async fn container_power(
    state: SharedState,
    auth: Option<Extension<AuthContext>>,
    ns: String,
    name: String,
    verb: &'static str,
) -> Response {
    let actor = who(&auth);
    let kc = match container_machine(&state, &ns, &name).await {
        Ok(k) => k,
        Err(r) => return r,
    };
    let what = format!("{ns}/{name}");
    let result = match verb {
        "stop" => crate::api::power::stop(&kc, &ns, &name)
            .await
            .map(|()| true),
        "start" => crate::api::power::start(&kc, &ns, &name).await,
        _ => {
            crate::api::power::restart_by(&kc, &ns, &name, crate::api::power::reply_deadline())
                .await
        }
    };
    let action = format!("container.{verb}");
    match result {
        Ok(done) => {
            audit(&state, &actor, &action, "success", what).await;
            let note = match (verb, done) {
                ("restart", false) => "Still restarting; the list shows when it is back.",
                ("start", false) => "A restart is still powering it off and will start it.",
                _ => "Requested.",
            };
            (
                StatusCode::ACCEPTED,
                Json(json!({"name": name, "action": verb, "note": note})),
            )
                .into_response()
        }
        Err(e) => {
            audit(&state, &actor, &action, "failure", format!("{what}: {e}")).await;
            err(StatusCode::BAD_GATEWAY, e.to_string())
        }
    }
}

async fn container_stop(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    container_power(state, auth, ns, name, "stop").await
}

async fn container_start(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    container_power(state, auth, ns, name, "start").await
}

async fn container_restart(
    State(state): State<SharedState>,
    auth: Option<Extension<AuthContext>>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    container_power(state, auth, ns, name, "restart").await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(kind: &str, controller: bool) -> OwnerReference {
        OwnerReference {
            kind: kind.into(),
            controller: Some(controller),
            ..Default::default()
        }
    }

    #[test]
    fn kinds_parse_in_any_case_and_plural() {
        assert_eq!(Kind::parse("Deployment"), Some(Kind::Deployment));
        assert_eq!(Kind::parse("statefulsets"), Some(Kind::StatefulSet));
        assert_eq!(Kind::parse("DaemonSet"), Some(Kind::DaemonSet));
        assert_eq!(Kind::parse("pod"), None);
        assert!(!Kind::DaemonSet.scalable());
    }

    #[test]
    fn platform_namespaces_are_protected() {
        for ns in [
            "kube-system",
            "kube-public",
            "veyron-system",
            "kairon-system",
        ] {
            assert!(protected_namespace(ns), "{ns}");
        }
        assert!(!protected_namespace("default"));
        assert!(!protected_namespace("my-kube-app"));
    }

    #[test]
    fn replicas_are_bounded() {
        assert_eq!(check_replicas(0), Ok(0));
        assert_eq!(check_replicas(100), Ok(100));
        assert!(check_replicas(-1).is_err());
        assert!(check_replicas(101).is_err());
    }

    #[test]
    fn stop_remembers_the_count_and_start_restores_it() {
        let p = stop_patch(3);
        assert_eq!(p["spec"]["replicas"], 0);
        assert_eq!(p["metadata"]["annotations"][STOPPED_ANNOTATION], "3");
        assert_eq!(start_target(Some("3")), 3);
        let s = start_patch(3);
        assert_eq!(s["spec"]["replicas"], 3);
        assert!(s["metadata"]["annotations"][STOPPED_ANNOTATION].is_null());
    }

    #[test]
    fn start_without_a_usable_memory_runs_one() {
        assert_eq!(start_target(None), 1);
        assert_eq!(start_target(Some("0")), 1);
        assert_eq!(start_target(Some("abc")), 1);
        assert_eq!(start_target(Some("9999")), 1);
    }

    #[test]
    fn restart_patch_touches_only_the_template_annotation() {
        let p = restart_patch("2026-12-24T00:00:00Z");
        assert_eq!(
            p["spec"]["template"]["metadata"]["annotations"]["kubectl.kubernetes.io/restartedAt"],
            "2026-12-24T00:00:00Z"
        );
        assert!(p["spec"].get("replicas").is_none());
    }

    fn rec(action: &str, from: i32, to: i32) -> LastChange {
        LastChange {
            action: action.into(),
            from,
            to,
            by: "alice".into(),
            at: "t".into(),
        }
    }

    #[test]
    fn a_replica_change_is_recorded_and_a_restart_is_not() {
        let p = with_record(
            stop_patch(3),
            "workload.stop",
            3,
            "alice",
            "2026-12-24T00:00:00Z",
        );
        let raw = p["metadata"]["annotations"][LAST_CHANGE_ANNOTATION]
            .as_str()
            .unwrap();
        let r: LastChange = serde_json::from_str(raw).unwrap();
        assert_eq!(
            (r.action.as_str(), r.from, r.to, r.by.as_str()),
            ("stop", 3, 0, "alice")
        );
        // the stop's own annotation survives the merge
        assert_eq!(p["metadata"]["annotations"][STOPPED_ANNOTATION], "3");
        let r = with_record(restart_patch("t"), "workload.restart", 2, "alice", "t");
        assert!(r["metadata"].is_null());
        let s = with_record(scale_patch(5), "workload.scale", 2, "bob", "t");
        assert!(s["metadata"]["annotations"][LAST_CHANGE_ANNOTATION].is_string());
        let same = with_record(scale_patch(2), "workload.scale", 2, "bob", "t");
        assert!(same["metadata"]["annotations"][LAST_CHANGE_ANNOTATION].is_null());
    }

    #[test]
    fn undo_of_a_scale_restores_the_count_and_clears_the_record() {
        let p = undo_plan(&rec("scale", 2, 5), 5).unwrap();
        assert_eq!(p["spec"]["replicas"], 2);
        assert!(p["metadata"]["annotations"][LAST_CHANGE_ANNOTATION].is_null());
        assert!(p["metadata"]["annotations"][STOPPED_ANNOTATION].is_null());
    }

    #[test]
    fn undo_of_a_start_puts_it_back_to_stopped_remembering_the_count() {
        let p = undo_plan(&rec("start", 0, 3), 3).unwrap();
        assert_eq!(p["spec"]["replicas"], 0);
        assert_eq!(p["metadata"]["annotations"][STOPPED_ANNOTATION], "3");
    }

    #[test]
    fn undo_refuses_when_it_changed_since() {
        let e = undo_plan(&rec("stop", 3, 0), 2).unwrap_err();
        assert!(e.contains("changed since"), "{e}");
    }

    #[test]
    fn undo_summary_reads_the_annotation_and_ignores_junk() {
        use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
        let mk = |v: &str| ObjectMeta {
            annotations: Some([(LAST_CHANGE_ANNOTATION.to_string(), v.to_string())].into()),
            ..Default::default()
        };
        let good = serde_json::to_string(&rec("scale", 3, 1)).unwrap();
        assert_eq!(
            undo_summary(&mk(&good)).as_deref(),
            Some("scale 3 to 1 by alice")
        );
        assert_eq!(undo_summary(&mk("not json")), None);
        assert_eq!(undo_summary(&ObjectMeta::default()), None);
    }

    #[test]
    fn only_controlled_pods_can_be_restarted() {
        assert!(pod_restartable(&[owner("ReplicaSet", true)]).is_ok());
        assert!(pod_restartable(&[owner("StatefulSet", true)]).is_ok());
        assert!(pod_restartable(&[]).is_err());
        assert!(pod_restartable(&[owner("ReplicaSet", false)]).is_err());
        assert!(pod_restartable(&[owner("Node", true)]).is_err());
        assert!(pod_restartable(&[owner("Job", true)]).is_err());
    }
}
