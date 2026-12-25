// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! App catalog: deploy a popular container, or any image, as a Kubernetes Deployment.
//!
//! Everything here is pure: the catalog, the request, its validation and the manifests it becomes. The HTTP
//! handlers (`api::handlers::apps`), the console and the agent tools all go through [`plan`] and [`manifests`],
//! so a person in the console and an agent get the same checks and the same objects.
//!
//! What an app is: a Deployment (one replica, or more for a stateless app), a Service, a PVC when it keeps data,
//! and a Secret for its passwords. The Secret's values are generated here and never returned; the response names
//! the Secret and its keys. Nothing here can ask for a privileged pod, host networking or a host path.

pub mod drift;

use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const LABEL_KIND: &str = "veyron.io/kind";
pub const KIND_APP: &str = "app";
pub const LABEL_APP: &str = "veyron.io/app";
pub const LABEL_MANAGED_BY: &str = "app.kubernetes.io/managed-by";

/// The "keep for" choices an app can be deployed with, in hours.
pub const KEEP_FOR_HOURS: &[u32] = &[2, 8, 24];

/// Namespaces an app cannot be deployed into.
pub const RESERVED_NAMESPACES: &[&str] = &[
    "kube-system",
    "kube-public",
    "kube-node-lease",
    "veyron-system",
    "kairon-system",
    "cert-manager",
];

/// One entry of the catalog. Only images whose non-root user and data path are known are listed, so the pod can run
/// as that user with every capability dropped.
pub struct CatalogApp {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub category: &'static str,
    pub image: &'static str,
    /// Container port the Service forwards to.
    pub port: u16,
    /// uid and gid the image runs as without root.
    pub run_as: (u32, u32),
    /// Where the app keeps data, and how much to ask for. `None` is a stateless app.
    pub data: Option<(&'static str, &'static str)>,
    /// Fixed environment.
    pub env: &'static [(&'static str, &'static str)],
    /// Environment variables whose value is a generated password, kept in the app's Secret.
    pub secrets: &'static [&'static str],
    /// Container arguments (`$(VAR)` is filled from the environment by Kubernetes).
    pub args: &'static [&'static str],
    /// Memory limit.
    pub memory: &'static str,
}

pub const CATALOG: &[CatalogApp] = &[
    CatalogApp {
        id: "nginx",
        name: "NGINX",
        description: "Web server and reverse proxy (the unprivileged build, port 8080).",
        category: "web",
        image: "nginxinc/nginx-unprivileged:1.30-alpine",
        port: 8080,
        run_as: (101, 101),
        data: None,
        env: &[],
        secrets: &[],
        args: &[],
        memory: "256Mi",
    },
    CatalogApp {
        id: "whoami",
        name: "whoami",
        description: "Tiny HTTP service that echoes the request: a smoke test for ingress and networking.",
        category: "web",
        image: "traefik/whoami:latest",
        port: 8080,
        run_as: (65534, 65534),
        data: None,
        env: &[],
        secrets: &[],
        args: &["--port", "8080"],
        memory: "64Mi",
    },
    CatalogApp {
        id: "redis",
        name: "Redis",
        description: "In-memory data store and cache, password protected.",
        category: "database",
        image: "redis:8",
        port: 6379,
        run_as: (999, 999),
        data: Some(("/data", "2Gi")),
        env: &[],
        secrets: &["REDIS_PASSWORD"],
        args: &["redis-server", "--requirepass", "$(REDIS_PASSWORD)"],
        memory: "512Mi",
    },
    CatalogApp {
        id: "memcached",
        name: "Memcached",
        description: "Distributed memory cache. It has no authentication: keep it on the cluster network.",
        category: "database",
        image: "memcached:1.6-alpine",
        port: 11211,
        run_as: (11211, 11211),
        data: None,
        env: &[],
        secrets: &[],
        args: &[],
        memory: "256Mi",
    },
    CatalogApp {
        id: "postgres",
        name: "PostgreSQL",
        description: "Relational database. The `postgres` password is generated into the app's Secret.",
        category: "database",
        image: "postgres:18",
        port: 5432,
        run_as: (999, 999),
        data: Some(("/var/lib/postgresql", "10Gi")),
        env: &[],
        secrets: &["POSTGRES_PASSWORD"],
        args: &[],
        memory: "1Gi",
    },
    CatalogApp {
        id: "mariadb",
        name: "MariaDB",
        description: "MySQL-compatible relational database (11.8 LTS). The root password is generated.",
        category: "database",
        image: "mariadb:11.8",
        port: 3306,
        run_as: (999, 999),
        data: Some(("/var/lib/mysql", "10Gi")),
        env: &[],
        secrets: &["MARIADB_ROOT_PASSWORD"],
        args: &[],
        memory: "1Gi",
    },
    CatalogApp {
        id: "mongodb",
        name: "MongoDB",
        description: "Document database. The `admin` password is generated.",
        category: "database",
        image: "mongo:8.0",
        port: 27017,
        run_as: (999, 999),
        data: Some(("/data/db", "10Gi")),
        env: &[("MONGO_INITDB_ROOT_USERNAME", "admin")],
        secrets: &["MONGO_INITDB_ROOT_PASSWORD"],
        args: &[],
        memory: "1Gi",
    },
    CatalogApp {
        id: "rabbitmq",
        name: "RabbitMQ",
        description: "Message broker (AMQP on 5672). The `admin` password is generated.",
        category: "messaging",
        image: "rabbitmq:4",
        port: 5672,
        run_as: (999, 999),
        data: Some(("/var/lib/rabbitmq", "5Gi")),
        env: &[("RABBITMQ_DEFAULT_USER", "admin")],
        secrets: &["RABBITMQ_DEFAULT_PASS"],
        args: &[],
        memory: "1Gi",
    },
    CatalogApp {
        id: "grafana",
        name: "Grafana",
        description: "Dashboards and alerting. The `admin` password is generated.",
        category: "monitoring",
        image: "grafana/grafana:13.0",
        port: 3000,
        run_as: (472, 472),
        data: Some(("/var/lib/grafana", "2Gi")),
        env: &[("GF_SECURITY_ADMIN_USER", "admin")],
        secrets: &["GF_SECURITY_ADMIN_PASSWORD"],
        args: &[],
        memory: "512Mi",
    },
];

