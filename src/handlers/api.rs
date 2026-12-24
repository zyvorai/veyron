// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::tui::colors::cli as color;
use anyhow::Result;
use serde::Serialize;

/// Check whether an IP address is private/internal and should be blocked for SSRF prevention.
fn is_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            if v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified() {
                return true;
            }
            // CGNAT / shared address space (100.64.0.0/10, RFC 6598)
            let octets = v4.octets();
            octets[0] == 100 && (octets[1] & 0xC0) == 0x40
        }
        std::net::IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() {
                return true;
            }
            let segments = v6.segments();
            // IPv6 unique-local (fc00::/7) or link-local (fe80::/10)
            if (segments[0] & 0xfe00) == 0xfc00 || (segments[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            // IPv4-mapped IPv6 (::ffff:x.x.x.x)
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified();
            }
            false
        }
    }
}

/// Parsed webhook URL components needed for SSRF-safe delivery.
struct ValidatedWebhook {
    host: String,
    port: u16,
    resolved_ip: std::net::IpAddr,
}

/// Validate and DNS-resolve a webhook URL.
///
/// Returns the host, port, and a resolved IP that has been checked against
/// private/internal ranges. The caller must use `--resolve` (or equivalent)
/// to pin curl to this IP, preventing DNS rebinding between validation and
/// the actual connection.
async fn validate_webhook_url(url: &str) -> Result<ValidatedWebhook, String> {
    // Only allow http and https
    let is_https = if url.starts_with("https://") {
        true
    } else if url.starts_with("http://") {
        false
    } else {
        return Err("Unsupported URL scheme. Only http:// and https:// are allowed".to_string());
    };

    // Extract authority (everything between :// and the first /)
    let after_scheme = url
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let authority = after_scheme.split('/').next().unwrap_or("");

    // Strip userinfo (user:pass@) if present
    let host_port = if let Some(at_pos) = authority.rfind('@') {
        &authority[at_pos + 1..]
    } else {
        authority
    };

    // Handle IPv6 brackets: [::1]:port
    let (host, explicit_port) = if host_port.starts_with('[') {
        let bracket_end = host_port.find(']').unwrap_or(host_port.len());
        let h = &host_port[1..bracket_end];
        let p = host_port
            .get(bracket_end + 1..)
            .and_then(|s| s.strip_prefix(':'))
            .and_then(|s| s.parse::<u16>().ok());
        (h, p)
    } else {
        let mut parts = host_port.rsplitn(2, ':');
        let last = parts.next().unwrap_or("");
        match parts.next() {
            Some(h) => (h, last.parse::<u16>().ok()),
            None => (last, None),
        }
    };

    if host.is_empty() {
        return Err("Empty hostname in webhook URL".to_string());
    }

    let port = explicit_port.unwrap_or(if is_https { 443 } else { 80 });

    // Block well-known localhost names before DNS resolution
    let blocked_hosts = ["localhost", "127.0.0.1", "::1", "0.0.0.0"];
    if blocked_hosts.contains(&host) {
        return Err("Webhook URLs to localhost/loopback are not allowed".to_string());
    }

    // If host is a literal IP, validate directly
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if is_blocked_ip(ip) {
            return Err("Webhook URLs to private/internal IPs are not allowed".to_string());
        }
        return Ok(ValidatedWebhook {
            host: host.to_string(),
            port,
            resolved_ip: ip,
        });
    }

    // Resolve hostname and validate ALL returned IPs to prevent rebinding
    let socket_addr = format!("{}:{}", host, port);
    let addrs: Vec<_> = tokio::net::lookup_host(&socket_addr)
        .await
        .map_err(|e| format!("DNS resolution failed for '{}': {}", host, e))?
        .collect();

    if addrs.is_empty() {
        return Err(format!(
            "DNS resolution for '{}' returned no addresses",
            host
        ));
    }

    for addr in &addrs {
        if is_blocked_ip(addr.ip()) {
            return Err(format!(
                "Webhook URL '{}' resolved to private/internal IP {}",
                host,
                addr.ip()
            ));
        }
    }

    // Use the first safe address for pinning
    Ok(ValidatedWebhook {
        host: host.to_string(),
        port,
        resolved_ip: addrs[0].ip(),
    })
}

