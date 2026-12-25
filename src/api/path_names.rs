// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! One check for the names a request carries, run before any handler.
//!
//! * Every path parameter must be a single plain path segment.
//! * `:ns` must be an RFC 1123 label.
//! * Object names on namespaced, node and pod routes must be RFC 1123 subdomains (dots allowed).
//! * A `?namespace=` query must be an RFC 1123 label (`all` is one).
//!
//! Wildcard parameters (`*rest`, `*file`) are checked by their own handlers.

use axum::{
    Json,
    extract::{
        FromRequestParts, MatchedPath, Query, RawPathParams, Request,
        rejection::RawPathParamsRejection,
    },
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};

/// Longest value accepted for a parameter with no stricter rule.
const MAX_SEGMENT: usize = 1024;

/// RFC 1123 label: what a namespace name is.
pub fn is_label(s: &str) -> bool {
    s.len() <= 63 && !s.contains('.') && is_subdomain(s)
}

/// RFC 1123 subdomain: what most object names are.
pub fn is_subdomain(s: &str) -> bool {
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    s.len() <= 253
        && s.split('.').all(|part| {
            let b = part.as_bytes();
            !b.is_empty()
                && alnum(b[0])
                && alnum(b[b.len() - 1])
                && b.iter().all(|&c| alnum(c) || c == b'-')
        })
}

/// One path segment that means the same after it is put into another URL.
pub fn is_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_SEGMENT
        && s != "."
        && s != ".."
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '%'))
}

/// Whether `value` is acceptable for parameter `key` of the route `pattern`.
pub fn param_ok(pattern: &str, key: &str, value: &str) -> bool {
    let route = pattern
        .strip_prefix("/api/v1/veyron")
        .or_else(|| pattern.strip_prefix("/api/v1"))
        .unwrap_or(pattern);
    // Looked up among names already held, never sent on: a kubeconfig context may contain `/`,
    // and so may a single-sign-on subject.
    if key == "user" || (key == "name" && route.starts_with("/clusters/")) {
        return !value.is_empty() && !value.chars().any(char::is_control);
    }
    let kube_route = route.contains("/:ns")
        || ["/nodes/", "/fencing/nodes/", "/pods/"]
            .iter()
            .any(|p| route.starts_with(p));
    match key {
        "ns" => is_label(value),
        "name" | "vm" | "cm_name" | "node" | "migname" | "mig" if kube_route => is_subdomain(value),
        _ => is_segment(value),
    }
}

fn refuse(what: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": format!("invalid {what}") })),
    )
        .into_response()
}

/// Router `route_layer` that applies the rules above.
pub async fn validate(request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let pattern = parts
        .extensions
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    match RawPathParams::from_request_parts(&mut parts, &()).await {
        Ok(params) => {
            for (key, value) in &params {
                let wildcard = pattern.ends_with(&format!("*{key}"));
                if !wildcard && !param_ok(&pattern, key, value) {
                    return refuse("name in the request path");
                }
            }
        }
        Err(RawPathParamsRejection::MissingPathParams(_)) => {}
        Err(_) => return refuse("name in the request path"),
    }
    if let Ok(Query(pairs)) = Query::<Vec<(String, String)>>::try_from_uri(&parts.uri)
        && pairs
            .iter()
            .any(|(k, v)| k == "namespace" && !v.is_empty() && !is_label(v))
    {
        return refuse("namespace");
    }
    next.run(Request::from_parts(parts, body)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kubernetes_names_follow_rfc_1123() {
        for ok in ["a", "web-1", "kube-root-ca.crt", "node1.example.com"] {
            assert!(is_subdomain(ok), "{ok}");
        }
        for bad in [
            "", "Web", "a b", "a_b", "-a", "a-", ".a", "a.", "a..b", "a/b",
        ] {
            assert!(!is_subdomain(bad), "{bad}");
        }
        assert!(is_label("kube-system"));
        assert!(is_label("all"));
        assert!(!is_label("a.b"));
        assert!(!is_label(&"x".repeat(64)));
        assert!(is_subdomain(&"x".repeat(253)));
        assert!(!is_subdomain(&"x".repeat(254)));
    }

    #[test]
    fn each_parameter_gets_its_rule() {
        let pod = "/api/v1/pods/:ns/:name";
        assert!(param_ok(pod, "name", "web.v2-abc12"));
        assert!(!param_ok(pod, "name", "Web"));
        assert!(!param_ok(pod, "ns", "a.b"));
        assert!(param_ok("/api/v1/veyron/nodes/:name", "name", "n1.lab"));
        assert!(!param_ok("/api/v1/veyron/nodes/:name", "name", "a/b"));
        // Free-text names elsewhere keep their spaces and capitals.
        assert!(param_ok("/api/v1/alert-rules/:name", "name", "High CPU"));
        assert!(!param_ok("/api/v1/alert-rules/:name", "name", "a/b"));
        assert!(!param_ok("/api/v1/backups/:id", "id", ".."));
        assert!(param_ok(
            "/api/v1/clusters/:name/activate",
            "name",
            "arn:aws:eks:eu-west-1:1:cluster/prod"
        ));
        assert!(param_ok(
            "/api/v1/groups/:name/members/:user",
            "user",
            "Jane@Example.com"
        ));
    }
}
