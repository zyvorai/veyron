// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Notification channels: SMTP, Slack, Teams, PagerDuty and a generic signed webhook.
//!
//! A channel is a ConfigMap (settings, delivery status) plus a Secret (SMTP password, Slack or
//! Teams URL, PagerDuty routing key, webhook HMAC key). The API and the logs never carry the
//! secret values. Every outbound connection goes through [`guard_host`]: https only and no
//! loopback, private, link-local or cluster-internal address, unless an administrator sets
//! `VEYRON_NOTIFY_ALLOW_PRIVATE_TARGETS=true` on the deployment (for a lab network).

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

pub const KINDS: [&str; 5] = ["smtp", "slack", "teams", "pagerduty", "webhook"];
pub const ALLOW_PRIVATE_ENV: &str = "VEYRON_NOTIFY_ALLOW_PRIVATE_TARGETS";
pub const PAGERDUTY_URL: &str = "https://events.pagerduty.com/v2/enqueue";
const SEVERITIES: [&str; 3] = ["info", "warning", "critical"];
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(15);

// ------------------------------------------------------------------ target policy

/// Which outbound targets a channel may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetPolicy {
    /// Allow loopback/private/internal addresses and plain `http://` (lab networks).
    pub allow_private: bool,
}

impl NetPolicy {
    pub fn strict() -> Self {
        Self {
            allow_private: false,
        }
    }

    /// `VEYRON_NOTIFY_ALLOW_PRIVATE_TARGETS=true|1` on the deployment.
    pub fn from_env() -> Self {
        let on = std::env::var(ALLOW_PRIVATE_ENV)
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        Self { allow_private: on }
    }
}

/// True for addresses a notification must not reach by default.
pub fn is_blocked_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10 carrier-grade NAT
                || o[0] == 0
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ip(&IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn internal_name(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".svc")
        || h.ends_with(".cluster.local")
        || h.ends_with(".lan")
        || h.ends_with(".home.arpa")
}

fn blocked_hint() -> String {
    format!(
        "internal and private targets are refused; an administrator can allow them for a lab network by setting {ALLOW_PRIVATE_ENV}=true on the veyron-api deployment"
    )
}

/// Resolve `host:port`, refuse blocked addresses (unless the policy allows them) and return the
/// address to connect to. Callers connect to this address, not to the name, so a DNS answer
/// that changes after the check cannot redirect the request.
pub async fn guard_host(host: &str, port: u16, policy: NetPolicy) -> Result<SocketAddr> {
    if host.is_empty() {
        bail!("the target has no host");
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        if !policy.allow_private && is_blocked_ip(&ip) {
            bail!("{ip} is a private or internal address: {}", blocked_hint());
        }
        return Ok(SocketAddr::new(ip, port));
    }
    if !policy.allow_private && internal_name(bare) {
        bail!("{bare} is an internal name: {}", blocked_hint());
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((bare, port))
        .await
        .map_err(|e| anyhow::anyhow!("{bare} did not resolve: {e}"))?
        .collect();
    if addrs.is_empty() {
        bail!("{bare} did not resolve to any address");
    }
    if !policy.allow_private {
        for a in &addrs {
            if is_blocked_ip(&a.ip()) {
                bail!(
                    "{bare} resolves to {}, a private or internal address: {}",
                    a.ip(),
                    blocked_hint()
                );
            }
        }
    }
    Ok(addrs[0])
}

/// Parse and check a URL's shape (no network): https (http only when private targets are
/// allowed), a host, no embedded credentials. Returns `(url, host, port)`.
pub fn parse_target_url(raw: &str, policy: NetPolicy) -> Result<(reqwest::Url, String, u16)> {
    let url =
        reqwest::Url::parse(raw.trim()).map_err(|e| anyhow::anyhow!("not a valid URL: {e}"))?;
    match url.scheme() {
        "https" => {}
        "http" if policy.allow_private => {}
        "http" => bail!("the URL must use https:// (plain http is refused)"),
        other => bail!("the URL scheme '{other}' is not allowed; use https://"),
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("the URL must not contain a username or password; use the channel's secret fields");
    }
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| anyhow::anyhow!("the URL has no host"))?
        .to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    if !policy.allow_private {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bare.parse::<IpAddr>() {
            if is_blocked_ip(&ip) {
                bail!("{ip} is a private or internal address: {}", blocked_hint());
            }
        } else if internal_name(bare) {
            bail!("{bare} is an internal name: {}", blocked_hint());
        }
    }
    Ok((url, host, port))
}

// ------------------------------------------------------------------ model

/// A channel's settings and delivery status. Holds nothing secret.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Channel {
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    /// `info`, `warning` or `critical`: alerts below it are not sent.
    pub min_severity: String,
    /// `alert.triggered`, `alert.resolved`, `alert.*` or `*`.
    pub events: Vec<String>,
    /// Non-secret settings (SMTP host/port/from/to, webhook URL, Slack host).
    pub config: BTreeMap<String, String>,
    pub created_at: String,
    pub last_delivery_at: Option<String>,
    pub last_delivery_ok: Option<bool>,
    pub last_error: Option<String>,
}

/// A channel with its secrets. Never serialised to the API.
#[derive(Debug, Clone)]
pub struct Record {
    pub channel: Channel,
    pub secrets: BTreeMap<String, String>,
}

/// What the API returns for a channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChannelView {
    #[serde(flatten)]
    pub channel: Channel,
    pub secret_configured: bool,
    /// Where it delivers, without anything secret in it.
    pub target: String,
}

