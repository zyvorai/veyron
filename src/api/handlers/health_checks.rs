// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Plain-English health checks with one-click, audited fixes.
//!
//! - `GET /api/v1/health/checks` returns `[{id, title, status: ok|warn|fail, plain_english, fix}]`.
//! - `POST /api/v1/health/fix/{id}` (Admin) runs one fix from a fixed allow-list. Fixes are
//!   idempotent, only touch objects inside the cluster that Veyron manages, and write an audit
//!   event. Problems that live on the host (virtualization, folder ownership, disk space) are never
//!   "fixed" by pretending: the response carries the exact command to run on the server instead.
//!
//! The evaluation (`evaluate`) is a pure function of a `Snapshot`, so it is unit-tested without a
//! cluster; `gather` is the thin layer that fills the snapshot from Kubernetes.

use base64::Engine;
use serde::Serialize;

pub const OPERATOR_DEPLOYMENT: &str = "veyron-operator";
pub const KAIRON_SECRET: &str = "veyron-kairon";
pub const CONSOLE_TOKEN_SECRET: &str = "kairon-console-token";
pub const KAIRON_NAMESPACE: &str = "kairon-system";
pub const CACHE_DIR: &str = "/var/lib/kairon-node/image-cache";
pub const WARN_CERT_DAYS: i64 = 30;
const CRASH_RESTARTS: i32 = 5;