pub async fn deliver_webhook(url: &str, event: &str, data: &serde_json::Value) -> Result<()> {
    // Validate and resolve the webhook URL to prevent SSRF (including DNS rebinding)
    let validated = match validate_webhook_url(url).await {
        Ok(v) => v,
        Err(e) => {
            let redacted = url.split('?').next().unwrap_or("[invalid]");
            log::error!(
                "Webhook blocked (SSRF prevention) for '{}': {}",
                redacted,
                e
            );
            return Err(anyhow::anyhow!("Webhook URL validation failed: {}", e));
        }
    };

    let payload = serde_json::json!({
        "event": event,
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "data": data,
    });

    let payload_str = serde_json::to_string(&payload)?;

    // Pin curl to the resolved IP to prevent DNS rebinding between
    // our validation and curl's connection.
    let resolve_arg = format!(
        "{}:{}:{}",
        validated.host, validated.port, validated.resolved_ip
    );

    let status = std::process::Command::new("curl")
        .args([
            "--resolve",
            &resolve_arg,
            "--max-time",
            "10",
            "-s",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-d",
            &payload_str,
            url,
        ])
        .output();

    match status {
        Ok(output) if output.status.success() => {
            let redacted = url.split('?').next().unwrap_or("[url]");
            log::info!("Webhook delivered to {}", redacted);
            Ok(())
        }
        Ok(output) => {
            let redacted = url.split('?').next().unwrap_or("[url]");
            log::warn!(
                "Webhook delivery to {} failed: {}",
                redacted,
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(()) // Don't fail the operation due to webhook delivery failure
        }
        Err(e) => {
            log::warn!("Failed to deliver webhook: {}", e);
            Ok(())
        }
    }
}

/// `--auth` used to be parsed and printed but never reached the server, which always
/// authenticates with the keys in `VEYRON_API_KEY` / `VEYRON_API_KEYS` (and dashboard sessions).
/// Only the one method it really implements is accepted; the rest are refused instead of printed.
pub fn check_serve_auth(auth: Option<&str>) -> Result<()> {
    use crate::api::AuthMethod;
    let Some(raw) = auth else {
        return Ok(());
    };
    match AuthMethod::parse(raw) {
        Some(AuthMethod::ApiKey) => Ok(()),
        Some(other) => anyhow::bail!(
            "--auth {other} is not implemented: the API server always authenticates with API keys (set VEYRON_API_KEY or VEYRON_API_KEYS) and dashboard login sessions"
        ),
        None => anyhow::bail!(
            "unknown auth method '{raw}' (none, api-key, bearer, basic, oauth2, mtls); only api-key is implemented"
        ),
    }
}

/// What the server will really require, from the environment it will read at startup.
pub fn serve_auth_summary(primary: Option<&str>, extra: Option<&str>) -> (String, bool) {
    let keys = configured_api_keys(primary, extra);
    if keys.is_empty() {
        (
            "API key required, but none is configured (set VEYRON_API_KEY or VEYRON_API_KEYS); requests with API keys are rejected until then".to_string(),
            false,
        )
    } else {
        (
            format!(
                "API key required ({} key(s) from the environment; dashboard login sessions also accepted)",
                keys.len()
            ),
            true,
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_api_serve(
    port: u16,
    host: String,
    namespace: String,
    tls: bool,
    tls_cert: Option<String>,
    tls_key: Option<String>,
    auth: Option<String>,
    rate_limit: u32,
) -> Result<()> {
    check_serve_auth(auth.as_deref())?;
    run_api_server(port, host, namespace, tls, tls_cert, tls_key, rate_limit).await
}

#[cfg(not(feature = "web"))]
async fn run_api_server(
    _port: u16,
    _host: String,
    _namespace: String,
    _tls: bool,
    _tls_cert: Option<String>,
    _tls_key: Option<String>,
    _rate_limit: u32,
) -> Result<()> {
    anyhow::bail!("api-serve is not available: this build was compiled without the `web` feature")
}

#[cfg(feature = "web")]
async fn run_api_server(
    port: u16,
    host: String,
    namespace: String,
    tls: bool,
    tls_cert: Option<String>,
    tls_key: Option<String>,
    rate_limit: u32,
) -> Result<()> {
    use crate::api::ApiConfig;

    let mut config = ApiConfig::new(port).with_host(&host);
    let tls_config = if tls {
        match (tls_cert, tls_key) {
            (Some(cert), Some(key)) => {
                config = config.with_tls(cert.clone(), key.clone());
                Some(crate::api::http_server::web::TlsConfig {
                    cert_path: cert,
                    key_path: key,
                })
            }
            _ => anyhow::bail!("TLS requires both --tls-cert and --tls-key"),
        }
    } else {
        None
    };

    let (auth_text, auth_ok) = serve_auth_summary(
        std::env::var("VEYRON_API_KEY").ok().as_deref(),
        std::env::var("VEYRON_API_KEYS").ok().as_deref(),
    );

    println!("{}", color::header("Veyron API Server"));
    println!();
    println!("  Address:     {}", color::value(&config.address()));
    println!("  Base URL:    {}", color::value(&config.base_url()));
    println!(
        "  TLS:         {}",
        if config.tls_enabled {
            color::success("Enabled")
        } else {
            color::muted("Disabled")
        }
    );
    println!(
        "  Auth:        {}",
        if auth_ok {
            color::value(&auth_text)
        } else {
            color::warning(&auth_text)
        }
    );
    println!(
        "  Rate Limit:  {}",
        if rate_limit > 0 {
            color::value(&format!("{} req/min", rate_limit))
        } else {
            color::muted("Disabled")
        }
    );
    println!(
        "  Dashboard:   {}",
        color::value(&format!("{}/dashboard", config.base_url()))
    );
    println!();
    println!("  Starting; the server logs when it is listening. Press Ctrl+C to stop.");

    crate::api::http_server::web::start_server(
        &host,
        port,
        namespace,
        tls_config,
        rate_limit as u64,
    )
    .await?;
    Ok(())
}

/// URL the status probe asks: the configured host/port, with a wildcard bind address replaced by
/// loopback (you cannot connect to 0.0.0.0).
pub fn health_probe_url(host: &str, port: u16, tls: bool) -> String {
    let h = match host {
        "0.0.0.0" | "" => "127.0.0.1",
        "::" => "[::1]",
        other if other.contains(':') && !other.starts_with('[') => {
            return format!(
                "{}://[{other}]:{port}/api/v1/health",
                if tls { "https" } else { "http" }
            );
        }
        other => other,
    };
    format!(
        "{}://{h}:{port}/api/v1/health",
        if tls { "https" } else { "http" }
    )
}

/// Outcome of one health probe.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ApiProbe {
    pub url: String,
    pub reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ApiProbe {
    pub fn healthy(&self) -> bool {
        self.reachable && self.http_status.is_some_and(|c| (200..300).contains(&c))
    }
}

#[cfg(feature = "web")]
async fn probe_health(url: &str) -> ApiProbe {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return ApiProbe {
                url: url.to_string(),
                reachable: false,
                http_status: None,
                error: Some(e.to_string()),
            };
        }
    };
    match client.get(url).send().await {
        Ok(r) => ApiProbe {
            url: url.to_string(),
            reachable: true,
            http_status: Some(r.status().as_u16()),
            error: None,
        },
        Err(e) => ApiProbe {
            url: url.to_string(),
            reachable: false,
            http_status: None,
            error: Some(e.to_string()),
        },
    }
}

/// `api-status`: ask the API server at the configured host/port for `/api/v1/health`. Exits
/// non-zero when it is not reachable or not healthy.
pub async fn handle_api_status(output: String, host: &str, port: u16, tls: bool) -> Result<()> {
    if !matches!(output.as_str(), "text" | "yaml" | "json") {
        anyhow::bail!("unknown output format '{output}' (text, yaml, json)");
    }
    let url = health_probe_url(host, port, tls);
    #[cfg(feature = "web")]
    let probe = probe_health(&url).await;
    #[cfg(not(feature = "web"))]
    let probe: ApiProbe = {
        let _ = url;
        anyhow::bail!(
            "api-status is not available: this build was compiled without the `web` feature"
        );
    };
    match output.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&probe)?),
        "yaml" => print!("{}", serde_yml::to_string(&probe)?),
        _ => {
            println!("{}", color::header("API Server Status"));
            println!();
            println!("  URL:      {}", color::value(&probe.url));
            match (probe.reachable, probe.http_status) {
                (true, Some(code)) => println!("  Response: HTTP {code}"),
                _ => println!(
                    "  Response: {}",
                    color::error(probe.error.as_deref().unwrap_or("no response"))
                ),
            }
        }
    }
    if !probe.reachable {
        anyhow::bail!(
            "API server not reachable at {}: {}",
            probe.url,
            probe.error.as_deref().unwrap_or("no response")
        );
    }
    if !probe.healthy() {
        anyhow::bail!(
            "API server at {} answered HTTP {} (not healthy)",
            probe.url,
            probe.http_status.unwrap_or(0)
        );
    }
    Ok(())
}

pub fn handle_api_routes(method: Option<String>, output: String) -> Result<()> {
    use crate::api::routes::{build_default_router, normalize_method};

    let router = build_default_router();

    let method = method.as_deref().map(normalize_method).transpose()?;
    let routes = if let Some(ref m) = method {
        router.routes_by_method(m)
    } else {
        router.all_routes()
    };

    match output.as_str() {
        "json" => {
            let json = serde_json::to_string_pretty(&routes)?;
            println!("{}", json);
        }
        "yaml" => {
            let yaml = serde_yml::to_string(&routes)?;
            println!("{}", yaml);
        }
        "table" => {
            println!("{}", color::header("API Routes"));
            if let Some(ref m) = method {
                println!("  Filter: {}", color::value(m));
            }
            println!(
                "  {}",
                color::muted(
                    "Curated catalogue of the core routes; the server serves more (see /api/openapi.json on a running server)."
                )
            );
            println!();

            println!(
                "  {:<8} {:<40} {:<20} {}",
                color::label("METHOD"),
                color::label("PATH"),
                color::label("HANDLER"),
                color::label("MIDDLEWARE"),
            );
            println!("  {}", "-".repeat(90));

            for route in &routes {
                let mw = if route.middleware.is_empty() {
                    "-".to_string()
                } else {
                    route.middleware.join(", ")
                };

                println!(
                    "  {:<8} {:<40} {:<20} {}",
                    color::value(&route.method),
                    route.full_path(),
                    route.handler,
                    color::muted(&mw),
                );
            }

            println!();
            println!(
                "  {} routes shown ({} in the catalogue, {} groups)",
                routes.len(),
                router.total_routes(),
                router.group_count(),
            );
        }
        other => anyhow::bail!("unknown output format '{other}' (table, yaml, json)"),
    }
    Ok(())
}

/// Refuse to replace an existing file unless `force`.
fn check_spec_target(path: &std::path::Path, force: bool) -> Result<()> {
    if path.exists() && !force {
        anyhow::bail!(
            "{} already exists; pass --force to overwrite it",
            path.display()
        );
    }
    Ok(())
}

