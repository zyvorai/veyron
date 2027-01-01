// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Request auth context and route-level RBAC rules.

use axum::http::Method;

use crate::api::http_server::web::ApiRole;

/// Authenticated caller attached to each authorized request.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthContext {
    pub role: ApiRole,
    /// Who is calling: API key name, local username, JWT/OIDC `sub`, or `ws-ticket`.
    pub subject: String,
}

impl AuthContext {
    pub fn allows(&self, required: &ApiRole) -> bool {
        role_rank(&self.role) >= role_rank(required)
    }
}

pub fn role_rank(role: &ApiRole) -> u8 {
    match role {
        ApiRole::ReadOnly => 0,
        ApiRole::Write => 1,
        ApiRole::Admin => 2,
    }
}

/// Minimum role required for a route. Safe methods always require ReadOnly.
pub fn min_role_for_route(method: &Method, path: &str) -> ApiRole {
    // User-account management (list/create/delete/reset password) is Admin-only
    // even for GET — usernames+roles are sensitive and this must NOT fall
    // through to the blanket "safe methods are ReadOnly" rule below.
    // `/api/v1/auth/login` itself is unauthenticated (see dashboard_paths) and
    // never reaches this check.
    // Persistent API keys (create/list/revoke) are Admin-only for the same reason.
    if path.starts_with("/api/v1/auth/users")
        || path.starts_with("/api/v1/veyron/auth/users")
        || path.starts_with("/api/v1/auth/api-keys")
        || path.starts_with("/api/v1/veyron/auth/api-keys")
        // The access review lists every key and local admin with their weaknesses.
        || path.starts_with("/api/v1/auth/access-review")
        // Break-glass issues and lists full-admin keys.
        || path.starts_with("/api/v1/auth/break-glass")
        || path.starts_with("/api/v1/veyron/auth/break-glass")
        || path.starts_with("/api/v1/veyron/auth/access-review")
        // Sessions, the SCIM token and the SCIM directory (and the SCIM API itself): identity administration.
        || is_identity_admin_path(path)
        // MFA policy and resetting another user's second factor (self-service /auth/mfa/* stays ReadOnly).
        || path.starts_with("/api/v1/auth/mfa/admin")
        || path.starts_with("/api/v1/veyron/auth/mfa/admin")
        // Groups list usernames, so they are Admin to read as well as to change.
        || is_groups_path(path)
        // Notification channels name where alerts are sent (addresses, hook URLs) and send mail.
        || path.starts_with("/api/v1/notification-channels")
        || path.starts_with("/api/v1/veyron/notification-channels")
        // Discovery sources hold hypervisor endpoints and credentials, and a migration run
        // creates machines from them: Admin, reads of the source list included.
        || is_discovery_admin(path)
        // The status page editor names the machines behind each public component and publishing
        // changes what the world sees: Admin, reads included.
        || path.starts_with("/api/v1/status-page")
        || path.starts_with("/api/v1/veyron/status-page")
        // A state backup can carry Secrets and a restore rewrites Veyron's configuration: Admin, even to read.
        || path.starts_with("/api/v1/state-backup")
        || path.starts_with("/api/v1/veyron/state-backup")
    {
        return ApiRole::Admin;
    }
    // GET routes that hand out guest access or sensitive artifacts are not read-only:
    // the TCP tunnel, diagnostics bundles (memory dumps need Admin) and packet captures.
    // Exported manifests carry cloud-init content (possibly credentials): Write, not ReadOnly.
    if path.ends_with("/gitops/export") {
        return ApiRole::Write;
    }
    // An app's container logs can hold whatever the app prints (tokens, passwords): Write, not ReadOnly.
    if (path.starts_with("/api/v1/apps/") || path.starts_with("/api/v1/veyron/apps/"))
        && path.ends_with("/logs")
    {
        return ApiRole::Write;
    }
    if path.contains("/vms/") {
        if path.ends_with("/manifest") || path.ends_with("/yaml") {
            return ApiRole::Write;
        }
        // The console log is what the guest printed while booting and running: like the serial
        // console and app logs, Write.
        if path.ends_with("/logs") {
            return ApiRole::Write;
        }
        if path.ends_with("/diagnostics/memory-dump") || path.ends_with("/memory-dump") {
            return ApiRole::Admin;
        }
        // Overrides an ambiguous live-migration commit point; operator decision.
        if path.ends_with("/recovery") && path.contains("/migrations/") {
            return ApiRole::Admin;
        }
        // The display shows whatever the guest shows; FluxVM itself makes both Admin-only.
        if path.ends_with("/screenshot") || path.ends_with("/input") {
            return ApiRole::Admin;
        }
        // VNC and serial are interactive guest consoles (keyboard input, logged-in sessions),
        // the same access as the TCP tunnel, so a read-only key must not open them.
        if path.ends_with("/vnc")
            || (path.ends_with("/serial") && !path.ends_with("/console/serial"))
            || path.ends_with("/tunnel")
            || path.contains("/diagnostics/")
            || path.contains("/network/capture/")
        {
            return ApiRole::Write;
        }
    }
    if matches!(method, &Method::GET | &Method::HEAD | &Method::OPTIONS) {
        return ApiRole::ReadOnly;
    }

    // The `/api/v1/veyron/*` product alias (`http_server.rs`) re-mounts the entire
    // handler set under a second prefix. Canonicalize it back to `/api/v1/*` before
    // evaluating the admin gates below — otherwise a Write-scoped key could reach
    // admin-only mutations (tenants, dr, gitops/catalog sync, cluster activate) via
    // the alias, which the canonical-prefix checks would not catch.
    let canonical: std::borrow::Cow<'_, str> = match path.strip_prefix("/api/v1/veyron/") {
        Some(rest) => std::borrow::Cow::Owned(format!("/api/v1/{rest}")),
        None => std::borrow::Cow::Borrowed(path),
    };
    let path: &str = &canonical;

    if path.starts_with("/api/v1/enterprise/assess/")
        || path == "/api/v1/enterprise/placement"
        || path == "/api/v1/enterprise/blueprints/validate"
    {
        return ApiRole::ReadOnly;
    }

    // Your own second factor (the /auth/mfa/admin routes were already caught above as Admin):
    // any console account manages its own, a read-only viewer included.
    if path.starts_with("/api/v1/auth/mfa/") {
        return ApiRole::ReadOnly;
    }

    // AI requests that only read or draft. Anything they want to change becomes a
    // proposal that a Write/Admin caller must approve, and MCP tools check roles per tool.
    if matches!(
        path,
        "/api/v1/ai/chat/stream"
            | "/api/v1/ai/chat"
            | "/api/v1/ai/search"
            | "/api/v1/ai/intent/vm"
            | "/api/v1/ai/policies/draft"
            | "/mcp"
    ) {
        return ApiRole::ReadOnly;
    }
    if path == "/api/v1/ai/settings/llm" || path.starts_with("/api/v1/ai/mcp-servers") {
        return ApiRole::Admin;
    }

    // FluxVM's cgroup freeze (and its undo) stops the whole VMM process on the host.
    if matches!(
        path.split('/').collect::<Vec<_>>()[..],
        ["", "api", "v1", "vms", _, _, "freeze" | "thaw"]
    ) {
        return ApiRole::Admin;
    }
    if path.starts_with("/api/v1/clusters/") && path.ends_with("/activate") {
        return ApiRole::Admin;
    }
    // Guided restore: the preview is Write, starting and aborting are Admin, reading is ReadOnly.
    if let Some(role) = guided_restore_role(method, path) {
        return role;
    }
    if path.contains("/restore") {
        return ApiRole::Admin;
    }
    // One-click health fixes change cluster objects (and restart Veyron itself).
    if path.starts_with("/api/v1/health/fix/") {
        return ApiRole::Admin;
    }
    // Fleet objects (HA, balancing, autoscaling, recovery, templates, networks) steer the whole cluster.
    if path.starts_with("/api/v1/kairon/fleet/") {
        return ApiRole::Admin;
    }
    // Network access decides what a VM may reach: changing it (or a node's default, or many VMs
    // at once) is an Admin decision. Suggesting and explaining only read, so they stay Write.
    if is_egress_policy_write(path) {
        return ApiRole::Admin;
    }
    // Starting a VM from, or deleting, a saved FluxVM branch.
    if path.contains("/nodes/") && path.contains("/branches/") {
        return ApiRole::Admin;
    }
    // Agent sessions: approving an action or promoting a session widens what the agent may do.
    if path.contains("/agent-sessions/")
        && (path.contains("/ops/approvals")
            || path.contains("/ops/grants")
            || path.ends_with("/ops/promote"))
    {
        return ApiRole::Admin;
    }
    // VeyronPolicy rules (enforcement `Deny`) are checked on VM create for everyone; a caller
    // bound by one must not be able to delete or rewrite it.
    if path == "/api/v1/crds/policies" || path.starts_with("/api/v1/crds/policies/") {
        return ApiRole::Admin;
    }
    // Approving a VeyronAction releases it to the operator: not the same role that may draft one.
    if path.starts_with("/api/v1/crds/actions/") && path.ends_with("/approve") {
        return ApiRole::Admin;
    }
    if path == "/api/v1/gitops/sync" || path == "/api/v1/catalog/sync" {
        return ApiRole::Admin;
    }
    // A backup schedule sends VM disks to whatever S3 endpoint it names.
    if path.starts_with("/api/v1/backup-schedules") {
        return ApiRole::Admin;
    }
    // A waiver accepts a failing compliance control on record: Admin, to record or revoke.
    if path.starts_with("/api/v1/compliance/waivers") {
        return ApiRole::Admin;
    }
    // Content library and git template sources: trusting keys, importing, promoting and pulling from git
    // are Admin; checking a bundle (it stores nothing) is Write.
    if let Some(role) = content_library_role(method, path) {
        return role;
    }
    // Deleting every machine in a group is an Admin decision, even as a dry run (the plan lists the machines).
    if path.starts_with("/api/v1/machine-groups/") && path.ends_with("/actions/delete") {
        return ApiRole::Admin;
    }
    // Quotas and limit ranges decide what a project may run: Admin, like tenants.
    if path.starts_with("/api/v1/quotas") || path.starts_with("/api/v1/limit-ranges") {
        return ApiRole::Admin;
    }
    if path.starts_with("/api/v1/tenants") {
        return ApiRole::Admin;
    }
    // Autoscaler policies change replica counts and VM sizes; only reads are open to everyone.
    if path.starts_with("/api/v1/autoscaler") {
        return ApiRole::Admin;
    }
    // Budgets set spending limits and fire alerts for tenants and namespaces.
    if path.starts_with("/api/v1/costs/budgets") {
        return ApiRole::Admin;
    }
    // Stored automation rules and workflows (and their run requests, which answer 501).
    if path.starts_with("/api/v1/automation/") {
        return ApiRole::Admin;
    }
    // SLA targets decide what counts as a breach: governance, so Admin to change.
    if path == "/api/v1/sla/targets" {
        return ApiRole::Admin;
    }
    // DR plans are metadata (create and edit are Write); a restore test creates and deletes machines
    // and everything else under /dr (failover, restore) is Admin.
    if let Some(rest) = path.strip_prefix("/api/v1/dr/") {
        let plan_write = matches!(
            (rest.split('/').collect::<Vec<_>>().as_slice(), method),
            (["plans"], &Method::POST) | (["plans", _], &Method::PUT)
        );
        if !plan_write {
            return ApiRole::Admin;
        }
    }
    // Patch Center: reads are ReadOnly, a check or a plan is Write, and applying is Admin (it answers 501 today).
    if path.starts_with("/api/v1/patch-center/") && path.ends_with("/apply") {
        return ApiRole::Admin;
    }
    // Node maintenance (cordon/uncordon/drain/reboot) affects cluster-wide scheduling.
    if path.starts_with("/api/v1/nodes/")
        && (path.ends_with("/cordon") || path.ends_with("/uncordon") || path.ends_with("/reboot"))
    {
        return ApiRole::Admin;
    }
    // Evacuating a node and applying migration advice move many VMs at once.
    if (path.starts_with("/api/v1/nodes/") && path.contains("/maintenance"))
        || path == "/api/v1/kairon/advice/migrations/apply"
    {
        return ApiRole::Admin;
    }
    // Balancer settings and applying a suggested move (reading status and suggestions is not Admin).
    if *method != Method::GET && path.contains("/balancer/") {
        return ApiRole::Admin;
    }
    // Starting or aborting a batch live migration moves many VMs; the dry run (…/plan) is Write.
    if is_batch_migration_admin(method, path) {
        return ApiRole::Admin;
    }
    // Fencing a node restarts its machines elsewhere; unfencing clears it. The dry run (…/plan) is Write.
    if is_node_fencing_admin(method, path) {
        return ApiRole::Admin;
    }
    // Maintenance windows and their policy change when disruptive actions are allowed; approving,
    // rejecting and running a change request is Admin (filing and cancelling are Write).
    if is_governance_admin(method, path) {
        return ApiRole::Admin;
    }
    // The remediation engine's kill switch, enable, limits and rules are Admin; the dry run is Write.
    if is_remediation_admin(method, path) {
        return ApiRole::Admin;
    }
    // Destructive orphan-volume reclaim (DELETE deletes PVCs).
    if path == "/api/v1/storage/orphans" {
        return ApiRole::Admin;
    }
    if path.starts_with("/api/v1/soc/playbooks/") {
        return ApiRole::Admin;
    }
    // Kairon's MachineImage catalog is cluster-scoped and shared by every
    // namespace; removing an upload can break images that still point at it.
    if path.starts_with("/api/v1/machine-images")
        || (method == Method::DELETE && path.starts_with("/api/v1/image-store/"))
        || (path.starts_with("/api/v1/vms/") && path.ends_with("/capture"))
    {
        return ApiRole::Admin;
    }
    if path.starts_with("/api/v1/platform/") && path != "/api/v1/platform/guestkit/binary" {
        return ApiRole::Admin;
    }

    // Copilot ask/chat only run read-only advisor tools (mutations will go through an
    // explicit plan + execute step with its own role check), so a ReadOnly key may use them.
    if path == "/api/v1/experience/copilot/ask" || path == "/api/v1/experience/copilot/chat" {
        return ApiRole::ReadOnly;
    }

    // The what-if planner only simulates placement from node and machine data (a POST because
    // the request has a body); it changes nothing, so it is as open as the failover headroom GET.
    if *method == Method::POST
        && (path == "/api/v1/capacity/what-if" || path == "/api/v1/veyron/capacity/what-if")
    {
        return ApiRole::ReadOnly;
    }

    ApiRole::Write
}