pub fn catalog_app(id: &str) -> Option<&'static CatalogApp> {
    CATALOG.iter().find(|a| a.id == id)
}

/// The catalog as the API and the agent tools show it.
pub fn catalog_json() -> Value {
    json!({
        "apps": CATALOG.iter().map(|a| json!({
            "id": a.id, "name": a.name, "description": a.description, "category": a.category,
            "image": a.image, "port": a.port,
            "storage": a.data.map(|(path, size)| json!({"mount_path": path, "default_size": size})),
            "credentials": a.secrets,
        })).collect::<Vec<_>>(),
        "custom": {
            "note": "Any image can be deployed: give `name`, `image` (with an explicit tag or digest) and, to get a Service, `port`.",
            "fields": ["name", "namespace", "image", "port", "replicas", "env", "secret_env", "storage", "mount_path",
                       "command", "args", "expose", "cpu", "memory", "run_as_user"],
        },
        "reserved_namespaces": RESERVED_NAMESPACES,
    })
}

/// What a caller asks for. Unknown fields are refused so a typo is not silently ignored.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployRequest {
    /// A catalog id (`postgres`). Without it the request is a custom app and needs `name` and `image`.
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub namespace: Option<String>,
    /// For a catalog app this replaces its image (a newer tag, a mirror).
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub replicas: Option<i32>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Values kept in the app's Secret instead of in the Deployment.
    #[serde(default)]
    pub secret_env: BTreeMap<String, String>,
    /// Size of a persistent volume (`5Gi`). A catalog app that keeps data has one by default.
    #[serde(default)]
    pub storage: Option<String>,
    #[serde(default)]
    pub mount_path: Option<String>,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// `cluster` (default), `nodeport` or `none`.
    #[serde(default)]
    pub expose: Option<String>,
    /// CPU and memory limit (also the request when given).
    #[serde(default)]
    pub cpu: Option<String>,
    #[serde(default)]
    pub memory: Option<String>,
    /// Run as this uid (and gid) instead of the image's default. Required reading for images that cannot run as root.
    #[serde(default)]
    pub run_as_user: Option<u32>,
    /// Plan and return the objects (secret values hidden) without creating anything.
    #[serde(default)]
    pub dry_run: bool,
    /// Remove the app after this many hours (one of [`KEEP_FOR_HOURS`]). Absent: it is kept until removed.
    #[serde(default)]
    pub keep_for_hours: Option<u32>,
    /// Must be true with `keep_for_hours`: the app removes itself.
    #[serde(default)]
    pub confirm_expiry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expose {
    Cluster,
    NodePort,
    None,
}

