// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! OCI container Machines (`spec.sandbox.oci`): run an image on a FluxVM node and
//! read back the process state (`status.container`). Kairon backend only.
//!
//! Two runtimes, chosen by `runtime`. On a macOS node the image runs in its own
//! lightweight VM (the default: no `runtime`). On a Linux node it runs as a native
//! FluxVM container (`runtime: container`, which shares the node's kernel and so needs
//! `trust` of `dev` or `trusted`; no published ports, health checks or egress
//! allow-list yet, and `host_network` to reach a server). FluxVM has no exec/files for
//! containers yet, so this is a job/service API, not an agent-sandbox backend: new
//! containers are pinned to `kubernetes.io/os=darwin`, or `linux` with
//! `runtime: container`, unless the caller sets `node_selector`.

// The Err side is a ready-to-send HTTP response, returned straight to the client.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use kube::api::{Api, ApiResource, DeleteParams, DynamicObject, ListParams, PostParams};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::http_server::web::SharedState;
use crate::kairon::{LABEL_MANAGED_BY, Machine, OciHealthCheck, OciSpec, SandboxSpec};

const LABEL_KIND: &str = "veyron.io/kind";
const KIND_CONTAINER: &str = "container";

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/containers", get(list).post(create))
        .route("/containers/:ns/:name", get(show).delete(remove))
        .with_state(state)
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
                // A 403 is either an admission-webhook denial (the caller's spec was refused)
                // or Veyron's own RBAC; only the first is the caller's to fix.
                403 if !ae.message.contains("admission webhook") => StatusCode::FORBIDDEN,
                400 | 403 | 422 => StatusCode::UNPROCESSABLE_ENTITY,
                _ => StatusCode::BAD_GATEWAY,
            };
            err(code, ae.message.clone())
        }
        _ => err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

async fn client(state: &SharedState) -> Result<kube::Client, Response> {
    Ok(state.read().await.kube_client.client())
}

#[derive(Debug, Deserialize)]
pub struct CreateContainer {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub namespace: Option<String>,
    pub image: String,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub entrypoint: Vec<String>,
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub workdir: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub writable_root: Option<bool>,
    #[serde(default)]
    pub exit_policy: Option<String>,
    /// `host:guest` TCP pairs; host ports are 1024+.
    #[serde(default)]
    pub ports: Vec<String>,
    #[serde(default)]
    pub restart: Option<String>,
    #[serde(default)]
    pub max_restarts: Option<u32>,
    #[serde(default)]
    pub health_check: Option<OciHealthCheck>,
    #[serde(default)]
    pub offline: Option<bool>,
    #[serde(default)]
    pub allow_hosts: Vec<String>,
    /// `tiny` | `small` | `standard`.
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub http_proxy_ports: Vec<u16>,
    #[serde(default)]
    pub cpus: Option<u32>,
    /// Kubernetes quantity, at least 512Mi.
    #[serde(default)]
    pub memory: Option<String>,
    #[serde(default)]
    pub node_selector: BTreeMap<String, String>,
    /// `container` runs natively on a Linux node; `vm` or `auto` leave the macOS default. Needs a Kairon with
    /// `spec.sandbox.oci.runtime` (an older one rejects the Machine).
    #[serde(default)]
    pub runtime: Option<String>,
    /// `dev` | `trusted` | `untrusted` | `agent`. `runtime: container` needs `dev` or `trusted`.
    #[serde(default)]
    pub trust: Option<String>,
    /// `runtime: container` only: listen on the node's own network (native containers have no published ports).
    #[serde(default)]
    pub host_network: Option<bool>,
}

/// What a container gets when the request names no cpu or memory (the same as `kaironctl container run`).
const DEFAULT_CPU: &str = "1";
const DEFAULT_MEMORY: &str = "512Mi";

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