/// Everything under /discovery is Admin: sources, scan and plan (they use Admin-stored credentials) and migrate.
fn is_discovery_admin(path: &str) -> bool {
    let rest = path
        .strip_prefix("/api/v1/veyron")
        .or_else(|| path.strip_prefix("/api/v1"))
        .unwrap_or(path);
    rest == "/discovery" || rest.starts_with("/discovery/")
}

/// `/restore/preview` (Write), `/restore/start` and `/restore/runs/:id/abort` (Admin), reads (ReadOnly).
fn guided_restore_role(method: &Method, path: &str) -> Option<ApiRole> {
    let rest = path
        .strip_prefix("/api/v1/veyron")
        .or_else(|| path.strip_prefix("/api/v1"))?;
    if rest != "/restore/preview" && rest != "/restore/start" && !rest.starts_with("/restore/runs")
    {
        return None;
    }
    Some(if *method == Method::GET {
        ApiRole::ReadOnly
    } else if rest == "/restore/preview" {
        ApiRole::Write
    } else {
        ApiRole::Admin
    })
}

/// `/content-library/*` and `/git-template-sources/*`: reads are ReadOnly, `POST /content-library/verify`
/// is Write, every other change is Admin. `/custom-templates` writes and a blueprint apply's rollback are Admin too.
/// (Cluster blueprints and profiles follow the default: Write.)
fn content_library_role(method: &Method, path: &str) -> Option<ApiRole> {
    let rest = path
        .strip_prefix("/api/v1/veyron")
        .or_else(|| path.strip_prefix("/api/v1"))?;
    let ours = rest == "/content-library"
        || rest.starts_with("/content-library/")
        || rest == "/git-template-sources"
        || rest.starts_with("/git-template-sources/")
        || rest == "/custom-templates"
        || rest.starts_with("/custom-templates/")
        || (rest.starts_with("/cluster-blueprints/")
            && rest.contains("/apply/")
            && rest.ends_with("/rollback"));
    if !ours {
        return None;
    }
    Some(if *method == Method::GET {
        ApiRole::ReadOnly
    } else if rest == "/content-library/verify" {
        ApiRole::Write
    } else {
        ApiRole::Admin
    })
}

