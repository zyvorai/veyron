// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Route groups for scoped API keys.
//!
//! A stored key may carry a route-group allow-list in addition to its role and namespace
//! scopes. A key with groups can only reach routes that belong to one of its groups; every
//! route that belongs to no group (users, API keys, settings, SOC, ...) is denied. A key
//! without groups is unrestricted, exactly as before. Role checks still apply on top.
//!
//! Groups are decided by the first path segment after `/api/v1/` (or `/api/v1/veyron/`):
//!
//! | group       | routes                                                              |
//! |-------------|---------------------------------------------------------------------|
//! | `vms:read`  | `GET/HEAD /vms...`                                                  |
//! | `vms:write` | every other method on `/vms...` (also grants `vms:read`)           |
//! | `backups`   | `backups`, `backup-schedules`, `snapshots`, `snapshot-schedules`, `velero`, `restore` |
//! | `network`   | `network`, `networks`, `cilium`, `network-policies`, `egress`       |
//! | `storage`   | `storage`, `image-store`, `disks`                                   |
//! | `costs`     | `costs`, `cost`                                                     |
//!
//! Default deny: a route in no group is unreachable for a grouped key. Every mounted route
//! must be either in a group or in [`UNSCOPED`] with a reason (`tests/route_group_coverage.rs`),
//! so a new route fails CI until someone decides. Identity, discovery, remediation, content
//! library, status page, SCIM and the other Admin surfaces are deliberately in no group.

use axum::http::Method;

/// Every group a key may be limited to.
pub const ROUTE_GROUPS: &[&str] = &[
    "vms:read",
    "vms:write",
    "backups",
    "network",
    "storage",
    "costs",
];

pub fn valid_group(g: &str) -> bool {
    ROUTE_GROUPS.contains(&g)
}

/// The group a request belongs to, or `None` when it belongs to no group.
pub fn group_for(method: &Method, path: &str) -> Option<&'static str> {
    let rest = path
        .strip_prefix("/api/v1/veyron/")
        .or_else(|| path.strip_prefix("/api/v1/"))?;
    let first = rest.split('/').next()?;
    Some(match first {
        "vms" => {
            if matches!(*method, Method::GET | Method::HEAD) {
                "vms:read"
            } else {
                "vms:write"
            }
        }
        "backups" | "backup-schedules" | "snapshots" | "snapshot-schedules" | "velero"
        | "restore" => "backups",
        "network" | "networks" | "cilium" | "network-policies" | "egress" => "network",
        "storage" | "image-store" | "disks" => "storage",
        "costs" | "cost" => "costs",
        _ => return None,
    })
}

const IDENTITY: &str = "identity, credentials or access control (sessions, users, roles, tenants, SSO/MFA/SCIM); Admin-only and never for a scoped key";
const CONFIG: &str = "holds outbound targets, secrets, backups of configuration or publishes to the world; Admin-only";
const CONTENT: &str = "creates or changes machines from a body-supplied namespace, or edits signed content; Admin-only (blueprint apply also re-checks a key's namespace scope)";
const GOVERNANCE: &str = "governance and audit data across the whole cluster (audit, approvals, windows, compliance, SLA); not tied to one namespace";
const CATALOG: &str = "read-only catalog shared by every namespace; no per-namespace meaning";
const MCP: &str = "the MCP tool endpoint runs AI tools with its own per-tool role checks; a scoped key must not reach it";
const FLEET: &str =
    "cluster-wide operations or inventory, not scoped to a namespace; no route group covers it yet";