/// Mirrors Kairon's admission rules so callers get a clear 422 up front.
pub fn validate(r: &CreateContainer) -> Result<(), String> {
    if r.image.trim().is_empty() {
        return Err("image is required".into());
    }
    if let Some(n) = &r.name
        && !valid_name(n)
    {
        return Err("name must be a lowercase DNS label".into());
    }
    if let Some(p) = &r.platform
        && !matches!(p.as_str(), "linux/arm64" | "linux/amd64")
    {
        return Err("platform must be linux/arm64 or linux/amd64".into());
    }
    if let Some(p) = &r.restart
        && !matches!(p.as_str(), "no" | "on-failure" | "always")
    {
        return Err("restart must be no, on-failure or always".into());
    }
    if let Some(p) = &r.exit_policy
        && !matches!(p.as_str(), "keep" | "poweroff")
    {
        return Err("exit_policy must be keep or poweroff".into());
    }
    if let Some(p) = &r.profile
        && !matches!(p.as_str(), "tiny" | "small" | "standard")
    {
        return Err("profile must be tiny, small or standard".into());
    }
    if let Some(e) = r
        .env
        .iter()
        .find(|e| !e.contains('=') || e.starts_with('='))
    {
        return Err(format!("env entry '{e}' must be KEY=value"));
    }
    if !r.ports.is_empty() && (r.offline == Some(true) || !r.allow_hosts.is_empty()) {
        return Err("ports cannot be combined with offline or allow_hosts".into());
    }
    for p in &r.ports {
        let host = p
            .split(':')
            .next()
            .and_then(|h| h.parse::<u32>().ok())
            .ok_or_else(|| format!("port '{p}' must look like host:guest"))?;
        if !p.contains(':') || !(1024..=65535).contains(&host) {
            return Err(format!("port '{p}': host port must be 1024-65535"));
        }
    }
    if let Some(h) = &r.health_check
        && h.command.is_empty()
    {
        return Err("health_check.command is required".into());
    }
    if r.cpus == Some(0) {
        return Err("cpus must be at least 1".into());
    }
    validate_runtime(r)
}

/// Kairon's `validateOCIRuntime`, so a caller gets a 422 here instead of an admission error from the cluster.
fn validate_runtime(r: &CreateContainer) -> Result<(), String> {
    let runtime = r.runtime.as_deref();
    if let Some(p) = runtime
        && !matches!(p, "auto" | "container" | "vm")
    {
        return Err("runtime must be auto, container or vm".into());
    }
    let trust = r.trust.as_deref();
    if let Some(t) = trust
        && !matches!(t, "dev" | "trusted" | "untrusted" | "agent")
    {
        return Err("trust must be dev, trusted, untrusted or agent".into());
    }
    let host_network = r.host_network == Some(true);
    if host_network && runtime != Some("container") {
        return Err("host_network needs runtime container".into());
    }
    if runtime != Some("container") {
        return Ok(());
    }
    let Some(trust) = trust else {
        return Err("trust is required with runtime container: a container shares the node's kernel, so say dev or trusted (untrusted and agent workloads are refused unless the node's operator allows it)".into());
    };
    if host_network && !matches!(trust, "dev" | "trusted") {
        return Err("host_network is for trust dev or trusted only".into());
    }
    if host_network && (r.offline == Some(true) || !r.allow_hosts.is_empty()) {
        return Err("host_network cannot be combined with offline or allow_hosts".into());
    }
    if !r.ports.is_empty() {
        return Err("ports is not supported with runtime container: native containers have no published ports (use host_network to listen on the node's address)".into());
    }
    if r.health_check.is_some() {
        return Err("health_check is not supported with runtime container yet: use restart on-failure or always".into());
    }
    if r.max_restarts.is_some() {
        return Err("max_restarts is not supported with runtime container: use restart on-failure or always".into());
    }
    if !r.allow_hosts.is_empty() {
        return Err("allow_hosts is not supported with runtime container: a native container has no network (offline) or the node's network".into());
    }
    if !r.http_proxy_ports.is_empty() {
        return Err("http_proxy_ports is not supported with runtime container: the proxy needs a guest network".into());
    }
    Ok(())
}

