// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Path rules shared by API middleware (auth + rate limits).

/// Routes reachable without an API key (health, guestkit bootstrap, auth, console shell).
pub fn is_auth_exempt_path(path: &str) -> bool {
    is_auth_exempt_path_with(path, setup_open())
}

static SETUP_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether the first-run setup routes are reachable without a key. Starts open (the handlers
/// themselves answer 403 once setup is complete) and is closed for good as soon as the setup
/// module learns that setup is finished.
pub fn setup_open() -> bool {
    SETUP_OPEN.load(std::sync::atomic::Ordering::SeqCst)
}

pub fn set_setup_open(open: bool) {
    SETUP_OPEN.store(open, std::sync::atomic::Ordering::SeqCst);
}

/// `/api/v1/setup/*` (and the `/api/v1/veyron/` alias).
pub fn is_setup_path(path: &str) -> bool {
    path.starts_with("/api/v1/setup/") || path.starts_with("/api/v1/veyron/setup/")
}

/// Second step of a password sign-in: these carry the signed `mfa_token` from `/auth/login`
/// instead of a session, so they cannot require one.
pub fn is_mfa_public_path(path: &str) -> bool {
    matches!(
        path,
        "/api/v1/auth/mfa/verify"
            | "/api/v1/auth/mfa/enrol/begin"
            | "/api/v1/auth/mfa/enrol/confirm"
            | "/api/v1/auth/mfa/webauthn/assert/begin"
            | "/api/v1/auth/mfa/webauthn/assert/finish"
    )
}

pub fn is_auth_exempt_path_with(path: &str, setup_open: bool) -> bool {
    (setup_open && is_setup_path(path))
        || path == "/api/v1/health"
        || path == "/api/v1/platform/guestkit/binary"
        || path == "/api/v1/auth/oidc/config"
        || path == "/api/v1/auth/oidc/token"
        || path == "/api/v1/auth/login"
        || path == "/api/v1/auth/sso/config"
        || path == "/api/v1/auth/sso/login"
        || path == "/api/v1/auth/sso/callback"
        || is_mfa_public_path(path)
        || path == "/"
        || path == "/console"
        || path == "/console/"
        || path.starts_with("/console/")
        || path == "/favicon.ico"
        || path == "/dashboard"
        || path == "/dashboard/"
        || is_image_blob_path(path)
}

/// The two public status page routes. Exactly these paths, and only GET/HEAD: nothing else under
/// `/api/v1/public/`, no other method and no `/api/v1/veyron/` alias is reachable without a key.
pub fn is_public_status_route(method: &str, path: &str) -> bool {
    matches!(method, "GET" | "HEAD")
        && matches!(
            path,
            "/api/v1/public/status.json" | "/api/v1/public/status.html"
        )
}

/// Image-store blobs are fetched by kairon-node without credentials; the
/// sha256 in the path is the capability and nodes verify the bytes against it.
fn is_image_blob_path(path: &str) -> bool {
    path.strip_prefix("/api/v1/image-store/blobs/")
        .is_some_and(|h| {
            h.len() == 64
                && h.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// Where the legacy `/dashboard` URL sends the browser. The query string must survive:
/// an OIDC callback landing here carries `?code=&state=`.
pub fn console_redirect_target(query: Option<&str>) -> String {
    match query.filter(|q| !q.is_empty()) {
        Some(q) => format!("/console?{q}"),
        None => "/console".to_string(),
    }
}

/// API prefixes exempt from the global rate limiter for high-frequency GET polling.
pub const OPERATOR_API_PREFIXES: &[&str] = &[
    "/api/v1/vms",
    "/api/v1/ws",
    "/api/v1/events",
    "/api/v1/nodes",
    "/api/v1/pods",
    "/api/v1/snapshots",
    "/api/v1/snapshot-schedules",
    "/api/v1/dashboard",
    "/api/v1/templates",
    "/api/v1/crds",
    "/api/v1/catalog",
    "/api/v1/experience",
    "/api/v1/profiles",
    "/api/v1/namespaces",
    "/api/v1/storage",
    "/api/v1/activity",
    "/api/v1/alerts",
    "/api/v1/custom-resources",
    "/api/v1/gitops",
    "/api/v1/monitoring",
    "/api/v1/security",
    "/api/v1/costs",
    "/api/v1/logs",
    "/api/v1/incidents",
    "/api/v1/tenants",
    "/api/v1/network/nads",
    "/api/v1/velero/status",
    "/api/v1/backups",
    "/api/v1/backup-schedules",
    "/api/v1/dr",
    "/api/v1/metrics/timeline",
    "/api/v1/traces",
    "/api/v1/integrations",
    "/api/v1/clusters",
    "/api/v1/compliance",
    "/api/v1/heatmap",
    "/api/v1/dashboards",
    "/api/v1/network-policies",
    "/api/v1/cilium",
    "/api/v1/autoscaler",
];

pub fn is_operator_api_path(path: &str) -> bool {
    OPERATOR_API_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

pub fn is_rate_limit_exempt_path(path: &str, method: &str) -> bool {
    // Fixed low-risk endpoints are exempt regardless of method.
    if path == "/api/v1/health"
        || path == "/api/v1/auth/oidc/config"
        || path == "/api/v1/auth/oidc/token"
        || path == "/"
    {
        return true;
    }
    // The embedded console (HTML + hashed JS/CSS chunks) is static and costs nothing to serve.
    // Counting it against the API budget blanks the whole page once the limit is reached,
    // because the lazy page chunks themselves come back as 429.
    if matches!(method, "GET" | "HEAD")
        && (path == "/console" || path == "/console/" || path.starts_with("/console/assets/"))
    {
        return true;
    }
    // Broad API prefix exemption is for high-frequency *polling*.
    // Never exempt mutating methods — many exempt prefixes (/vms, /backups, /dr,
    // /clusters, /snapshots) have expensive write sub-routes that must stay
    // rate-limited (create VM, DR failover, restore, …).
    matches!(method, "GET" | "HEAD" | "OPTIONS") && is_operator_api_path(path)
}

/// POST routes that invoke the optional LLM backend (separate rate bucket).
pub fn is_ai_rate_limited_path(path: &str, method: &str) -> bool {
    if method != "POST" {
        return false;
    }
    matches!(
        path,
        "/api/v1/experience/copilot/chat"
            | "/api/v1/experience/copilot/ask"
            | "/api/v1/ai/chat"
            | "/api/v1/ai/chat/stream"
            | "/api/v1/ai/search"
            | "/api/v1/ai/intent/vm"
            | "/api/v1/ai/policies/draft"
            | "/api/v1/ai/investigations/run"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_routes_are_exempt_only_while_setup_is_open() {
        for p in [
            "/api/v1/setup/status",
            "/api/v1/setup/verify",
            "/api/v1/veyron/setup/admin",
        ] {
            assert!(is_auth_exempt_path_with(p, true), "{p}");
            assert!(!is_auth_exempt_path_with(p, false), "{p}");
        }
        assert!(!is_auth_exempt_path_with("/api/v1/setupx/y", true));
        assert!(!is_auth_exempt_path_with("/api/v1/vms", true));
    }

    #[test]
    fn auth_exempt_includes_health_and_auth() {
        for path in [
            "/",
            "/console",
            "/console/",
            "/console/assets/index-abc123.js",
            "/api/v1/health",
            "/api/v1/platform/guestkit/binary",
            "/api/v1/auth/oidc/config",
            "/api/v1/auth/oidc/token",
            "/api/v1/auth/login",
        ] {
            assert!(is_auth_exempt_path(path), "{path}");
        }
        assert!(!is_auth_exempt_path("/api/v1/vms"));
        assert!(!is_auth_exempt_path("/api/v1/auth/users"));
        // Only the three sign-in steps are public; policy, reset and self-service need a session.
        for p in [
            "verify",
            "enrol/begin",
            "enrol/confirm",
            "webauthn/assert/begin",
            "webauthn/assert/finish",
        ] {
            assert!(is_auth_exempt_path(&format!("/api/v1/auth/mfa/{p}")), "{p}");
        }
        for p in [
            "status",
            "totp/begin",
            "disable",
            "webauthn",
            "webauthn/register/begin",
            "webauthn/register/finish",
            "webauthn/remove",
            "admin/policy",
            "admin/users/x/reset",
        ] {
            assert!(
                !is_auth_exempt_path(&format!("/api/v1/auth/mfa/{p}")),
                "{p}"
            );
        }
        assert!(is_auth_exempt_path("/dashboard"));
        assert!(is_auth_exempt_path("/dashboard/"));
    }

    #[test]
    fn the_public_status_routes_are_exactly_two_and_read_only() {
        for m in ["GET", "HEAD"] {
            assert!(is_public_status_route(m, "/api/v1/public/status.json"));
            assert!(is_public_status_route(m, "/api/v1/public/status.html"));
        }
        for m in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
            assert!(
                !is_public_status_route(m, "/api/v1/public/status.json"),
                "{m}"
            );
        }
        for p in [
            "/api/v1/public/status",
            "/api/v1/public/status.json/",
            "/api/v1/public/status.jsonx",
            "/api/v1/public/",
            "/api/v1/public/status.json/../../vms",
            "/api/v1/veyron/public/status.json",
            "/api/v1/status-page",
            "/api/v1/status-page/preview",
            "/api/v1/sla/report",
            "/api/v1//public/status.json",
            "/API/V1/PUBLIC/STATUS.JSON",
        ] {
            assert!(!is_public_status_route("GET", p), "{p}");
            assert!(!is_auth_exempt_path(p), "{p}");
        }
        // The route is not exempt from the rate limiter.
        assert!(!is_rate_limit_exempt_path(
            "/api/v1/public/status.json",
            "GET"
        ));
    }

    #[test]
    fn dashboard_redirect_keeps_query_string() {
        assert_eq!(console_redirect_target(None), "/console");
        assert_eq!(console_redirect_target(Some("")), "/console");
        assert_eq!(
            console_redirect_target(Some("code=abc&state=xyz")),
            "/console?code=abc&state=xyz"
        );
    }

    #[test]
    fn dashboard_api_prefixes_cover_common_reads() {
        for path in [
            "/api/v1/namespaces",
            "/api/v1/nodes",
            "/api/v1/storage/classes",
            "/api/v1/storage/pvcs?namespace=all",
            "/api/v1/vms?namespace=all",
            "/api/v1/templates",
            "/api/v1/alerts",
            "/api/v1/snapshots/default/my-vm",
            "/api/v1/custom-resources",
            "/api/v1/gitops/status",
            "/api/v1/pods?namespace=all",
            "/api/v1/events/recent",
            "/api/v1/monitoring/status",
            "/api/v1/security/posture",
            "/api/v1/security/findings",
            "/api/v1/costs/summary",
            "/api/v1/costs/budgets",
            "/api/v1/logs",
            "/api/v1/incidents/timeline",
            "/api/v1/snapshot-schedules",
            "/api/v1/tenants",
            "/api/v1/network/nads",
            "/api/v1/velero/status",
            "/api/v1/backups",
            "/api/v1/crds/templates",
            "/api/v1/crds/profiles",
            "/api/v1/catalog/status",
            "/api/v1/experience/home",
            "/api/v1/experience/desktop",
            "/api/v1/metrics/timeline",
            "/api/v1/traces",
            "/api/v1/integrations/status",
            "/api/v1/clusters",
        ] {
            assert!(is_operator_api_path(path), "{path}");
        }
    }

    #[test]
    fn rate_limit_exempt_includes_api_polls_and_root() {
        assert!(is_rate_limit_exempt_path("/", "GET"));
        assert!(is_rate_limit_exempt_path("/console", "GET"));
        assert!(is_rate_limit_exempt_path(
            "/console/assets/insights-abc.js",
            "GET"
        ));
        assert!(!is_rate_limit_exempt_path("/console/assets/x.js", "POST"));
        assert!(is_rate_limit_exempt_path("/api/v1/alerts", "GET"));
        assert!(is_rate_limit_exempt_path("/api/v1/costs/summary", "GET"));
        assert!(!is_rate_limit_exempt_path("/api/v1/vms", "POST"));
        assert!(!is_rate_limit_exempt_path(
            "/api/v1/backups/x/restore",
            "POST"
        ));
        assert!(!is_rate_limit_exempt_path("/api/v1/dr/failover", "POST"));
    }

    #[test]
    fn ai_rate_limited_paths_are_post_copilot_only() {
        assert!(is_ai_rate_limited_path(
            "/api/v1/experience/copilot/chat",
            "POST"
        ));
        assert!(is_ai_rate_limited_path(
            "/api/v1/experience/copilot/ask",
            "POST"
        ));
        assert!(!is_ai_rate_limited_path(
            "/api/v1/experience/copilot/chat",
            "GET"
        ));
        assert!(!is_ai_rate_limited_path(
            "/api/v1/experience/copilot/status",
            "GET"
        ));
    }
}