impl Record {
    pub fn view(&self) -> ChannelView {
        let c = &self.channel;
        let cfg = |k: &str| c.config.get(k).cloned().unwrap_or_default();
        let target = match c.kind.as_str() {
            "smtp" => format!("{}:{} to {}", cfg("host"), cfg("port"), cfg("to")),
            "webhook" => cfg("url"),
            "pagerduty" => cfg("api_url"),
            _ => cfg("host"),
        };
        ChannelView {
            channel: c.clone(),
            secret_configured: !self.secrets.is_empty(),
            target,
        }
    }
}

/// Body of `POST /notification-channels`.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ChannelInput {
    pub name: String,
    pub kind: String,
    pub enabled: Option<bool>,
    pub min_severity: Option<String>,
    pub events: Option<Vec<String>>,
    /// webhook, slack, teams: the target URL.
    pub url: Option<String>,
    /// webhook: HMAC-SHA256 signing key.
    pub secret: Option<String>,
    /// pagerduty: Events API v2 routing (integration) key.
    pub routing_key: Option<String>,
    /// pagerduty: override of the Events API URL.
    pub api_url: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    /// smtp: `starttls` (default), `tls` or `none`.
    pub security: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub from: Option<String>,
    pub to: Option<Vec<String>>,
}

pub fn valid_channel_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

pub fn valid_email(a: &str) -> bool {
    let a = a.trim();
    if a.is_empty() || a.len() > 254 || a.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    if a.contains(['<', '>', ',', ';', '"', '\\']) {
        return false;
    }
    match a.split_once('@') {
        Some((l, d)) => !l.is_empty() && d.contains('.') && !d.contains('@') && !d.starts_with('.'),
        None => false,
    }
}

fn severity_rank(s: &str) -> u8 {
    match s.to_ascii_lowercase().as_str() {
        "critical" | "error" | "high" => 3,
        "warning" | "warn" | "medium" => 2,
        _ => 1,
    }
}

/// Whether the event patterns of a channel or webhook include `event` (`alert.triggered`).
pub fn event_matches(patterns: &[String], event: &str) -> bool {
    patterns.iter().any(|p| {
        let p = p.trim();
        p == "*"
            || p == event
            || p.strip_suffix(".*")
                .is_some_and(|g| event.starts_with(&format!("{g}.")))
    })
}

impl ChannelInput {
    /// Check everything that needs no network and build the record. Fields that do not belong
    /// to the kind are refused, so a typo cannot silently be ignored.
    pub fn into_record(self, policy: NetPolicy, now: &str) -> Result<Record> {
        if !valid_channel_name(&self.name) {
            bail!(
                "invalid channel name '{}': use 1-40 lowercase letters, digits and '-' (not at the ends)",
                self.name
            );
        }
        let kind = self.kind.trim().to_ascii_lowercase();
        if !KINDS.contains(&kind.as_str()) {
            bail!(
                "unknown channel kind '{}'; use {}",
                self.kind,
                KINDS.join(", ")
            );
        }
        let min_severity = self
            .min_severity
            .clone()
            .unwrap_or_else(|| "info".to_string())
            .to_ascii_lowercase();
        if !SEVERITIES.contains(&min_severity.as_str()) {
            bail!("unknown min_severity '{min_severity}'; use info, warning or critical");
        }
        let events = match &self.events {
            Some(e) if !e.is_empty() => {
                for p in e {
                    let ok = p == "*"
                        || p == "alert.*"
                        || p == "alert.triggered"
                        || p == "alert.resolved";
                    if !ok {
                        bail!(
                            "unknown event '{p}'; channels carry alert.triggered, alert.resolved, alert.* or *"
                        );
                    }
                }
                e.clone()
            }
            _ => vec!["alert.triggered".into(), "alert.resolved".into()],
        };

        let mut config = BTreeMap::new();
        let mut secrets = BTreeMap::new();
        let mut used: Vec<&str> = Vec::new();
        let need = |v: &Option<String>, what: &str| -> Result<String> {
            match v.as_deref().map(str::trim) {
                Some(s) if !s.is_empty() => Ok(s.to_string()),
                _ => bail!("{what} is required for a {kind} channel"),
            }
        };
        match kind.as_str() {
            "webhook" | "slack" | "teams" => {
                let raw = need(&self.url, "url")?;
                let (url, host, _) = parse_target_url(&raw, policy)?;
                used.push("url");
                if kind == "webhook" {
                    config.insert("url".into(), url.to_string());
                    if let Some(s) = self.secret.as_deref().filter(|s| !s.is_empty()) {
                        secrets.insert("hmac".into(), s.to_string());
                    }
                    used.push("secret");
                } else {
                    // The path of an incoming-webhook URL is the credential.
                    config.insert("host".into(), host);
                    secrets.insert("url".into(), url.to_string());
                }
            }
            "pagerduty" => {
                secrets.insert(
                    "routing_key".into(),
                    need(&self.routing_key, "routing_key")?,
                );
                used.push("routing_key");
                let api = self.api_url.clone().unwrap_or_else(|| PAGERDUTY_URL.into());
                let (u, _, _) = parse_target_url(&api, policy)?;
                config.insert("api_url".into(), u.to_string());
                used.push("api_url");
            }
            "smtp" => {
                let host = need(&self.host, "host")?;
                if host.contains(['/', ' ', '@']) {
                    bail!("host must be a bare host name or address");
                }
                let security = self
                    .security
                    .clone()
                    .unwrap_or_else(|| "starttls".into())
                    .to_ascii_lowercase();
                if !["starttls", "tls", "none"].contains(&security.as_str()) {
                    bail!("unknown security '{security}'; use starttls, tls or none");
                }
                let port = self.port.unwrap_or(match security.as_str() {
                    "tls" => 465,
                    "none" => 25,
                    _ => 587,
                });
                let from = need(&self.from, "from")?;
                if !valid_email(&from) {
                    bail!("from '{from}' is not an email address");
                }
                let to: Vec<String> = self
                    .to
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                if to.is_empty() {
                    bail!("to is required for a smtp channel (one or more recipient addresses)");
                }
                if to.len() > 20 {
                    bail!("at most 20 recipients");
                }
                if let Some(bad) = to.iter().find(|t| !valid_email(t)) {
                    bail!("recipient '{bad}' is not an email address");
                }
                let user = self.username.clone().filter(|u| !u.is_empty());
                let pass = self.password.clone().filter(|p| !p.is_empty());
                if user.is_some() != pass.is_some() {
                    bail!("username and password go together");
                }
                if pass.is_some() && security == "none" && !policy.allow_private {
                    bail!(
                        "a password is not sent over an unencrypted connection; use security starttls or tls"
                    );
                }
                if let Some(u) = &user {
                    if u.contains(['\r', '\n']) {
                        bail!("username must not contain line breaks");
                    }
                    config.insert("username".into(), u.clone());
                }
                if let Some(p) = pass {
                    secrets.insert("password".into(), p);
                }
                config.insert("host".into(), host);
                config.insert("port".into(), port.to_string());
                config.insert("security".into(), security);
                config.insert("from".into(), from);
                config.insert("to".into(), to.join(","));
                used.extend([
                    "host", "port", "security", "username", "password", "from", "to",
                ]);
            }
            _ => unreachable!(),
        }
        // Refuse settings the kind does not use.
        let given: [(&str, bool); 10] = [
            ("url", self.url.is_some()),
            ("secret", self.secret.is_some()),
            ("routing_key", self.routing_key.is_some()),
            ("api_url", self.api_url.is_some()),
            ("host", self.host.is_some()),
            ("port", self.port.is_some()),
            ("security", self.security.is_some()),
            ("username", self.username.is_some()),
            ("password", self.password.is_some()),
            ("from", self.from.is_some() || self.to.is_some()),
        ];
        for (field, present) in given {
            let covered = used.contains(&field) || (field == "from" && used.contains(&"to"));
            if present && !covered {
                bail!("'{field}' does not apply to a {kind} channel");
            }
        }
        Ok(Record {
            channel: Channel {
                name: self.name,
                kind,
                enabled: self.enabled.unwrap_or(true),
                min_severity,
                events,
                config,
                created_at: now.to_string(),
                last_delivery_at: None,
                last_delivery_ok: None,
                last_error: None,
            },
            secrets,
        })
    }
}

