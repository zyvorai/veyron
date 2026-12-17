//! Every route that is mounted must be classified for scoped API keys: either it belongs to a
//! route group, or it is listed in `route_groups::UNSCOPED` with the reason a key that carries
//! groups cannot reach it. A new route fails this test until somebody decides which.
//! Source-level check: it compares the first path segment of every mounted route.

use axum::http::Method;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use veyron::api::route_groups::{ROUTE_GROUPS, UNSCOPED, group_for, groups_allow};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// First segment of every `/api/v1` route in non-test source. Routers nested under `/api/v1`
/// register relative paths, so a path without the prefix counts too. SCIM (`/scim/v2`), the
/// console shell and OpenAPI are outside `/api/v1` and are checked separately.
fn mounted_segments() -> BTreeSet<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut rust = Vec::new();
    files(&root.join("src"), &mut rust);
    let route = Regex::new(r#"\.(?:route|route_service)\(\s*"([^"]+)""#).unwrap();
    let test_mod = Regex::new(r"#\[cfg\(test\)\]\s*(?:pub )?mod \w+\s*\{").unwrap();
    let mut out = BTreeSet::new();
    for f in rust {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if f.ends_with("handlers/scim.rs")
            || name.ends_with("_tests.rs")
            || name.contains("test_support")
        {
            continue;
        }
        let source = std::fs::read_to_string(&f).unwrap_or_default();
        // Cut at the inline test module only: `#[cfg(test)]` also marks single test-only items.
        let source = match test_mod.find(&source) {
            Some(m) => &source[..m.start()],
            None => &source[..],
        };
        for c in route.captures_iter(source) {
            let p = &c[1];
            let rest = if let Some(r) = p.strip_prefix("/api/v1/veyron/") {
                r
            } else if let Some(r) = p.strip_prefix("/api/v1/") {
                r
            } else if p.starts_with("/api/")
                || p.starts_with("/console")
                || p == "/dashboard"
                || p == "/dashboard/"
            {
                continue;
            } else {
                p.trim_start_matches('/')
            };
            let first = rest.split('/').next().unwrap_or("");
            if !first.is_empty() && !first.starts_with(':') && !first.starts_with('*') {
                out.insert(first.to_string());
            }
        }
    }
    out
}

fn probe(segment: &str) -> String {
    format!("/api/v1/{segment}/x")
}

#[test]
fn every_mounted_route_is_in_a_group_or_marked_unscoped_with_a_reason() {
    let segs = mounted_segments();
    assert!(
        segs.len() > 100,
        "route scan found too little: {}",
        segs.len()
    );
    let mut unclassified = Vec::new();
    for s in &segs {
        let grouped = group_for(&Method::GET, &probe(s)).is_some();
        let unscoped = UNSCOPED.iter().any(|(n, _)| n == s);
        if !grouped && !unscoped {
            unclassified.push(s.clone());
        }
    }
    assert!(
        unclassified.is_empty(),
        "mounted routes with no route group and no UNSCOPED entry (src/api/route_groups.rs): {unclassified:?}"
    );
}

#[test]
fn unscoped_entries_have_reasons_and_are_not_stale_or_grouped() {
    let segs = mounted_segments();
    let mut seen = BTreeSet::new();
    let mut stale = Vec::new();
    for (name, reason) in UNSCOPED {
        assert!(reason.trim().len() >= 12, "{name}: give a real reason");
        assert!(seen.insert(*name), "{name} is listed twice");
        assert!(
            group_for(&Method::GET, &probe(name)).is_none(),
            "{name} belongs to a group and must not also be UNSCOPED"
        );
        if !segs.contains(*name) {
            stale.push(*name);
        }
    }
    assert!(
        stale.is_empty(),
        "no longer mounted; remove from UNSCOPED: {stale:?}"
    );
}

#[test]
fn a_key_with_every_group_cannot_reach_an_unscoped_route() {
    let all: Vec<String> = ROUTE_GROUPS.iter().map(|s| s.to_string()).collect();
    for (name, _) in UNSCOPED {
        for m in [Method::GET, Method::POST, Method::PUT, Method::DELETE] {
            assert!(!groups_allow(&all, &m, &probe(name)), "{name} {m}");
            assert!(
                !groups_allow(&all, &m, &format!("/api/v1/veyron/{name}/x")),
                "{name} {m}"
            );
        }
    }
}

#[test]
fn security_sensitive_routes_are_never_in_a_group() {
    let sensitive = [
        "discovery",
        "remediation",
        "content-library",
        "cluster-blueprints",
        "cluster-profiles",
        "git-template-sources",
        "auth",
        "status-page",
        "state-backup",
        "notification-channels",
        "groups",
        "soc",
        "tenants",
        "webhooks",
        "integrations",
        "roles",
        "rbac",
        "setup",
        "change-requests",
        "maintenance-windows",
        "compliance",
        "sla",
    ];
    for s in sensitive {
        for m in [Method::GET, Method::POST] {
            assert!(
                group_for(&m, &probe(s)).is_none(),
                "{s} must stay ungrouped"
            );
        }
    }
}

#[test]
fn scim_and_non_api_paths_are_never_in_a_group() {
    for p in [
        "/scim/v2/Users",
        "/scim/v2/Groups/1",
        "/console",
        "/mcp",
        "/api/openapi.json",
    ] {
        assert!(group_for(&Method::GET, p).is_none(), "{p}");
    }
}