/// Mounted first path segments that belong to no route group, each with the reason. A key that
/// carries route groups can never reach them. `tests/route_group_coverage.rs` fails when a
/// mounted route is in neither `group_for` nor this list, so a new route must be classified.
pub const UNSCOPED: &[(&str, &str)] = &[
    ("auth", IDENTITY),
    ("groups", IDENTITY),
    ("roles", IDENTITY),
    ("rbac", IDENTITY),
    ("tenants", IDENTITY),
    ("setup", IDENTITY),
    ("notification-channels", CONFIG),
    ("integrations", CONFIG),
    ("webhooks", CONFIG),
    ("state-backup", CONFIG),
    ("status-page", CONFIG),
    ("git-template-sources", CONFIG),
    ("platform", CONFIG),
    ("content-library", CONTENT),
    ("cluster-blueprints", CONTENT),
    ("cluster-profiles", CONTENT),
    (
        "custom-templates",
        "Admin-managed catalog of the cluster's own VM size presets (writes Admin); not tied to a namespace and unreachable by a key limited to route groups",
    ),
    ("discovery", CONTENT),
    ("remediation", CONTENT),
    ("imports", CONTENT),
    ("import-mappings", CONTENT),
    ("audit", GOVERNANCE),
    ("soc", GOVERNANCE),
    ("change-requests", GOVERNANCE),
    ("maintenance-windows", GOVERNANCE),
    ("compliance", GOVERNANCE),
    ("sla", GOVERNANCE),
    ("slo", GOVERNANCE),
    ("incidents", GOVERNANCE),
    ("alert-rules", GOVERNANCE),
    ("alerts", GOVERNANCE),
    ("notifications", GOVERNANCE),
    ("recommendations", GOVERNANCE),
    ("reports", GOVERNANCE),
    ("profiles", CATALOG),
    ("templates", CATALOG),
    ("instance-types", CATALOG),
    ("catalog", CATALOG),
    ("machine-images", CATALOG),
    ("sandbox-templates", CATALOG),
    ("nodes", FLEET),
    ("pods", FLEET),
    ("namespaces", FLEET),
    ("clusters", FLEET),
    ("fleet", FLEET),
    ("balancer", FLEET),
    ("autoscaler", FLEET),
    ("hpa", FLEET),
    ("capacity", FLEET),
    ("failover", FLEET),
    ("fencing", FLEET),
    ("scheduling", FLEET),
    ("heatmap", FLEET),
    ("topology", FLEET),
    ("dependencies", FLEET),
    ("forecasting", FLEET),
    ("performance", FLEET),
    ("patch-center", FLEET),
    ("power-schedules", FLEET),
    ("self-healing", FLEET),
    ("chaos", FLEET),
    ("dr", FLEET),
    ("operators", FLEET),
    ("helm", FLEET),
    ("crds", FLEET),
    ("custom-resources", FLEET),
    ("containers", FLEET),
    ("apps", FLEET),
    ("gpus", FLEET),
    ("workloads", FLEET),
    ("why", FLEET),
    ("blast-radius", FLEET),
    ("upgrade-check", FLEET),
    ("windows", FLEET),
    ("limit-ranges", FLEET),
    ("quotas", FLEET),
    ("ingress", FLEET),
    ("health", FLEET),
    ("events", FLEET),
    ("metrics", FLEET),
    ("monitoring", FLEET),
    ("logs", FLEET),
    ("traces", FLEET),
    ("observability", FLEET),
    ("timeline", FLEET),
    ("activity", FLEET),
    ("search", FLEET),
    ("experience", FLEET),
    ("enterprise", FLEET),
    ("ai", FLEET),
    ("agent-sessions", FLEET),
    ("atlas", FLEET),
    ("gryvia", FLEET),
    ("kairon", FLEET),
    ("kryton", FLEET),
    ("netra", FLEET),
    ("paqtra", FLEET),
    ("machines", FLEET),
    ("machinesets", FLEET),
    ("machine-groups", FLEET),
    ("rdp", FLEET),
    ("sandboxes", FLEET),
    ("automation", FLEET),
    ("gitops", FLEET),
    ("migrations", FLEET),
    ("ws", FLEET),
    ("dashboards", FLEET),
    ("dashboard", FLEET),
    ("image-captures", FLEET),
    ("security", FLEET),
    ("mcp", MCP),
];