// ------------------------------------------------------------------ events and rendering

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Triggered,
    Resolved,
    Test,
}

impl EventKind {
    pub fn name(self) -> &'static str {
        match self {
            EventKind::Triggered => "alert.triggered",
            EventKind::Resolved => "alert.resolved",
            EventKind::Test => "notification.test",
        }
    }
}

/// One notification to send.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub id: String,
    pub name: String,
    pub severity: String,
    pub message: String,
    pub object_kind: String,
    pub object_name: String,
    pub namespace: String,
    pub source: String,
    pub fired_at: String,
}

impl Event {
    pub fn test() -> Self {
        Event {
            id: "veyron-test".into(),
            name: "Veyron test notification".into(),
            severity: "info".into(),
            message: "This is a test from Veyron. If you can read it, the channel works.".into(),
            object_kind: String::new(),
            object_name: String::new(),
            namespace: String::new(),
            source: "veyron".into(),
            fired_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    fn headline(&self, kind: EventKind) -> String {
        let prefix = match kind {
            EventKind::Triggered => "[Veyron] ALERT",
            EventKind::Resolved => "[Veyron] RESOLVED",
            EventKind::Test => "[Veyron] TEST",
        };
        if self.object_name.is_empty() {
            format!("{prefix}: {}", self.name)
        } else {
            format!(
                "{prefix}: {} on {}/{}",
                self.name, self.object_kind, self.object_name
            )
        }
    }

    fn plain_text(&self, kind: EventKind) -> String {
        let mut t = self.headline(kind);
        t.push_str(&format!("\nSeverity: {}\n{}", self.severity, self.message));
        if !self.namespace.is_empty() {
            t.push_str(&format!("\nNamespace: {}", self.namespace));
        }
        if !self.fired_at.is_empty() {
            t.push_str(&format!("\nFired: {}", self.fired_at));
        }
        t
    }
}

pub fn render_slack(ev: &Event, kind: EventKind) -> serde_json::Value {
    serde_json::json!({ "text": ev.plain_text(kind) })
}

pub fn render_teams(ev: &Event, kind: EventKind) -> serde_json::Value {
    serde_json::json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "content": {
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "type": "AdaptiveCard",
                "version": "1.4",
                "body": [
                    {"type": "TextBlock", "weight": "Bolder", "size": "Medium", "wrap": true,
                     "text": ev.headline(kind)},
                    {"type": "TextBlock", "wrap": true, "text": ev.message},
                    {"type": "FactSet", "facts": [
                        {"title": "Severity", "value": ev.severity},
                        {"title": "Namespace", "value": if ev.namespace.is_empty() { "-" } else { ev.namespace.as_str() }},
                        {"title": "Fired", "value": ev.fired_at},
                    ]}
                ]
            }
        }]
    })
}

pub fn render_pagerduty(ev: &Event, kind: EventKind, routing_key: &str) -> serde_json::Value {
    let severity = match severity_rank(&ev.severity) {
        3 => "critical",
        2 => "warning",
        _ => "info",
    };
    let summary: String = ev.headline(kind).chars().take(1000).collect();
    serde_json::json!({
        "routing_key": routing_key,
        "event_action": if kind == EventKind::Resolved { "resolve" } else { "trigger" },
        "dedup_key": format!("veyron-{}", ev.id),
        "payload": {
            "summary": summary,
            "source": if ev.source.is_empty() { "veyron" } else { ev.source.as_str() },
            "severity": severity,
            "custom_details": {
                "message": ev.message,
                "namespace": ev.namespace,
                "object": format!("{}/{}", ev.object_kind, ev.object_name),
            }
        }
    })
}