/// A checked request: every field resolved, nothing left to guess.
#[derive(Debug, Clone)]
pub struct Plan {
    pub name: String,
    pub namespace: String,
    pub app: String,
    pub image: String,
    pub port: Option<u16>,
    pub replicas: i32,
    pub env: BTreeMap<String, String>,
    /// Secret keys and their values (generated or given).
    pub secrets: BTreeMap<String, String>,
    pub storage: Option<(String, String)>,
    pub command: Vec<String>,
    pub args: Vec<String>,
    pub expose: Expose,
    pub cpu: Option<String>,
    pub memory: String,
    pub run_as: Option<(u32, u32)>,
}

impl Plan {
    pub fn secret_name(&self) -> String {
        format!("{}-credentials", self.name)
    }
}

pub fn valid_dns_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

fn env_key_ok(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 128
        && !k.starts_with(|c: char| c.is_ascii_digit())
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `100m`, `0.5`, `2`.
fn cpu_ok(s: &str) -> bool {
    let n = s.strip_suffix('m').unwrap_or(s);
    !n.is_empty()
        && n.len() <= 8
        && n.chars().all(|c| c.is_ascii_digit() || c == '.')
        && n.matches('.').count() <= 1
        && n.chars().any(|c| c.is_ascii_digit() && c != '0')
}

/// `512Mi`, `4Gi`, `10G`.
fn size_ok(s: &str) -> bool {
    let digits = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &s[digits.len()..];
    !digits.is_empty()
        && digits.len() <= 7
        && digits.chars().all(|c| c.is_ascii_digit())
        && digits.chars().any(|c| c != '0')
        && matches!(unit, "Mi" | "Gi" | "Ti" | "M" | "G" | "T")
}

/// An image to run: `[registry/]repository[:tag]` or `...@sha256:<64 hex>`. A tag or digest is required, so a deploy is
/// never "whatever latest is today" by accident. No scheme, no spaces.
pub fn image_ok(s: &str) -> bool {
    if s.is_empty() || s.len() > 255 || s.contains("://") {
        return false;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._/:@-".contains(c))
        || s.starts_with(['/', '-', '.', ':', '@'])
        || s.ends_with(['/', ':', '@'])
        || s.contains("//")
    {
        return false;
    }
    let (name, digest) = match s.split_once('@') {
        Some((n, d)) => (n, Some(d)),
        None => (s, None),
    };
    if let Some(d) = digest {
        let Some(hex) = d.strip_prefix("sha256:") else {
            return false;
        };
        if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
        return !name.is_empty() && !name.contains('@');
    }
    // The tag is after the last `:` of the last path segment (an earlier `:` is a registry port).
    let last = name.rsplit('/').next().unwrap_or("");
    matches!(last.split_once(':'), Some((n, t)) if !n.is_empty() && !t.is_empty() && !t.contains(':'))
}

fn mount_path_ok(p: &str) -> bool {
    p.starts_with('/')
        && p.len() <= 255
        && p != "/"
        && !p.contains("..")
        && !p.contains(':')
        && !p.contains("//")
        && !p.chars().any(|c| c.is_whitespace())
        && ![
            "/proc", "/sys", "/dev", "/etc", "/bin", "/sbin", "/usr", "/lib", "/run",
        ]
        .iter()
        .any(|r| p == *r || p.starts_with(&format!("{r}/")))
}

/// A password that is safe in an environment variable, a shell and a URL.
pub fn generate_password() -> String {
    use rand::Rng;
    const CHARS: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::thread_rng();
    (0..28)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect()
}

/// Check a request and resolve it. `secret` makes the generated passwords (a fixed one in tests).
pub fn plan(req: &DeployRequest, secret: &mut dyn FnMut() -> String) -> Result<Plan, String> {
    if let Some(h) = req.keep_for_hours {
        if !KEEP_FOR_HOURS.contains(&h) {
            return Err(format!("keep_for_hours is one of {KEEP_FOR_HOURS:?}"));
        }
        if !req.confirm_expiry {
            return Err(
                "keep_for_hours removes the app when the time is up: send confirm_expiry: true"
                    .into(),
            );
        }
    }
    let app = match req.app.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        Some(id) => Some(catalog_app(id).ok_or_else(|| {
            format!(
                "'{id}' is not in the catalog ({}); for any other image give name and image",
                CATALOG.iter().map(|a| a.id).collect::<Vec<_>>().join(", ")
            )
        })?),
        None => None,
    };
    let name = match (req.name.as_deref().map(str::trim), app) {
        (Some(n), _) if !n.is_empty() => n.to_string(),
        (_, Some(a)) => a.id.to_string(),
        _ => return Err("a custom app needs a name".into()),
    };
    if !valid_dns_label(&name) || name.len() > 52 {
        return Err("name must be 1-52 lowercase letters, digits and '-', starting and ending with a letter or digit".into());
    }
    let namespace = req
        .namespace
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("default")
        .to_string();
    if !valid_dns_label(&namespace) {
        return Err("namespace is not a valid Kubernetes name".into());
    }
    if RESERVED_NAMESPACES.contains(&namespace.as_str()) {
        return Err(format!(
            "apps cannot be deployed into the system namespace '{namespace}'"
        ));
    }
    let image = req
        .image
        .as_deref()
        .map(str::trim)
        .filter(|i| !i.is_empty())
        .map(str::to_string)
        .or_else(|| app.map(|a| a.image.to_string()))
        .ok_or("a custom app needs an image")?;
    if !image_ok(&image) {
        return Err(format!(
            "image '{image}' must be a registry reference with an explicit tag or @sha256: digest, such as nginx:1.30 or ghcr.io/acme/web@sha256:… (no URL, no spaces)"
        ));
    }
    let port = req.port.or(app.map(|a| a.port));
    if port == Some(0) {
        return Err("port must be 1-65535".into());
    }

    let mut env: BTreeMap<String, String> = app
        .map(|a| {
            a.env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if req.env.len() + req.secret_env.len() > 50 {
        return Err("at most 50 environment variables".into());
    }
    for (k, v) in req.env.iter().chain(req.secret_env.iter()) {
        if !env_key_ok(k) {
            return Err(format!(
                "environment variable name '{k}' must be letters, digits and '_', not starting with a digit"
            ));
        }
        if v.len() > 4096 {
            return Err(format!("the value of {k} is longer than 4096 characters"));
        }
    }
    if let Some(k) = req.env.keys().find(|k| req.secret_env.contains_key(*k)) {
        return Err(format!("{k} is in both env and secret_env"));
    }
    env.extend(req.env.clone());

    let mut secrets: BTreeMap<String, String> = BTreeMap::new();
    for k in app.map(|a| a.secrets).unwrap_or(&[]) {
        secrets.insert(k.to_string(), secret());
    }
    // A given secret replaces a generated one of the same name.
    secrets.extend(req.secret_env.clone());
    for k in secrets.keys() {
        env.remove(k);
    }

    let replicas = req.replicas.unwrap_or(1);
    if !(1..=20).contains(&replicas) {
        return Err("replicas must be 1-20".into());
    }
    let storage = match (
        req.storage.as_deref().map(str::trim),
        app.and_then(|a| a.data),
    ) {
        (Some(size), data) if !size.is_empty() => {
            if !size_ok(size) {
                return Err("storage must look like 5Gi, 500Mi or 1Ti".into());
            }
            let path = req
                .mount_path
                .as_deref()
                .map(str::trim)
                .or(data.map(|d| d.0))
                .ok_or("storage needs mount_path: the directory the app keeps its data in")?;
            Some((size.to_string(), path.to_string()))
        }
        (_, Some((path, size))) => Some((
            size.to_string(),
            req.mount_path
                .as_deref()
                .map(str::trim)
                .unwrap_or(path)
                .to_string(),
        )),
        (_, None) => {
            if req.mount_path.is_some() {
                return Err("mount_path only applies with storage".into());
            }
            None
        }
    };
    if let Some((_, path)) = &storage
        && !mount_path_ok(path)
    {
        return Err(format!(
            "mount_path '{path}' must be an absolute directory that is not a system path"
        ));
    }
    if storage.is_some() && replicas != 1 {
        return Err(
            "an app with storage runs one replica: its volume can be mounted by one pod".into(),
        );
    }

    let expose = match req.expose.as_deref().unwrap_or("cluster") {
        "cluster" => Expose::Cluster,
        "nodeport" => Expose::NodePort,
        "none" => Expose::None,
        o => {
            return Err(format!(
                "expose must be cluster, nodeport or none, not '{o}'"
            ));
        }
    };
    if expose != Expose::None && port.is_none() {
        return Err("a Service needs a port (or set expose to none)".into());
    }
    if req.command.len() > 32 || req.args.len() > 32 {
        return Err("at most 32 command and args entries".into());
    }
    if req
        .command
        .iter()
        .chain(req.args.iter())
        .any(|a| a.len() > 1024)
    {
        return Err("a command or argument is longer than 1024 characters".into());
    }
    if let Some(c) = &req.cpu
        && !cpu_ok(c)
    {
        return Err("cpu must look like 500m or 2".into());
    }
    let memory = match req.memory.as_deref() {
        Some(m) if !size_ok(m) => return Err("memory must look like 512Mi or 2Gi".into()),
        Some(m) => m.to_string(),
        None => app.map(|a| a.memory).unwrap_or("512Mi").to_string(),
    };
    let run_as = match (req.run_as_user, app) {
        (Some(0), _) => return Err("run_as_user 0 (root) is not allowed".into()),
        (Some(u), _) => Some((u, u)),
        (None, Some(a)) => Some(a.run_as),
        (None, None) => None,
    };
    let command = if req.command.is_empty() {
        vec![]
    } else {
        req.command.clone()
    };
    let args = if req.args.is_empty() {
        // Catalog arguments belong to the catalog image; a replaced command takes its own.
        if command.is_empty() {
            app.map(|a| a.args.iter().map(|s| s.to_string()).collect())
                .unwrap_or_default()
        } else {
            vec![]
        }
    } else {
        req.args.clone()
    };

    Ok(Plan {
        name,
        namespace,
        app: app
            .map(|a| a.id.to_string())
            .unwrap_or_else(|| "custom".into()),
        image,
        port,
        replicas,
        env,
        secrets,
        storage,
        command,
        args,
        expose,
        cpu: req.cpu.clone(),
        memory,
        run_as,
    })
}

/// The objects of a plan.
#[derive(Debug, Clone)]
pub struct Manifests {
    pub secret: Option<Value>,
    pub pvc: Option<Value>,
    pub deployment: Value,
    pub service: Option<Value>,
}

fn labels(p: &Plan) -> Value {
    json!({
        "app.kubernetes.io/name": p.name,
        "app.kubernetes.io/instance": p.name,
        LABEL_MANAGED_BY: "veyron",
        LABEL_KIND: KIND_APP,
        LABEL_APP: p.app,
    })
}

pub fn manifests(p: &Plan) -> Manifests {
    let meta = |name: &str| json!({"name": name, "namespace": p.namespace, "labels": labels(p)});
    let secret = (!p.secrets.is_empty()).then(|| {
        json!({
            "apiVersion": "v1", "kind": "Secret", "metadata": meta(&p.secret_name()),
            "type": "Opaque", "stringData": p.secrets,
        })
    });
    let pvc = p.storage.as_ref().map(|(size, _)| {
        json!({
            "apiVersion": "v1", "kind": "PersistentVolumeClaim", "metadata": meta(&format!("{}-data", p.name)),
            "spec": {"accessModes": ["ReadWriteOnce"], "resources": {"requests": {"storage": size}}},
        })
    });

    let mut env: Vec<Value> = p
        .env
        .iter()
        .map(|(k, v)| json!({"name": k, "value": v}))
        .collect();
    for k in p.secrets.keys() {
        env.push(
            json!({"name": k, "valueFrom": {"secretKeyRef": {"name": p.secret_name(), "key": k}}}),
        );
    }
    let mut container = json!({
        "name": "app",
        "image": p.image,
        "imagePullPolicy": "IfNotPresent",
        "env": env,
        "securityContext": container_security(p),
        "resources": {
            // Memory cannot be reclaimed from a running process, so the request is the limit; CPU can burst.
            "requests": {"cpu": p.cpu.clone().unwrap_or_else(|| "50m".into()), "memory": p.memory},
            "limits": {"cpu": p.cpu.clone().unwrap_or_else(|| "1".into()), "memory": p.memory},
        },
    });
    if let Some(port) = p.port {
        container["ports"] = json!([{"name": "app", "containerPort": port, "protocol": "TCP"}]);
        container["readinessProbe"] = json!({
            "tcpSocket": {"port": port}, "initialDelaySeconds": 5, "periodSeconds": 10, "failureThreshold": 6,
        });
    }
    if !p.command.is_empty() {
        container["command"] = json!(p.command);
    }
    if !p.args.is_empty() {
        container["args"] = json!(p.args);
    }
    let mut pod_spec = json!({
        "automountServiceAccountToken": false,
        "securityContext": {"seccompProfile": {"type": "RuntimeDefault"}},
        "containers": [container],
    });
    if let Some((uid, gid)) = p.run_as {
        pod_spec["securityContext"]["runAsNonRoot"] = json!(true);
        pod_spec["securityContext"]["runAsUser"] = json!(uid);
        pod_spec["securityContext"]["runAsGroup"] = json!(gid);
        pod_spec["securityContext"]["fsGroup"] = json!(gid);
    }
    if let Some((_, path)) = &p.storage {
        pod_spec["containers"][0]["volumeMounts"] = json!([{"name": "data", "mountPath": path}]);
        pod_spec["volumes"] = json!([{"name": "data", "persistentVolumeClaim": {"claimName": format!("{}-data", p.name)}}]);
    }
    let mut deployment = json!({
        "apiVersion": "apps/v1", "kind": "Deployment", "metadata": meta(&p.name),
        "spec": {
            "replicas": p.replicas,
            "selector": {"matchLabels": {"app.kubernetes.io/instance": p.name, LABEL_KIND: KIND_APP}},
            "template": {
                "metadata": {"labels": labels(p)},
                "spec": pod_spec,
            },
        },
    });
    if p.storage.is_some() {
        // One pod owns the volume, so a rollout stops the old pod before starting the new one.
        deployment["spec"]["strategy"] = json!({"type": "Recreate"});
    }
    // Record what is being applied, so a later hand edit can be told apart from it (see `drift`).
    drift::stamp(&mut deployment);
    let service = match (&p.expose, p.port) {
        (Expose::None, _) | (_, None) => None,
        (e, Some(port)) => Some(json!({
            "apiVersion": "v1", "kind": "Service", "metadata": meta(&p.name),
            "spec": {
                "type": if *e == Expose::NodePort { "NodePort" } else { "ClusterIP" },
                "selector": {"app.kubernetes.io/instance": p.name, LABEL_KIND: KIND_APP},
                "ports": [{"name": "app", "port": port, "targetPort": "app", "protocol": "TCP"}],
            },
        })),
    };
    Manifests {
        secret,
        pvc,
        deployment,
        service,
    }
}

/// An image that runs as a known non-root user drops every capability. One that may start as root keeps the few a
/// typical entrypoint needs (chown its data directory, switch to its service user, bind a low port).
fn container_security(p: &Plan) -> Value {
    let caps = if p.run_as.is_some() {
        json!({"drop": ["ALL"]})
    } else {
        json!({"drop": ["ALL"], "add": ["CHOWN", "DAC_OVERRIDE", "FOWNER", "SETGID", "SETUID", "NET_BIND_SERVICE"]})
    };
    json!({"allowPrivilegeEscalation": false, "capabilities": caps})
}

/// The manifests with secret values hidden, for a dry run and for logs.
pub fn redacted(m: &Manifests) -> Value {
    let mut secret = m.secret.clone();
    if let Some(s) = secret.as_mut()
        && let Some(obj) = s.get_mut("stringData").and_then(Value::as_object_mut)
    {
        for v in obj.values_mut() {
            *v = json!("<generated or given: hidden>");
        }
    }
    json!({
        "secret": secret, "persistentVolumeClaim": m.pvc, "deployment": m.deployment, "service": m.service,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pw() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("pw{n}")
        }
    }

    fn req(v: Value) -> DeployRequest {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn keep_for_is_one_of_the_choices_and_has_to_be_confirmed() {
        let ok = json!({"app": "nginx", "keep_for_hours": 8, "confirm_expiry": true});
        assert!(plan(&req(ok), &mut pw()).is_ok());
        let unconfirmed = json!({"app": "nginx", "keep_for_hours": 2});
        assert!(
            plan(&req(unconfirmed), &mut pw())
                .unwrap_err()
                .contains("confirm_expiry")
        );
        let odd = json!({"app": "nginx", "keep_for_hours": 3, "confirm_expiry": true});
        assert!(plan(&req(odd), &mut pw()).is_err());
    }

    #[test]
    fn every_catalog_image_is_pinned_and_runs_as_a_non_root_user() {
        let mut ids = std::collections::BTreeSet::new();
        for a in CATALOG {
            assert!(ids.insert(a.id), "duplicate id {}", a.id);
            assert!(image_ok(a.image), "{} image {}", a.id, a.image);
            assert!(
                a.run_as.0 != 0 && a.run_as.1 != 0,
                "{} must not be root",
                a.id
            );
            assert!(a.port > 0);
            if let Some((path, size)) = a.data {
                assert!(mount_path_ok(path) && size_ok(size), "{}", a.id);
            }
            assert!(size_ok(a.memory));
            for k in a.secrets {
                assert!(env_key_ok(k));
            }
            // A catalog entry plans cleanly as it is.
            let p = plan(&req(json!({"app": a.id})), &mut pw())
                .unwrap_or_else(|e| panic!("{}: {e}", a.id));
            assert_eq!(p.secrets.len(), a.secrets.len());
        }
        assert!(ids.len() >= 8);
    }

    #[test]
    fn a_catalog_app_becomes_a_hardened_deployment_with_a_secret_and_a_volume() {
        let p = plan(
            &req(json!({"app": "postgres", "name": "db", "namespace": "shop"})),
            &mut pw(),
        )
        .unwrap();
        let m = manifests(&p);
        let s = m.secret.as_ref().unwrap();
        assert_eq!(s["metadata"]["name"], "db-credentials");
        assert_eq!(s["stringData"]["POSTGRES_PASSWORD"], "pw1");
        assert_eq!(
            m.pvc.as_ref().unwrap()["spec"]["resources"]["requests"]["storage"],
            "10Gi"
        );
        let d = &m.deployment;
        assert_eq!(d["spec"]["strategy"]["type"], "Recreate");
        let pod = &d["spec"]["template"]["spec"];
        assert_eq!(pod["securityContext"]["runAsNonRoot"], true);
        assert_eq!(pod["securityContext"]["runAsUser"], 999);
        assert_eq!(pod["securityContext"]["fsGroup"], 999);
        assert_eq!(pod["automountServiceAccountToken"], false);
        let c = &pod["containers"][0];
        assert_eq!(c["securityContext"]["allowPrivilegeEscalation"], false);
        assert_eq!(c["securityContext"]["capabilities"]["drop"][0], "ALL");
        assert!(c["securityContext"]["capabilities"].get("add").is_none());
        // the password comes from the Secret, never from a literal in the Deployment
        let pass = c["env"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "POSTGRES_PASSWORD")
            .unwrap();
        assert_eq!(pass["valueFrom"]["secretKeyRef"]["name"], "db-credentials");
        assert!(!d.to_string().contains("pw1"));
        assert_eq!(m.service.as_ref().unwrap()["spec"]["type"], "ClusterIP");
        assert_eq!(d["metadata"]["labels"][LABEL_KIND], "app");
        assert_eq!(d["metadata"]["namespace"], "shop");
    }

    #[test]
    fn redis_gets_its_password_in_args_through_the_secret() {
        let p = plan(&req(json!({"app": "redis"})), &mut pw()).unwrap();
        let m = manifests(&p);
        let c = &m.deployment["spec"]["template"]["spec"]["containers"][0];
        assert_eq!(
            c["args"],
            json!(["redis-server", "--requirepass", "$(REDIS_PASSWORD)"])
        );
        assert!(
            c["env"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["name"] == "REDIS_PASSWORD")
        );
        // a command of your own drops the catalog arguments
        let p = plan(
            &req(json!({"app": "redis", "command": ["redis-server", "--port", "6379"]})),
            &mut pw(),
        )
        .unwrap();
        assert!(
            manifests(&p).deployment["spec"]["template"]["spec"]["containers"][0]
                .get("args")
                .is_none()
        );
    }

    #[test]
    fn a_custom_image_needs_a_name_and_an_explicit_tag() {
        assert!(
            plan(&req(json!({"image": "nginx:1.30"})), &mut pw())
                .unwrap_err()
                .contains("name")
        );
        assert!(
            plan(&req(json!({"name": "web"})), &mut pw())
                .unwrap_err()
                .contains("image")
        );
        for bad in [
            "nginx",
            "nginx:",
            "https://x/y:1",
            "ghcr.io/a/b",
            "a b:1",
            "/x:1",
            "x@sha256:abc",
            "ghcr.io:443/a/b",
        ] {
            let e = plan(&req(json!({"name": "web", "image": bad})), &mut pw()).unwrap_err();
            assert!(e.contains("explicit tag"), "{bad}: {e}");
        }
        for ok in [
            "nginx:1.30",
            "ghcr.io/acme/web:2.1",
            "registry.example.com:5000/team/app:v3",
            "docker.io/library/busybox@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            plan(
                &req(json!({"name": "web", "image": ok, "port": 80})),
                &mut pw(),
            )
            .unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
    }

    #[test]
    fn a_custom_app_without_a_user_keeps_only_a_few_capabilities_and_may_not_run_as_root() {
        let p = plan(
            &req(json!({"name": "web", "image": "nginx:1.30", "port": 80})),
            &mut pw(),
        )
        .unwrap();
        let m = manifests(&p);
        let sc = &m.deployment["spec"]["template"]["spec"]["containers"][0]["securityContext"];
        assert_eq!(sc["capabilities"]["drop"][0], "ALL");
        assert!(
            sc["capabilities"]["add"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c == "NET_BIND_SERVICE")
        );
        assert!(!sc["capabilities"]["add"].to_string().contains("SYS_ADMIN"));
        assert!(
            m.deployment["spec"]["template"]["spec"]["securityContext"]
                .get("runAsNonRoot")
                .is_none()
        );
        assert!(
            plan(
                &req(json!({"name": "web", "image": "nginx:1.30", "port": 80, "run_as_user": 0})),
                &mut pw()
            )
            .unwrap_err()
            .contains("root")
        );
        let p = plan(
            &req(json!({"name": "web", "image": "nginx:1.30", "port": 80, "run_as_user": 1000})),
            &mut pw(),
        )
        .unwrap();
        assert!(manifests(&p).deployment["spec"]["template"]["spec"]["containers"][0]["securityContext"]["capabilities"].get("add").is_none());
    }

    #[test]
    fn requests_that_could_hurt_the_cluster_are_refused() {
        let base = |extra: Value| {
            let mut v = json!({"name": "web", "image": "nginx:1.30", "port": 80});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            plan(&req(v), &mut pw())
        };
        assert!(
            base(json!({"namespace": "kube-system"}))
                .unwrap_err()
                .contains("system namespace")
        );
        assert!(base(json!({"namespace": "veyron-system"})).is_err());
        assert!(base(json!({"namespace": "Bad_NS"})).is_err());
        assert!(base(json!({"name": "Web"})).is_err());
        assert!(base(json!({"name": "a".repeat(53)})).is_err());
        assert!(base(json!({"replicas": 0})).is_err());
        assert!(base(json!({"replicas": 21})).is_err());
        assert!(
            base(json!({"storage": "5Gi", "mount_path": "/data", "replicas": 2}))
                .unwrap_err()
                .contains("one replica")
        );
        for path in ["/", "/etc", "/proc/x", "data", "/a/../b", "/a:b"] {
            assert!(
                base(json!({"storage": "1Gi", "mount_path": path})).is_err(),
                "{path}"
            );
        }
        assert!(
            base(json!({"storage": "1Gi"}))
                .unwrap_err()
                .contains("mount_path")
        );
        assert!(base(json!({"storage": "lots", "mount_path": "/d"})).is_err());
        assert!(base(json!({"mount_path": "/d"})).is_err());
        assert!(base(json!({"expose": "loadbalancer"})).is_err());
        assert!(base(json!({"cpu": "fast"})).is_err());
        assert!(base(json!({"memory": "0Mi"})).is_err());
        assert!(base(json!({"env": {"1BAD": "x"}})).is_err());
        assert!(
            base(json!({"env": {"A": "1"}, "secret_env": {"A": "2"}}))
                .unwrap_err()
                .contains("both")
        );
        assert!(
            plan(
                &req(json!({"name": "web", "image": "nginx:1.30", "expose": "cluster"})),
                &mut pw()
            )
            .unwrap_err()
            .contains("port")
        );
        assert!(
            plan(&req(json!({"app": "nope"})), &mut pw())
                .unwrap_err()
                .contains("not in the catalog")
        );
        // unknown fields are an error, not ignored
        assert!(
            serde_json::from_value::<DeployRequest>(json!({"app": "nginx", "privileged": true}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<DeployRequest>(json!({"app": "nginx", "host_network": true}))
                .is_err()
        );
    }

    #[test]
    fn secret_values_go_to_the_secret_and_a_dry_run_hides_them() {
        let p = plan(
            &req(
                json!({"name": "api", "image": "ghcr.io/acme/api:1.0", "port": 8080,
                "env": {"LOG": "debug"}, "secret_env": {"TOKEN": "s3cr3t"}, "expose": "nodeport"}),
            ),
            &mut pw(),
        )
        .unwrap();
        let m = manifests(&p);
        assert_eq!(m.secret.as_ref().unwrap()["stringData"]["TOKEN"], "s3cr3t");
        assert!(!m.deployment.to_string().contains("s3cr3t"));
        assert_eq!(m.service.as_ref().unwrap()["spec"]["type"], "NodePort");
        let shown = redacted(&m).to_string();
        assert!(!shown.contains("s3cr3t") && shown.contains("hidden"));
        let none = plan(
            &req(json!({"name": "job", "image": "busybox:1.37", "expose": "none"})),
            &mut pw(),
        )
        .unwrap();
        let m = manifests(&none);
        assert!(m.service.is_none() && m.secret.is_none() && m.pvc.is_none());
    }

    #[test]
    fn generated_passwords_are_long_and_shell_safe() {
        let a = generate_password();
        assert_eq!(a.len(), 28);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, generate_password());
    }

    #[test]
    fn the_catalog_json_lists_every_app_and_the_custom_fields() {
        let c = catalog_json();
        assert_eq!(c["apps"].as_array().unwrap().len(), CATALOG.len());
        assert!(
            c["custom"]["fields"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "image")
        );
        assert!(c["apps"].to_string().contains("postgres:18"));
    }
}