/// Env names that suggest a credential; Machine objects are readable by anyone
/// who can read Machines, and Kairon has no secret reference field yet.
pub fn credential_warnings(env: &[String]) -> Vec<String> {
    env.iter()
        .filter_map(|e| e.split('=').next())
        .filter(|k| {
            let k = k.to_ascii_uppercase();
            [
                "SECRET", "TOKEN", "PASSWORD", "PASSWD", "API_KEY", "PRIVATE",
            ]
            .iter()
            .any(|w| k.contains(w))
        })
        .map(|k| format!("env {k} looks like a credential; Machine objects are not secret"))
        .collect()
}

/// The Machine body. Built as JSON because `spec.image` must be absent.
pub fn machine_object(r: &CreateContainer, name: &str, ns: &str) -> Result<Value, String> {
    let oci = OciSpec {
        image: r.image.clone(),
        platform: r.platform.clone(),
        command: r.command.clone(),
        entrypoint: r.entrypoint.clone(),
        env: r.env.clone(),
        workdir: r.workdir.clone(),
        user: r.user.clone(),
        writable_root: r.writable_root,
        exit_policy: r.exit_policy.clone(),
        ports: r.ports.clone(),
        restart: r.restart.clone(),
        max_restarts: r.max_restarts,
        health_check: r.health_check.clone(),
        offline: r.offline,
        allow_hosts: r.allow_hosts.clone(),
        profile: r.profile.clone(),
        runtime: r.runtime.clone(),
        trust: r.trust.clone(),
        host_network: r.host_network.filter(|h| *h),
        extra: Default::default(),
    };
    let sandbox = SandboxSpec {
        template_name: None,
        http_proxy_ports: r.http_proxy_ports.clone(),
        oci: Some(oci),
        extra: Default::default(),
    };
    let mut spec = json!({ "sandbox": sandbox });
    // Kairon rejects an empty cpu or memory (its hotplug loop logs "cpu quantity is empty" every
    // 10s), so a request that names neither gets what `kaironctl container run` defaults to.
    let resources = json!({
        "cpu": r.cpus.map_or_else(|| DEFAULT_CPU.to_string(), |c| c.to_string()),
        "memory": r.memory.clone().unwrap_or_else(|| DEFAULT_MEMORY.to_string()),
    });
    spec["resources"] = resources;
    let mut selector = r.node_selector.clone();
    // A native container only runs on Linux, the macOS VM track only on a Mac: pin to the one the request is for.
    let os = if r.runtime.as_deref() == Some("container") {
        "linux"
    } else {
        "darwin"
    };
    selector
        .entry("kubernetes.io/os".into())
        .or_insert_with(|| os.into());
    spec["placement"] = json!({ "nodeSelector": selector });
    Ok(json!({
        "apiVersion": "kairon.zyvor.dev/v1beta1",
        "kind": "Machine",
        "metadata": {
            "name": name,
            "namespace": ns,
            "labels": {LABEL_MANAGED_BY: "veyron", LABEL_KIND: KIND_CONTAINER},
        },
        "spec": spec,
    }))
}

fn summarize(m: &Machine) -> Value {
    let st = m.status.as_ref();
    let c = st.and_then(|s| s.container.as_ref());
    let oci = m.spec.sandbox.as_ref().and_then(|s| s.oci.as_ref());
    let exited = c.and_then(|c| c.exit_code).is_some();
    json!({
        "name": m.name(),
        "namespace": m.namespace(),
        "image": oci.map(|o| o.image.clone()),
        "phase": m.phase(),
        "node": st.and_then(|s| s.node_name.clone()),
        "message": m.message(),
        "exited": exited,
        "exit_code": c.and_then(|c| c.exit_code),
        "restarts": c.and_then(|c| c.restarts),
        "health": c.and_then(|c| c.health.clone()),
        "init_error": c.and_then(|c| c.init_error.clone()),
        "ports": oci.map(|o| o.ports.clone()).unwrap_or_default(),
        "guest_ip": st.and_then(|s| s.guest_ip.clone()),
    })
}