// ---------------------------------------------------------------------------
// Fix allow-list
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixKind {
    /// Create the `veyron-kairon` Secret from `kairon-console-token`.
    LinkConsole,
    /// Restart Veyron's own pod so it reads the Secret.
    RestartApi,
    /// Delete the operator Deployment when KubeVirt is absent.
    RemoveOperator,
    /// Delete crash-looping pods that have a controller, so they start fresh.
    RestartStuck,
    /// Not run by Veyron: only describes the one-line command for the server's owner.
    Host(&'static str),
}

/// Every fix id the API will accept. Anything else is a 404.
pub const FIX_IDS: &[&str] = &[
    "link-console",
    "restart-api",
    "remove-operator",
    "restart-stuck",
    "host-kvm",
    "host-image-cache",
    "host-disk-space",
];

pub const CMD_KVM: &str = "sudo modprobe kvm_intel || sudo modprobe kvm_amd; ls -l /dev/kvm";
pub const CMD_CACHE: &str = "sudo chown -R 65532:65532 /var/lib/kairon-node/image-cache";
pub const CMD_DISK: &str = "sudo du -xh /var/lib/fluxvm --max-depth=1 | sort -h | tail -n 8";

pub fn fix_kind(id: &str) -> Option<FixKind> {
    Some(match id {
        "link-console" => FixKind::LinkConsole,
        "restart-api" => FixKind::RestartApi,
        "remove-operator" => FixKind::RemoveOperator,
        "restart-stuck" => FixKind::RestartStuck,
        "host-kvm" => FixKind::Host(CMD_KVM),
        "host-image-cache" => FixKind::Host(CMD_CACHE),
        "host-disk-space" => FixKind::Host(CMD_DISK),
        _ => return None,
    })
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Fix {
    pub id: &'static str,
    pub label: &'static str,
    /// True when Veyron itself can apply it without risk to data. Host fixes are `false`: they
    /// only show a command.
    pub safe: bool,
    /// What pressing the button changes, in plain words (shown before confirming).
    pub will_change: &'static str,
}

fn fix(id: &'static str) -> Fix {
    match id {
        "link-console" => Fix {
            id,
            label: "Link the console",
            safe: true,
            will_change: "Veyron will copy the console access key that Kairon created into a saved secret named veyron-kairon. Nothing is deleted. Veyron needs one restart afterwards.",
        },
        "restart-api" => Fix {
            id,
            label: "Restart Veyron",
            safe: true,
            will_change: "Veyron restarts and is unavailable for a few seconds. Your machines keep running.",
        },
        "remove-operator" => Fix {
            id,
            label: "Remove the unused helper",
            safe: true,
            will_change: "The helper service veyron-operator is removed because it needs KubeVirt, which is not installed here. Your machines and data are not touched. Reinstalling Veyron brings it back.",
        },
        "restart-stuck" => Fix {
            id,
            label: "Restart what is stuck",
            safe: true,
            will_change: "Each program listed as stuck is stopped; its controller starts a fresh copy right away. Your machines and disks are not touched.",
        },
        "host-kvm" => Fix {
            id,
            label: "Show me the command",
            safe: false,
            will_change: "Nothing. Veyron cannot change the server's hardware settings; it will show you one command to run on the server.",
        },
        "host-image-cache" => Fix {
            id,
            label: "Show me the command",
            safe: false,
            will_change: "Nothing. Veyron cannot change folders on the server; it will show you one command to run there.",
        },
        _ => Fix {
            id: "host-disk-space",
            label: "Show me the command",
            safe: false,
            will_change: "Nothing. It will show you a command that lists what uses the most space.",
        },
    }
}

// ---------------------------------------------------------------------------
// Snapshot and evaluation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFacts {
    pub name: String,
    pub ready: bool,
    /// `kairon.zyvor.dev/capable=true`: Kairon found virtualization usable on this server.
    pub capable: bool,
    pub disk_pressure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashPod {
    pub namespace: String,
    pub name: String,
    pub restarts: i32,
    /// Has a controller that will recreate it.
    pub controlled: bool,
}

impl CrashPod {
    pub fn is_operator(&self) -> bool {
        self.name.starts_with(OPERATOR_DEPLOYMENT)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayProbe {
    /// The process has no console key loaded.
    NotConfigured,
    /// No ready server to ask.
    NoNode,
    Answers,
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub api_reachable: bool,
    pub nodes: Vec<NodeFacts>,
    pub kairon_installed: bool,
    pub controller: Option<(i32, i32)>,
    pub node_agent: Option<(i32, i32)>,
    pub kairon_secret_present: bool,
    /// The Secret holds a console key but no `VEYRON_KAIRON_NODE_URL`, so Veyron dials plain http. Made by Veyron before it wrote the URL.
    pub kairon_secret_lacks_url: bool,
    pub console_token_present: bool,
    pub relay: Option<RelayProbe>,
    /// `None` when the node log could not be read.
    pub cache_permission_error: Option<bool>,
    pub backup_destination: Option<String>,
    /// Days until the soonest certificate expires, and its name.
    pub cert: Option<(String, i64)>,
    pub crashing: Vec<CrashPod>,
    /// `None` when the question could not be answered.
    pub kubevirt_present: Option<bool>,
    /// Cluster-wide disk-snapshot capability; `None` when Kairon is not the backend.
    pub snapshots: Option<crate::api::snapshot_caps::Capability>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    /// `ok`, `warn` or `fail`.
    pub status: &'static str,
    pub plain_english: String,
    pub fix: Option<Fix>,
}

fn check(
    id: &'static str,
    title: &'static str,
    status: &'static str,
    text: impl Into<String>,
    f: Option<&'static str>,
) -> Check {
    Check {
        id,
        title,
        status,
        plain_english: text.into(),
        fix: f.map(fix),
    }
}

pub fn evaluate(s: &Snapshot) -> Vec<Check> {
    let mut out = Vec::new();

    // 1. Control plane
    out.push(if s.api_reachable {
        check("control_plane", "Veyron can reach the server's manager", "ok", "Veyron is connected and working.", None)
    } else {
        check("control_plane", "Veyron can reach the server's manager", "fail", "Veyron cannot reach the part of the server that manages everything. If this just started, wait a minute. If it stays red, restart the server.", None)
    });

    // 2. Kairon controller and node
    let kairon = |id, title, v: Option<(i32, i32)>, what: &str| match v {
        _ if !s.kairon_installed => check(
            id,
            title,
            "fail",
            "Kairon, the part that runs virtual machines, is not installed on this server.",
            None,
        ),
        Some((r, d)) if d > 0 && r >= d => {
            check(id, title, "ok", format!("{what} is running."), None)
        }
        Some((r, d)) if r > 0 => check(
            id,
            title,
            "warn",
            format!("{what} is only partly ready ({r} of {d}). It may still be starting."),
            None,
        ),
        Some(_) => check(
            id,
            title,
            "fail",
            format!("{what} is not running, so machines cannot start."),
            Some("restart-stuck"),
        ),
        None => check(id, title, "fail", format!("{what} was not found."), None),
    };
    out.push(kairon(
        "kairon_controller",
        "Kairon controller is ready",
        s.controller,
        "The Kairon controller",
    ));
    out.push(kairon(
        "kairon_node",
        "Kairon is ready on the server",
        s.node_agent,
        "Kairon on the server",
    ));

    // 3. Virtualization
    let capable = s.nodes.iter().any(|n| n.capable && n.ready);
    out.push(if capable {
        check("virtualization", "This server can run virtual machines", "ok", "Hardware virtualization (KVM) is available.", None)
    } else if s.nodes.is_empty() {
        check("virtualization", "This server can run virtual machines", "warn", "Veyron has not seen any server yet, so it cannot tell.", None)
    } else {
        check("virtualization", "This server can run virtual machines", "fail", format!("Kairon reports that no server can run virtual machines. Usually virtualization is switched off in the BIOS, or this server is itself a virtual machine without nested virtualization. After you fix that, run this on the server, then press Check again: {CMD_KVM}"), Some("host-kvm"))
    });

    // 4. Image cache
    out.push(match s.cache_permission_error {
        Some(true) => check("image_cache", "Operating system images can be saved", "fail", format!("Kairon cannot write to its image folder, so new machines will not start. Run this on the server, then press Check again: {CMD_CACHE}"), Some("host-image-cache")),
        Some(false) => check("image_cache", "Operating system images can be saved", "ok", "No folder permission problems appear in Kairon's recent log.", None),
        None => check("image_cache", "Operating system images can be saved", "warn", "Veyron could not read Kairon's log to check the image folder, so this is unknown.", None),
    });

    // 5. VNC / console link
    out.push(console_link(s));

    // 6. Disk space
    let pressured: Vec<&str> = s
        .nodes
        .iter()
        .filter(|n| n.disk_pressure)
        .map(|n| n.name.as_str())
        .collect();
    out.push(if pressured.is_empty() {
        check("disk_space", "The server has free disk space", "ok", "The server does not report that it is running out of disk space. Veyron cannot see the exact amount from here.", None)
    } else {
        check("disk_space", "The server has free disk space", "fail", format!("{} is running out of disk space, so machines may stop. Free some space, for example by removing old backups or unused images. To see what is using it, run this on the server: {CMD_DISK}", pressured.join(", ")), Some("host-disk-space"))
    });

    // 7. Backup destination
    out.push(match s.backup_destination.as_deref() {
        Some(d) if !d.is_empty() && d != "none" => check("backups", "Backups have a destination", "ok", "Backups are set up. The first backup is the real proof that the destination works.", None),
        _ => check("backups", "Backups have a destination", "warn", "No backup destination is set up, so your machines are not protected if the server is lost. Choose one under Backups.", None),
    });

    // 8. Certificates
    out.push(match &s.cert {
        None => check("certificate", "Secure connection certificate", "warn", "Veyron found no certificate to check.", None),
        Some((name, d)) if *d < 0 => check("certificate", "Secure connection certificate", "fail", format!("The certificate {name} expired {} day(s) ago, so browsers and tools will refuse to connect. Replace it with a new one.", -d), None),
        Some((name, d)) if *d <= WARN_CERT_DAYS => check("certificate", "Secure connection certificate", "warn", format!("The certificate {name} expires in {d} day(s). Renew it before then."), None),
        Some((_, d)) => check("certificate", "Secure connection certificate", "ok", format!("The certificate is valid for another {d} days."), None),
    });

    // 9. Crash-looping programs
    let operator_orphan =
        s.crashing.iter().any(|p| p.is_operator()) && s.kubevirt_present == Some(false);
    let others = s
        .crashing
        .iter()
        .filter(|p| !(operator_orphan && p.is_operator()))
        .count();
    out.push(if s.crashing.is_empty() {
        check("crashing", "Nothing keeps stopping and restarting", "ok", "All of Veyron's and Kairon's programs are steady.", None)
    } else if operator_orphan && others == 0 {
        check("crashing", "Nothing keeps stopping and restarting", "fail", "The helper service veyron-operator keeps stopping because it needs KubeVirt, and KubeVirt is not installed here. You do not need it with Kairon, so it is safe to remove.", Some("remove-operator"))
    } else {
        let names: Vec<String> = s.crashing.iter().map(|p| format!("{} ({} restarts)", p.name, p.restarts)).collect();
        let fixable = s.crashing.iter().any(|p| p.controlled && !(operator_orphan && p.is_operator()));
        check("crashing", "Nothing keeps stopping and restarting", "fail", format!("These keep stopping and restarting: {}. A restart often clears a one-off problem; if it comes back, send the Veyron logs to support.", names.join(", ")), if fixable { Some("restart-stuck") } else { None })
    });

    // 10. Snapshots
    if let Some(cap) = &s.snapshots {
        let (status, text) = crate::api::snapshot_caps::health_line(cap);
        out.push(check(
            "snapshots",
            "Snapshots can be taken",
            status,
            text,
            None,
        ));
    }
    out
}

/// Kairon's relay answers a plain-http request with this when it serves HTTPS.
fn relay_wants_https(error: &str) -> bool {
    error.contains("HTTP request to an HTTPS server")
}

fn console_link(s: &Snapshot) -> Check {
    const T: &str = "Console link is working";
    match (&s.relay, s.kairon_secret_present) {
        (_, false) if s.console_token_present => check(
            "console_link",
            T,
            "fail",
            "Opening a machine's screen will not work yet: Veyron has not been given Kairon's console key. One click links them.",
            Some("link-console"),
        ),
        (_, false) => check(
            "console_link",
            T,
            "fail",
            "Opening a machine's screen will not work: Kairon's console key was not found, so Kairon may not be fully installed.",
            None,
        ),
        (Some(RelayProbe::NotConfigured) | None, true) => check(
            "console_link",
            T,
            "warn",
            "The console key is saved, but Veyron has not loaded it yet. Restart Veyron once to finish linking.",
            Some("restart-api"),
        ),
        (Some(RelayProbe::NoNode), true) => check(
            "console_link",
            T,
            "warn",
            "There is no ready server to test the console link against yet.",
            None,
        ),
        (Some(RelayProbe::Answers), true) => check(
            "console_link",
            T,
            "ok",
            "Veyron can open machine screens.",
            None,
        ),
        (Some(RelayProbe::Failed(e)), true)
            if relay_wants_https(e) && s.kairon_secret_lacks_url =>
        {
            check(
                "console_link",
                T,
                "fail",
                "Veyron has the console key but not the address of Kairon's console server, so it asks in plain http and Kairon refuses. One click adds the address.",
                Some("link-console"),
            )
        }
        (Some(RelayProbe::Failed(e)), true) if relay_wants_https(e) => check(
            "console_link",
            T,
            "warn",
            "The console address is saved, but Veyron has not loaded it yet. Restart Veyron once to finish linking.",
            Some("restart-api"),
        ),
        (Some(RelayProbe::Failed(e)), true) => check(
            "console_link",
            T,
            "fail",
            format!(
                "Veyron has the console key but the server did not answer ({e}). Check that Kairon is running and that port 8090 on the server is not blocked."
            ),
            None,
        ),
    }
}

/// Fixes that a check offers, for validating a request against what is currently wrong.
pub fn offered(checks: &[Check], id: &str) -> bool {
    checks
        .iter()
        .any(|c| c.fix.as_ref().is_some_and(|f| f.id == id))
}

/// Pods that should count as crash-looping.
pub fn is_crashing(waiting_reason: Option<&str>, restarts: i32, ready: bool) -> bool {
    waiting_reason == Some("CrashLoopBackOff") || (restarts >= CRASH_RESTARTS && !ready)
}

/// Whether Kairon's node log shows a permission problem with the image cache.
pub fn log_shows_cache_permission_error(log: &str) -> bool {
    log.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.contains("permission denied") && (l.contains("image-cache") || l.contains("image cache"))
    })
}

// ---------------------------------------------------------------------------
// Certificate expiry (minimal DER walk: no X.509 parser dependency)
// ---------------------------------------------------------------------------

pub fn pem_to_der(pem: &str) -> Option<Vec<u8>> {
    let start = pem.find("-----BEGIN CERTIFICATE-----")? + "-----BEGIN CERTIFICATE-----".len();
    let end = pem[start..].find("-----END CERTIFICATE-----")? + start;
    let b64: String = pem[start..end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

fn der_next<'a>(b: &'a [u8], i: &mut usize) -> Option<(u8, &'a [u8])> {
    let tag = *b.get(*i)?;
    let l0 = *b.get(*i + 1)?;
    let (len, hdr) = if l0 < 0x80 {
        (l0 as usize, 2)
    } else {
        let n = (l0 & 0x7f) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for k in 0..n {
            len = (len << 8) | *b.get(*i + 2 + k)? as usize;
        }
        (len, 2 + n)
    };
    let start = *i + hdr;
    let content = b.get(start..start.checked_add(len)?)?;
    *i = start + len;
    Some((tag, content))
}

/// `notAfter` of a DER certificate, as unix seconds.
pub fn cert_not_after(der: &[u8]) -> Option<i64> {
    let mut i = 0;
    let (_, cert) = der_next(der, &mut i)?;
    let mut j = 0;
    let (_, tbs) = der_next(cert, &mut j)?;
    let mut k = 0;
    let (mut tag, mut item) = der_next(tbs, &mut k)?;
    if tag == 0xa0 {
        // optional explicit version
        (tag, item) = der_next(tbs, &mut k)?;
    }
    let _ = (tag, item); // serial number
    der_next(tbs, &mut k)?; // signature algorithm
    der_next(tbs, &mut k)?; // issuer
    let (_, validity) = der_next(tbs, &mut k)?;
    let mut v = 0;
    der_next(validity, &mut v)?; // notBefore
    let (tag, na) = der_next(validity, &mut v)?;
    let s = std::str::from_utf8(na).ok()?;
    let naive = match tag {
        0x17 => {
            let yy: i32 = s.get(0..2)?.parse().ok()?;
            let full = format!("{}{}", if yy >= 50 { "19" } else { "20" }, s.get(0..12)?);
            chrono::NaiveDateTime::parse_from_str(&full, "%Y%m%d%H%M%S").ok()?
        }
        0x18 => chrono::NaiveDateTime::parse_from_str(s.get(0..14)?, "%Y%m%d%H%M%S").ok()?,
        _ => return None,
    };
    Some(naive.and_utc().timestamp())
}

/// Whole days from `now` until `not_after` (negative once expired).
pub fn days_until(not_after: i64, now: i64) -> i64 {
    (not_after - now).div_euclid(86_400)
}

// ---------------------------------------------------------------------------
// Cluster access
// ---------------------------------------------------------------------------

#[cfg(feature = "web")]
mod http {
    use super::*;
    use crate::api::auth_context::AuthContext;
    use crate::api::http_server::web::SharedState;
    use axum::{
        Extension, Json, Router,
        extract::{Path, State},
        http::StatusCode,
        routing::{get, post},
    };
    use k8s_openapi::api::apps::v1::{DaemonSet, Deployment};
    use k8s_openapi::api::core::v1::{ConfigMap, Node, Pod, Secret};
    use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition;
    use kube::api::{Api, DeleteParams, ListParams, LogParams, Patch, PatchParams, PostParams};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    type Reply = (StatusCode, Json<Value>);

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/health/checks", get(checks))
            .route("/health/fix/:id", post(run_fix))
            .with_state(state)
    }

    struct Ctx {
        client: kube::Client,
        ns: String,
    }

    async fn ctx(state: &SharedState) -> Ctx {
        let s = state.read().await;
        Ctx {
            client: s.kube_client.client(),
            ns: s.namespace.clone(),
        }
    }

    fn scan_namespaces(ns: &str) -> Vec<String> {
        let mut v = vec![
            "veyron-system".to_string(),
            KAIRON_NAMESPACE.to_string(),
            ns.to_string(),
        ];
        v.dedup();
        v.sort();
        v.dedup();
        v
    }

    async fn secret_text(c: &Ctx, ns: &str, name: &str) -> Option<BTreeMap<String, String>> {
        let api: Api<Secret> = Api::namespaced(c.client.clone(), ns);
        let s = api.get_opt(name).await.ok()??;
        Some(
            s.data
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(k, v)| String::from_utf8(v.0).ok().map(|v| (k, v)))
                .collect(),
        )
    }

    async fn crashing_pods(c: &Ctx) -> Vec<CrashPod> {
        let mut out = Vec::new();
        for ns in scan_namespaces(&c.ns) {
            let api: Api<Pod> = Api::namespaced(c.client.clone(), &ns);
            let Ok(list) = api.list(&ListParams::default()).await else {
                continue;
            };
            for p in list.items {
                let Some(st) = p.status.as_ref() else {
                    continue;
                };
                let statuses = st.container_statuses.clone().unwrap_or_default();
                let restarts = statuses.iter().map(|s| s.restart_count).max().unwrap_or(0);
                let waiting = statuses
                    .iter()
                    .find_map(|s| s.state.as_ref()?.waiting.as_ref()?.reason.clone());
                let ready = !statuses.is_empty() && statuses.iter().all(|s| s.ready);
                if is_crashing(waiting.as_deref(), restarts, ready) {
                    out.push(CrashPod {
                        namespace: ns.clone(),
                        name: p.metadata.name.clone().unwrap_or_default(),
                        restarts,
                        controlled: p
                            .metadata
                            .owner_references
                            .as_ref()
                            .is_some_and(|o| !o.is_empty()),
                    });
                }
            }
        }
        out
    }

    async fn kubevirt_present(c: &Ctx) -> Option<bool> {
        let api: Api<CustomResourceDefinition> = Api::all(c.client.clone());
        api.get_opt("virtualmachines.kubevirt.io")
            .await
            .ok()
            .map(|o| o.is_some())
    }

    async fn earliest_cert(c: &Ctx) -> Option<(String, i64)> {
        let now = chrono::Utc::now().timestamp();
        let mut best: Option<(String, i64)> = None;
        for ns in scan_namespaces(&c.ns) {
            let api: Api<Secret> = Api::namespaced(c.client.clone(), &ns);
            let Ok(list) = api
                .list(&ListParams::default().fields("type=kubernetes.io/tls"))
                .await
            else {
                continue;
            };
            for s in list.items {
                let name = s.metadata.name.clone().unwrap_or_default();
                let Some(crt) = s.data.as_ref().and_then(|d| d.get("tls.crt")) else {
                    continue;
                };
                let Some(der) = String::from_utf8(crt.0.clone())
                    .ok()
                    .and_then(|p| pem_to_der(&p))
                else {
                    continue;
                };
                let Some(na) = cert_not_after(&der) else {
                    continue;
                };
                let days = days_until(na, now);
                if best.as_ref().is_none_or(|(_, d)| days < *d) {
                    best = Some((name, days));
                }
            }
        }
        best
    }

    async fn gather(c: &Ctx) -> Snapshot {
        let mut s = Snapshot::default();
        match Api::<Node>::all(c.client.clone())
            .list(&ListParams::default())
            .await
        {
            Ok(list) => {
                s.api_reachable = true;
                s.nodes = list
                    .items
                    .iter()
                    .map(|n| {
                        let cond = |t: &str| {
                            n.status
                                .as_ref()
                                .and_then(|st| st.conditions.as_ref())
                                .is_some_and(|cs| {
                                    cs.iter().any(|c| c.type_ == t && c.status == "True")
                                })
                        };
                        NodeFacts {
                            name: n.metadata.name.clone().unwrap_or_default(),
                            ready: cond("Ready"),
                            capable: n
                                .metadata
                                .labels
                                .as_ref()
                                .and_then(|l| l.get("kairon.zyvor.dev/capable"))
                                .is_some_and(|v| v == "true"),
                            disk_pressure: cond("DiskPressure"),
                        }
                    })
                    .collect();
            }
            Err(_) => return s,
        }

        let deployments: Api<Deployment> = Api::namespaced(c.client.clone(), KAIRON_NAMESPACE);
        if let Ok(Some(d)) = deployments.get_opt("kairon-controller").await {
            s.kairon_installed = true;
            let st = d.status.unwrap_or_default();
            s.controller = Some((
                st.ready_replicas.unwrap_or(0),
                d.spec.and_then(|x| x.replicas).unwrap_or(1),
            ));
        }
        let daemonsets: Api<DaemonSet> = Api::namespaced(c.client.clone(), KAIRON_NAMESPACE);
        if let Ok(Some(d)) = daemonsets.get_opt("kairon-node").await {
            s.kairon_installed = true;
            let st = d.status.unwrap_or_default();
            s.node_agent = Some((st.number_ready, st.desired_number_scheduled));
        }

        let link = secret_text(c, &c.ns, KAIRON_SECRET).await;
        s.kairon_secret_present = link.is_some();
        s.kairon_secret_lacks_url = link
            .as_ref()
            .is_some_and(|d| !d.contains_key("VEYRON_KAIRON_NODE_URL"));
        s.console_token_present = secret_text(c, KAIRON_NAMESPACE, CONSOLE_TOKEN_SECRET)
            .await
            .is_some();
        s.relay = Some(probe_relay(c, &s.nodes).await);
        s.cache_permission_error = node_log_cache_error(c).await;

        let cms: Api<ConfigMap> = Api::namespaced(c.client.clone(), &c.ns);
        s.backup_destination = cms
            .get_opt("veyron-backup-settings")
            .await
            .ok()
            .flatten()
            .and_then(|cm| cm.data)
            .and_then(|d| d.get("destination").cloned());

        s.cert = earliest_cert(c).await;
        s.crashing = crashing_pods(c).await;
        s.kubevirt_present = kubevirt_present(c).await;
        if s.kairon_installed {
            let facts =
                crate::api::handlers::snapshot_capabilities::gather_cluster(&c.client).await;
            s.snapshots = Some(crate::api::snapshot_caps::csi_cluster(&facts));
        }
        s
    }

    async fn probe_relay(c: &Ctx, nodes: &[NodeFacts]) -> RelayProbe {
        {
            if !crate::kairon::relay::relay_configured() {
                return RelayProbe::NotConfigured;
            }
            let Some(node) = nodes.iter().find(|n| n.ready) else {
                return RelayProbe::NoNode;
            };
            let probe = async {
                let t = crate::kairon::relay::RelayTarget::for_node(&c.client, &node.name).await?;
                t.call_node(reqwest::Method::GET, "capabilities", "", None)
                    .await
            };
            match tokio::time::timeout(std::time::Duration::from_secs(10), probe).await {
                Ok(Ok(_)) => RelayProbe::Answers,
                Ok(Err(e)) => RelayProbe::Failed(format!("{e:#}").chars().take(160).collect()),
                Err(_) => RelayProbe::Failed("timed out".into()),
            }
        }
    }

    async fn node_log_cache_error(c: &Ctx) -> Option<bool> {
        let pods: Api<Pod> = Api::namespaced(c.client.clone(), KAIRON_NAMESPACE);
        let list = pods.list(&ListParams::default()).await.ok()?;
        let mut read_any = false;
        for p in list.items.iter().filter(|p| {
            p.metadata
                .name
                .as_deref()
                .is_some_and(|n| n.starts_with("kairon-node"))
        }) {
            let name = p.metadata.name.clone()?;
            if let Ok(log) = pods
                .logs(
                    &name,
                    &LogParams {
                        tail_lines: Some(300),
                        ..Default::default()
                    },
                )
                .await
            {
                read_any = true;
                if log_shows_cache_permission_error(&log) {
                    return Some(true);
                }
            }
        }
        read_any.then_some(false)
    }

    async fn checks(State(state): State<SharedState>) -> Json<Value> {
        let c = ctx(&state).await;
        Json(json!(evaluate(&gather(&c).await)))
    }

    fn done(id: &str, message: impl Into<String>) -> Reply {
        (
            StatusCode::OK,
            Json(json!({ "id": id, "performed": true, "ok": true, "message": message.into() })),
        )
    }
    fn refused(id: &str, status: StatusCode, message: impl Into<String>) -> Reply {
        (
            status,
            Json(json!({ "id": id, "performed": false, "ok": false, "message": message.into() })),
        )
    }

    async fn audit(c: &Ctx, actor: &str, id: &str, outcome: &str, detail: &str) {
        log::warn!("health fix {id} by {actor}: {outcome} ({detail})");
        let ev = crate::soc::SecurityEvent::new(
            "audit",
            "low",
            "veyron",
            format!("health fix {id} {outcome}: {detail}"),
        )
        .with_actor(actor.to_string())
        .with_action(format!("health.fix.{id}"))
        .with_outcome(outcome.to_string());
        crate::soc::store::append_events(&c.client, &c.ns, vec![ev]).await;
    }

    async fn run_fix(
        State(state): State<SharedState>,
        Extension(auth): Extension<AuthContext>,
        Path(id): Path<String>,
    ) -> Reply {
        let Some(kind) = fix_kind(&id) else {
            return refused(
                &id,
                StatusCode::NOT_FOUND,
                "That is not a fix Veyron knows about.",
            );
        };
        let c = ctx(&state).await;
        let id = id.as_str();
        if let FixKind::Host(cmd) = kind {
            return (
                StatusCode::OK,
                Json(json!({
                    "id": id, "performed": false, "ok": false, "command": cmd,
                    "message": format!("Veyron cannot change this from inside. On the server, run this one line, then press Check again: {cmd}"),
                })),
            );
        }
        // Only act when the problem is actually present right now: stale buttons do nothing.
        let snap = gather(&c).await;
        let now_checks = evaluate(&snap);
        if !offered(&now_checks, id) {
            return refused(
                id,
                StatusCode::CONFLICT,
                "This problem is already gone, so nothing was changed.",
            );
        }
        let result = match kind {
            FixKind::LinkConsole => link_console(&c).await,
            FixKind::RestartApi => restart_api(&c).await,
            FixKind::RemoveOperator => remove_operator(&c, &snap).await,
            FixKind::RestartStuck => restart_stuck(&c, &snap).await,
            FixKind::Host(_) => unreachable!(),
        };
        match result {
            Ok(msg) => {
                audit(&c, &auth.subject, id, "success", &msg).await;
                done(id, msg)
            }
            Err(msg) => {
                audit(&c, &auth.subject, id, "failure", &msg).await;
                refused(id, StatusCode::INTERNAL_SERVER_ERROR, msg)
            }
        }
    }

    /// What the `veyron-kairon` Secret holds. Kairon's console relay serves HTTPS with its own private certificate
    /// by default, so a token alone is not enough: without the URL Veyron falls back to plain `http://`, and the relay
    /// answers "Client sent an HTTP request to an HTTPS server". Same values as `scripts/deploy-all-remote.sh`
    /// and the one-command installer.
    pub(super) fn console_link_data(token: String) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("KAIRON_NODE_CONSOLE_TOKEN".to_string(), token),
            (
                "VEYRON_KAIRON_NODE_URL".to_string(),
                "https://{node_ip}:8090".to_string(),
            ),
            (
                "VEYRON_KAIRON_NODE_TLS_INSECURE".to_string(),
                "1".to_string(),
            ),
        ])
    }

    async fn link_console(c: &Ctx) -> Result<String, String> {
        let secrets: Api<Secret> = Api::namespaced(c.client.clone(), &c.ns);
        if secrets
            .get_opt(KAIRON_SECRET)
            .await
            .map_err(|e| e.to_string())?
            .is_some()
        {
            // A Secret from before Veyron wrote the address holds only the key: add what is missing.
            let have = secret_text(c, &c.ns, KAIRON_SECRET)
                .await
                .unwrap_or_default();
            let missing: BTreeMap<String, String> = console_link_data(String::new())
                .into_iter()
                .filter(|(k, _)| k != "KAIRON_NODE_CONSOLE_TOKEN" && !have.contains_key(k))
                .collect();
            if missing.is_empty() {
                return Ok("Already linked. Restart Veyron once if it still does not work.".into());
            }
            let patch = json!({ "stringData": missing });
            return match secrets
                .patch(KAIRON_SECRET, &PatchParams::default(), &Patch::Merge(&patch))
                .await
            {
                Ok(_) => Ok("Added the console address. Veyron needs one restart to pick this up: press the button again.".into()),
                Err(e) => Err(format!("Could not update the link: {e}")),
            };
        }
        let data = secret_text(c, KAIRON_NAMESPACE, CONSOLE_TOKEN_SECRET)
            .await
            .ok_or("Kairon's console key was not found, so there is nothing to link.")?;
        let token = data
            .get("token")
            .or_else(|| data.values().next())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .ok_or("Kairon's console key is empty.")?;
        let mut secret = Secret::default();
        secret.metadata.name = Some(KAIRON_SECRET.into());
        secret.string_data = Some(console_link_data(token));
        match secrets.create(&PostParams::default(), &secret).await {
            Ok(_) => Ok(
                "Linked. Veyron needs one restart to pick this up: press the button again.".into(),
            ),
            Err(kube::Error::Api(e)) if e.code == 409 => Ok("Already linked.".into()),
            Err(e) => Err(format!("Could not save the link: {e}")),
        }
    }

    async fn restart_api(c: &Ctx) -> Result<String, String> {
        let me = std::env::var("HOSTNAME").map_err(|_| {
            "Veyron cannot tell which program it is, so it cannot restart itself.".to_string()
        })?;
        let pods: Api<Pod> = Api::namespaced(c.client.clone(), &c.ns);
        let pod = pods
            .get_opt(&me)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Veyron is not running as a managed program here, so restart it by hand.")?;
        if pod
            .metadata
            .owner_references
            .as_ref()
            .is_none_or(|o| o.is_empty())
        {
            return Err("Veyron would not start again by itself, so it was not restarted.".into());
        }
        pods.delete(&me, &DeleteParams::default())
            .await
            .map_err(|e| format!("Could not restart: {e}"))?;
        Ok("Restarting. Reload this page in about 20 seconds.".into())
    }

    async fn remove_operator(c: &Ctx, snap: &Snapshot) -> Result<String, String> {
        if snap.kubevirt_present != Some(false) {
            return Err(
                "Veyron cannot confirm that KubeVirt is absent, so it left the helper alone."
                    .into(),
            );
        }
        let ns = snap
            .crashing
            .iter()
            .find(|p| p.is_operator())
            .map(|p| p.namespace.clone())
            .ok_or("The helper is not stopping and restarting any more.")?;
        let api: Api<Deployment> = Api::namespaced(c.client.clone(), &ns);
        match api
            .delete(OPERATOR_DEPLOYMENT, &DeleteParams::default())
            .await
        {
            Ok(_) => Ok("Removed the unused helper service.".into()),
            Err(kube::Error::Api(e)) if e.code == 404 => {
                Ok("The helper service was already gone.".into())
            }
            Err(e) => Err(format!("Could not remove it: {e}")),
        }
    }

    async fn restart_stuck(c: &Ctx, snap: &Snapshot) -> Result<String, String> {
        let orphan_op = snap.kubevirt_present == Some(false);
        let targets: Vec<&CrashPod> = snap
            .crashing
            .iter()
            .filter(|p| p.controlled && !(orphan_op && p.is_operator()))
            .collect();
        if targets.is_empty() {
            return Err("Nothing safe to restart.".into());
        }
        let mut n = 0;
        for p in targets {
            let api: Api<Pod> = Api::namespaced(c.client.clone(), &p.namespace);
            if api.delete(&p.name, &DeleteParams::default()).await.is_ok() {
                n += 1;
            }
        }
        Ok(format!(
            "Restarted {n} stuck program(s). Check again in a minute."
        ))
    }
}