/// Batch migration start and abort are Admin; the dry run (`.../plan`) is Write.
fn is_batch_migration_admin(method: &Method, path: &str) -> bool {
    let rest = path
        .strip_prefix("/api/v1/veyron")
        .or_else(|| path.strip_prefix("/api/v1"))
        .unwrap_or(path);
    *method != Method::GET
        && (rest == "/migrations/batch"
            || (rest.starts_with("/migrations/batch/") && !rest.ends_with("/plan")))
}

/// Everything that changes the remediation engine (`/remediation/kill`, `/enable`, `/config`,
/// `/rules/...`); reads and the dry run (`POST /remediation/dryrun`) are not Admin.
fn is_remediation_admin(method: &Method, path: &str) -> bool {
    let rest = path
        .strip_prefix("/api/v1/veyron")
        .or_else(|| path.strip_prefix("/api/v1"))
        .unwrap_or(path);
    *method != Method::GET && rest.starts_with("/remediation/") && rest != "/remediation/dryrun"
}

/// `POST /fencing/nodes/:node/fence` and `.../unfence`; the dry run (`.../plan`) and reads are not.
fn is_node_fencing_admin(method: &Method, path: &str) -> bool {
    let rest = path
        .strip_prefix("/api/v1/veyron")
        .or_else(|| path.strip_prefix("/api/v1"))
        .unwrap_or(path);
    *method != Method::GET
        && rest.starts_with("/fencing/nodes/")
        && (rest.ends_with("/fence") || rest.ends_with("/unfence"))
}

/// Sessions, the SCIM token, the SCIM directory and the SCIM API (`/scim/v2`).
fn is_identity_admin_path(path: &str) -> bool {
    let canonical = path
        .strip_prefix("/api/v1/veyron/")
        .map(|r| format!("/api/v1/{r}"));
    let p = canonical.as_deref().unwrap_or(path);
    [
        "/api/v1/auth/sessions",
        "/api/v1/auth/scim-token",
        "/api/v1/auth/directory",
    ]
    .iter()
    .any(|x| p == *x || p.starts_with(&format!("{x}/")))
        || crate::api::scim_token::is_scim_path(path)
}

/// Any change to `/maintenance-windows`, and `POST /change-requests/:id/approve|reject|execute`.
fn is_governance_admin(method: &Method, path: &str) -> bool {
    let rest = path
        .strip_prefix("/api/v1/veyron")
        .or_else(|| path.strip_prefix("/api/v1"))
        .unwrap_or(path);
    if *method == Method::GET {
        return false;
    }
    if rest == "/maintenance-windows" || rest.starts_with("/maintenance-windows/") {
        return true;
    }
    rest.strip_prefix("/change-requests/").is_some_and(|r| {
        matches!(
            r.split('/').collect::<Vec<_>>().as_slice(),
            [_, "approve" | "reject" | "execute"]
        )
    })
}

/// `/groups` under `/api/v1` or its `/api/v1/veyron` alias.
fn is_groups_path(path: &str) -> bool {
    ["/api/v1/groups", "/api/v1/veyron/groups"]
        .iter()
        .any(|p| path == *p || path.starts_with(&format!("{p}/")))
}

/// Mutating network-access routes: a VM's policy (and its timed-change grant), a node's default
/// policy, and the fleet apply. `…/egress/suggest`, `…/egress/explain` and `…/egress-check` only
/// read, so they are not matched.
fn is_egress_policy_write(path: &str) -> bool {
    if path == "/api/v1/egress/apply" {
        return true;
    }
    if path.starts_with("/api/v1/nodes/") && path.ends_with("/egress-defaults") {
        return true;
    }
    // The Kairon network policy and the old internet toggle change the same thing as `/egress`.
    path.starts_with("/api/v1/vms/")
        && (path.ends_with("/egress")
            || path.ends_with("/egress/grant")
            || path.ends_with("/network-policy")
            || path.ends_with("/network/internet"))
}

pub fn is_ws_console_path(path: &str) -> bool {
    path.ends_with("/vnc") || path.ends_with("/serial") || path.ends_with("/tunnel")
}

