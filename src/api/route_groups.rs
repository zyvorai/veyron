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
//! | `backups`   | `backups`, `backup-schedules`, `snapshots`, `snapshot-schedules`, `velero` |
//! | `network`   | `network`, `networks`, `cilium`                                     |
//! | `storage`   | `storage`, `image-store`                                            |
//! | `costs`     | `costs`, `cost`                                                     |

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
        "backups" | "backup-schedules" | "snapshots" | "snapshot-schedules" | "velero" => "backups",
        "network" | "networks" | "cilium" => "network",
        "storage" | "image-store" => "storage",
        "costs" | "cost" => "costs",
        _ => return None,
    })
}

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
    fn group_names_are_validated() {
        assert!(valid_group("vms:read") && valid_group("costs"));
        assert!(!valid_group("admin") && !valid_group("vms"));
    }
}