#[cfg(feature = "web")]
pub use http::router;

#[cfg(test)]
mod tests {
    #[cfg(feature = "web")]
    #[test]
    fn the_console_link_names_the_https_relay_not_just_the_token() {
        let d = super::http::console_link_data("tok".into());
        assert_eq!(d["KAIRON_NODE_CONSOLE_TOKEN"], "tok");
        assert_eq!(d["VEYRON_KAIRON_NODE_URL"], "https://{node_ip}:8090");
        assert_eq!(d["VEYRON_KAIRON_NODE_TLS_INSECURE"], "1");
    }

    use super::*;

    const CERT_UTC: &str = "-----BEGIN CERTIFICATE-----\nMIIB/DCCAaICCQDifzsr5z125jAKBggqhkjOPQQDAjAMMQowCAYDVQQDDAFhMB4X\nDTI2MTIwNzA0NTgzMloXDTM2MTIwNDA0NTgzMlowDDEKMAgGA1UEAwwBYTCCAUsw\nggEDBgcqhkjOPQIBMIH3AgEBMCwGByqGSM49AQECIQD/////AAAAAQAAAAAAAAAA\nAAAAAP///////////////zBbBCD/////AAAAAQAAAAAAAAAAAAAAAP//////////\n/////AQgWsY12Ko6k+ez671VdpiGvGUdBrDMU7D2O848PifSYEsDFQDEnTYIhucE\nk2pmeOETnSa3gZ9+kARBBGsX0fLhLEJH+Lzm5WOkQPJ3A32BLeszoPShOUXYmMKW\nT+NC4v4af5uO5+tKfA+eFivOM1drMV7Oy7ZAaDe/UfUCIQD/////AAAAAP//////\n////vOb6racXnoTzucrC/GMlUQIBAQNCAASAW3zV9vuF9mpDTsnXb4jXHww3kLgL\n6MAisZnknN+NeDRWAIk5lkDAqUIUrAGPSPiWUktD/JbNObuqVpsXiIvKMAoGCCqG\nSM49BAMCA0gAMEUCIQCURYh267fo6DeLeMredmH7WkTUcWTcOnQZPnRjyg2qBQIg\naIN0uW9qed9sv5CkiEhm7dpPVu6o6NP1HB/1y/6f6AU=\n-----END CERTIFICATE-----\n";
    const CERT_GEN: &str = "-----BEGIN CERTIFICATE-----\nMIIB/jCCAaQCCQCT0FgDAeJIWjAKBggqhkjOPQQDAjAMMQowCAYDVQQDDAFiMCAX\nDTI2MTIwNzA0NTgzMloYDzIwNTIxMjEwMDQ1ODMyWjAMMQowCAYDVQQDDAFiMIIB\nSzCCAQMGByqGSM49AgEwgfcCAQEwLAYHKoZIzj0BAQIhAP////8AAAABAAAAAAAA\nAAAAAAAA////////////////MFsEIP////8AAAABAAAAAAAAAAAAAAAA////////\n///////8BCBaxjXYqjqT57PrvVV2mIa8ZR0GsMxTsPY7zjw+J9JgSwMVAMSdNgiG\n5wSTamZ44ROdJreBn36QBEEEaxfR8uEsQkf4vOblY6RA8ncDfYEt6zOg9KE5RdiY\nwpZP40Li/hp/m47n60p8D54WK84zV2sxXs7LtkBoN79R9QIhAP////8AAAAA////\n//////+85vqtpxeehPO5ysL8YyVRAgEBA0IABNvlJJNuGc51I+be98FNtPg7/WZi\nZqnbWM3myVoxmbvP8ce43/zXyNO2PA34jCLjTCCNLowVvytZyg7K75sBFLYwCgYI\nKoZIzj0EAwIDSAAwRQIgD94ek3UUNEBv0+ZyoN5M+bfV67J3wIvrGuZYq7xtIIwC\nIQCDUdUzmEuYGaUgHd4mmbeF8oS4GX5Hz/Dmag93iXsPKA==\n-----END CERTIFICATE-----\n";