pub fn handle_api_spec(format: String, output: Option<String>, force: bool) -> Result<()> {
    let spec = crate::api::openapi_contract::generate_openapi_document();

    let content = match format.as_str() {
        "json" => crate::api::openapi_contract::spec_json_text(),
        "yaml" => serde_yml::to_string(&spec)?,
        other => anyhow::bail!("unknown format '{other}' (yaml, json)"),
    };

    if let Some(output_file) = output {
        check_spec_target(std::path::Path::new(&output_file), force)?;
        std::fs::write(&output_file, &content)
            .map_err(|e| anyhow::anyhow!("could not write {output_file}: {e}"))?;
        println!(
            "{}",
            color::success(&format!("OpenAPI specification written to {}", output_file))
        );
        let count = |key: &str| spec[key].as_object().map_or(0, |m| m.len());
        println!("  Paths:   {}", count("paths"));
        println!(
            "  Schemas: {}",
            spec["components"]["schemas"]
                .as_object()
                .map_or(0, |m| m.len())
        );
        println!(
            "  Tags:    {}",
            spec["tags"].as_array().map_or(0, |t| t.len())
        );
    } else {
        println!("{}", content);
    }
    Ok(())
}

/// One key as listed by `api-key-list`: configured through the environment, or (with the extra
/// optional fields) held in the persistent key store.
/// The secret itself is never part of this; for environment keys `fingerprint` is a short
/// SHA-256 prefix that lets an operator tell keys apart (or confirm which one a client holds),
/// for stored keys it is the key id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct ConfiguredKey {
    pub name: String,
    pub role: String,
    pub source: String,
    pub fingerprint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub route_groups: Vec<String>,
}

fn stored_key_row(k: crate::api::key_store::KeySummary) -> ConfiguredKey {
    ConfiguredKey {
        name: k.name,
        role: k.role,
        source: "api-key-store".into(),
        fingerprint: k.id,
        status: Some(k.status),
        expires_at: k.expires_at.map(|t| t.to_rfc3339()),
        scopes: k.scopes,
        route_groups: k.route_groups,
    }
}

fn key_fingerprint(key: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(key.as_bytes()))[..8].to_string()
}

/// Mirrors how the API server reads `VEYRON_API_KEY` and `VEYRON_API_KEYS` at startup
/// (`name:key:role`, comma-separated; an unknown or missing role means `readonly`; entries
/// without a `:` are ignored). Values are trimmed and an empty variable counts as unset.
pub fn configured_api_keys(primary: Option<&str>, extra: Option<&str>) -> Vec<ConfiguredKey> {
    let mut out = Vec::new();
    let primary = primary.map(str::trim).filter(|v| !v.is_empty());
    if let Some(key) = primary {
        out.push(ConfiguredKey {
            name: "primary".into(),
            role: "admin".into(),
            source: "VEYRON_API_KEY".into(),
            fingerprint: key_fingerprint(key),
            ..Default::default()
        });
    }
    let extra = extra.map(str::trim).filter(|v| !v.is_empty());
    for entry in extra.unwrap_or("").split(',') {
        let parts: Vec<&str> = entry.trim().split(':').collect();
        if parts.len() < 2 {
            continue;
        }
        let role = match parts.get(2).copied() {
            Some("admin") => "admin",
            Some("write") => "write",
            _ => "readonly",
        };
        out.push(ConfiguredKey {
            name: parts[0].to_string(),
            role: role.into(),
            source: "VEYRON_API_KEYS".into(),
            fingerprint: key_fingerprint(parts[1]),
            ..Default::default()
        });
    }
    out
}

/// `api-key-list` without a cluster: the keys configured in this process's environment
/// (`VEYRON_API_KEY` / `VEYRON_API_KEYS`). Secrets are never printed.
pub fn handle_api_key_list(active_only: bool, output: String) -> Result<()> {
    render_keys(env_keys(), &output, active_only)
}

fn env_keys() -> Vec<ConfiguredKey> {
    configured_api_keys(
        std::env::var("VEYRON_API_KEY").ok().as_deref(),
        std::env::var("VEYRON_API_KEYS").ok().as_deref(),
    )
}

/// `api-key-list`: environment keys plus the persistent key store. A store that cannot be read
/// (no cluster access) fails the command, after the environment keys have been shown.
pub async fn handle_api_key_list_all(
    active_only: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    use crate::api::key_store::{KeyStore, Pepper};
    use crate::kube::{KubeClient, api_key_store::KubeKeyBackend};
    let mut keys = env_keys();
    let stored = async {
        let client = KubeClient::new().await?;
        let store = KeyStore::new(KubeKeyBackend::new(&client, namespace), Pepper::from_env());
        anyhow::Ok(store.list(!active_only, chrono::Utc::now()).await?)
    }
    .await;
    match stored {
        Ok(list) => {
            if list.iter().any(|k| !k.pepper_matches) {
                eprintln!(
                    "warning: some stored keys were created with a different pepper than this \
environment's VEYRON_API_KEY_PEPPER / VEYRON_API_KEY; they will not validate on a server using this one"
                );
            }
            keys.extend(list.into_iter().map(stored_key_row));
        }
        Err(e) => {
            // Show what is known (environment keys), then fail: the listing is incomplete.
            render_keys(keys, &output, active_only)?;
            anyhow::bail!("could not read the stored API keys: {e}");
        }
    }
    render_keys(keys, &output, active_only)
}

fn render_keys(keys: Vec<ConfiguredKey>, output: &str, _active_only: bool) -> Result<()> {
    match output {
        "json" => println!("{}", serde_json::to_string_pretty(&keys)?),
        "yaml" => println!("{}", serde_yml::to_string(&keys)?),
        "table" => {
            println!("{}", color::header("API keys"));
            println!();
            if keys.is_empty() {
                println!("  {}", color::muted("No API keys found"));
            } else {
                println!(
                    "  {:<20} {:<10} {:<18} {:<9} {:<26} SOURCE",
                    "NAME", "ROLE", "ID/FINGERPRINT", "STATUS", "EXPIRES"
                );
                for k in &keys {
                    println!(
                        "  {:<20} {:<10} {:<18} {:<9} {:<26} {}{}",
                        k.name,
                        k.role,
                        k.fingerprint,
                        k.status.as_deref().unwrap_or("active"),
                        k.expires_at.as_deref().unwrap_or("-"),
                        k.source,
                        [
                            (!k.scopes.is_empty())
                                .then(|| format!(" (namespaces: {})", k.scopes.join(","))),
                            (!k.route_groups.is_empty())
                                .then(|| format!(" (routes: {})", k.route_groups.join(","))),
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<String>()
                    );
                }
            }
            println!();
            println!(
                "  {}",
                color::muted(
                    "Environment keys: fingerprint = first 8 hex of SHA-256 of the key. \
Stored keys: the id shown is what api-key-delete takes (or the name)."
                )
            );
        }
        other => anyhow::bail!("unknown output format '{other}' (table, yaml, json)"),
    }
    Ok(())
}

/// Highest role named in a `--permissions` list (`read`, `write`, `admin`, comma-separated).
fn role_from_permissions(permissions: &str) -> Result<String> {
    let mut best = 0u8;
    for p in permissions
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        best = best.max(match p {
            "read" | "readonly" => 1,
            "write" => 2,
            "admin" => 3,
            other => anyhow::bail!("unknown permission '{other}' (read, write, admin)"),
        });
    }
    Ok(match best {
        3 => "admin",
        2 => "write",
        _ => "readonly",
    }
    .to_string())
}