pub fn render_webhook(ev: &Event, kind: EventKind) -> serde_json::Value {
    serde_json::json!({
        "event": kind.name(),
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "source": "veyron",
        "alert": ev,
    })
}

/// Subject and body of the email for `ev`.
pub fn render_email(ev: &Event, kind: EventKind) -> (String, String) {
    (ev.headline(kind), ev.plain_text(kind))
}

// ------------------------------------------------------------------ delivery

/// Result of one send. `detail` never contains a secret.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Outcome {
    pub success: bool,
    pub detail: String,
    pub latency_ms: u64,
}

pub fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    let mut k = key.to_vec();
    if k.len() > 64 {
        k = Sha256::digest(&k).to_vec();
    }
    k.resize(64, 0);
    let mut inner = Sha256::new();
    inner.update(k.iter().map(|b| b ^ 0x36).collect::<Vec<u8>>());
    inner.update(msg);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.iter().map(|b| b ^ 0x5c).collect::<Vec<u8>>());
    outer.update(inner);
    hex::encode(outer.finalize())
}

/// Strip every secret value out of a message before it is stored or shown.
pub fn redact(text: &str, secrets: &BTreeMap<String, String>) -> String {
    let mut out = text.to_string();
    for v in secrets.values() {
        if v.len() >= 4 {
            out = out.replace(v.as_str(), "***");
        }
        // Slack/Teams URLs: the token is the path; hide pieces of it too.
        if let Ok(u) = reqwest::Url::parse(v) {
            let p = u.path().trim_matches('/');
            if p.len() >= 4 {
                out = out.replace(p, "***");
            }
        }
    }
    out
}

async fn http_post(
    raw_url: &str,
    headers: Vec<(String, String)>,
    body: &serde_json::Value,
    policy: NetPolicy,
) -> Result<u16> {
    let (url, host, port) = parse_target_url(raw_url, policy)?;
    let addr = guard_host(&host, port, policy).await?;
    let mut builder = reqwest::Client::builder()
        .timeout(DELIVERY_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("veyron-notify");
    if host.parse::<IpAddr>().is_err() && !host.starts_with('[') {
        builder = builder.resolve(&host, addr);
    }
    let client = builder
        .build()
        .map_err(|e| anyhow::anyhow!("http client: {}", e.without_url()))?;
    let mut req = client.post(url).json(body);
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("request failed: {}", e.without_url()))?;
    Ok(resp.status().as_u16())
}

async fn send_http(rec: &Record, ev: &Event, kind: EventKind, policy: NetPolicy) -> Result<String> {
    let c = &rec.channel;
    let (url, headers, body): (String, Vec<(String, String)>, serde_json::Value) =
        match c.kind.as_str() {
            "slack" => (
                rec.secrets.get("url").cloned().unwrap_or_default(),
                vec![],
                render_slack(ev, kind),
            ),
            "teams" => (
                rec.secrets.get("url").cloned().unwrap_or_default(),
                vec![],
                render_teams(ev, kind),
            ),
            "pagerduty" => (
                c.config
                    .get("api_url")
                    .cloned()
                    .unwrap_or_else(|| PAGERDUTY_URL.into()),
                vec![],
                render_pagerduty(
                    ev,
                    kind,
                    rec.secrets
                        .get("routing_key")
                        .map(String::as_str)
                        .unwrap_or(""),
                ),
            ),
            _ => {
                let body = render_webhook(ev, kind);
                let mut headers = vec![("X-Veyron-Event".to_string(), kind.name().to_string())];
                if let Some(key) = rec.secrets.get("hmac") {
                    let raw = serde_json::to_vec(&body)?;
                    headers.push((
                        "X-Veyron-Signature".into(),
                        format!("sha256={}", hmac_sha256_hex(key.as_bytes(), &raw)),
                    ));
                }
                (
                    c.config.get("url").cloned().unwrap_or_default(),
                    headers,
                    body,
                )
            }
        };
    let status = http_post(&url, headers, &body, policy).await?;
    if (200..300).contains(&status) {
        Ok(format!("HTTP {status}"))
    } else {
        bail!("the receiver answered HTTP {status}")
    }
}

// ---- SMTP

async fn read_reply<R: AsyncBufReadExt + Unpin>(r: &mut R) -> Result<(u16, String)> {
    let mut text = String::new();
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line).await?;
        if n == 0 {
            bail!("the mail server closed the connection");
        }
        if line.len() > 2000 {
            bail!("the mail server sent an overlong reply");
        }
        let line = line.trim_end();
        let code: u16 = line
            .get(..3)
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| anyhow::anyhow!("not an SMTP reply: {line}"))?;
        text.push_str(line.get(4..).unwrap_or(""));
        text.push('\n');
        if line.as_bytes().get(3) != Some(&b'-') {
            return Ok((code, text));
        }
    }
}

async fn smtp_cmd<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut BufReader<S>,
    line: &str,
    expect: &[u16],
) -> Result<(u16, String)> {
    io.get_mut().write_all(line.as_bytes()).await?;
    io.get_mut().write_all(b"\r\n").await?;
    io.get_mut().flush().await?;
    let (code, text) = read_reply(io).await?;
    if !expect.contains(&code) {
        // Never echo the command: it can carry the password.
        bail!("the mail server answered {code} {}", text.trim());
    }
    Ok((code, text))
}

