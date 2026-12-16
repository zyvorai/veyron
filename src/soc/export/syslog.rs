// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Generic syslog export (RFC 5424 framing) in CEF or JSON, for SIEMs that read syslog
//! (ArcSight, Splunk Connect, Graylog, rsyslog relays). Configure with
//! `VEYRON_SYSLOG_HOST` (required), `VEYRON_SYSLOG_PORT` (514), `VEYRON_SYSLOG_PROTO`
//! (`udp` or `tcp`, default `udp`) and `VEYRON_SYSLOG_FORMAT` (`cef` or `json`, default `cef`).

use super::SocExportStatus;
use crate::soc::event::SecurityEvent;

static LAST_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static EVENTS_PUSHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Cef,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proto {
    Udp,
    Tcp,
}

#[derive(Debug, Clone)]
pub struct SyslogConfig {
    pub host: String,
    pub port: u16,
    pub proto: Proto,
    pub format: Format,
}

/// Pure so it can be tested: `get` reads one variable.
pub fn config_from(get: impl Fn(&str) -> Option<String>) -> Result<Option<SyslogConfig>, String> {
    let val = |k: &str| {
        get(k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let Some(host) = val("VEYRON_SYSLOG_HOST") else {
        return Ok(None);
    };
    let port = match val("VEYRON_SYSLOG_PORT") {
        None => 514,
        Some(p) => p
            .parse()
            .map_err(|_| format!("VEYRON_SYSLOG_PORT '{p}' is not a port"))?,
    };
    let proto = match val("VEYRON_SYSLOG_PROTO")
        .map(|v| v.to_lowercase())
        .as_deref()
    {
        None | Some("udp") => Proto::Udp,
        Some("tcp") => Proto::Tcp,
        Some(o) => return Err(format!("VEYRON_SYSLOG_PROTO '{o}' must be udp or tcp")),
    };
    let format = match val("VEYRON_SYSLOG_FORMAT")
        .map(|v| v.to_lowercase())
        .as_deref()
    {
        None | Some("cef") => Format::Cef,
        Some("json") => Format::Json,
        Some(o) => return Err(format!("VEYRON_SYSLOG_FORMAT '{o}' must be cef or json")),
    };
    Ok(Some(SyslogConfig {
        host,
        port,
        proto,
        format,
    }))
}

fn config() -> Result<Option<SyslogConfig>, String> {
    config_from(|k| std::env::var(k).ok())
}

pub fn status() -> SocExportStatus {
    let (configured, cfg_err) = match config() {
        Ok(c) => (c.is_some(), None),
        Err(e) => (false, Some(e)),
    };
    let last = LAST_ERROR.lock().ok().and_then(|g| g.clone()).or(cfg_err);
    SocExportStatus {
        backend: "syslog".to_string(),
        configured,
        last_push_ok: configured && last.is_none(),
        last_error: last,
        events_pushed: EVENTS_PUSHED.load(std::sync::atomic::Ordering::Relaxed),
    }
}

/// CEF header fields escape `\` and `|`; extension values escape `\`, `=` and newlines.
fn cef_header(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace(['\r', '\n'], " ")
}

fn cef_ext(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('=', "\\=")
        .replace(['\r', '\n'], "\\n")
}

fn cef_severity(sev: &str) -> u8 {
    match sev.to_lowercase().as_str() {
        "critical" => 10,
        "high" => 8,
        "medium" => 5,
        "low" => 3,
        _ => 1,
    }
}

pub fn to_cef(ev: &SecurityEvent) -> String {
    let mut ext = format!(
        "rt={} suser={} act={} outcome={} cs1Label=target cs1={} cs2Label=namespace cs2={} externalId={} msg={}",
        cef_ext(&ev.timestamp),
        cef_ext(&ev.actor),
        cef_ext(&ev.action),
        cef_ext(&ev.outcome),
        cef_ext(&ev.target),
        cef_ext(&ev.namespace),
        cef_ext(&ev.id),
        cef_ext(&ev.message),
    );
    if let Some(c) = &ev.chain {
        ext.push_str(&format!(" cs3Label=chainHash cs3={}", cef_ext(&c.hash)));
    }
    format!(
        "CEF:0|Zyvor|Veyron|{}|{}|{}|{}|{}",
        cef_header(env!("CARGO_PKG_VERSION")),
        cef_header(&ev.category),
        cef_header(&ev.message.chars().take(100).collect::<String>()),
        cef_severity(&ev.severity),
        ext
    )
}

fn syslog_priority(sev: &str) -> u8 {
    // facility 13 (log audit) * 8 + syslog severity
    let s = match sev.to_lowercase().as_str() {
        "critical" => 2,
        "high" => 3,
        "medium" => 4,
        "low" => 5,
        _ => 6,
    };
    13 * 8 + s
}

/// One RFC 5424 message: `<PRI>1 TIMESTAMP HOST veyron - ID -  MSG`.
pub fn frame(ev: &SecurityEvent, format: Format, host: &str) -> String {
    let body = match format {
        Format::Cef => to_cef(ev),
        Format::Json => serde_json::to_string(ev).unwrap_or_default(),
    };
    let ts = if ev.timestamp.is_empty() {
        "-"
    } else {
        &ev.timestamp
    };
    format!(
        "<{}>1 {} {} veyron - {} - {}",
        syslog_priority(&ev.severity),
        ts,
        if host.is_empty() { "-" } else { host },
        ev.category.replace(' ', "_"),
        body.replace(['\r', '\n'], " ")
    )
}

fn record_error(e: String) {
    if let Ok(mut g) = LAST_ERROR.lock() {
        *g = Some(e);
    }
}

#[cfg(feature = "web")]
pub async fn push_events(events: &[SecurityEvent]) -> anyhow::Result<u32> {
    use tokio::io::AsyncWriteExt;
    let cfg = match config() {
        Ok(Some(c)) => c,
        Ok(None) => return Ok(0),
        Err(e) => {
            record_error(e);
            return Ok(0);
        }
    };
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let me = std::env::var("HOSTNAME").unwrap_or_default();
    let mut pushed = 0u32;
    let mut failure = None;
    match cfg.proto {
        Proto::Udp => match tokio::net::UdpSocket::bind("0.0.0.0:0").await {
            Ok(sock) => {
                for ev in events {
                    let line = frame(ev, cfg.format, &me);
                    match sock.send_to(line.as_bytes(), &addr).await {
                        Ok(_) => pushed += 1,
                        Err(e) => failure = Some(e.to_string()),
                    }
                }
            }
            Err(e) => failure = Some(e.to_string()),
        },
        Proto::Tcp => {
            let conn = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                tokio::net::TcpStream::connect(&addr),
            )
            .await;
            match conn {
                Ok(Ok(mut s)) => {
                    for ev in events {
                        // Non-transparent framing: one message per line.
                        let line = format!("{}\n", frame(ev, cfg.format, &me));
                        match s.write_all(line.as_bytes()).await {
                            Ok(()) => pushed += 1,
                            Err(e) => {
                                failure = Some(e.to_string());
                                break;
                            }
                        }
                    }
                    let _ = s.shutdown().await;
                }
                Ok(Err(e)) => failure = Some(format!("connect {addr}: {e}")),
                Err(_) => failure = Some(format!("connect {addr}: timed out")),
            }
        }
    }
    match failure {
        Some(e) => record_error(e),
        None if pushed > 0 => {
            if let Ok(mut g) = LAST_ERROR.lock() {
                *g = None;
            }
        }
        None => {}
    }
    EVENTS_PUSHED.fetch_add(u64::from(pushed), std::sync::atomic::Ordering::Relaxed);
    Ok(pushed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn unset_host_means_not_configured_and_bad_values_are_errors() {
        assert!(config_from(env(&[])).unwrap().is_none());
        let c = config_from(env(&[("VEYRON_SYSLOG_HOST", "siem")]))
            .unwrap()
            .unwrap();
        assert_eq!((c.port, c.proto, c.format), (514, Proto::Udp, Format::Cef));
        let c = config_from(env(&[
            ("VEYRON_SYSLOG_HOST", "siem"),
            ("VEYRON_SYSLOG_PORT", "6514"),
            ("VEYRON_SYSLOG_PROTO", "TCP"),
            ("VEYRON_SYSLOG_FORMAT", "json"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            (c.port, c.proto, c.format),
            (6514, Proto::Tcp, Format::Json)
        );
        for (k, v) in [
            ("VEYRON_SYSLOG_PORT", "x"),
            ("VEYRON_SYSLOG_PROTO", "sctp"),
            ("VEYRON_SYSLOG_FORMAT", "xml"),
        ] {
            assert!(config_from(env(&[("VEYRON_SYSLOG_HOST", "h"), (k, v)])).is_err());
        }
    }

    fn ev() -> SecurityEvent {
        SecurityEvent::new("audit", "high", "veyron", "POST a|b=c\nforged=1")
            .with_actor("alice")
            .with_action("POST")
            .with_target("/api/v1/vms")
    }

    #[test]
    fn cef_escapes_delimiters_and_cannot_be_forged() {
        let c = to_cef(&ev());
        assert!(c.starts_with("CEF:0|Zyvor|Veyron|"));
        assert!(!c.contains('\n'));
        // The pipe in the message is escaped in the header; `=` is escaped in the extension.
        assert!(c.contains("a\\|b=c"));
        assert!(c.contains("msg=POST a|b\\=c\\nforged\\=1"));
        assert!(c.contains("|8|rt="));
    }

    #[test]
    fn frames_are_rfc5424_with_one_line_each() {
        let f = frame(&ev(), Format::Cef, "node1");
        assert!(f.starts_with("<107>1 "), "{f}");
        assert!(f.contains(" node1 veyron - audit - CEF:0|"));
        let j = frame(&ev(), Format::Json, "");
        assert!(j.contains(" - veyron - audit - {\"id\":"));
        assert!(!j.contains('\n'));
    }
}