/// `api-key-create`: create a persistent key and print it once. Needs cluster access and the
/// same `VEYRON_API_KEY_PEPPER` (or `VEYRON_API_KEY`) the server runs with.
/// Where the pepper comes from: the server derives it from the same environment, so the CLI must use the same value.
const NO_PEPPER_HINT: &str = "no pepper available: the CLI needs the same secret the Veyron API runs with, or its keys will not verify. \
Set VEYRON_API_KEY_PEPPER (16+ chars) or VEYRON_API_KEY to that value. With the Helm chart it is the `api-key` entry of the \
`veyron-api-key` Secret: export VEYRON_API_KEY=$(kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.api-key}' | base64 -d)";

pub async fn handle_api_key_create(
    name: String,
    permissions: String,
    rate_limit: Option<u32>,
    expires_in_days: Option<u32>,
    scopes: Option<String>,
    route_groups: Option<String>,
    namespace: &str,
) -> Result<()> {
    use crate::api::key_store::{CreateSpec, KeyStore, Pepper};
    use crate::kube::{KubeClient, api_key_store::KubeKeyBackend};
    use anyhow::Context;
    if rate_limit.is_some() {
        anyhow::bail!("per-key rate limits are not supported; the global --rate-limit applies");
    }
    let role = role_from_permissions(&permissions)?;
    let scopes: Vec<String> = scopes
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let route_groups: Vec<String> = route_groups
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let client = KubeClient::new().await.context("connect to cluster")?;
    let store = KeyStore::new(KubeKeyBackend::new(&client, namespace), Pepper::from_env());
    let actor = format!(
        "cli:{}",
        std::env::var("USER").unwrap_or_else(|_| "unknown".into())
    );
    let (summary, token) = store
        .create(
            CreateSpec {
                name,
                role,
                scopes,
                route_groups,
                expires_in_days,
                expires_in_minutes: None,
            },
            &actor,
            chrono::Utc::now(),
        )
        .await
        .map_err(|e| match e {
            crate::api::key_store::KeyError::NoPepper => anyhow::anyhow!(NO_PEPPER_HINT),
            other => other.into(),
        })?;
    // Same audit trail as the REST path: id and name only.
    log::info!(
        "audit: {actor} create api key id={} name={}",
        summary.id,
        summary.name
    );
    println!("{}", color::success("API key created"));
    println!("  Name:    {}", summary.name);
    println!("  ID:      {}", summary.id);
    println!("  Role:    {}", summary.role);
    if !summary.scopes.is_empty() {
        println!("  Scopes:  {}", summary.scopes.join(","));
    }
    if !summary.route_groups.is_empty() {
        println!("  Routes:  {}", summary.route_groups.join(","));
    }
    if let Some(e) = summary.expires_at {
        println!("  Expires: {}", e.to_rfc3339());
    }
    println!();
    println!("  Key (shown once, store it now): {token}");
    Ok(())
}

/// `api-key-delete`: revoke a stored key by id or name. Environment keys cannot be revoked
/// here; remove them from `VEYRON_API_KEY` / `VEYRON_API_KEYS` and restart the server.
pub async fn handle_api_key_delete(key: String, yes: bool, namespace: &str) -> Result<()> {
    use crate::api::key_store::{KeyStore, Pepper};
    use crate::kube::{KubeClient, api_key_store::KubeKeyBackend};
    use anyhow::Context;
    if !yes {
        let ok = super::confirm(&format!("Revoke API key '{key}'?"))?;
        if !ok {
            println!("Aborted");
            return Ok(());
        }
    }
    let client = KubeClient::new().await.context("connect to cluster")?;
    let store = KeyStore::new(KubeKeyBackend::new(&client, namespace), Pepper::from_env());
    let actor = format!(
        "cli:{}",
        std::env::var("USER").unwrap_or_else(|_| "unknown".into())
    );
    let summary = store
        .revoke(&key, &actor, chrono::Utc::now())
        .await
        .map_err(|e| match e {
            crate::api::key_store::KeyError::NotFound(k) => anyhow::anyhow!(
                "no active stored key '{k}'. Keys from VEYRON_API_KEY / VEYRON_API_KEYS cannot be \
revoked here: remove them from the environment (Helm: auth.apiKey) and restart the API"
            ),
            other => other.into(),
        })?;
    log::info!(
        "audit: {actor} revoke api key id={} name={}",
        summary.id,
        summary.name
    );
    println!(
        "{}",
        color::success(&format!(
            "Revoked API key {} ({})",
            summary.name, summary.id
        ))
    );
    Ok(())
}

/// Webhooks live in the cluster, as ConfigMaps labelled `veyron.io/type=webhook` (plus a Secret for
/// the signing key), exactly like `GET/POST/DELETE /api/v1/webhooks`.
const WEBHOOK_LABEL: &str = "veyron.io/type=webhook";

async fn list_webhook_configmaps(
    namespace: &str,
) -> Result<(kube::Client, Vec<k8s_openapi::api::core::v1::ConfigMap>)> {
    use anyhow::Context;
    use k8s_openapi::api::core::v1::ConfigMap;
    let client = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?
        .client();
    let api: kube::Api<ConfigMap> = if namespace == "all" {
        kube::Api::all(client.clone())
    } else {
        kube::Api::namespaced(client.clone(), namespace)
    };
    let list = api
        .list(&kube::api::ListParams::default().labels(WEBHOOK_LABEL))
        .await
        .map_err(|e| anyhow::anyhow!("could not list webhooks: {e}"))?;
    Ok((client, list.items))
}

/// Entries in the old local `webhooks.json`. Nothing reads that file any more (it was never
/// delivered from), so list says so instead of showing them as if they worked.
fn legacy_webhook_count() -> usize {
    let Ok(dir) = crate::utils::data_dir() else {
        return 0;
    };
    std::fs::read_to_string(dir.join("webhooks.json"))
        .ok()
        .and_then(|c| serde_json::from_str::<serde_json::Value>(&c).ok())
        .and_then(|v| v.get("webhooks").and_then(|w| w.as_array().map(Vec::len)))
        .unwrap_or(0)
}

/// Text for json/yaml, or the empty-table message. `None` means "print the table".
fn render_webhooks(
    rows: &[crate::api::handlers::webhooks::WebhookResponse],
    output: &str,
) -> Result<Option<String>> {
    match output {
        "json" => Ok(Some(serde_json::to_string_pretty(rows)?)),
        "yaml" => Ok(Some(serde_yml::to_string(rows)?.trim_end().to_string())),
        "table" if rows.is_empty() => Ok(Some(
            "No webhooks registered. Create one with: veyron webhook-create <name> --url https://... --events vm.created"
                .to_string(),
        )),
        "table" => Ok(None),
        other => anyhow::bail!("unknown output format '{other}' (table, yaml, json)"),
    }
}

fn print_webhook_table(rows: &[crate::api::handlers::webhooks::WebhookResponse]) {
    let mut t = crate::output::table::CliTable::new(vec![
        "ID", "NAME", "URL", "STATUS", "SIGNED", "EVENTS",
    ]);
    for w in rows {
        t.add_row(vec![
            w.id.clone(),
            w.name.clone(),
            w.url.clone(),
            if w.active { "Enabled" } else { "Disabled" }.to_string(),
            if w.secret_configured { "yes" } else { "no" }.to_string(),
            w.events.join(","),
        ]);
    }
    t.print();
}