/// Empty `groups` means unrestricted. Otherwise the route must belong to a listed group.
pub fn groups_allow(groups: &[String], method: &Method, path: &str) -> bool {
    if groups.is_empty() {
        return true;
    }
    let Some(need) = group_for(method, path) else {
        return false;
    };
    groups
        .iter()
        .any(|g| g == need || (need == "vms:read" && g == "vms:write"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn empty_groups_are_unrestricted() {
        assert!(groups_allow(&[], &Method::DELETE, "/api/v1/auth/users"));
    }

    #[test]
    fn vms_read_does_not_allow_writes_but_write_allows_reads() {
        let r = g(&["vms:read"]);
        assert!(groups_allow(&r, &Method::GET, "/api/v1/vms/a/b"));
        assert!(!groups_allow(&r, &Method::POST, "/api/v1/vms/a/b/start"));
        let w = g(&["vms:write"]);
        assert!(groups_allow(&w, &Method::GET, "/api/v1/veyron/vms"));
        assert!(groups_allow(&w, &Method::POST, "/api/v1/vms/a/b/start"));
    }

    #[test]
    fn ungrouped_routes_are_denied_for_grouped_keys() {
        let all = g(ROUTE_GROUPS);
        for p in [
            "/api/v1/auth/api-keys",
            "/api/v1/auth/users",
            "/api/v1/soc/audit",
            "/api/v1/nodes",
            "/api/v1/vmsx",
            "/vms/a/b",
        ] {
            assert!(!groups_allow(&all, &Method::GET, p), "{p}");
        }
    }

    #[test]
    fn other_groups_match_on_the_first_segment() {
        assert!(groups_allow(
            &g(&["backups"]),
            &Method::POST,
            "/api/v1/snapshots"
        ));
        assert!(groups_allow(
            &g(&["network"]),
            &Method::GET,
            "/api/v1/network/nads"
        ));
        assert!(groups_allow(
            &g(&["costs"]),
            &Method::GET,
            "/api/v1/costs/budgets"
        ));
        assert!(!groups_allow(
            &g(&["costs"]),
            &Method::GET,
            "/api/v1/backups/x"
        ));
    }

    #[test]
    fn newly_grouped_segments_follow_their_group() {
        assert!(groups_allow(
            &g(&["backups"]),
            &Method::POST,
            "/api/v1/restore/x"
        ));
        assert!(groups_allow(
            &g(&["network"]),
            &Method::PUT,
            "/api/v1/network-policies/x"
        ));
        assert!(groups_allow(
            &g(&["network"]),
            &Method::POST,
            "/api/v1/veyron/egress/x"
        ));
        assert!(groups_allow(
            &g(&["storage"]),
            &Method::GET,
            "/api/v1/disks"
        ));
        assert!(!groups_allow(
            &g(&["storage"]),
            &Method::GET,
            "/api/v1/restore/x"
        ));
    }

    #[test]
    fn admin_surfaces_stay_unreachable_with_every_group() {
        let all = g(ROUTE_GROUPS);
        for p in [
            "/api/v1/discovery/sources",
            "/api/v1/remediation/plans",
            "/api/v1/content-library/import",
            "/api/v1/cluster-blueprints/x/apply",
            "/api/v1/status-page",
            "/api/v1/auth/mfa/admin/policy",
            "/scim/v2/Users",
            "/api/v1/change-requests",
            "/api/v1/maintenance-windows",
            "/api/v1/compliance/x",
            "/api/v1/sla",
        ] {
            assert!(!groups_allow(&all, &Method::GET, p), "{p}");
            assert!(!groups_allow(&all, &Method::POST, p), "{p}");
        }
    }

    #[test]
    fn group_names_are_validated() {
        assert!(valid_group("vms:read") && valid_group("costs"));
        assert!(!valid_group("admin") && !valid_group("vms"));
    }
}