async fn create(State(state): State<SharedState>, Json(req): Json<CreateContainer>) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(m) = validate(&req) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, m);
    }
    let ns = req.namespace.clone().unwrap_or_else(|| "default".into());
    if !valid_name(&ns) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "invalid namespace");
    }
    let name = req.name.clone().unwrap_or_else(|| {
        use rand::Rng;
        let mut rng = rand::thread_rng();
        let id: String = (0..8)
            .map(|_| char::from_digit(rng.gen_range(0..36u32), 36).unwrap_or('x'))
            .collect();
        format!("ctr-{id}")
    });
    let body = match machine_object(&req, &name, &ns) {
        Ok(b) => b,
        Err(m) => return err(StatusCode::UNPROCESSABLE_ENTITY, m),
    };
    let obj: DynamicObject = match serde_json::from_value(body) {
        Ok(o) => o,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let api: Api<DynamicObject> = Api::namespaced_with(c, &ns, &ApiResource::erase::<Machine>(&()));
    match api.create(&PostParams::default(), &obj).await {
        Ok(_) => (
            StatusCode::CREATED,
            Json(json!({
                "name": name,
                "namespace": ns,
                "warnings": credential_warnings(&req.env),
            })),
        )
            .into_response(),
        Err(e) => kube_err(e),
    }
}

#[derive(Deserialize)]
struct NsQuery {
    namespace: Option<String>,
}

async fn list(State(state): State<SharedState>, Query(q): Query<NsQuery>) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let api: Api<Machine> = match q.namespace.as_deref() {
        None | Some("") | Some("all") => Api::all(c),
        Some(ns) => Api::namespaced(c, ns),
    };
    let lp = ListParams::default().labels(&format!("{LABEL_KIND}={KIND_CONTAINER}"));
    match api.list(&lp).await {
        Ok(l) => Json(json!({ "items": l.items.iter().map(summarize).collect::<Vec<_>>() }))
            .into_response(),
        Err(e) => kube_err(e),
    }
}

async fn show(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    match Api::<Machine>::namespaced(c, &ns).get(&name).await {
        Ok(m)
            if m.spec
                .sandbox
                .as_ref()
                .and_then(|s| s.oci.as_ref())
                .is_some() =>
        {
            Json(summarize(&m)).into_response()
        }
        Ok(_) => err(StatusCode::NOT_FOUND, "not a container Machine"),
        Err(e) => kube_err(e),
    }
}