/// Whether the legacy `?token=<key>` query credential is accepted. Browsers
/// cannot set headers on a WebSocket upgrade, so it is allowed only on the
/// WebSocket routes (consoles and the metrics stream) and only for an actual
/// upgrade request; every other route must use a header.
pub fn query_token_allowed(path: &str, is_ws_upgrade: bool) -> bool {
    is_ws_upgrade && (is_ws_console_path(path) || path == "/api/v1/ws/metrics")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_console_log_needs_write() {
        for p in [
            "/api/v1/vms/default/web/logs",
            "/api/v1/veyron/vms/default/web/logs",
        ] {
            assert_eq!(min_role_for_route(&Method::GET, p), ApiRole::Write, "{p}");
        }
    }

    #[test]
    fn app_logs_and_update_need_write() {
        let role = |m: Method, p: &str| min_role_for_route(&m, p);
        for p in [
            "/api/v1/apps/shop/db/logs",
            "/api/v1/veyron/apps/shop/db/logs",
        ] {
            assert_eq!(role(Method::GET, p), ApiRole::Write, "{p}");
        }
        assert_eq!(
            role(Method::POST, "/api/v1/apps/shop/db/update"),
            ApiRole::Write
        );
        // Drift names fields only, never values, so a read-only key may see it.
        assert_eq!(
            role(Method::GET, "/api/v1/apps/shop/db/drift"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            role(Method::GET, "/api/v1/veyron/apps/shop/db/drift"),
            ApiRole::ReadOnly
        );
        assert_eq!(role(Method::GET, "/api/v1/apps"), ApiRole::ReadOnly);
        assert_eq!(role(Method::GET, "/api/v1/apps/catalog"), ApiRole::ReadOnly);
    }

    #[test]
    fn discovery_routes_are_all_admin() {
        for (m, p) in [
            (Method::GET, "/api/v1/discovery/sources"),
            (Method::POST, "/api/v1/discovery/scan"),
            (Method::POST, "/api/v1/veyron/discovery/plan"),
            (Method::POST, "/api/v1/discovery/migrate"),
            (Method::GET, "/api/v1/discovery/jobs"),
            (Method::GET, "/api/v1/discovery/migrate/mig-1"),
            (Method::POST, "/api/v1/discovery/migrate/mig-1/abort"),
            (Method::POST, "/api/v1/discovery/migrate/mig-1/resume"),
            (Method::DELETE, "/api/v1/discovery/sources/x"),
        ] {
            assert_eq!(min_role_for_route(&m, p), ApiRole::Admin, "{m} {p}");
        }
    }
    #[test]
    fn groups_are_admin_even_to_read_and_automation_changes_are_admin() {
        let role = |m: Method, p: &str| min_role_for_route(&m, p);
        for (m, p) in [
            (Method::GET, "/api/v1/groups"),
            (Method::GET, "/api/v1/veyron/groups/ops"),
            (Method::POST, "/api/v1/groups/ops/members"),
            (Method::DELETE, "/api/v1/groups/ops/members/alice"),
            (Method::POST, "/api/v1/automation/rules"),
            (Method::DELETE, "/api/v1/veyron/automation/workflows/w"),
            (Method::POST, "/api/v1/automation/rules/r/run"),
            (Method::POST, "/api/v1/auth/users/alice/role"),
        ] {
            assert_eq!(role(m.clone(), p), ApiRole::Admin, "{m} {p}");
        }
        for p in [
            "/api/v1/automation/rules",
            "/api/v1/automation",
            "/api/v1/roles",
        ] {
            assert_eq!(role(Method::GET, p), ApiRole::ReadOnly, "{p}");
        }
        assert_eq!(role(Method::GET, "/api/v1/groupsx"), ApiRole::ReadOnly);
    }

    #[test]
    fn the_timeline_is_readable_by_a_viewer_and_has_nothing_to_write() {
        for p in [
            "/api/v1/timeline/frames",
            "/api/v1/timeline/at",
            "/api/v1/timeline/diff",
            "/api/v1/veyron/timeline/machines/prod/web-1",
        ] {
            assert_eq!(
                min_role_for_route(&Method::GET, p),
                ApiRole::ReadOnly,
                "{p}"
            );
        }
    }

    #[test]
    fn backup_schedules_are_admin_to_change_and_readable_by_all() {
        let role = |m: Method, p: &str| min_role_for_route(&m, p);
        assert_eq!(
            role(Method::POST, "/api/v1/backup-schedules"),
            ApiRole::Admin
        );
        assert_eq!(
            role(Method::DELETE, "/api/v1/veyron/backup-schedules/ns/x"),
            ApiRole::Admin
        );
        assert_eq!(
            role(Method::POST, "/api/v1/backup-schedules/credentials"),
            ApiRole::Admin
        );
        assert_eq!(
            role(Method::GET, "/api/v1/backup-schedules"),
            ApiRole::ReadOnly
        );
    }
    #[test]
    fn lease_edits_need_write_and_health_and_leases_are_readable() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let role = |m: Method, p: &str| min_role_for_route(&m, &format!("{prefix}{p}"));
            assert_eq!(role(Method::PUT, "/machines/dev/a/lease"), ApiRole::Write);
            assert_eq!(
                role(Method::DELETE, "/machines/dev/a/lease"),
                ApiRole::Write
            );
            assert_eq!(
                role(Method::POST, "/machines/dev/a/lease/extend"),
                ApiRole::Write
            );
            assert_eq!(role(Method::GET, "/machines/leases"), ApiRole::ReadOnly);
            assert_eq!(role(Method::GET, "/machines/schedules"), ApiRole::ReadOnly);
            assert_eq!(role(Method::GET, "/machines/health"), ApiRole::ReadOnly);
        }
    }

    #[test]
    fn the_status_page_is_admin_even_to_read_and_the_sla_report_is_a_read() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let role = |m: Method, p: &str| min_role_for_route(&m, &format!("{prefix}{p}"));
            for (m, p) in [
                (Method::GET, "/status-page"),
                (Method::PUT, "/status-page"),
                (Method::POST, "/status-page/preview"),
                (Method::POST, "/status-page/publish"),
                (Method::POST, "/status-page/unpublish"),
                (Method::PUT, "/status-page/components/web/override"),
                (Method::DELETE, "/status-page/components/web/override"),
                (Method::PUT, "/sla/targets"),
            ] {
                assert_eq!(role(m.clone(), p), ApiRole::Admin, "{m} {p}");
            }
            assert_eq!(role(Method::GET, "/sla/report"), ApiRole::ReadOnly);
            assert_eq!(role(Method::GET, "/sla/targets"), ApiRole::ReadOnly);
        }
        // The public route needs no key at all, so it has no role to meet; what it must not do is
        // become a write: the only methods the auth bypass lets through are GET and HEAD.
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/public/status.json"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn dr_plans_are_write_to_edit_and_admin_to_test_or_delete() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let role = |m: Method, p: &str| min_role_for_route(&m, &format!("{prefix}{p}"));
            assert_eq!(role(Method::POST, "/dr/plans"), ApiRole::Write);
            assert_eq!(role(Method::PUT, "/dr/plans/web"), ApiRole::Write);
            assert_eq!(role(Method::DELETE, "/dr/plans/web"), ApiRole::Admin);
            assert_eq!(role(Method::POST, "/dr/plans/web/test"), ApiRole::Admin);
            assert_eq!(role(Method::POST, "/dr/failover"), ApiRole::Admin);
            for p in [
                "/dr/plans",
                "/dr/plans/web/readiness",
                "/dr/plans/web/runbook",
                "/dr/plans/web/runs",
            ] {
                assert_eq!(role(Method::GET, p), ApiRole::ReadOnly, "{p}");
            }
        }
    }

    #[test]
    fn patch_center_reads_are_open_plans_are_write_and_apply_is_admin() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let role = |m: Method, p: &str| min_role_for_route(&m, &format!("{prefix}{p}"));
            assert_eq!(role(Method::GET, "/patch-center/status"), ApiRole::ReadOnly);
            assert_eq!(role(Method::GET, "/upgrade-check"), ApiRole::ReadOnly);
            assert_eq!(role(Method::POST, "/patch-center/plan"), ApiRole::Write);
            // The what-if planner only simulates: ReadOnly, though it is a POST.
            assert_eq!(role(Method::POST, "/capacity/what-if"), ApiRole::ReadOnly);
            assert_eq!(role(Method::POST, "/capacity/what-iff"), ApiRole::Write);
            assert_eq!(
                role(Method::POST, "/patch-center/machines/prod/web/plan"),
                ApiRole::Write
            );
            assert_eq!(
                role(Method::POST, "/patch-center/machines/prod/web/check"),
                ApiRole::Write
            );
            assert_eq!(role(Method::POST, "/patch-center/apply"), ApiRole::Admin);
        }
    }

    #[test]
    fn windows_and_change_decisions_are_admin_and_filing_is_write() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let role = |m: Method, p: &str| min_role_for_route(&m, &format!("{prefix}{p}"));
            for (m, p) in [
                (Method::POST, "/maintenance-windows"),
                (Method::PUT, "/maintenance-windows/policy"),
                (Method::PUT, "/maintenance-windows/sat"),
                (Method::DELETE, "/maintenance-windows/sat"),
                (Method::POST, "/change-requests/cr-1/approve"),
                (Method::POST, "/change-requests/cr-1/reject"),
                (Method::POST, "/change-requests/cr-1/execute"),
            ] {
                assert_eq!(role(m, p), ApiRole::Admin, "{p}");
            }
            assert_eq!(role(Method::POST, "/change-requests"), ApiRole::Write);
            assert_eq!(
                role(Method::POST, "/change-requests/cr-1/cancel"),
                ApiRole::Write
            );
            for p in [
                "/maintenance-windows",
                "/maintenance-windows/check",
                "/maintenance-windows/policy",
                "/change-requests",
                "/change-requests/actions",
                "/change-requests/cr-1",
            ] {
                assert_eq!(role(Method::GET, p), ApiRole::ReadOnly, "{p}");
            }
        }
    }

    #[test]
    fn compliance_waivers_are_admin_and_runs_are_write() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let role = |m: Method, p: &str| min_role_for_route(&m, &format!("{prefix}{p}"));
            assert_eq!(role(Method::POST, "/compliance/waivers"), ApiRole::Admin);
            assert_eq!(
                role(Method::DELETE, "/compliance/waivers/wv-1"),
                ApiRole::Admin
            );
            assert_eq!(role(Method::POST, "/compliance/runs"), ApiRole::Write);
            for p in [
                "/compliance/frameworks",
                "/compliance/frameworks/pci-dss",
                "/compliance/runs",
                "/compliance/runs/cr-pci-dss-1",
                "/compliance/waivers",
            ] {
                assert_eq!(role(Method::GET, p), ApiRole::ReadOnly, "{p}");
            }
        }
    }

    #[test]
    fn content_library_changes_are_admin_and_verify_is_write() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let role = |m: Method, p: &str| min_role_for_route(&m, &format!("{prefix}{p}"));
            assert_eq!(
                role(Method::POST, "/content-library/import"),
                ApiRole::Admin
            );
            assert_eq!(role(Method::POST, "/content-library/keys"), ApiRole::Admin);
            assert_eq!(
                role(Method::POST, "/content-library/export"),
                ApiRole::Admin
            );
            assert_eq!(
                role(Method::POST, "/cluster-blueprints/x/validate"),
                ApiRole::Write
            );
            assert_eq!(
                role(Method::DELETE, "/content-library/keys/k1"),
                ApiRole::Admin
            );
            assert_eq!(
                role(Method::DELETE, "/content-library/drafts/d1"),
                ApiRole::Admin
            );
            assert_eq!(
                role(Method::POST, "/content-library/drafts/d1/promote"),
                ApiRole::Admin
            );
            assert_eq!(role(Method::POST, "/git-template-sources"), ApiRole::Admin);
            assert_eq!(
                role(Method::POST, "/git-template-sources/s/sync"),
                ApiRole::Admin
            );
            assert_eq!(
                role(Method::DELETE, "/git-template-sources/s"),
                ApiRole::Admin
            );
            assert_eq!(
                role(Method::POST, "/content-library/verify"),
                ApiRole::Write
            );
            // Cluster blueprints and profiles: Write to change and to apply, ReadOnly to read.
            assert_eq!(role(Method::POST, "/cluster-blueprints"), ApiRole::Write);
            assert_eq!(
                role(Method::POST, "/cluster-blueprints/x/apply"),
                ApiRole::Write
            );
            assert_eq!(role(Method::PUT, "/cluster-profiles/x"), ApiRole::Write);
            assert_eq!(role(Method::POST, "/custom-templates"), ApiRole::Admin);
            assert_eq!(
                role(Method::DELETE, "/custom-templates/web"),
                ApiRole::Admin
            );
            assert_eq!(
                role(Method::POST, "/cluster-blueprints/x/apply/apl-1/rollback"),
                ApiRole::Admin
            );
            for p in [
                "/custom-templates",
                "/custom-templates/web",
                "/cluster-blueprints/x/applies",
                "/content-library",
                "/content-library/keys",
                "/content-library/drafts",
                "/content-library/drafts/d1",
                "/git-template-sources",
                "/cluster-blueprints",
                "/cluster-blueprints/x",
                "/cluster-profiles",
            ] {
                assert_eq!(role(Method::GET, p), ApiRole::ReadOnly, "{p}");
            }
        }
    }

    #[test]
    fn machine_group_delete_is_admin_and_the_rest_follows_the_method() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let role = |m: Method, p: &str| min_role_for_route(&m, &format!("{prefix}{p}"));
            assert_eq!(
                role(Method::POST, "/machine-groups/web/actions/delete"),
                ApiRole::Admin
            );
            for s in ["start", "stop", "restart", "snapshot"] {
                assert_eq!(
                    role(Method::POST, &format!("/machine-groups/web/actions/{s}")),
                    ApiRole::Write
                );
            }
            assert_eq!(role(Method::POST, "/machine-groups"), ApiRole::Write);
            assert_eq!(role(Method::DELETE, "/machine-groups/web"), ApiRole::Write);
            assert_eq!(role(Method::GET, "/machine-groups"), ApiRole::ReadOnly);
            assert_eq!(role(Method::GET, "/machines/compare"), ApiRole::ReadOnly);
        }
    }

    #[test]
    fn notification_channels_are_admin_only_even_to_read() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            for (m, p) in [
                (Method::GET, "/notification-channels"),
                (Method::POST, "/notification-channels"),
                (Method::PUT, "/notification-channels/ops"),
                (Method::DELETE, "/notification-channels/ops"),
                (Method::POST, "/notification-channels/ops/test"),
            ] {
                assert_eq!(
                    min_role_for_route(&m, &format!("{prefix}{p}")),
                    ApiRole::Admin,
                    "{m} {prefix}{p}"
                );
            }
        }
        // Alerts and stored rules stay readable by everyone; a webhook test is a Write action.
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/alert-rules"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/webhooks/x/test"),
            ApiRole::Write
        );
    }
    #[test]
    fn state_backup_is_admin_even_to_read() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            for (m, p) in [
                (Method::GET, "/state-backup"),
                (Method::POST, "/state-backup"),
                (Method::POST, "/state-backup/preview"),
                (Method::POST, "/state-backup/restore"),
            ] {
                assert_eq!(
                    min_role_for_route(&m, &format!("{prefix}{p}")),
                    ApiRole::Admin,
                    "{m} {p}"
                );
            }
        }
    }

    #[test]
    fn identity_administration_and_scim_are_admin_even_to_read() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            for (m, p) in [
                (Method::GET, "/auth/sessions"),
                (Method::DELETE, "/auth/sessions/abc"),
                (Method::POST, "/auth/sessions/revoke-user"),
                (Method::POST, "/auth/sessions/revoke-all"),
                (Method::GET, "/auth/scim-token"),
                (Method::POST, "/auth/scim-token"),
                (Method::DELETE, "/auth/scim-token"),
                (Method::GET, "/auth/directory"),
            ] {
                assert_eq!(
                    min_role_for_route(&m, &format!("{prefix}{p}")),
                    ApiRole::Admin,
                    "{m} {p}"
                );
            }
        }
        for (m, p) in [
            (Method::GET, "/scim/v2/Users"),
            (Method::GET, "/scim/v2/ServiceProviderConfig"),
            (Method::PATCH, "/scim/v2/Users/x"),
            (Method::DELETE, "/scim/v2/Groups/x"),
        ] {
            assert_eq!(min_role_for_route(&m, p), ApiRole::Admin, "{m} {p}");
        }
        // The look-alikes are not caught: only the exact prefixes are identity routes.
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/auth/sessionsx"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            min_role_for_route(&Method::GET, "/scim/v2x"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn sso_sign_in_routes_need_no_credential() {
        use crate::api::dashboard_paths::is_auth_exempt_path_with as exempt;
        for p in [
            "/api/v1/auth/sso/config",
            "/api/v1/auth/sso/login",
            "/api/v1/auth/sso/callback",
        ] {
            assert!(exempt(p, false), "{p}");
        }
        for p in [
            "/api/v1/auth/sso/other",
            "/api/v1/veyron/auth/sso/login",
            "/api/v1/auth/sessions",
            "/scim/v2/Users",
        ] {
            assert!(!exempt(p, false), "{p}");
        }
    }

    #[test]
    fn batch_migration_run_and_abort_are_admin_the_plan_is_write() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let p = |s: &str| format!("{prefix}{s}");
            assert_eq!(
                min_role_for_route(&Method::POST, &p("/migrations/batch")),
                ApiRole::Admin
            );
            assert_eq!(
                min_role_for_route(&Method::POST, &p("/migrations/batch/mb-1/abort")),
                ApiRole::Admin
            );
            assert_eq!(
                min_role_for_route(&Method::POST, &p("/migrations/batch/plan")),
                ApiRole::Write
            );
            assert_eq!(
                min_role_for_route(&Method::GET, &p("/migrations/batch")),
                ApiRole::ReadOnly
            );
            assert_eq!(
                min_role_for_route(&Method::GET, &p("/migrations/batch/mb-1")),
                ApiRole::ReadOnly
            );
        }
    }
    #[test]
    fn remediation_changes_are_admin_the_dry_run_is_write_and_reads_are_readonly() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let p = |s: &str| format!("{prefix}{s}");
            for (m, path) in [
                (Method::POST, "/remediation/kill"),
                (Method::POST, "/remediation/enable"),
                (Method::PUT, "/remediation/config"),
                (Method::PUT, "/remediation/rules/restart-sick"),
                (Method::DELETE, "/remediation/rules/restart-sick"),
            ] {
                assert_eq!(min_role_for_route(&m, &p(path)), ApiRole::Admin, "{path}");
            }
            assert_eq!(
                min_role_for_route(&Method::POST, &p("/remediation/dryrun")),
                ApiRole::Write
            );
            for path in [
                "/remediation/status",
                "/remediation/rules",
                "/remediation/rules/x",
                "/remediation/decisions",
            ] {
                assert_eq!(
                    min_role_for_route(&Method::GET, &p(path)),
                    ApiRole::ReadOnly,
                    "{path}"
                );
            }
        }
    }
    #[test]
    fn node_fence_and_unfence_are_admin_the_plan_is_write() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let p = |s: &str| format!("{prefix}{s}");
            for admin in ["/fencing/nodes/n1/fence", "/fencing/nodes/n1/unfence"] {
                assert_eq!(
                    min_role_for_route(&Method::POST, &p(admin)),
                    ApiRole::Admin,
                    "{admin}"
                );
            }
            assert_eq!(
                min_role_for_route(&Method::POST, &p("/fencing/nodes/n1/plan")),
                ApiRole::Write
            );
            assert_eq!(
                min_role_for_route(&Method::GET, &p("/fencing/nodes")),
                ApiRole::ReadOnly
            );
            assert_eq!(
                min_role_for_route(&Method::GET, &p("/fencing/nodes/n1")),
                ApiRole::ReadOnly
            );
        }
    }
    #[test]
    fn create_preflight_is_write_like_create() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            assert_eq!(
                min_role_for_route(&Method::POST, &format!("{prefix}/vms/preflight")),
                ApiRole::Write
            );
        }
    }
    #[test]
    fn guided_restore_preview_is_write_start_and_abort_are_admin() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let p = |s: &str| format!("{prefix}{s}");
            assert_eq!(
                min_role_for_route(&Method::POST, &p("/restore/preview")),
                ApiRole::Write
            );
            assert_eq!(
                min_role_for_route(&Method::POST, &p("/restore/start")),
                ApiRole::Admin
            );
            assert_eq!(
                min_role_for_route(&Method::POST, &p("/restore/runs/rr-1/abort")),
                ApiRole::Admin
            );
            assert_eq!(
                min_role_for_route(&Method::GET, &p("/restore/runs")),
                ApiRole::ReadOnly
            );
            assert_eq!(
                min_role_for_route(&Method::GET, &p("/restore/runs/rr-1")),
                ApiRole::ReadOnly
            );
        }
        // The in-place backup restore stays Admin.
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/backups/b1/restore"),
            ApiRole::Admin
        );
    }
    #[test]
    fn quota_and_limit_range_writes_are_admin_only() {
        for p in [
            "/api/v1/quotas/ns",
            "/api/v1/veyron/quotas/ns/q",
            "/api/v1/limit-ranges/ns/x",
        ] {
            for m in [Method::POST, Method::PUT, Method::DELETE] {
                assert_eq!(min_role_for_route(&m, p), ApiRole::Admin, "{m} {p}");
            }
        }
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/quotas"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/limit-ranges"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn manifest_export_needs_write() {
        for p in [
            "/api/v1/vms/a/b/manifest",
            "/api/v1/vms/a/b/yaml",
            "/api/v1/veyron/vms/a/b/manifest",
            "/api/v1/gitops/export",
        ] {
            assert_eq!(min_role_for_route(&Method::GET, p), ApiRole::Write, "{p}");
        }
    }
    #[test]
    fn balancer_changes_are_admin_but_reading_is_not() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            for p in ["/balancer/settings", "/balancer/suggestions/abc/apply"] {
                assert_eq!(
                    min_role_for_route(&Method::POST, &format!("{prefix}{p}")),
                    ApiRole::Admin,
                    "{prefix}{p}"
                );
            }
            for p in ["/balancer/status", "/balancer/suggestions"] {
                assert_eq!(
                    min_role_for_route(&Method::GET, &format!("{prefix}{p}")),
                    ApiRole::ReadOnly,
                    "{prefix}{p}"
                );
            }
        }
    }

    #[test]
    fn maintenance_and_rebalance_apply_are_admin_but_reading_them_is_not() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            for p in [
                "/nodes/n1/maintenance",
                "/nodes/n1/maintenance/exit",
                "/kairon/advice/migrations/apply",
            ] {
                assert_eq!(
                    min_role_for_route(&Method::POST, &format!("{prefix}{p}")),
                    ApiRole::Admin,
                    "{prefix}{p}"
                );
            }
        }
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/nodes/n1/maintenance"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn enterprise_assessments_are_readonly_but_power_is_write() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            assert_eq!(
                min_role_for_route(
                    &Method::POST,
                    &format!("{prefix}/enterprise/assess/recovery")
                ),
                ApiRole::ReadOnly
            );
            assert_eq!(
                min_role_for_route(&Method::POST, &format!("{prefix}/enterprise/operations")),
                ApiRole::Write
            );
        }
    }

    #[test]
    fn changing_a_veyron_policy_is_admin_but_reading_is_not() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            let p = format!("{prefix}/crds/policies");
            assert_eq!(min_role_for_route(&Method::POST, &p), ApiRole::Admin);
            assert_eq!(
                min_role_for_route(&Method::DELETE, &format!("{p}/ns/max-cpu")),
                ApiRole::Admin
            );
            assert_eq!(min_role_for_route(&Method::GET, &p), ApiRole::ReadOnly);
            assert_eq!(
                min_role_for_route(&Method::POST, &format!("{prefix}/crds/blueprints")),
                ApiRole::Write
            );
        }
    }

    #[test]
    fn approving_a_veyron_action_is_admin_but_drafting_one_is_write() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            assert_eq!(
                min_role_for_route(
                    &Method::POST,
                    &format!("{prefix}/crds/actions/ns/act-1/approve")
                ),
                ApiRole::Admin
            );
            assert_eq!(
                min_role_for_route(&Method::POST, &format!("{prefix}/crds/actions")),
                ApiRole::Write
            );
        }
    }

    #[test]
    fn network_access_changes_are_admin_but_reads_and_suggestions_are_not() {
        let r = |m: Method, p: &str| min_role_for_route(&m, p);
        assert_eq!(r(Method::PUT, "/api/v1/vms/ns/vm/egress"), ApiRole::Admin);
        assert_eq!(
            r(Method::DELETE, "/api/v1/vms/ns/vm/egress"),
            ApiRole::Admin
        );
        assert_eq!(
            r(Method::DELETE, "/api/v1/vms/ns/vm/egress/grant"),
            ApiRole::Admin
        );
        assert_eq!(r(Method::POST, "/api/v1/egress/apply"), ApiRole::Admin);
        assert_eq!(
            r(Method::PUT, "/api/v1/nodes/n1/egress-defaults"),
            ApiRole::Admin
        );
        assert_eq!(
            r(Method::PUT, "/api/v1/veyron/vms/ns/vm/egress"),
            ApiRole::Admin
        );
        assert_eq!(
            r(Method::GET, "/api/v1/vms/ns/vm/egress"),
            ApiRole::ReadOnly
        );
        assert_eq!(r(Method::GET, "/api/v1/egress/presets"), ApiRole::ReadOnly);
        assert_eq!(r(Method::GET, "/api/v1/egress/overview"), ApiRole::ReadOnly);
        assert_eq!(
            r(Method::GET, "/api/v1/nodes/n1/egress-defaults"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            r(Method::POST, "/api/v1/vms/ns/vm/egress/suggest"),
            ApiRole::Write
        );
        assert_eq!(
            r(Method::POST, "/api/v1/vms/ns/vm/egress/explain"),
            ApiRole::Write
        );
        // The pre-existing node egress check keeps its role.
        assert_eq!(
            r(Method::POST, "/api/v1/vms/ns/vm/egress-check"),
            ApiRole::Write
        );
    }

    #[test]
    fn screen_access_is_admin_even_for_get() {
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/vms/ns/vm/screenshot"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/vms/ns/vm/input"),
            ApiRole::Admin
        );
    }

    #[test]
    fn health_fixes_need_admin_but_the_checks_are_read_only() {
        for prefix in ["/api/v1", "/api/v1/veyron"] {
            assert_eq!(
                min_role_for_route(&Method::POST, &format!("{prefix}/health/fix/link-console")),
                ApiRole::Admin
            );
            assert_eq!(
                min_role_for_route(&Method::GET, &format!("{prefix}/health/checks")),
                ApiRole::ReadOnly
            );
        }
    }

    #[test]
    fn fleet_writes_need_admin_but_reads_do_not() {
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/kairon/fleet/ha-profiles"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::DELETE, "/api/v1/kairon/fleet/ha-profiles/ns/x"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/kairon/ha-profiles"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn branch_start_and_delete_need_admin() {
        let p = "/api/v1/nodes/n1/branches/abc";
        assert_eq!(min_role_for_route(&Method::DELETE, p), ApiRole::Admin);
        assert_eq!(
            min_role_for_route(&Method::POST, &format!("{p}/start")),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/nodes/n1/branches"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn agent_session_approvals_and_promote_need_admin() {
        let p = "/api/v1/agent-sessions/ns/s1/ops";
        assert_eq!(
            min_role_for_route(&Method::POST, &format!("{p}/approvals/x/approve")),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, &format!("{p}/promote")),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, &format!("{p}/exec")),
            ApiRole::Write
        );
        assert_eq!(
            min_role_for_route(&Method::GET, &format!("{p}/trajectory")),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn tunnel_and_artifacts_are_not_readonly() {
        let get = |p: &str| min_role_for_route(&Method::GET, p);
        assert_eq!(get("/api/v1/vms/ns/vm/tunnel"), ApiRole::Write);
        assert_eq!(
            get("/api/v1/vms/ns/vm/diagnostics/tok/bundle"),
            ApiRole::Write
        );
        assert_eq!(
            get("/api/v1/vms/ns/vm/diagnostics/tok/memory-dump"),
            ApiRole::Admin
        );
        assert_eq!(
            get("/api/v1/veyron/vms/ns/vm/network/capture/t"),
            ApiRole::Write
        );
        assert_eq!(get("/api/v1/vms/ns/vm/network/flows"), ApiRole::ReadOnly);
    }

    #[test]
    fn interactive_consoles_are_not_readonly() {
        for p in [
            "/api/v1/vms/ns/vm/vnc",
            "/api/v1/vms/ns/vm/serial",
            "/api/v1/veyron/vms/ns/vm/vnc",
        ] {
            assert_eq!(min_role_for_route(&Method::GET, p), ApiRole::Write, "{p}");
        }
        // The read-only serial-console hint stays readable.
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/vms/ns/vm/console/serial"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn readonly_can_get_vms() {
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/vms"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn readonly_can_chat_with_copilot_including_alias() {
        for p in [
            "/api/v1/experience/copilot/chat",
            "/api/v1/experience/copilot/ask",
            "/api/v1/veyron/experience/copilot/chat",
        ] {
            assert_eq!(
                min_role_for_route(&Method::POST, p),
                ApiRole::ReadOnly,
                "{p}"
            );
        }
        // Other copilot POSTs (blueprint save, gitops export) stay Write.
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/experience/copilot/blueprint/save"),
            ApiRole::Write
        );
    }

    #[test]
    fn plan_execute_and_cancel_require_write_and_get_is_readonly() {
        let base = "/api/v1/experience/copilot/plans/p-1a2b";
        assert_eq!(
            min_role_for_route(&Method::POST, &format!("{base}/execute")),
            ApiRole::Write
        );
        assert_eq!(min_role_for_route(&Method::DELETE, base), ApiRole::Write);
        assert_eq!(min_role_for_route(&Method::GET, base), ApiRole::ReadOnly);
        // Four-eyes: approving needs Write (the creator/role rules are enforced per plan);
        // listing plans is a read.
        assert_eq!(
            min_role_for_route(&Method::POST, &format!("{base}/approve")),
            ApiRole::Write
        );
        assert_eq!(
            min_role_for_route(&Method::POST, &format!("{base}/undo")),
            ApiRole::Write
        );
        assert_eq!(
            min_role_for_route(
                &Method::GET,
                "/api/v1/experience/copilot/plans?status=pending"
            ),
            ApiRole::ReadOnly
        );
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/experience/copilot/plans"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn write_can_create_vm() {
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/vms"),
            ApiRole::Write
        );
    }

    #[test]
    fn admin_required_for_cluster_activate() {
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/clusters/prod/activate"),
            ApiRole::Admin
        );
    }

    #[test]
    fn write_required_for_snapshot_create() {
        // The documented `POST /snapshots` create route: Write, not open to readonly.
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/snapshots"),
            ApiRole::Write
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/snapshots/default/my-vm/create"),
            ApiRole::Write
        );
    }

    #[test]
    fn admin_required_for_snapshot_restore() {
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/snapshots/default/my-snap/restore"),
            ApiRole::Admin
        );
    }

    #[test]
    fn kairon_image_catalog_roles() {
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/machine-images"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::DELETE, "/api/v1/veyron/machine-images/win"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::DELETE, "/api/v1/image-store/win.iso"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::PUT, "/api/v1/image-store/win.iso"),
            ApiRole::Write
        );
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/machine-images"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/vms/default/web/capture"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/image-captures"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            min_role_for_route(
                &Method::POST,
                "/api/v1/vms/default/web/cdroms/install/eject"
            ),
            ApiRole::Write
        );
    }

    #[test]
    fn admin_required_for_node_cordon() {
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/nodes/node01/cordon"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/nodes/node01/uncordon"),
            ApiRole::Admin
        );
    }

    #[test]
    fn write_required_for_hotplug_and_bulk() {
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/vms/default/web/hotplug"),
            ApiRole::Write
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/vms/bulk"),
            ApiRole::Write
        );
    }

    #[test]
    fn admin_required_for_tenant_create() {
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/tenants"),
            ApiRole::Admin
        );
    }

    #[test]
    fn admin_required_for_user_management_including_get() {
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/auth/users"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/auth/users"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::DELETE, "/api/v1/auth/users/alice"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/veyron/auth/users"),
            ApiRole::Admin
        );
    }

    #[test]
    fn admin_required_for_api_key_management_including_get() {
        for (m, path) in [
            (Method::GET, "/api/v1/auth/api-keys"),
            (Method::POST, "/api/v1/auth/api-keys"),
            (Method::DELETE, "/api/v1/auth/api-keys/0123456789abcdef"),
            (Method::GET, "/api/v1/veyron/auth/api-keys"),
            (Method::POST, "/api/v1/veyron/auth/api-keys"),
        ] {
            assert_eq!(min_role_for_route(&m, path), ApiRole::Admin, "{m} {path}");
        }
    }

    #[test]
    fn break_glass_is_admin_only_to_issue_and_to_list() {
        for (m, path) in [
            (Method::POST, "/api/v1/auth/break-glass"),
            (Method::GET, "/api/v1/auth/break-glass"),
            (Method::POST, "/api/v1/veyron/auth/break-glass"),
        ] {
            assert_eq!(min_role_for_route(&m, path), ApiRole::Admin, "{m} {path}");
        }
    }

    #[test]
    fn the_access_review_is_admin_only_even_to_read_and_in_csv() {
        for path in [
            "/api/v1/auth/access-review",
            "/api/v1/auth/access-review?format=csv",
            "/api/v1/veyron/auth/access-review",
        ] {
            assert_eq!(
                min_role_for_route(&Method::GET, path),
                ApiRole::Admin,
                "{path}"
            );
        }
    }

    #[test]
    fn mfa_admin_routes_are_admin_and_self_service_is_not() {
        for (m, path) in [
            (Method::GET, "/api/v1/auth/mfa/admin/policy"),
            (Method::PUT, "/api/v1/auth/mfa/admin/policy"),
            (Method::GET, "/api/v1/auth/mfa/admin/users"),
            (Method::POST, "/api/v1/auth/mfa/admin/users/alice/reset"),
            (Method::PUT, "/api/v1/veyron/auth/mfa/admin/policy"),
        ] {
            assert_eq!(min_role_for_route(&m, path), ApiRole::Admin, "{m} {path}");
        }
        // Enrolling or removing your own second factor needs a console session, not a role.
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/auth/mfa/status"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/auth/mfa/totp/begin"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn admin_gates_apply_through_veyron_alias() {
        // The /api/v1/veyron/* alias must not bypass admin-only gates.
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/veyron/tenants"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/veyron/dr/failover"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/veyron/gitops/sync"),
            ApiRole::Admin
        );
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/veyron/clusters/prod/activate"),
            ApiRole::Admin
        );
        // Non-admin alias routes still resolve to their normal role.
        assert_eq!(
            min_role_for_route(&Method::POST, "/api/v1/veyron/vms"),
            ApiRole::Write
        );
    }

    #[test]
    fn write_blocked_from_admin_route() {
        let ctx = AuthContext {
            role: ApiRole::Write,
            subject: "ci".into(),
        };
        assert!(!ctx.allows(&ApiRole::Admin));
        assert!(ctx.allows(&ApiRole::Write));
    }

    #[test]
    fn ws_console_paths_detected() {
        assert!(is_ws_console_path("/api/v1/vms/ns/vm/vnc"));
        assert!(is_ws_console_path("/api/v1/vms/ns/vm/serial"));
        assert!(!is_ws_console_path("/api/v1/vms/ns/vm/start"));
    }

    #[test]
    fn legacy_query_token_only_on_websocket_upgrades() {
        assert!(query_token_allowed("/api/v1/vms/ns/vm/vnc", true));
        assert!(query_token_allowed("/api/v1/ws/metrics", true));
        assert!(!query_token_allowed("/api/v1/vms/ns/vm/vnc", false));
        assert!(!query_token_allowed("/api/v1/vms", true));
        assert!(!query_token_allowed("/api/v1/vms/ns/vm/delete", false));
    }
}