    fn healthy() -> Snapshot {
        Snapshot {
            api_reachable: true,
            nodes: vec![NodeFacts {
                name: "n1".into(),
                ready: true,
                capable: true,
                disk_pressure: false,
            }],
            kairon_installed: true,
            controller: Some((1, 1)),
            node_agent: Some((1, 1)),
            kairon_secret_present: true,
            kairon_secret_lacks_url: false,
            console_token_present: true,
            relay: Some(RelayProbe::Answers),
            cache_permission_error: Some(false),
            backup_destination: Some("s3".into()),
            cert: Some(("kairon-console-tls".into(), 200)),
            crashing: vec![],
            kubevirt_present: Some(false),
            snapshots: Some(crate::api::snapshot_caps::Capability {
                available: true,
                reason: String::new(),
                missing: vec![],
            }),
        }
    }

    fn by<'a>(c: &'a [Check], id: &str) -> &'a Check {
        c.iter().find(|x| x.id == id).unwrap()
    }

    #[test]
    fn everything_green_when_healthy() {
        let c = evaluate(&healthy());
        assert_eq!(c.len(), 11);
        for x in &c {
            assert_eq!(x.status, "ok", "{}: {}", x.id, x.plain_english);
            assert!(x.fix.is_none());
        }
    }

    #[test]
    fn every_fix_offered_is_in_the_allow_list() {
        let mut worst = healthy();
        worst.api_reachable = true;
        worst.controller = Some((0, 1));
        worst.node_agent = Some((0, 1));
        worst.kairon_secret_present = false;
        worst.nodes[0].capable = false;
        worst.nodes[0].disk_pressure = true;
        worst.cache_permission_error = Some(true);
        worst.crashing = vec![CrashPod {
            namespace: "x".into(),
            name: "p".into(),
            restarts: 9,
            controlled: true,
        }];
        let mut offered_ids = Vec::new();
        for s in [&worst, &{
            let mut w = worst.clone();
            w.kairon_secret_present = true;
            w.relay = Some(RelayProbe::NotConfigured);
            w
        }] {
            for c in evaluate(s) {
                if let Some(f) = c.fix {
                    assert!(FIX_IDS.contains(&f.id), "{}", f.id);
                    assert!(fix_kind(f.id).is_some());
                    offered_ids.push(f.id);
                }
            }
        }
        for want in [
            "link-console",
            "restart-api",
            "restart-stuck",
            "host-kvm",
            "host-image-cache",
            "host-disk-space",
        ] {
            assert!(offered_ids.contains(&want), "{want} never offered");
        }
    }

    #[test]
    fn snapshots_check_warns_with_the_fix_and_keeps_checkpoints_visible() {
        let mut s = healthy();
        s.snapshots = Some(crate::api::snapshot_caps::Capability {
            available: false,
            reason: String::new(),
            missing: vec!["VolumeSnapshot CRDs", "CSI driver with snapshot support"],
        });
        let c = evaluate(&s);
        let x = by(&c, "snapshots");
        assert_eq!(x.status, "warn");
        assert!(x.plain_english.contains("VolumeSnapshot CRDs"));
        assert!(x.plain_english.contains("checkpoints still work"));
        assert!(x.plain_english.contains("Fix:"));
        s.snapshots = None;
        assert!(evaluate(&s).iter().all(|c| c.id != "snapshots"));
    }

    #[test]
    fn allow_list_is_closed_and_host_fixes_only_describe() {
        assert_eq!(fix_kind("rm-rf"), None);
        assert_eq!(fix_kind(""), None);
        assert_eq!(fix_kind("../link-console"), None);
        for id in FIX_IDS {
            let k = fix_kind(id).unwrap();
            let f = fix(id);
            assert_eq!(f.id, *id);
            match k {
                FixKind::Host(cmd) => {
                    assert!(!f.safe, "{id}: host fixes run nothing");
                    assert!(cmd.starts_with("sudo ") || cmd.starts_with("ls "), "{cmd}");
                    assert!(!cmd.contains('\n'), "one line only");
                }
                _ => assert!(f.safe, "{id}"),
            }
            assert!(!f.will_change.is_empty());
        }
    }

    #[test]
    fn missing_console_secret_offers_link_when_kairon_made_a_key() {
        let mut s = healthy();
        s.kairon_secret_present = false;
        s.relay = Some(RelayProbe::NotConfigured);
        let c = evaluate(&s);
        let l = by(&c, "console_link");
        assert_eq!(l.status, "fail");
        assert_eq!(l.fix.as_ref().unwrap().id, "link-console");
        s.console_token_present = false;
        let c = evaluate(&s);
        assert!(by(&c, "console_link").fix.is_none(), "nothing to link from");
    }

    #[test]
    fn a_token_only_secret_that_the_relay_refuses_offers_to_add_the_address() {
        let mut s = healthy();
        let refused = "kairon-node relay /capabilities returned 400 Bad Request: Client sent an HTTP request to an HTTPS server.";
        s.relay = Some(RelayProbe::Failed(refused.into()));
        s.kairon_secret_lacks_url = true;
        let c = evaluate(&s);
        let l = by(&c, "console_link");
        assert_eq!(l.status, "fail");
        assert_eq!(l.fix.as_ref().unwrap().id, "link-console");
        // Address now saved, pod still running on the old environment: a restart is what is left.
        s.kairon_secret_lacks_url = false;
        let c = evaluate(&s);
        assert_eq!(
            by(&c, "console_link").fix.as_ref().unwrap().id,
            "restart-api"
        );
        // Any other relay failure offers no fix.
        s.relay = Some(RelayProbe::Failed("connection refused".into()));
        assert!(by(&evaluate(&s), "console_link").fix.is_none());
    }

    #[test]
    fn saved_but_not_loaded_asks_for_a_restart_then_probes_the_relay() {
        let mut s = healthy();
        s.relay = Some(RelayProbe::NotConfigured);
        let c = evaluate(&s);
        assert_eq!(
            by(&c, "console_link").fix.as_ref().unwrap().id,
            "restart-api"
        );
        s.relay = Some(RelayProbe::Failed("connection refused".into()));
        let c = evaluate(&s);
        assert_eq!(by(&c, "console_link").status, "fail");
        assert!(by(&c, "console_link").plain_english.contains("8090"));
        assert!(by(&c, "console_link").fix.is_none());
    }

    #[test]
    fn host_problems_give_the_exact_command_not_a_runnable_fix() {
        let mut s = healthy();
        s.nodes[0].capable = false;
        s.cache_permission_error = Some(true);
        s.nodes[0].disk_pressure = true;
        let c = evaluate(&s);
        assert!(by(&c, "virtualization").plain_english.contains(CMD_KVM));
        assert!(
            by(&c, "image_cache")
                .plain_english
                .contains("chown -R 65532:65532")
        );
        assert!(
            by(&c, "disk_space")
                .plain_english
                .contains("/var/lib/fluxvm")
        );
        for id in ["virtualization", "image_cache", "disk_space"] {
            assert!(!by(&c, id).fix.as_ref().unwrap().safe);
        }
    }

    #[test]
    fn operator_without_kubevirt_is_removable_only_when_kubevirt_is_known_absent() {
        let mut s = healthy();
        s.crashing = vec![CrashPod {
            namespace: "veyron-system".into(),
            name: "veyron-operator-9bb885b6-fcbsk".into(),
            restarts: 10,
            controlled: true,
        }];
        s.kubevirt_present = Some(false);
        let c = evaluate(&s);
        assert_eq!(
            by(&c, "crashing").fix.as_ref().unwrap().id,
            "remove-operator"
        );
        assert!(by(&c, "crashing").plain_english.contains("KubeVirt"));
        // KubeVirt is present or unknown: the operator is just another stuck program.
        for kv in [Some(true), None] {
            s.kubevirt_present = kv;
            let c = evaluate(&s);
            assert_eq!(by(&c, "crashing").fix.as_ref().unwrap().id, "restart-stuck");
        }
    }

    #[test]
    fn uncontrolled_crashing_pod_gets_no_restart_button() {
        let mut s = healthy();
        s.crashing = vec![CrashPod {
            namespace: "veyron-system".into(),
            name: "loose".into(),
            restarts: 7,
            controlled: false,
        }];
        let c = evaluate(&s);
        assert_eq!(by(&c, "crashing").status, "fail");
        assert!(by(&c, "crashing").fix.is_none());
    }

    #[test]
    fn kairon_and_control_plane_states() {
        let mut s = healthy();
        s.controller = Some((0, 1));
        s.node_agent = Some((1, 2));
        let c = evaluate(&s);
        assert_eq!(by(&c, "kairon_controller").status, "fail");
        assert_eq!(by(&c, "kairon_node").status, "warn");
        s.kairon_installed = false;
        let c = evaluate(&s);
        assert!(
            by(&c, "kairon_controller")
                .plain_english
                .contains("not installed")
        );
        s.api_reachable = false;
        assert_eq!(by(&evaluate(&s), "control_plane").status, "fail");
    }

    #[test]
    fn backups_and_certificates() {
        let mut s = healthy();
        for d in [None, Some("none".to_string()), Some(String::new())] {
            s.backup_destination = d;
            assert_eq!(by(&evaluate(&s), "backups").status, "warn");
        }
        s.cert = Some(("c".into(), 12));
        assert_eq!(by(&evaluate(&s), "certificate").status, "warn");
        s.cert = Some(("c".into(), -3));
        let c = evaluate(&s);
        assert_eq!(by(&c, "certificate").status, "fail");
        assert!(by(&c, "certificate").plain_english.contains("3 day"));
        s.cert = None;
        assert_eq!(by(&evaluate(&s), "certificate").status, "warn");
    }

    #[test]
    fn unknown_log_is_unknown_not_green() {
        let mut s = healthy();
        s.cache_permission_error = None;
        assert_eq!(by(&evaluate(&s), "image_cache").status, "warn");
    }

    #[test]
    fn plain_english_has_no_jargon() {
        let mut s = healthy();
        s.nodes[0].capable = false;
        s.crashing = vec![CrashPod {
            namespace: "a".into(),
            name: "x".into(),
            restarts: 6,
            controlled: true,
        }];
        s.kairon_secret_present = false;
        for c in evaluate(&s) {
            let t = format!("{} {}", c.title, c.plain_english).to_lowercase();
            for bad in [
                "kubernetes",
                "namespace",
                "pvc",
                "crd",
                "crashloopbackoff",
                "daemonset",
                "configmap",
            ] {
                assert!(!t.contains(bad), "{t}");
            }
        }
    }

    #[test]
    fn crash_detection_rules() {
        assert!(is_crashing(Some("CrashLoopBackOff"), 0, false));
        assert!(is_crashing(None, 5, false));
        assert!(
            !is_crashing(None, 10, true),
            "restarted before but steady now"
        );
        assert!(!is_crashing(Some("ContainerCreating"), 0, false));
    }

    #[test]
    fn node_log_scan_finds_cache_permission_errors() {
        assert!(log_shows_cache_permission_error(
            "x\nopen /var/lib/kairon-node/image-cache/a: permission denied\n"
        ));
        assert!(!log_shows_cache_permission_error(
            "permission denied on /etc/foo"
        ));
        assert!(!log_shows_cache_permission_error(""));
    }

    #[test]
    fn certificate_expiry_is_read_from_der() {
        use chrono::TimeZone;
        let want = chrono::Utc
            .with_ymd_and_hms(2036, 12, 4, 4, 58, 32)
            .unwrap()
            .timestamp();
        assert_eq!(cert_not_after(&pem_to_der(CERT_UTC).unwrap()), Some(want));
        let want = chrono::Utc
            .with_ymd_and_hms(2052, 12, 10, 4, 58, 32)
            .unwrap()
            .timestamp();
        assert_eq!(
            cert_not_after(&pem_to_der(CERT_GEN).unwrap()),
            Some(want),
            "GeneralizedTime"
        );
        assert_eq!(cert_not_after(b"garbage"), None);
        assert_eq!(cert_not_after(&[]), None);
        assert_eq!(pem_to_der("not pem"), None);
    }

    #[test]
    fn days_until_rounds_down_and_goes_negative() {
        assert_eq!(days_until(86_400 * 10 + 5, 0), 10);
        assert_eq!(days_until(100, 200), -1);
        assert_eq!(days_until(0, 0), 0);
    }

    #[test]
    fn stale_fix_buttons_are_refused() {
        let c = evaluate(&healthy());
        for id in FIX_IDS {
            assert!(!offered(&c, id), "{id} offered while healthy");
        }
    }
}