pub async fn handle_webhook_list(active_only: bool, output: String, namespace: &str) -> Result<()> {
    use crate::api::handlers::webhooks::response_from_configmap;
    let (_, cms) = list_webhook_configmaps(namespace).await?;
    let total = cms.len();
    let mut rows: Vec<_> = cms.iter().filter_map(response_from_configmap).collect();
    if rows.len() < total {
        eprintln!(
            "note: {} webhook ConfigMap(s) have no data and are not shown",
            total - rows.len()
        );
    }
    if active_only {
        rows.retain(|w| w.active);
    }
    let legacy = legacy_webhook_count();
    if legacy > 0 {
        eprintln!(
            "note: {legacy} entr{} in the old local webhooks.json are not used and never delivered; recreate them with webhook-create",
            if legacy == 1 { "y" } else { "ies" }
        );
    }
    match render_webhooks(&rows, &output)? {
        Some(text) => println!("{text}"),
        None => print_webhook_table(&rows),
    }
    Ok(())
}

fn generate_webhook_secret() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

pub async fn handle_webhook_create(
    name: String,
    url: String,
    events: String,
    secret: Option<String>,
    namespace: &str,
) -> Result<()> {
    use crate::api::handlers::webhooks::{build_webhook_objects, create_webhook_objects};
    if namespace == "all" {
        anyhow::bail!("webhook-create needs one namespace; pass --namespace <ns> instead of 'all'");
    }
    let event_list: Vec<String> = events.split(',').map(|e| e.trim().to_string()).collect();
    let generated = secret.as_deref().is_none_or(str::is_empty);
    let secret = if generated {
        generate_webhook_secret()
    } else {
        secret.unwrap_or_default()
    };
    // Validate everything before touching the cluster.
    let (cm, sec) = build_webhook_objects(&name, &url, &event_list, Some(&secret), namespace)?;
    let client = {
        use anyhow::Context;
        crate::kube::KubeClient::new()
            .await
            .context("connect to cluster")?
            .client()
    };
    let created = create_webhook_objects(client, namespace, &cm, sec.as_ref()).await?;
    println!("Webhook '{name}' created in namespace '{namespace}'");
    println!(
        "  ID:      {}",
        created.metadata.uid.as_deref().unwrap_or("-")
    );
    println!("  URL:     {url}");
    println!("  Events:  {}", event_list.join(","));
    if generated {
        println!("  Secret:  {secret}");
        println!("  (generated; shown only now. Deliveries are signed with HMAC-SHA256 using it.)");
    } else {
        println!("  Secret:  configured (not shown)");
    }
    Ok(())
}

pub async fn handle_webhook_delete(webhook: String, yes: bool, namespace: &str) -> Result<()> {
    use crate::api::handlers::webhooks::{secret_to_delete, select_webhook};
    use k8s_openapi::api::core::v1::{ConfigMap, Secret};
    if namespace == "all" {
        anyhow::bail!("webhook-delete needs one namespace; pass --namespace <ns> instead of 'all'");
    }
    let (client, cms) = list_webhook_configmaps(namespace).await?;
    let cm = select_webhook(&cms, &webhook)?;
    let cm_name = cm.metadata.name.clone().unwrap_or_default();
    let secret_name = cm.data.as_ref().and_then(|d| secret_to_delete(&cm_name, d));
    if !yes && !super::confirm(&format!("Delete webhook '{webhook}' ({cm_name})?"))? {
        println!("Cancelled; webhook '{webhook}' was not deleted");
        return Ok(());
    }
    let api: kube::Api<ConfigMap> = kube::Api::namespaced(client.clone(), namespace);
    api.delete(&cm_name, &kube::api::DeleteParams::default())
        .await
        .map_err(|e| anyhow::anyhow!("could not delete webhook {cm_name}: {e}"))?;
    if let Some(sn) = secret_name {
        let sapi: kube::Api<Secret> = kube::Api::namespaced(client, namespace);
        if let Err(e) = sapi.delete(&sn, &kube::api::DeleteParams::default()).await {
            eprintln!("warning: webhook deleted but its secret {sn} could not be removed: {e}");
        }
    }
    println!("Webhook '{webhook}' deleted ({cm_name})");
    Ok(())
}

/// One Kubernetes Event as `event-list` / `event-recent` show it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EventRow {
    pub time: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub reason: String,
    pub object: String,
    pub message: String,
}

/// Newest-first rows for `events`, optionally only those about the VM named `vm`, cut to `limit`.
/// Machine events are core/v1 Events whose involvedObject is the Machine, so the name is the filter.
pub fn event_rows(
    events: Vec<k8s_openapi::api::core::v1::Event>,
    vm: Option<&str>,
    limit: usize,
) -> Vec<EventRow> {
    let mut rows: Vec<(chrono::DateTime<chrono::Utc>, EventRow)> = events
        .into_iter()
        .filter(|e| vm.is_none_or(|v| e.involved_object.name.as_deref() == Some(v)))
        .map(|e| {
            let at = e
                .last_timestamp
                .as_ref()
                .map(|t| t.0)
                .or_else(|| e.event_time.as_ref().map(|t| t.0))
                .or_else(|| e.first_timestamp.as_ref().map(|t| t.0))
                .unwrap_or_default();
            let object = format!(
                "{}/{}",
                e.involved_object.kind.as_deref().unwrap_or("?"),
                e.involved_object.name.as_deref().unwrap_or("?")
            );
            (
                at,
                EventRow {
                    time: at.format("%Y-%m-%d %H:%M:%S").to_string(),
                    kind: e.type_.unwrap_or_default(),
                    reason: e.reason.unwrap_or_default(),
                    object,
                    message: e.message.unwrap_or_default().replace('\n', " "),
                },
            )
        })
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.0));
    rows.into_iter().take(limit).map(|(_, r)| r).collect()
}

/// What `event-list` prints when nothing matched. The CLI has no `-n` flag; the namespace comes
/// from `VEYRON_NAMESPACE` (`all` for every namespace).
fn no_events_message(namespace: &str, vm: Option<&str>) -> String {
    let what = match vm {
        Some(v) => format!("No events for VM '{v}' in namespace '{namespace}'"),
        None => format!("No events in namespace '{namespace}'"),
    };
    format!(
        "{what}. Events are kept for about an hour; set VEYRON_NAMESPACE=<namespace> (or `all`) \
         to look elsewhere."
    )
}

async fn print_events(
    namespace: String,
    vm: Option<String>,
    limit: usize,
    output: String,
) -> Result<()> {
    if !matches!(output.as_str(), "table" | "text" | "yaml" | "json") {
        anyhow::bail!("unknown output format '{output}' (table, yaml, json)");
    }
    let client = crate::kube::KubeClient::new().await?;
    let events = client
        .try_list_events_for_scope(&namespace)
        .await
        .map_err(|e| anyhow::anyhow!("could not list events: {e}"))?;
    let rows = event_rows(events, vm.as_deref(), limit);
    match output.as_str() {
        "json" => println!("{}", crate::output::to_json(&rows)?),
        "yaml" => print!("{}", crate::output::to_yaml(&rows)?),
        _ if rows.is_empty() => println!("{}", no_events_message(&namespace, vm.as_deref())),
        _ => {
            let mut table = crate::output::table::CliTable::new(vec![
                "TIME", "TYPE", "REASON", "OBJECT", "MESSAGE",
            ]);
            for r in rows {
                table.add_row(vec![r.time, r.kind, r.reason, r.object, r.message]);
            }
            table.print();
        }
    }
    Ok(())
}

pub async fn handle_event_list(
    namespace: String,
    vm_filter: Option<String>,
    limit: usize,
    output: String,
) -> Result<()> {
    print_events(namespace, vm_filter, limit, output).await
}

pub async fn handle_event_recent(namespace: String, limit: usize, output: String) -> Result<()> {
    print_events(namespace, None, limit, output).await
}

