// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The one place that talks HTTPS to a hypervisor API. Platform clients are written against the
//! [`Transport`] trait, so tests use a fake that returns canned JSON.

use std::future::Future;
use std::time::Duration;

use serde_json::Value;

use super::model::Source;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest response body read from a hypervisor.
pub const MAX_BODY: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscError {
    Invalid(String),
    /// The target is refused by the address policy.
    Refused(String),
    NotFound(String),
    NotImplemented(String),
    /// The hypervisor (or the network to it) failed.
    Upstream(String),
    /// The endpoint rejected the credentials.
    Auth(String),
    Store(String),
    Conflict(String),
}

impl std::fmt::Display for DiscError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscError::Invalid(m)
            | DiscError::Refused(m)
            | DiscError::NotFound(m)
            | DiscError::NotImplemented(m)
            | DiscError::Upstream(m)
            | DiscError::Auth(m)
            | DiscError::Store(m)
            | DiscError::Conflict(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for DiscError {}

/// A request to a hypervisor API. Carries credentials, so it has no `Debug`.
pub struct Req {
    pub method: &'static str,
    /// Starts with `/`.
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub basic: Option<(String, String)>,
}

impl Req {
    pub fn get(path: impl Into<String>) -> Self {
        Req {
            method: "GET",
            path: path.into(),
            query: Vec::new(),
            headers: Vec::new(),
            basic: None,
        }
    }
    pub fn with_method(mut self, m: &'static str) -> Self {
        self.method = m;
        self
    }
    pub fn query(mut self, k: &str, v: &str) -> Self {
        self.query.push((k.to_string(), v.to_string()));
        self
    }
    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_string(), v.to_string()));
        self
    }
    pub fn basic(mut self, user: &str, pass: &str) -> Self {
        self.basic = Some((user.to_string(), pass.to_string()));
        self
    }
}

pub trait Transport: Send + Sync {
    /// Send the request and return the parsed JSON body (`Null` for an empty 2xx body).
    fn send(&self, req: Req) -> impl Future<Output = Result<Value, DiscError>> + Send;
}

/// Reject a body that is too big. `len` is what has been read so far.
pub fn within_limit(len: usize) -> Result<(), DiscError> {
    if len > MAX_BODY {
        Err(DiscError::Upstream(format!(
            "the response is larger than {} MiB; refusing to read it",
            MAX_BODY / (1024 * 1024)
        )))
    } else {
        Ok(())
    }
}

/// Parse a body already read within the limit.
pub fn parse_body(bytes: &[u8]) -> Result<Value, DiscError> {
    within_limit(bytes.len())?;
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(bytes)
        .map_err(|e| DiscError::Upstream(format!("the response is not JSON: {e}")))
}

/// Text for a non-2xx reply: status and a short, single-line snippet. Never includes request data.
pub fn status_error(status: u16, body: &[u8]) -> DiscError {
    if status == 401 || status == 403 {
        return DiscError::Auth(format!(
            "the endpoint rejected the credentials (HTTP {status})"
        ));
    }
    let snippet: String = String::from_utf8_lossy(&body[..body.len().min(200)])
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    DiscError::Upstream(format!(
        "HTTP {status} from the endpoint: {}",
        snippet.trim()
    ))
}

/// Real transport: HTTPS, redirects off, timeouts, pinned address, bounded body.
pub struct HttpsTransport {
    client: reqwest::Client,
    origin: String,
}

impl HttpsTransport {
    /// `addr` is the already-guarded address; the client connects there regardless of DNS.
    pub fn new(
        source: &Source,
        origin: &str,
        host: &str,
        addr: std::net::SocketAddr,
    ) -> Result<Self, DiscError> {
        let mut b = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .user_agent("veyron-discovery")
            .resolve(host.trim_start_matches('[').trim_end_matches(']'), addr);
        if source.insecure {
            b = b.danger_accept_invalid_certs(true);
        } else if let Some(pem) = &source.ca_pem {
            let certs = reqwest::Certificate::from_pem_bundle(pem.as_bytes())
                .map_err(|e| DiscError::Invalid(format!("stored CA bundle is invalid: {e}")))?;
            b = b.tls_built_in_root_certs(false);
            for c in certs {
                b = b.add_root_certificate(c);
            }
        }
        let client = b
            .build()
            .map_err(|e| DiscError::Upstream(format!("could not build the HTTPS client: {e}")))?;
        Ok(Self {
            client,
            origin: origin.to_string(),
        })
    }
}

fn send_error(e: reqwest::Error) -> DiscError {
    let kind = if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "could not connect (check the address, TLS certificate and CA bundle)"
    } else {
        "request failed"
    };
    DiscError::Upstream(format!("{kind}: {}", e.without_url()))
}