fn rfc2047(s: &str) -> String {
    if s.is_ascii() && !s.contains(['\r', '\n']) {
        return s.to_string();
    }
    let clean: String = s.chars().filter(|c| *c != '\r' && *c != '\n').collect();
    format!(
        "=?UTF-8?B?{}?=",
        base64::engine::general_purpose::STANDARD.encode(clean)
    )
}

/// The full message with headers, base64 body, CRLF line endings.
pub fn build_message(from: &str, to: &[String], subject: &str, body: &str, domain: &str) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(body);
    let mut wrapped = String::new();
    for chunk in b64.as_bytes().chunks(76) {
        wrapped.push_str(std::str::from_utf8(chunk).unwrap_or(""));
        wrapped.push_str("\r\n");
    }
    format!(
        "From: {from}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: <{}@{domain}>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{wrapped}",
        to.join(", "),
        rfc2047(subject),
        chrono::Utc::now().to_rfc2822(),
        uuid_like(),
    )
}

fn uuid_like() -> String {
    use rand::RngCore;
    let mut b = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

struct SmtpSettings {
    host: String,
    port: u16,
    security: String,
    username: Option<String>,
    password: Option<String>,
    from: String,
    to: Vec<String>,
}

async fn smtp_session<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut BufReader<S>,
    cfg: &SmtpSettings,
    secure: bool,
    allow_plain_auth: bool,
    message: &str,
) -> Result<()> {
    let (_, caps) = smtp_cmd(io, "EHLO veyron.local", &[250]).await?;
    if let (Some(user), Some(pass)) = (&cfg.username, &cfg.password) {
        if !secure && !allow_plain_auth {
            bail!("refusing to send the password over an unencrypted connection");
        }
        let caps_up = caps.to_ascii_uppercase();
        let b64 = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);
        if caps_up.contains("PLAIN") || !caps_up.contains("AUTH") {
            let token = b64(format!("\0{user}\0{pass}").as_bytes());
            smtp_cmd(io, &format!("AUTH PLAIN {token}"), &[235]).await?;
        } else if caps_up.contains("LOGIN") {
            smtp_cmd(io, "AUTH LOGIN", &[334]).await?;
            smtp_cmd(io, &b64(user.as_bytes()), &[334]).await?;
            smtp_cmd(io, &b64(pass.as_bytes()), &[235]).await?;
        } else {
            bail!("the mail server offers no AUTH method Veyron supports (PLAIN, LOGIN)");
        }
    }
    smtp_cmd(io, &format!("MAIL FROM:<{}>", cfg.from), &[250]).await?;
    for r in &cfg.to {
        smtp_cmd(io, &format!("RCPT TO:<{r}>"), &[250, 251]).await?;
    }
    smtp_cmd(io, "DATA", &[354]).await?;
    io.get_mut().write_all(message.as_bytes()).await?;
    smtp_cmd(io, ".", &[250]).await?;
    let _ = smtp_cmd(io, "QUIT", &[221]).await;
    Ok(())
}

fn tls_connector() -> Result<tokio_rustls::TlsConnector> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(cert);
    }
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| anyhow::anyhow!("tls: {e}"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(tokio_rustls::TlsConnector::from(Arc::new(cfg)))
}

async fn send_smtp(rec: &Record, ev: &Event, kind: EventKind, policy: NetPolicy) -> Result<String> {
    let c = &rec.channel;
    let get = |k: &str| c.config.get(k).cloned().unwrap_or_default();
    let cfg = SmtpSettings {
        host: get("host"),
        port: get("port").parse().unwrap_or(587),
        security: get("security"),
        username: c.config.get("username").cloned(),
        password: rec.secrets.get("password").cloned(),
        from: get("from"),
        to: get("to").split(',').map(|s| s.trim().to_string()).collect(),
    };
    let addr = guard_host(&cfg.host, cfg.port, policy).await?;
    let (subject, body) = render_email(ev, kind);
    let domain = cfg
        .from
        .rsplit('@')
        .next()
        .unwrap_or("veyron.local")
        .to_string();
    let message = build_message(&cfg.from, &cfg.to, &subject, &body, &domain);

    let run = async {
        let tcp = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(|e| anyhow::anyhow!("could not connect to {}:{}: {e}", cfg.host, cfg.port))?;
        let name = rustls::pki_types::ServerName::try_from(cfg.host.clone())
            .map_err(|_| anyhow::anyhow!("'{}' is not a valid TLS server name", cfg.host))?;
        match cfg.security.as_str() {
            "tls" => {
                let tls = tls_connector()?
                    .connect(name, tcp)
                    .await
                    .map_err(|e| anyhow::anyhow!("TLS handshake failed: {e}"))?;
                let mut io = BufReader::new(tls);
                let (code, _) = read_reply(&mut io).await?;
                if code != 220 {
                    bail!("the mail server greeted with {code}");
                }
                smtp_session(&mut io, &cfg, true, false, &message).await
            }
            "starttls" => {
                let mut io = BufReader::new(tcp);
                let (code, _) = read_reply(&mut io).await?;
                if code != 220 {
                    bail!("the mail server greeted with {code}");
                }
                let (_, caps) = smtp_cmd(&mut io, "EHLO veyron.local", &[250]).await?;
                if !caps.to_ascii_uppercase().contains("STARTTLS") {
                    bail!(
                        "the mail server does not offer STARTTLS; use security none only on a trusted lab network"
                    );
                }
                smtp_cmd(&mut io, "STARTTLS", &[220]).await?;
                let tls = tls_connector()?
                    .connect(name, io.into_inner())
                    .await
                    .map_err(|e| anyhow::anyhow!("TLS handshake failed: {e}"))?;
                let mut io = BufReader::new(tls);
                smtp_session(&mut io, &cfg, true, false, &message).await
            }
            _ => {
                let mut io = BufReader::new(tcp);
                let (code, _) = read_reply(&mut io).await?;
                if code != 220 {
                    bail!("the mail server greeted with {code}");
                }
                smtp_session(&mut io, &cfg, false, policy.allow_private, &message).await
            }
        }
    };
    tokio::time::timeout(DELIVERY_TIMEOUT, run)
        .await
        .map_err(|_| anyhow::anyhow!("timed out talking to {}:{}", cfg.host, cfg.port))??;
    Ok(format!("sent to {} recipient(s)", cfg.to.len()))
}