pub async fn handle_tui(
    namespace: String,
    theme: Option<String>,
    basic: bool,
    no_splash: bool,
) -> Result<()> {
    use crossterm::{
        execute,
        terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
    };
    use ratatui::{Terminal, backend::CrosstermBackend};
    use std::io;

    // Load TUI config
    let mut config = crate::tui::TuiConfig::load()?;

    // Apply theme if specified
    if let Some(theme_name) = theme {
        config.theme.name = theme_name;
    }

    // Apply no-splash option
    if no_splash {
        config.ui.show_splash = false;
    }

    // Install panic hook to restore terminal on panic
    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(
            std::io::stderr(),
            crossterm::event::DisableMouseCapture,
            crossterm::terminal::LeaveAlternateScreen
        );
        // Call original hook
        original_hook(panic_info);
    }));

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    if !basic {
        let _ = crossterm::event::EnableMouseCapture;
        execute!(stdout, crossterm::event::EnableMouseCapture)?;
    }

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Show splash screen if enabled
    if config.ui.show_splash {
        use crossterm::event::{self, Event};
        use std::time::Duration;

        let splash = crate::tui::SplashScreen::new(config.ui.splash_duration_ms);
        while !splash.is_expired() {
            terminal.draw(|f| splash.render(f))?;
            if event::poll(Duration::from_millis(50))? {
                if let Event::Key(_) = event::read()? {
                    break; // Any key skips splash
                }
            }
        }
    }

    // Create and run app - use a closure to ensure terminal cleanup on panic or error
    let result = if basic {
        // Basic TUI mode (no dialogs, menus, or notifications)
        let mut app = crate::tui::App::with_config(namespace.clone(), config);
        app.run(&mut terminal).await
    } else {
        // Full interactive mode (default)
        let mut app = crate::tui::InteractiveApp::with_config(namespace.clone(), config);
        app.run(&mut terminal).await
    };

    // Always restore terminal, even if app.run() returned an error
    if !basic {
        let _ = execute!(
            terminal.backend_mut(),
            crossterm::event::DisableMouseCapture
        );
    }
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();

    // Restore the default panic hook (take_hook removes our custom one,
    // then set_hook installs the returned default)
    drop(std::panic::take_hook());

    // Handle any errors after terminal is restored
    result?;
    Ok(())
}

#[cfg(test)]
mod tests {
    // ===== honest api / webhook / event commands =====

    #[test]
    fn serve_auth_flag_only_accepts_what_the_server_implements() {
        use super::check_serve_auth;
        assert!(check_serve_auth(None).is_ok());
        assert!(check_serve_auth(Some("api-key")).is_ok());
        for bad in ["none", "bearer", "basic", "oauth2", "mtls"] {
            let e = check_serve_auth(Some(bad)).unwrap_err().to_string();
            assert!(e.contains("not implemented"), "{bad}: {e}");
        }
        let e = check_serve_auth(Some("kerberos")).unwrap_err().to_string();
        assert!(e.contains("unknown auth method"), "{e}");
    }

    #[test]
    fn serve_auth_summary_reports_the_real_state() {
        use super::serve_auth_summary;
        let (text, ok) = serve_auth_summary(None, None);
        assert!(!ok && text.contains("none is configured"), "{text}");
        let (text, ok) = serve_auth_summary(Some("k"), Some("ci:abc:write"));
        assert!(ok && text.contains("2 key(s)"), "{text}");
        assert!(!text.contains("abc"), "key material must not be printed");
    }

    #[test]
    fn health_probe_url_uses_loopback_for_wildcard_binds() {
        use super::health_probe_url;
        assert_eq!(
            health_probe_url("0.0.0.0", 8080, false),
            "http://127.0.0.1:8080/api/v1/health"
        );
        assert_eq!(
            health_probe_url("example.com", 443, true),
            "https://example.com:443/api/v1/health"
        );
        assert_eq!(
            health_probe_url("::1", 8080, false),
            "http://[::1]:8080/api/v1/health"
        );
    }

    #[test]
    fn probe_is_healthy_only_for_a_2xx_answer() {
        use super::ApiProbe;
        let p = |reachable, code| ApiProbe {
            url: "u".into(),
            reachable,
            http_status: code,
            error: None,
        };
        assert!(p(true, Some(200)).healthy());
        assert!(!p(true, Some(503)).healthy());
        assert!(!p(false, None).healthy());
    }

    #[tokio::test]
    async fn api_status_fails_when_nothing_listens() {
        // Port 1 on loopback is closed.
        let e = super::handle_api_status("json".into(), "127.0.0.1", 1, false).await;
        #[cfg(feature = "web")]
        assert!(e.unwrap_err().to_string().contains("not reachable"));
        #[cfg(not(feature = "web"))]
        assert!(e.is_err());
        assert!(
            super::handle_api_status("xml".into(), "127.0.0.1", 1, false)
                .await
                .is_err()
        );
    }

    #[test]
    fn api_routes_rejects_a_bad_method_and_accepts_lower_case() {
        assert!(super::handle_api_routes(Some("FETCH".into()), "json".into()).is_err());
        assert!(super::handle_api_routes(Some("get".into()), "json".into()).is_ok());
        assert!(super::handle_api_routes(None, "xml".into()).is_err());
    }

    #[test]
    fn api_spec_will_not_overwrite_without_force() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("spec.yaml");
        std::fs::write(&f, "keep me").unwrap();
        let path = f.to_str().unwrap().to_string();
        let e = super::handle_api_spec("yaml".into(), Some(path.clone()), false)
            .unwrap_err()
            .to_string();
        assert!(e.contains("--force"), "{e}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "keep me");
        super::handle_api_spec("yaml".into(), Some(path), true).unwrap();
        assert_ne!(std::fs::read_to_string(&f).unwrap(), "keep me");
        assert!(super::handle_api_spec("toml".into(), None, false).is_err());
    }

    #[test]
    fn webhook_list_renders_an_empty_json_list_and_rejects_unknown_formats() {
        use super::render_webhooks;
        assert_eq!(render_webhooks(&[], "json").unwrap().as_deref(), Some("[]"));
        assert!(
            render_webhooks(&[], "table")
                .unwrap()
                .unwrap()
                .contains("No webhooks")
        );
        assert!(render_webhooks(&[], "csv").is_err());
    }