impl HttpsTransport {
    /// POST an XML (SOAP) body with Basic auth. Returns the status and the bounded body for the
    /// caller to interpret: WinRM reports faults as HTTP 500 with a SOAP body.
    pub async fn post_xml(
        &self,
        path: &str,
        user: &str,
        pass: &str,
        body: String,
    ) -> Result<(u16, Vec<u8>), DiscError> {
        let mut resp = self
            .client
            .post(format!("{}{}", self.origin, path))
            .header("Content-Type", "application/soap+xml;charset=UTF-8")
            .header("Accept", "application/soap+xml")
            .basic_auth(user, Some(pass))
            .body(body)
            .send()
            .await
            .map_err(send_error)?;
        let status = resp.status().as_u16();
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            DiscError::Upstream(format!("reading the response failed: {}", e.without_url()))
        })? {
            buf.extend_from_slice(&chunk);
            within_limit(buf.len())?;
        }
        Ok((status, buf))
    }
}

impl Transport for HttpsTransport {
    async fn send(&self, req: Req) -> Result<Value, DiscError> {
        let method = reqwest::Method::from_bytes(req.method.as_bytes())
            .map_err(|_| DiscError::Invalid("bad method".into()))?;
        let mut rb = self
            .client
            .request(method, format!("{}{}", self.origin, req.path))
            .header("Accept", "application/json");
        if !req.query.is_empty() {
            rb = rb.query(&req.query);
        }
        for (k, v) in &req.headers {
            rb = rb.header(k.as_str(), v.as_str());
        }
        if let Some((u, p)) = &req.basic {
            rb = rb.basic_auth(u, Some(p));
        }
        let mut resp = rb.send().await.map_err(send_error)?;
        let status = resp.status().as_u16();
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            DiscError::Upstream(format!("reading the response failed: {}", e.without_url()))
        })? {
            buf.extend_from_slice(&chunk);
            within_limit(buf.len())?;
        }
        if !(200..300).contains(&status) {
            return Err(status_error(status, &buf));
        }
        parse_body(&buf)
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    /// Canned replies keyed by `METHOD path` (a reply keyed `METHOD path?k=v` wins when the query matches).
    #[derive(Default)]
    pub struct FakeTransport {
        pub replies: Mutex<Vec<(String, Result<Value, DiscError>)>>,
        pub seen: Mutex<Vec<String>>,
        pub seen_headers: Mutex<Vec<Vec<(String, String)>>>,
    }

    impl FakeTransport {
        pub fn on(self, key: &str, v: Value) -> Self {
            self.replies.lock().unwrap().push((key.to_string(), Ok(v)));
            self
        }
        pub fn fail(self, key: &str, e: DiscError) -> Self {
            self.replies.lock().unwrap().push((key.to_string(), Err(e)));
            self
        }
    }

    impl Transport for FakeTransport {
        async fn send(&self, req: Req) -> Result<Value, DiscError> {
            let bare = format!("{} {}", req.method, req.path);
            let mut key = bare.clone();
            if !req.query.is_empty() {
                let q: Vec<String> = req.query.iter().map(|(k, v)| format!("{k}={v}")).collect();
                key = format!("{key}?{}", q.join("&"));
            }
            self.seen.lock().unwrap().push(key.clone());
            self.seen_headers.lock().unwrap().push(req.headers.clone());
            let replies = self.replies.lock().unwrap();
            replies
                .iter()
                .find(|(k, _)| *k == key)
                .or_else(|| replies.iter().find(|(k, _)| *k == bare))
                .map(|(_, r)| r.clone())
                .unwrap_or_else(|| Err(DiscError::Upstream(format!("fake: no reply for {key}"))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_bodies_are_refused() {
        assert!(within_limit(MAX_BODY).is_ok());
        assert!(matches!(
            within_limit(MAX_BODY + 1),
            Err(DiscError::Upstream(_))
        ));
        assert!(parse_body(&vec![b' '; MAX_BODY + 1]).is_err());
    }

    #[test]
    fn bodies_parse_or_say_why_not() {
        assert_eq!(parse_body(b"").unwrap(), Value::Null);
        assert_eq!(parse_body(br#"{"a":1}"#).unwrap()["a"], 1);
        assert!(parse_body(b"<html>").is_err());
    }

    #[test]
    fn auth_failures_are_named_and_other_errors_are_short() {
        assert!(matches!(status_error(401, b"x"), DiscError::Auth(_)));
        assert!(matches!(status_error(403, b"x"), DiscError::Auth(_)));
        let e = status_error(500, "a\nb".repeat(500).as_bytes());
        assert!(e.to_string().len() < 260 && !e.to_string().contains('\n'));
    }
}