/// Send `ev` through `rec` once. Nothing here panics or logs a secret.
pub async fn deliver_once(rec: &Record, ev: &Event, kind: EventKind, policy: NetPolicy) -> Outcome {
    let start = std::time::Instant::now();
    let res = if rec.channel.kind == "smtp" {
        send_smtp(rec, ev, kind, policy).await
    } else {
        send_http(rec, ev, kind, policy).await
    };
    let (success, detail) = match res {
        Ok(d) => (true, d),
        Err(e) => (false, redact(&e.to_string(), &rec.secrets)),
    };
    Outcome {
        success,
        detail,
        latency_ms: start.elapsed().as_millis() as u64,
    }
}

/// Like [`deliver_once`], retried twice more with a short pause when it fails.
pub async fn deliver_with_retry(
    rec: &Record,
    ev: &Event,
    kind: EventKind,
    policy: NetPolicy,
) -> Outcome {
    let mut last = deliver_once(rec, ev, kind, policy).await;
    for pause in [1u64, 4] {
        if last.success {
            break;
        }
        tokio::time::sleep(Duration::from_secs(pause)).await;
        last = deliver_once(rec, ev, kind, policy).await;
    }
    last
}

/// Whether an alert event should go to this channel.
pub fn wants(ch: &Channel, kind: EventKind, severity: &str, fired_at: &str) -> bool {
    if !ch.enabled || !event_matches(&ch.events, kind.name()) {
        return false;
    }
    if severity_rank(severity) < severity_rank(&ch.min_severity) {
        return false;
    }
    // A channel does not replay alerts that fired before it existed.
    if kind == EventKind::Triggered
        && let (Ok(fired), Ok(created)) = (
            chrono::DateTime::parse_from_rfc3339(fired_at),
            chrono::DateTime::parse_from_rfc3339(&ch.created_at),
        )
        && fired < created
    {
        return false;
    }
    true
}