    #[test]
    fn generated_webhook_secrets_are_long_and_distinct() {
        let (a, b) = (
            super::generate_webhook_secret(),
            super::generate_webhook_secret(),
        );
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn webhook_create_validates_before_touching_the_cluster() {
        // None of these reach the cluster: they fail on the arguments alone.
        let ns = "default";
        let e = super::handle_webhook_create(
            "a".into(),
            "http://x.example/h".into(),
            "vm.created".into(),
            None,
            ns,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("https://"), "{e}");
        let e = super::handle_webhook_create(
            "a".into(),
            "https://x.example/h".into(),
            "vm.creatd".into(),
            None,
            ns,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("unknown webhook event 'vm.creatd'"), "{e}");
        assert!(
            super::handle_webhook_create(
                "a".into(),
                "https://x.example/h".into(),
                "*".into(),
                None,
                "all"
            )
            .await
            .is_err()
        );
        assert!(
            super::handle_webhook_delete("a".into(), true, "all")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn event_list_rejects_unknown_output_before_connecting() {
        let e = super::handle_event_list("default".into(), None, 5, "xml".into())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown output format"), "{e}");
    }

    use crate::api::webhooks::{WebhookConfig, WebhookEvent, WebhookManager};
    use crate::api::{ApiKey, ApiKeyManager, AuthMethod, RateLimitConfig};

    #[test]
    fn test_auth_method_parsing() {
        assert_eq!(AuthMethod::parse("none"), Some(AuthMethod::None));
        assert_eq!(AuthMethod::parse("bearer"), Some(AuthMethod::Bearer));
        assert_eq!(AuthMethod::parse("token"), Some(AuthMethod::Bearer));
        assert_eq!(AuthMethod::parse("apikey"), Some(AuthMethod::ApiKey));
        assert_eq!(AuthMethod::parse("mtls"), Some(AuthMethod::MTLS));
        assert_eq!(AuthMethod::parse("unknown"), None);
    }

    #[test]
    fn test_auth_method_fallback() {
        let invalid = AuthMethod::parse("invalid-auth").unwrap_or(AuthMethod::None);
        assert_eq!(invalid, AuthMethod::None);
    }

    #[test]
    fn permissions_map_to_the_highest_role() {
        assert_eq!(super::role_from_permissions("read").unwrap(), "readonly");
        assert_eq!(super::role_from_permissions("read,write").unwrap(), "write");
        assert_eq!(
            super::role_from_permissions(" write , admin ").unwrap(),
            "admin"
        );
        assert_eq!(super::role_from_permissions("").unwrap(), "readonly");
        assert!(super::role_from_permissions("read,root").is_err());
    }

    #[test]
    fn stored_rows_expose_metadata_but_no_secret() {
        use crate::api::key_store::KeySummary;
        let row = super::stored_key_row(KeySummary {
            id: "0123456789abcdef".into(),
            name: "ci".into(),
            role: "write".into(),
            scopes: vec!["team-a".into()],
            route_groups: vec!["costs".into()],
            status: "active".into(),
            created_at: chrono::Utc::now(),
            created_by: "x".into(),
            expires_at: None,
            revoked_at: None,
            pepper_matches: true,
        });
        let j = serde_json::to_string(&row).unwrap();
        assert!(j.contains("api-key-store") && j.contains("team-a") && j.contains("costs"));
        // Env rows keep their original JSON shape (no extra fields).
        let env = serde_json::to_value(&super::configured_api_keys(Some("k"), None)[0]).unwrap();
        assert_eq!(env.as_object().unwrap().len(), 4);
    }

    #[test]
    fn configured_keys_parse_like_the_server() {
        let keys = super::configured_api_keys(
            Some(" root-secret "),
            Some(
                "ops:k1:admin, ci:k2:write ,viewer:k3:readonly,old:k4:read,odd:k5:bogus,norole:k6,bad",
            ),
        );
        let got: Vec<(&str, &str)> = keys
            .iter()
            .map(|k| (k.name.as_str(), k.role.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("primary", "admin"),
                ("ops", "admin"),
                ("ci", "write"),
                ("viewer", "readonly"),
                ("old", "readonly"),
                ("odd", "readonly"),
                ("norole", "readonly"),
            ]
        );
        assert_eq!(keys[0].source, "VEYRON_API_KEY");
        assert_eq!(keys[1].source, "VEYRON_API_KEYS");
    }

    #[test]
    fn configured_keys_never_expose_the_secret() {
        let keys = super::configured_api_keys(
            Some("super-secret-primary"),
            Some("a:super-secret-a:write"),
        );
        let rendered = serde_json::to_string(&keys).unwrap();
        assert!(!rendered.contains("super-secret"), "{rendered}");
        assert!(keys.iter().all(|k| k.fingerprint.len() == 8));
        assert_ne!(keys[0].fingerprint, keys[1].fingerprint);
        // Stable across calls, so it can be compared with what a client holds.
        assert_eq!(
            keys[1].fingerprint,
            super::configured_api_keys(None, Some("x:super-secret-a:admin"))[0].fingerprint
        );
    }

    #[test]
    fn configured_keys_empty_when_unset_or_blank() {
        assert!(super::configured_api_keys(None, None).is_empty());
        assert!(super::configured_api_keys(Some("  "), Some("")).is_empty());
    }

    #[test]
    fn api_key_list_rejects_unknown_format() {
        assert!(super::handle_api_key_list(false, "xml".into()).is_err());
        assert!(super::handle_api_key_list(false, "json".into()).is_ok());
    }

    #[test]
    fn test_api_key_permission_parsing() {
        let permissions = "read,write,admin";
        let perms: Vec<String> = permissions
            .split(',')
            .map(|p| p.trim().to_string())
            .collect();
        assert_eq!(perms, vec!["read", "write", "admin"]);
    }

    #[test]
    fn test_api_key_creation_flow() {
        let key = ApiKey::new("test-key", "hash-123")
            .with_permissions(vec!["read".to_string(), "write".to_string()])
            .with_rate_limit(100);
        assert!(key.has_permission("read"));
        assert!(!key.has_permission("admin"));
        assert_eq!(key.rate_limit, Some(100));
    }

    #[test]
    fn test_api_key_manager_lifecycle() {
        let mut manager = ApiKeyManager::new();
        let key = ApiKey::new("key1", "hash1");
        let id = manager.add_key(key);
        assert_eq!(manager.key_count(), 1);
        manager.get_key_mut(&id).unwrap().disable();
        assert_eq!(manager.active_keys().len(), 0);
        assert!(manager.remove_key(&id));
        assert_eq!(manager.key_count(), 0);
    }

    #[test]
    fn test_webhook_event_parsing() {
        let events = "vm.created,backup.completed,custom.deploy";
        let event_list: Vec<&str> = events.split(',').map(|e| e.trim()).collect();
        let mut parsed = Vec::new();
        for event_str in &event_list {
            let event = match *event_str {
                "vm.created" => WebhookEvent::VMCreated,
                "backup.completed" => WebhookEvent::BackupCompleted,
                other => WebhookEvent::Custom(other.to_string()),
            };
            parsed.push(event);
        }
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], WebhookEvent::VMCreated);
        assert_eq!(parsed[2], WebhookEvent::Custom("custom.deploy".to_string()));
    }

    #[test]
    fn test_webhook_manager_for_event() {
        let mut manager = WebhookManager::new();
        let mut wh1 = WebhookConfig::new("vm-events", "https://example.com/vm").unwrap();
        wh1.add_event(WebhookEvent::VMCreated);
        let mut wh2 = WebhookConfig::new("backup-events", "https://example.com/backup").unwrap();
        wh2.add_event(WebhookEvent::BackupCompleted);
        manager.register(wh1);
        manager.register(wh2);
        assert_eq!(
            manager.webhooks_for_event(&WebhookEvent::VMCreated).len(),
            1
        );
        assert_eq!(manager.webhooks_for_event(&WebhookEvent::VMFailed).len(), 0);
    }

    #[test]
    fn test_rate_limit_config() {
        let enabled = RateLimitConfig::new(120);
        assert!(enabled.enabled);
        assert_eq!(enabled.burst_size, 60);
        let disabled = RateLimitConfig::disabled();
        assert!(!disabled.enabled);
    }

    #[test]
    fn test_activity_event_serialization() {
        use crate::tui::state::ActivityEvent;

        let event = ActivityEvent::new("🟢", "web-server-01", "started");
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("web-server-01"));
        assert!(json.contains("started"));

        let deserialized: ActivityEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.vm_name, "web-server-01");
        assert_eq!(deserialized.action, "started");
        assert_eq!(deserialized.icon, "🟢");
    }

    #[test]
    fn test_activity_event_elapsed_display() {
        use crate::tui::state::ActivityEvent;

        let event = ActivityEvent::new("🟢", "test-vm", "started");
        let elapsed = event.elapsed_display();
        assert!(elapsed.contains("s ago"));
    }

    #[test]
    fn test_event_type_constants() {
        use crate::automation::triggers::EventTypes;

        assert_eq!(EventTypes::VM_STARTED, "vm.started");
        assert_eq!(EventTypes::VM_STOPPED, "vm.stopped");
        assert_eq!(EventTypes::VM_CREATED, "vm.created");
        assert_eq!(EventTypes::VM_DELETED, "vm.deleted");
        assert_eq!(EventTypes::VM_FAILED, "vm.failed");
        assert_eq!(EventTypes::SNAPSHOT_CREATED, "snapshot.created");
        assert_eq!(EventTypes::BACKUP_COMPLETED, "backup.completed");
    }

    #[test]
    fn test_event_creation_with_data() {
        use crate::automation::triggers::Event;

        let event = Event::new("vm.started", "web-server-01")
            .add_data("namespace", "production")
            .add_data("source", "veyron");

        assert_eq!(event.event_type, "vm.started");
        assert_eq!(event.source, "web-server-01");
        assert_eq!(event.data.get("namespace"), Some(&"production".to_string()));
        assert!(event.event_id.starts_with("evt-"));
    }

    #[test]
    fn test_event_api_response() {
        use crate::api::ApiResponse;
        use crate::automation::triggers::Event;

        let events = vec![
            Event::new("vm.started", "vm-01"),
            Event::new("vm.stopped", "vm-02"),
        ];

        let resp = ApiResponse::success(&events, "req-test-123");
        assert_eq!(resp.status, 200);
        assert!(resp.success);
        assert_eq!(resp.metadata.request_id, "req-test-123");

        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("vm.started"));
        assert!(json.contains("vm-01"));
    }

    #[test]
    fn test_event_request_context() {
        use crate::api::{HttpMethod, RequestContext};

        let ctx =
            RequestContext::new(HttpMethod::GET, "/api/v1/events").with_namespace("production");
        assert_eq!(ctx.namespace, "production");
        assert_eq!(ctx.method, HttpMethod::GET);
        assert!(!ctx.is_authenticated());
    }

    #[test]
    fn test_openapi_spec_includes_events() {
        use crate::api::openapi::generate_default_spec;

        let spec = generate_default_spec();
        assert!(spec.paths.contains_key("/api/v1/events"));
        assert!(spec.paths.contains_key("/api/v1/events/recent"));
        assert!(spec.paths.contains_key("/api/v1/vms/{ns}/{name}/events"));
        assert!(spec.components.schemas.contains_key("ActivityEvent"));
        assert!(spec.tags.iter().any(|t| t.name == "events"));
    }

    #[test]
    fn test_events_endpoint_registration() {
        use crate::api::server::default_endpoints;

        let endpoints = default_endpoints();
        assert!(
            endpoints
                .iter()
                .any(|e| e.path == "/api/v1/events" && e.method == "GET")
        );
        assert!(
            endpoints
                .iter()
                .any(|e| e.path == "/api/v1/events/recent" && e.method == "GET")
        );
        assert!(
            endpoints
                .iter()
                .any(|e| e.path == "/api/v1/events/vm/:name" && e.method == "GET")
        );
    }

    #[test]
    fn test_events_routes_registered() {
        use crate::api::routes::build_default_router;

        let router = build_default_router();
        let all_routes = router.all_routes();
        assert!(all_routes.iter().any(|r| r.handler == "list_events"));
        assert!(all_routes.iter().any(|r| r.handler == "list_recent_events"));
        assert!(all_routes.iter().any(|r| r.handler == "list_vm_events"));
    }

    #[tokio::test]
    async fn test_validate_webhook_url_valid() {
        assert!(
            super::validate_webhook_url("https://example.com/webhook")
                .await
                .is_ok()
        );
        assert!(
            super::validate_webhook_url("http://example.com/webhook")
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn test_validate_webhook_url_bad_scheme() {
        assert!(
            super::validate_webhook_url("file:///etc/passwd")
                .await
                .is_err()
        );
        assert!(
            super::validate_webhook_url("gopher://evil.com")
                .await
                .is_err()
        );
        assert!(super::validate_webhook_url("ftp://evil.com").await.is_err());
    }

    #[tokio::test]
    async fn test_validate_webhook_url_loopback() {
        assert!(
            super::validate_webhook_url("http://127.0.0.1/secret")
                .await
                .is_err()
        );
        assert!(
            super::validate_webhook_url("http://localhost/secret")
                .await
                .is_err()
        );
        assert!(
            super::validate_webhook_url("http://0.0.0.0/secret")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn test_validate_webhook_url_private_ip() {
        assert!(
            super::validate_webhook_url("http://10.0.0.1/secret")
                .await
                .is_err()
        );
        assert!(
            super::validate_webhook_url("http://192.168.1.1/secret")
                .await
                .is_err()
        );
        assert!(
            super::validate_webhook_url("http://172.16.0.1/secret")
                .await
                .is_err()
        );
        assert!(
            super::validate_webhook_url("http://169.254.1.1/secret")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn test_validate_webhook_url_cgnat() {
        assert!(
            super::validate_webhook_url("http://100.64.0.1/secret")
                .await
                .is_err()
        );
        assert!(
            super::validate_webhook_url("http://100.127.255.254/secret")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn test_validate_webhook_url_userinfo_bypass() {
        // Should still block loopback even with userinfo
        assert!(
            super::validate_webhook_url("http://user:pass@127.0.0.1/hook")
                .await
                .is_err()
        );
        assert!(
            super::validate_webhook_url("http://admin@10.0.0.1/hook")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn test_validate_webhook_url_ipv6() {
        assert!(
            super::validate_webhook_url("http://[::1]:8080/hook")
                .await
                .is_err()
        );
    }
}

#[cfg(test)]
mod event_tests {
    use super::*;

    fn ev(name: &str, reason: &str, at: &str, msg: &str) -> k8s_openapi::api::core::v1::Event {
        serde_json::from_value(serde_json::json!({
            "metadata": {"name": format!("{name}.{reason}")},
            "involvedObject": {"kind": "Machine", "name": name},
            "reason": reason, "message": msg, "type": "Normal", "lastTimestamp": at
        }))
        .unwrap()
    }

    #[test]
    fn events_are_newest_first_and_cut_to_the_limit() {
        let rows = event_rows(
            vec![
                ev("a", "Old", "2026-12-10T10:00:00Z", "first"),
                ev("a", "New", "2026-12-10T12:00:00Z", "third"),
                ev("a", "Mid", "2026-12-10T11:00:00Z", "second"),
            ],
            None,
            2,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].reason, "New");
        assert_eq!(rows[1].reason, "Mid");
        assert_eq!(rows[0].object, "Machine/a");
    }

    #[test]
    fn the_vm_filter_keeps_only_that_machines_events() {
        let rows = event_rows(
            vec![
                ev("a", "X", "2026-12-10T10:00:00Z", "m"),
                ev("b", "Y", "2026-12-10T11:00:00Z", "m"),
            ],
            Some("b"),
            10,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].reason, "Y");
    }

    #[test]
    fn the_empty_message_names_the_vm_and_the_real_way_to_change_namespace() {
        let m = no_events_message("default", Some("web-1"));
        assert!(m.contains("VM 'web-1'") && m.contains("'default'"), "{m}");
        assert!(m.contains("VEYRON_NAMESPACE") && !m.contains("-n <"), "{m}");
        assert!(no_events_message("default", None).starts_with("No events in namespace 'default'"));
    }

    #[test]
    fn a_multiline_message_stays_on_one_table_row() {
        let rows = event_rows(
            vec![ev("a", "X", "2026-12-10T10:00:00Z", "one\ntwo")],
            None,
            5,
        );
        assert_eq!(rows[0].message, "one two");
    }
}