async fn remove(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
) -> Response {
    let c = match client(&state).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let api: Api<Machine> = Api::namespaced(c, &ns);
    // Refuse to delete ordinary VMs through the container route.
    match api.get(&name).await {
        Ok(m)
            if m.spec
                .sandbox
                .as_ref()
                .and_then(|s| s.oci.as_ref())
                .is_some() => {}
        Ok(_) => return err(StatusCode::NOT_FOUND, "not a container Machine"),
        Err(e) => return kube_err(e),
    }
    match api.delete(&name, &DeleteParams::background()).await {
        Ok(_) => Json(json!({ "deleted": name })).into_response(),
        Err(e) => kube_err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(v: Value) -> CreateContainer {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn machine_has_no_spec_image_and_defaults_to_darwin() {
        let r = req(
            json!({"image": "alpine:3.22", "command": ["sh", "-c", "exit 3"],
                           "restart": "no", "memory": "512Mi"}),
        );
        validate(&r).unwrap();
        let obj = machine_object(&r, "c1", "default").unwrap();
        assert!(obj["spec"].get("image").is_none());
        assert_eq!(
            obj["spec"]["placement"]["nodeSelector"]["kubernetes.io/os"],
            "darwin"
        );
        assert_eq!(obj["spec"]["sandbox"]["oci"]["image"], "alpine:3.22");
        assert_eq!(obj["metadata"]["labels"]["veyron.io/kind"], "container");
        // The result round-trips through the typed Machine.
        let m: Machine = serde_json::from_value(obj).unwrap();
        assert_eq!(
            m.spec.sandbox.unwrap().oci.unwrap().command,
            vec!["sh", "-c", "exit 3"]
        );
    }

    #[test]
    fn a_request_without_cpu_or_memory_gets_the_defaults_kairon_needs() {
        let obj = machine_object(&req(json!({"image": "alpine:3.22"})), "c", "default").unwrap();
        assert_eq!(obj["spec"]["resources"]["cpu"], "1");
        assert_eq!(obj["spec"]["resources"]["memory"], "512Mi");
        // naming one keeps the other at its default; naming both is taken as given
        let obj =
            machine_object(&req(json!({"image": "a", "memory": "2Gi"})), "c", "default").unwrap();
        assert_eq!(
            (
                obj["spec"]["resources"]["cpu"].as_str(),
                obj["spec"]["resources"]["memory"].as_str()
            ),
            (Some("1"), Some("2Gi"))
        );
        let obj = machine_object(&req(json!({"image": "a", "cpus": 4})), "c", "default").unwrap();
        assert_eq!(
            (
                obj["spec"]["resources"]["cpu"].as_str(),
                obj["spec"]["resources"]["memory"].as_str()
            ),
            (Some("4"), Some("512Mi"))
        );
        let obj = machine_object(
            &req(json!({"image": "a", "cpus": 2, "memory": "1Gi"})),
            "c",
            "default",
        )
        .unwrap();
        assert_eq!(
            (
                obj["spec"]["resources"]["cpu"].as_str(),
                obj["spec"]["resources"]["memory"].as_str()
            ),
            (Some("2"), Some("1Gi"))
        );
        // and the Machine still round-trips through the typed struct
        let m: Machine = serde_json::from_value(
            machine_object(&req(json!({"image": "a"})), "c", "default").unwrap(),
        )
        .unwrap();
        assert_eq!(m.spec.resources.cpu, "1");
    }

    #[test]
    fn caller_node_selector_wins() {
        let r = req(json!({"image": "x", "node_selector": {"kubernetes.io/os": "linux"}}));
        let obj = machine_object(&r, "c", "default").unwrap();
        assert_eq!(
            obj["spec"]["placement"]["nodeSelector"]["kubernetes.io/os"],
            "linux"
        );
    }

    #[test]
    fn validation_mirrors_admission_rules() {
        assert!(validate(&req(json!({"image": ""}))).is_err());
        assert!(validate(&req(json!({"image": "a", "restart": "sometimes"}))).is_err());
        assert!(validate(&req(json!({"image": "a", "platform": "windows/amd64"}))).is_err());
        assert!(validate(&req(json!({"image": "a", "env": ["NOEQUALS"]}))).is_err());
        assert!(validate(&req(json!({"image": "a", "ports": ["80:80"]}))).is_err());
        assert!(
            validate(&req(
                json!({"image": "a", "ports": ["8080:80"], "offline": true})
            ))
            .is_err()
        );
        assert!(
            validate(&req(
                json!({"image": "a", "ports": ["8080:80"], "allow_hosts": ["x.com"]})
            ))
            .is_err()
        );
        assert!(validate(&req(json!({"image": "a", "ports": ["8080:80"]}))).is_ok());
        assert!(validate(&req(json!({"image": "a", "health_check": {"command": []}}))).is_err());
        assert!(validate(&req(json!({"image": "a", "name": "Bad_Name"}))).is_err());
    }

    #[test]
    fn a_native_container_runs_on_linux_and_sends_runtime_trust_and_host_network() {
        let r = req(
            json!({"image": "nginxinc/nginx-unprivileged:1.30-alpine", "runtime": "container",
            "trust": "trusted", "host_network": true, "restart": "always"}),
        );
        validate(&r).unwrap();
        let obj = machine_object(&r, "web", "default").unwrap();
        assert_eq!(
            obj["spec"]["placement"]["nodeSelector"]["kubernetes.io/os"],
            "linux"
        );
        let oci = &obj["spec"]["sandbox"]["oci"];
        assert_eq!(oci["runtime"], "container");
        assert_eq!(oci["trust"], "trusted");
        assert_eq!(oci["hostNetwork"], true);
        // a caller's own selector still wins
        let r = req(json!({"image": "a", "runtime": "container", "trust": "dev",
            "node_selector": {"kubernetes.io/os": "linux", "disk": "ssd"}}));
        let obj = machine_object(&r, "c", "default").unwrap();
        assert_eq!(obj["spec"]["placement"]["nodeSelector"]["disk"], "ssd");
        // the result round-trips through the typed Machine
        let m: Machine = serde_json::from_value(obj).unwrap();
        assert_eq!(
            m.spec.sandbox.unwrap().oci.unwrap().runtime.as_deref(),
            Some("container")
        );
    }

    #[test]
    fn a_request_without_runtime_is_the_macos_request_it_was() {
        let r = req(
            json!({"image": "alpine:3.22", "ports": ["8080:80"], "health_check": {"command": ["true"]}}),
        );
        validate(&r).unwrap();
        let obj = machine_object(&r, "c", "default").unwrap();
        assert_eq!(
            obj["spec"]["placement"]["nodeSelector"]["kubernetes.io/os"],
            "darwin"
        );
        let oci = obj["spec"]["sandbox"]["oci"].as_object().unwrap();
        for k in ["runtime", "trust", "hostNetwork"] {
            assert!(!oci.contains_key(k), "{k} must be omitted when unset");
        }
        // vm and auto keep the macOS default too
        for rt in ["vm", "auto"] {
            let r = req(json!({"image": "a", "runtime": rt}));
            validate(&r).unwrap();
            assert_eq!(
                machine_object(&r, "c", "default").unwrap()["spec"]["placement"]["nodeSelector"]["kubernetes.io/os"],
                "darwin"
            );
        }
    }

    #[test]
    fn native_container_validation_mirrors_kairon() {
        let ok = |v: Value| validate(&req(v));
        let c = |extra: Value| {
            let mut v = json!({"image": "a", "runtime": "container", "trust": "dev"});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            v
        };
        ok(c(json!({}))).unwrap();
        ok(c(json!({"trust": "trusted", "host_network": true, "restart": "always", "offline": false}))).unwrap();
        ok(c(json!({"offline": true}))).unwrap();
        for (v, want) in [
            (
                json!({"image": "a", "runtime": "docker"}),
                "runtime must be",
            ),
            (json!({"image": "a", "trust": "yolo"}), "trust must be"),
            (
                json!({"image": "a", "runtime": "container"}),
                "trust is required",
            ),
            (
                json!({"image": "a", "host_network": true}),
                "needs runtime container",
            ),
            (
                c(json!({"trust": "untrusted", "host_network": true})),
                "dev or trusted only",
            ),
            (
                c(json!({"trust": "agent", "host_network": true})),
                "dev or trusted only",
            ),
            (
                c(json!({"host_network": true, "offline": true})),
                "cannot be combined",
            ),
            (c(json!({"ports": ["8080:80"]})), "no published ports"),
            (
                c(json!({"health_check": {"command": ["true"]}})),
                "health_check is not supported",
            ),
            (
                c(json!({"max_restarts": 3})),
                "max_restarts is not supported",
            ),
            (
                c(json!({"allow_hosts": ["x.com"]})),
                "allow_hosts is not supported",
            ),
            (
                c(json!({"http_proxy_ports": [8080]})),
                "http_proxy_ports is not supported",
            ),
        ] {
            let e = ok(v.clone()).unwrap_err();
            assert!(e.contains(want), "{v}: {e}");
        }
    }

    #[test]
    fn flags_credential_looking_env() {
        let w = credential_warnings(&[
            "API_KEY=abc".into(),
            "MODE=fast".into(),
            "db_password=x".into(),
        ]);
        assert_eq!(w.len(), 2);
    }
}