/// Check, with DNS, that the channel's target is allowed under `policy`. Used when a channel is
/// created so a refused target is reported then, not at the first alert.
pub async fn check_target(rec: &Record, policy: NetPolicy) -> Result<()> {
    let c = &rec.channel;
    if c.kind == "smtp" {
        let port = c
            .config
            .get("port")
            .and_then(|p| p.parse().ok())
            .unwrap_or(587);
        guard_host(
            c.config.get("host").map(String::as_str).unwrap_or(""),
            port,
            policy,
        )
        .await?;
        return Ok(());
    }
    let raw = match c.kind.as_str() {
        "slack" | "teams" => rec.secrets.get("url"),
        "pagerduty" => c.config.get("api_url"),
        _ => c.config.get("url"),
    }
    .cloned()
    .unwrap_or_default();
    let (_, host, port) = parse_target_url(&raw, policy)?;
    guard_host(&host, port, policy).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    const LAB: NetPolicy = NetPolicy {
        allow_private: true,
    };

    fn input(kind: &str) -> ChannelInput {
        ChannelInput {
            name: "c1".into(),
            kind: kind.into(),
            ..Default::default()
        }
    }

    fn rec_for(mut i: ChannelInput, policy: NetPolicy) -> Record {
        i.name = "c1".into();
        i.into_record(policy, "2000-01-01T00:00:00Z").unwrap()
    }

    /// One-shot HTTP listener: answers `status`, returns the raw request through the channel.
    async fn http_listener(status: u16) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if body.len() >= len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let resp =
                format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            s.write_all(resp.as_bytes()).await.unwrap();
            let _ = tx.send(String::from_utf8_lossy(&buf).to_string());
        });
        (format!("http://{addr}/hook"), rx)
    }

    #[test]
    fn names_kinds_and_severities_are_validated() {
        let p = NetPolicy::strict();
        let mut i = input("webhook");
        i.url = Some("https://example.com/h".into());
        i.name = "Bad Name".into();
        assert!(i.clone().into_record(p, "n").is_err());
        i.name = "ok".into();
        i.min_severity = Some("loud".into());
        assert!(i.clone().into_record(p, "n").is_err());
        i.min_severity = None;
        i.events = Some(vec!["vm.created".into()]);
        assert!(i.clone().into_record(p, "n").is_err());
        i.events = None;
        assert!(i.clone().into_record(p, "n").is_ok());
        assert!(input("carrier-pigeon").into_record(p, "n").is_err());
        // A field the kind does not use is an error, not silently dropped.
        i.host = Some("x".into());
        assert!(
            i.into_record(p, "n")
                .unwrap_err()
                .to_string()
                .contains("does not apply")
        );
    }

    #[test]
    fn ssrf_guard_refuses_http_private_and_internal_targets() {
        let p = NetPolicy::strict();
        for bad in [
            "http://example.com/h",
            "https://127.0.0.1/h",
            "https://10.1.2.3/h",
            "https://192.168.0.5/h",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/h",
            "https://[::ffff:10.0.0.1]/h",
            "https://localhost/h",
            "https://metadata.internal/h",
            "https://vault.default.svc/h",
            "https://100.64.0.1/h",
            "https://user:pw@example.com/h",
            "ftp://example.com/h",
        ] {
            assert!(parse_target_url(bad, p).is_err(), "{bad} must be refused");
        }
        assert!(parse_target_url("https://hooks.slack.com/services/x", p).is_ok());
        // The explicit opt-in allows lab targets and http.
        assert!(parse_target_url("http://127.0.0.1:9/h", LAB).is_ok());
        assert!(parse_target_url("https://10.1.2.3/h", LAB).is_ok());
        assert!(parse_target_url("ftp://10.1.2.3/h", LAB).is_err());
    }

    #[tokio::test]
    async fn guard_host_checks_resolved_addresses() {
        assert!(
            guard_host("127.0.0.1", 80, NetPolicy::strict())
                .await
                .is_err()
        );
        assert!(
            guard_host("localhost", 80, NetPolicy::strict())
                .await
                .is_err()
        );
        assert!(guard_host("127.0.0.1", 80, LAB).await.is_ok());
    }

    #[test]
    fn policy_env_is_explicit_opt_in() {
        // SAFETY of the test: only reads/writes this one variable, restores it.
        let old = std::env::var(ALLOW_PRIVATE_ENV).ok();
        unsafe { std::env::remove_var(ALLOW_PRIVATE_ENV) };
        assert!(!NetPolicy::from_env().allow_private);
        unsafe { std::env::set_var(ALLOW_PRIVATE_ENV, "true") };
        assert!(NetPolicy::from_env().allow_private);
        unsafe { std::env::set_var(ALLOW_PRIVATE_ENV, "no") };
        assert!(!NetPolicy::from_env().allow_private);
        match old {
            Some(v) => unsafe { std::env::set_var(ALLOW_PRIVATE_ENV, v) },
            None => unsafe { std::env::remove_var(ALLOW_PRIVATE_ENV) },
        }
    }

    #[tokio::test]
    async fn a_strict_policy_blocks_delivery_to_a_local_listener() {
        let (url, _rx) = http_listener(200).await;
        let rec = rec_for(
            ChannelInput {
                kind: "webhook".into(),
                url: Some(url),
                ..Default::default()
            },
            LAB,
        );
        let out = deliver_once(&rec, &Event::test(), EventKind::Test, NetPolicy::strict()).await;
        assert!(!out.success);
        assert!(
            out.detail.contains("https://") || out.detail.contains("private"),
            "{}",
            out.detail
        );
    }

    #[tokio::test]
    async fn webhook_delivery_is_signed_and_reaches_a_local_listener() {
        let (url, rx) = http_listener(200).await;
        let rec = rec_for(
            ChannelInput {
                kind: "webhook".into(),
                url: Some(url),
                secret: Some("signing-key".into()),
                ..Default::default()
            },
            LAB,
        );
        let out = deliver_once(&rec, &Event::test(), EventKind::Triggered, LAB).await;
        assert!(out.success, "{}", out.detail);
        let raw = rx.await.unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /hook"), "{head}");
        let sig = head
            .lines()
            .find_map(|l| l.strip_prefix("x-veyron-signature: "))
            .expect("signature header");
        assert_eq!(
            sig.trim(),
            format!(
                "sha256={}",
                hmac_sha256_hex(b"signing-key", body.as_bytes())
            )
        );
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["event"], "alert.triggered");
        assert!(!raw.contains("signing-key"));
    }

    #[test]
    fn hmac_matches_the_rfc_4231_vector() {
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[tokio::test]
    async fn a_failing_receiver_is_reported_without_the_secret_url() {
        let (url, _rx) = http_listener(500).await;
        let rec = rec_for(
            ChannelInput {
                kind: "slack".into(),
                url: Some(format!("{url}/T0/B0/SECRETTOKEN")),
                ..Default::default()
            },
            LAB,
        );
        let out = deliver_once(&rec, &Event::test(), EventKind::Test, LAB).await;
        assert!(!out.success);
        assert!(out.detail.contains("500"), "{}", out.detail);
        assert!(!out.detail.contains("SECRETTOKEN"));
    }

    #[tokio::test]
    async fn slack_pagerduty_and_teams_bodies_arrive_as_documented() {
        let (url, rx) = http_listener(200).await;
        let rec = rec_for(
            ChannelInput {
                kind: "slack".into(),
                url: Some(url),
                ..Default::default()
            },
            LAB,
        );
        assert!(
            deliver_once(&rec, &Event::test(), EventKind::Test, LAB)
                .await
                .success
        );
        let raw = rx.await.unwrap();
        assert!(raw.contains("\"text\":\"[Veyron] TEST"), "{raw}");

        let (url, rx) = http_listener(202).await;
        let rec = rec_for(
            ChannelInput {
                kind: "pagerduty".into(),
                routing_key: Some("rk-123456".into()),
                api_url: Some(url),
                ..Default::default()
            },
            LAB,
        );
        let out = deliver_once(&rec, &Event::test(), EventKind::Resolved, LAB).await;
        assert!(out.success, "{}", out.detail);
        let raw = rx.await.unwrap();
        let body: serde_json::Value =
            serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["event_action"], "resolve");
        assert_eq!(body["routing_key"], "rk-123456");
        assert_eq!(body["dedup_key"], "veyron-veyron-test");

        let ev = Event::test();
        let card = render_teams(&ev, EventKind::Triggered);
        assert_eq!(
            card["attachments"][0]["contentType"],
            "application/vnd.microsoft.card.adaptive"
        );
    }

    /// A tiny SMTP server that records the conversation. Plain text, so it also exercises the
    /// lab opt-in; the TLS paths are not covered here.
    async fn smtp_listener(
        require_auth: bool,
    ) -> (u16, tokio::sync::oneshot::Receiver<Vec<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let mut io = BufReader::new(s);
            let mut log = Vec::new();
            io.get_mut().write_all(b"220 test ESMTP\r\n").await.unwrap();
            let mut in_data = false;
            loop {
                let mut line = String::new();
                if io.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let line = line.trim_end().to_string();
                log.push(line.clone());
                if in_data {
                    if line == "." {
                        in_data = false;
                        io.get_mut().write_all(b"250 queued\r\n").await.unwrap();
                    }
                    continue;
                }
                let up = line.to_ascii_uppercase();
                let reply: &[u8] = if up.starts_with("EHLO") {
                    if require_auth {
                        b"250-test\r\n250 AUTH PLAIN LOGIN\r\n"
                    } else {
                        b"250 test\r\n"
                    }
                } else if up.starts_with("AUTH PLAIN") {
                    b"235 ok\r\n"
                } else if up.starts_with("MAIL") || up.starts_with("RCPT") {
                    b"250 ok\r\n"
                } else if up == "DATA" {
                    in_data = true;
                    b"354 go\r\n"
                } else if up == "QUIT" {
                    io.get_mut().write_all(b"221 bye\r\n").await.unwrap();
                    break;
                } else {
                    b"500 what\r\n"
                };
                io.get_mut().write_all(reply).await.unwrap();
            }
            let _ = tx.send(log);
        });
        (port, rx)
    }

    #[tokio::test]
    async fn smtp_delivers_a_message_with_auth_to_a_local_server() {
        let (port, rx) = smtp_listener(true).await;
        let rec = rec_for(
            ChannelInput {
                kind: "smtp".into(),
                host: Some("127.0.0.1".into()),
                port: Some(port),
                security: Some("none".into()),
                username: Some("alerts".into()),
                password: Some("pw-secret".into()),
                from: Some("veyron@example.com".into()),
                to: Some(vec!["a@example.com".into(), "b@example.com".into()]),
                ..Default::default()
            },
            LAB,
        );
        let out = deliver_once(&rec, &Event::test(), EventKind::Test, LAB).await;
        assert!(out.success, "{}", out.detail);
        let log = rx.await.unwrap();
        assert!(
            log.iter().any(|l| l == "MAIL FROM:<veyron@example.com>"),
            "{log:?}"
        );
        assert!(log.iter().any(|l| l == "RCPT TO:<a@example.com>"));
        assert!(log.iter().any(|l| l == "RCPT TO:<b@example.com>"));
        let subject = log.iter().find(|l| l.starts_with("Subject:")).unwrap();
        assert!(subject.contains("[Veyron] TEST"), "{subject}");
        assert!(!out.detail.contains("pw-secret"));
    }

    #[tokio::test]
    async fn smtp_refuses_a_password_on_a_plain_connection_under_the_strict_policy() {
        let mut i = input("smtp");
        i.host = Some("mail.example.com".into());
        i.security = Some("none".into());
        i.username = Some("u".into());
        i.password = Some("p".into());
        i.from = Some("a@example.com".into());
        i.to = Some(vec!["b@example.com".into()]);
        assert!(i.into_record(NetPolicy::strict(), "n").is_err());
    }

    #[test]
    fn email_addresses_and_headers_cannot_inject() {
        assert!(valid_email("a@example.com"));
        assert!(!valid_email("a@example.com\r\nBcc: x@y.z"));
        assert!(!valid_email("a b@example.com"));
        assert!(!valid_email("<a@example.com>"));
        assert!(!valid_email("nodomain"));
        let m = build_message(
            "a@example.com",
            &["b@example.com".into()],
            "Hi\r\nBcc: evil@x.y",
            "body",
            "example.com",
        );
        assert!(!m.contains("\r\nBcc:"), "{m}");
    }

    #[test]
    fn routing_honours_severity_events_enabled_and_channel_age() {
        let mut ch = rec_for(
            ChannelInput {
                kind: "webhook".into(),
                url: Some("https://example.com/h".into()),
                min_severity: Some("warning".into()),
                events: Some(vec!["alert.triggered".into()]),
                ..Default::default()
            },
            NetPolicy::strict(),
        )
        .channel;
        ch.created_at = "2026-01-01T00:00:00Z".into();
        assert!(wants(
            &ch,
            EventKind::Triggered,
            "warning",
            "2026-02-01T00:00:00Z"
        ));
        assert!(!wants(
            &ch,
            EventKind::Triggered,
            "info",
            "2026-02-01T00:00:00Z"
        ));
        assert!(!wants(
            &ch,
            EventKind::Resolved,
            "warning",
            "2026-02-01T00:00:00Z"
        ));
        assert!(!wants(
            &ch,
            EventKind::Triggered,
            "warning",
            "2025-12-31T00:00:00Z"
        ));
        ch.enabled = false;
        assert!(!wants(
            &ch,
            EventKind::Triggered,
            "critical",
            "2026-02-01T00:00:00Z"
        ));
        assert!(event_matches(&["alert.*".into()], "alert.resolved"));
        assert!(event_matches(&["*".into()], "alert.resolved"));
        assert!(!event_matches(&["vm.*".into()], "alert.resolved"));
    }

    #[test]
    fn redact_hides_secret_values_and_url_tokens() {
        let mut s = BTreeMap::new();
        s.insert(
            "url".into(),
            "https://hooks.slack.com/services/T0/B0/TOKENVALUE".into(),
        );
        s.insert("password".into(), "hunter2!".into());
        let r = redact(
            "POST https://hooks.slack.com/services/T0/B0/TOKENVALUE failed; hunter2!",
            &s,
        );
        assert!(!r.contains("TOKENVALUE") && !r.contains("hunter2"), "{r}");
    }
}
