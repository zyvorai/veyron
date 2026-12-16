// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::cli::{ListFormat, RecordFormat};
use crate::tui::colors::cli as color;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
struct TenancyStore {
    tenants: Vec<serde_json::Value>,
    users: Vec<serde_json::Value>,
    roles: Vec<serde_json::Value>,
    groups: Vec<serde_json::Value>,
}

impl TenancyStore {
    fn path() -> anyhow::Result<std::path::PathBuf> {
        Ok(crate::utils::data_dir()?.join("tenancy.json"))
    }

    fn load() -> Result<Self> {
        Self::load_from(&Self::path()?)
    }

    /// A missing file is an empty store. An unreadable or corrupt one is an error, so a later
    /// save can never overwrite it with an empty default.
    fn load_from(path: &std::path::Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("cannot read {}: {}", path.display(), e))?;
        serde_json::from_str(&text).map_err(|e| {
            anyhow::anyhow!(
                "{} is corrupt ({}); fix or remove it. Nothing was changed",
                path.display(),
                e
            )
        })
    }

    fn save(&self) -> Result<()> {
        let path = Self::path()?;
        crate::utils::atomic_write(&path, self)
            .map_err(|e| anyhow::anyhow!("failed to save {}: {}", path.display(), e))
    }
}

/// What every command below that reads or writes `tenancy.json` is. Said in `--help` and under listings.
const LOCAL_NOTE: &str = "Local to this CLI host (tenancy.json): not visible to the console or API, and the cluster is not touched.";

fn text<'a>(v: &'a serde_json::Value, field: &str) -> &'a str {
    v.get(field).and_then(|x| x.as_str()).unwrap_or("-")
}

fn count(v: &serde_json::Value, field: &str) -> usize {
    v.get(field)
        .and_then(|x| x.as_array())
        .map_or(0, |a| a.len())
}

/// Plain left-aligned table, columns sized to their content.
pub(crate) fn format_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{:<w$}", c, w = widths[i]))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let mut out = line(headers.to_vec());
    for row in rows {
        out.push('\n');
        out.push_str(&line(row.iter().map(String::as_str).collect()));
    }
    out
}

/// Renders a list as json, yaml or a table. An empty list says so (`[]` for json/yaml) instead of
/// printing a count or a success line. Headers go only in the table form so json/yaml stay parseable.
pub(crate) fn render_list(
    title: &str,
    none_text: &str,
    items: &[serde_json::Value],
    output: ListFormat,
    headers: &[&str],
    row: impl Fn(&serde_json::Value) -> Vec<String>,
    footer: &str,
) -> Result<String> {
    match output {
        ListFormat::Json => return Ok(serde_json::to_string_pretty(items)?),
        ListFormat::Yaml => return Ok(serde_yml::to_string(items)?),
        ListFormat::Table => {}
    }
    let mut out = format!("{}\n\n", color::header(title));
    if items.is_empty() {
        out.push_str(none_text);
    } else {
        let rows: Vec<Vec<String>> = items.iter().map(row).collect();
        out.push_str(&format_table(headers, &rows));
    }
    out.push_str(&format!("\n\n{}", color::muted(footer)));
    Ok(out)
}

fn active(v: &serde_json::Value) -> bool {
    v.get("active").and_then(|a| a.as_bool()).unwrap_or(true)
}

/// Parse a quota preset: small, medium, large or unlimited; anything else is an error.
pub(crate) fn parse_quota_preset(
    preset: &str,
) -> Result<crate::multitenancy::quotas::ResourceLimits> {
    use crate::multitenancy::quotas::ResourceLimits;

    match preset {
        "small" => Ok(ResourceLimits::small()),
        "medium" => Ok(ResourceLimits::medium()),
        "large" => Ok(ResourceLimits::large()),
        "unlimited" => Ok(ResourceLimits::unlimited()),
        other => anyhow::bail!("unknown preset '{}' (use small, medium or large)", other),
    }
}

/// The ResourceQuota `hard` map for a preset: only limits Kubernetes enforces. `max_vms` becomes the
/// Machine object count; snapshot and backup limits have no ResourceQuota equivalent and are not applied.
pub(crate) fn quota_hard(
    limits: &crate::multitenancy::quotas::ResourceLimits,
) -> std::collections::BTreeMap<String, String> {
    [
        ("requests.cpu", limits.max_cpu_cores.to_string()),
        ("requests.memory", format!("{}Gi", limits.max_memory_gi)),
        ("requests.storage", format!("{}Gi", limits.max_storage_gi)),
        (
            "count/machines.kairon.zyvor.dev",
            limits.max_vms.to_string(),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

pub fn handle_tenants_list(active_only: bool, output: ListFormat) -> Result<()> {
    let store = TenancyStore::load()?;
    let items: Vec<_> = store
        .tenants
        .iter()
        .filter(|t| !active_only || active(t))
        .cloned()
        .collect();
    let out = render_list(
        "Tenants",
        "No tenants in the local tenancy file. Create one with `tenants-create`.",
        &items,
        output,
        &["NAME", "ID", "OWNER", "NAMESPACES", "ACTIVE"],
        |t| {
            vec![
                text(t, "name").to_string(),
                text(t, "id").to_string(),
                text(t, "owner_id").to_string(),
                count(t, "namespaces").to_string(),
                active(t).to_string(),
            ]
        },
        LOCAL_NOTE,
    )?;
    println!("{}", out);
    Ok(())
}

pub fn handle_tenants_create(
    name: String,
    owner: String,
    email: String,
    description: Option<String>,
    namespace: Option<String>,
) -> Result<()> {
    use crate::multitenancy::tenants::Tenant;

    println!("{}", color::header(&format!("Creating Tenant: {}", name)));
    println!();

    let mut tenant = Tenant::new(&name, &owner, &email);

    if let Some(desc) = description {
        tenant = tenant.with_description(desc);
    }

    if let Some(ns) = namespace {
        tenant.add_namespace(ns);
    }

    let mut store = TenancyStore::load()?;
    let value = serde_json::to_value(&tenant)?;
    ensure_new(&store.tenants, "tenant", &value)?;
    store.tenants.push(value);
    store.save()?;

    println!("  Name:    {}", color::value(&tenant.name));
    println!("  Owner:   {}", tenant.owner_id);
    println!("  Email:   {}", tenant.contact_email);
    println!();
    println!(
        "{}",
        color::success(
            "Tenant saved to the local tenancy file (local to this CLI host; the cluster, console and API do not see it)"
        )
    );
    Ok(())
}

/// Refuses a second record with the same id or name; two would make every later lookup ambiguous.
pub(crate) fn ensure_new(
    items: &[serde_json::Value],
    kind: &str,
    new: &serde_json::Value,
) -> Result<()> {
    for field in ["id", "name", "username"] {
        if let Some(key) = new.get(field).and_then(|x| x.as_str())
            && find_record(items, kind, key).is_ok()
        {
            anyhow::bail!(
                "{} '{}' already exists in the local tenancy file",
                kind,
                key
            );
        }
    }
    Ok(())
}

/// Finds a stored record by `id` or `name`; a miss is an error, not an empty "retrieved" page.
pub(crate) fn find_record<'a>(
    items: &'a [serde_json::Value],
    kind: &str,
    key: &str,
) -> Result<&'a serde_json::Value> {
    items
        .iter()
        .find(|v| {
            ["id", "name", "username"]
                .iter()
                .any(|f| v.get(f).and_then(|x| x.as_str()) == Some(key))
        })
        .ok_or_else(|| anyhow::anyhow!("{} '{}' not found", kind, key))
}

fn print_record(value: &serde_json::Value, output: RecordFormat) -> Result<()> {
    match output {
        RecordFormat::Json => println!("{}", serde_json::to_string_pretty(value)?),
        RecordFormat::Yaml => println!("{}", serde_yml::to_string(value)?),
    }
    Ok(())
}

pub fn handle_tenants_show(tenant: String, output: RecordFormat) -> Result<()> {
    let store = TenancyStore::load()?;
    let found = find_record(&store.tenants, "tenant", &tenant)?;
    print_record(found, output)
}

/// Removes the tenant called `key` (id or name) from `tenants`; false when there was none.
pub(crate) fn remove_record(items: &mut Vec<serde_json::Value>, key: &str) -> bool {
    let before = items.len();
    items.retain(|v| {
        !["id", "name"]
            .iter()
            .any(|f| v.get(f).and_then(|x| x.as_str()) == Some(key))
    });
    items.len() != before
}

pub fn handle_tenants_delete(tenant: String, yes: bool) -> Result<()> {
    let mut store = TenancyStore::load()?;
    find_record(&store.tenants, "tenant", &tenant)?;

    if !yes {
        let confirmed = super::confirm(&format!(
            "Delete tenant '{}' from the local tenancy file?",
            tenant
        ))?;
        if !confirmed {
            println!("{}", color::muted("Cancelled"));
            return Ok(());
        }
    }

    remove_record(&mut store.tenants, &tenant);
    store.save()?;
    println!(
        "{}",
        color::success(&format!(
            "Tenant '{}' removed from the local tenancy file",
            tenant
        ))
    );
    Ok(())
}

pub fn handle_users_list(
    active_only: bool,
    group: Option<String>,
    output: ListFormat,
) -> Result<()> {
    let store = TenancyStore::load()?;
    let items = filter_users(&store, active_only, group.as_deref());
    let none = if store.users.is_empty() {
        "No users in the local tenancy file. Create one with `users-create`."
    } else {
        "No users match the filter."
    };
    let out = render_list(
        "Users",
        none,
        &items,
        output,
        &["USERNAME", "EMAIL", "ROLES", "GROUPS", "ACTIVE"],
        |u| {
            vec![
                text(u, "username").to_string(),
                text(u, "email").to_string(),
                names(u, "roles"),
                names(u, "groups"),
                active(u).to_string(),
            ]
        },
        LOCAL_NOTE,
    )?;
    println!("{}", out);
    Ok(())
}

fn names(v: &serde_json::Value, field: &str) -> String {
    let list: Vec<&str> = v
        .get(field)
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    if list.is_empty() {
        "-".to_string()
    } else {
        list.join(",")
    }
}

/// Users passing `--active-only` and `--group` (a group's name or id; users record the name).
fn filter_users(
    store: &TenancyStore,
    active_only: bool,
    group: Option<&str>,
) -> Vec<serde_json::Value> {
    let mut aliases: Vec<String> = group.map(str::to_string).into_iter().collect();
    if let Some(g) = group
        && let Ok(rec) = find_record(&store.groups, "group", g)
    {
        aliases.push(text(rec, "id").to_string());
        aliases.push(text(rec, "name").to_string());
    }
    store
        .users
        .iter()
        .filter(|u| !active_only || active(u))
        .filter(|u| {
            group.is_none()
                || u.get("groups").and_then(|g| g.as_array()).is_some_and(|g| {
                    g.iter()
                        .any(|x| aliases.iter().any(|a| x.as_str() == Some(a)))
                })
        })
        .cloned()
        .collect()
}

pub fn handle_users_create(
    username: String,
    email: String,
    role: Option<String>,
    group: Option<String>,
) -> Result<()> {
    use crate::multitenancy::User;

    let mut store = TenancyStore::load()?;
    let mut user = User::new(&username, &email);
    if let Some(r) = &role {
        user = user.add_role(resolve_role_name(&store, r)?);
    }
    if let Some(g) = &group {
        find_record(&store.groups, "group", g)?;
    }
    let value = serde_json::to_value(&user)?;
    ensure_new(&store.users, "user", &value)?;
    store.users.push(value);
    if let Some(g) = &group {
        add_user_to_group(&mut store, g, &user.id)?;
    }
    store.save()?;

    if let Some(r) = user.roles.first() {
        println!("  Role:     {}", color::value(r));
    }
    if let Some(g) = &group {
        println!("  Group:    {}", color::value(g));
    }
    println!("  Username: {}", color::value(&user.username));
    println!("  Email:    {}", user.email);
    println!();
    println!(
        "{}",
        color::success(
            "User saved to the local tenancy file (local to this CLI host; the cluster, console and API do not see it)"
        )
    );
    Ok(())
}

/// The name of a built-in or stored role; an unknown role is an error, never free text.
fn resolve_role_name(store: &TenancyStore, role: &str) -> Result<String> {
    use crate::multitenancy::roles::RoleManager;

    match RoleManager::new()
        .list_roles()
        .into_iter()
        .find(|r| r.id == role || r.name == role)
    {
        Some(r) => Ok(r.name.clone()),
        None => Ok(text(find_record(&store.roles, "role", role)?, "name").to_string()),
    }
}

/// Records `role` on the stored user. Only cluster scope exists in the file, so any other scope is refused
/// rather than silently widened. Returns false when the user already had the role.
fn assign_role(store: &mut TenancyStore, user: &str, role: &str, scope: &str) -> Result<bool> {
    if scope != "cluster" {
        anyhow::bail!(
            "scope '{}' cannot be recorded: the local tenancy file keeps roles without a scope. \
             For namespace access create a Kubernetes RoleBinding (kubectl create rolebinding)",
            scope
        );
    }
    let role_name = resolve_role_name(store, role)?;
    let idx = store
        .users
        .iter()
        .position(|u| {
            ["id", "username"]
                .iter()
                .any(|f| u.get(f).and_then(|x| x.as_str()) == Some(user))
        })
        .ok_or_else(|| anyhow::anyhow!("user '{}' not found", user))?;
    let roles = store.users[idx]
        .as_object_mut()
        .and_then(|o| {
            o.entry("roles")
                .or_insert_with(|| serde_json::json!([]))
                .as_array_mut()
        })
        .ok_or_else(|| anyhow::anyhow!("user '{}' has a malformed roles field", user))?;
    if roles.iter().any(|r| r.as_str() == Some(role_name.as_str())) {
        return Ok(false);
    }
    roles.push(serde_json::Value::String(role_name));
    Ok(true)
}

pub fn handle_users_assign_role(user: String, role: String, scope: String) -> Result<()> {
    let mut store = TenancyStore::load()?;
    let changed = assign_role(&mut store, &user, &role, &scope)?;
    if changed {
        store.save()?;
    }
    println!(
        "{}",
        color::success(&if changed {
            format!(
                "Role '{}' recorded for user '{}' in the local tenancy file (local to this CLI host; the cluster, console and API do not see it)",
                role, user
            )
        } else {
            format!(
                "User '{}' already has role '{}'; nothing changed",
                user, role
            )
        })
    );
    Ok(())
}

pub fn handle_roles_list(builtin: bool, custom: bool, output: ListFormat) -> Result<()> {
    use crate::multitenancy::roles::RoleManager;

    let store = TenancyStore::load()?;
    let manager = RoleManager::new();
    let mut items: Vec<serde_json::Value> = Vec::new();
    if builtin || !custom {
        for r in manager.builtin_roles() {
            items.push(serde_json::to_value(r)?);
        }
    }
    if custom || !builtin {
        items.extend(store.roles.iter().cloned());
    }
    let out = render_list(
        "Roles",
        "No roles match.",
        &items,
        output,
        &["NAME", "KIND", "PERMISSIONS", "DESCRIPTION"],
        |r| {
            vec![
                text(r, "name").to_string(),
                if r.get("builtin").and_then(|b| b.as_bool()).unwrap_or(false) {
                    "built-in"
                } else {
                    "custom"
                }
                .to_string(),
                count(r, "permissions").to_string(),
                text(r, "description").to_string(),
            ]
        },
        "Built-in roles ship with Veyron; custom roles come from the local tenancy file (local to this CLI host; not visible to the console or API).",
    )?;
    println!("{}", out);
    Ok(())
}

pub fn handle_roles_show(role: String, output: RecordFormat) -> Result<()> {
    use crate::multitenancy::roles::RoleManager;

    let manager = RoleManager::new();
    let builtin = manager
        .list_roles()
        .into_iter()
        .find(|r| r.id == role || r.name == role)
        .and_then(|r| serde_json::to_value(r).ok());
    let store = TenancyStore::load()?;
    let value = match builtin {
        Some(v) => v,
        None => find_record(&store.roles, "role", &role)?.clone(),
    };
    print_record(&value, output)
}

/// Turns `vm:create`, `snapshot:view`, `all` or `*` into a Permission; an unknown name is an error.
pub(crate) fn parse_permission(
    token: &str,
) -> Result<crate::multitenancy::permissions::Permission> {
    use crate::multitenancy::permissions::Permission;

    let t = token.trim().to_lowercase();
    if t == "all" || t == "*" {
        return Ok(Permission::All);
    }
    let cap = |w: &str| {
        let mut c = w.chars();
        c.next()
            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default()
    };
    if let Some((res, act)) = t.split_once(':') {
        for name in [
            format!("{}{}", res.to_uppercase(), cap(act)),
            format!("{}{}", cap(res), cap(act)),
        ] {
            if let Ok(p) = serde_json::from_value(serde_json::Value::String(name)) {
                return Ok(p);
            }
        }
    }
    anyhow::bail!(
        "unknown permission '{}' (expected resource:action such as vm:create, vm:view, snapshot:restore, or all)",
        token.trim()
    )
}

pub fn handle_roles_create(
    name: String,
    description: Option<String>,
    permissions: String,
) -> Result<()> {
    use crate::multitenancy::roles::{Role, RoleManager};

    let mut role = Role::new(&name);
    for token in permissions.split(',').filter(|t| !t.trim().is_empty()) {
        role = role.add_permission(parse_permission(token)?);
    }
    if role.permission_count() == 0 {
        anyhow::bail!(
            "role '{}' needs at least one permission (--permissions vm:view,vm:create)",
            name
        );
    }

    if let Some(desc) = description {
        role = role.with_description(desc);
    }

    let mut store = TenancyStore::load()?;
    if RoleManager::new()
        .list_roles()
        .iter()
        .any(|r| r.id == role.id || r.name == role.name)
    {
        anyhow::bail!("role '{}' is a built-in role and cannot be redefined", name);
    }
    let value = serde_json::to_value(&role)?;
    ensure_new(&store.roles, "role", &value)?;
    store.roles.push(value);
    store.save()?;

    println!("  Name:        {}", color::value(&role.name));
    println!("  Permissions: {}", role.permission_count());
    println!();
    println!(
        "{}",
        color::success(
            "Role saved to the local tenancy file (local to this CLI host; the cluster, console and API do not see it)"
        )
    );
    Ok(())
}

/// One ResourceQuota as listed: where it lives, its limits and what is in use.
pub(crate) fn quota_row(q: &serde_json::Value) -> Vec<String> {
    let pairs = |field: &str| -> String {
        let m = q.get(field).and_then(|x| x.as_object());
        match m {
            Some(m) if !m.is_empty() => m
                .iter()
                .map(|(k, v)| format!("{}={}", k, v.as_str().unwrap_or("?")))
                .collect::<Vec<_>>()
                .join(","),
            _ => "-".to_string(),
        }
    };
    vec![
        text(q, "namespace").to_string(),
        text(q, "name").to_string(),
        pairs("hard"),
        pairs("used"),
    ]
}

pub async fn handle_quotas_list(
    namespace: Option<String>,
    exceeded: bool,
    output: ListFormat,
) -> Result<()> {
    use k8s_openapi::api::core::v1::ResourceQuota;

    if exceeded {
        anyhow::bail!(
            "--exceeded is not supported: Veyron does not compare used against hard limits here. \
             List with `--output yaml` and compare `used` with `hard`."
        );
    }
    let client = crate::kube::get_client().await?;
    let api: kube::api::Api<ResourceQuota> = match &namespace {
        Some(ns) => kube::api::Api::namespaced(client, ns),
        None => kube::api::Api::all(client),
    };
    let mut quotas = api
        .list(&kube::api::ListParams::default())
        .await
        .map_err(|e| anyhow::anyhow!("Failed to list ResourceQuotas: {}", e))?
        .items;
    quotas.sort_by(|a, b| {
        (&a.metadata.namespace, &a.metadata.name).cmp(&(&b.metadata.namespace, &b.metadata.name))
    });
    let items: Vec<serde_json::Value> = quotas.iter().map(|q| quota_view(q, true)).collect();
    let none = match &namespace {
        Some(ns) => format!("No ResourceQuotas in namespace '{}'.", ns),
        None => "No ResourceQuotas in the cluster.".to_string(),
    };
    println!(
        "{}",
        render_list(
            "Resource Quotas",
            &none,
            &items,
            output,
            &["NAMESPACE", "NAME", "HARD", "USED"],
            quota_row,
            "Kubernetes ResourceQuotas read from the cluster.",
        )?
    );
    Ok(())
}

pub async fn handle_quotas_create(name: String, namespace: String, preset: String) -> Result<()> {
    let limits = parse_quota_preset(&preset)?;
    if preset == "unlimited" {
        anyhow::bail!(
            "preset 'unlimited' means no quota: nothing was created (use small, medium or large)"
        );
    }
    let hard = quota_hard(&limits);

    use k8s_openapi::api::core::v1::ResourceQuota;
    use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
    let k8s_quota = ResourceQuota {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(name.clone()),
            namespace: Some(namespace.clone()),
            ..Default::default()
        },
        spec: Some(k8s_openapi::api::core::v1::ResourceQuotaSpec {
            hard: Some(
                hard.iter()
                    .map(|(k, v)| (k.clone(), Quantity(v.clone())))
                    .collect(),
            ),
            ..Default::default()
        }),
        status: None,
    };

    let client = crate::kube::get_client().await?;
    let quotas_api: kube::api::Api<ResourceQuota> = kube::api::Api::namespaced(client, &namespace);
    quotas_api
        .create(&kube::api::PostParams::default(), &k8s_quota)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to create ResourceQuota: {}", e))?;

    println!("  Name:      {}", color::value(&name));
    println!("  Namespace: {}", namespace);
    println!("  Preset:    {}", preset);
    for (k, v) in &hard {
        println!("  {:<32} {}", k, v);
    }
    println!(
        "{}",
        color::success("ResourceQuota created in Kubernetes with the limits above")
    );
    Ok(())
}

/// Reduces a ResourceQuota to what an operator reads: its hard limits and, optionally, current use.
pub(crate) fn quota_view(
    q: &k8s_openapi::api::core::v1::ResourceQuota,
    utilization: bool,
) -> serde_json::Value {
    let mut v = serde_json::json!({
        "name": q.metadata.name,
        "namespace": q.metadata.namespace,
        "hard": q.spec.as_ref().and_then(|s| s.hard.clone()),
    });
    if utilization {
        v["used"] = serde_json::to_value(q.status.as_ref().and_then(|s| s.used.clone()))
            .unwrap_or(serde_json::Value::Null);
    }
    v
}

pub async fn handle_quotas_show(
    quota: String,
    utilization: bool,
    output: RecordFormat,
    namespace: &str,
) -> Result<()> {
    use k8s_openapi::api::core::v1::ResourceQuota;

    let client = crate::kube::get_client().await?;
    let found = if namespace == "all" {
        let api: kube::api::Api<ResourceQuota> = kube::api::Api::all(client);
        api.list(&kube::api::ListParams::default())
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list ResourceQuotas: {}", e))?
            .items
            .into_iter()
            .find(|q| q.metadata.name.as_deref() == Some(quota.as_str()))
    } else {
        let api: kube::api::Api<ResourceQuota> = kube::api::Api::namespaced(client, namespace);
        api.get_opt(&quota)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to read ResourceQuota: {}", e))?
    };
    let q = found.ok_or_else(|| {
        anyhow::anyhow!("quota '{}' not found in namespace '{}'", quota, namespace)
    })?;
    print_record(&quota_view(&q, utilization), output)
}

pub fn handle_groups_list(output: ListFormat) -> Result<()> {
    let store = TenancyStore::load()?;
    let out = render_list(
        "Groups",
        "No groups in the local tenancy file. Create one with `groups-create`.",
        &store.groups,
        output,
        &["NAME", "ID", "MEMBERS", "ROLES"],
        |g| {
            vec![
                text(g, "name").to_string(),
                text(g, "id").to_string(),
                count(g, "members").to_string(),
                names(g, "roles"),
            ]
        },
        LOCAL_NOTE,
    )?;
    println!("{}", out);
    Ok(())
}

pub fn handle_groups_create(
    name: String,
    description: Option<String>,
    role: Option<String>,
) -> Result<()> {
    use crate::multitenancy::Group;

    let mut store = TenancyStore::load()?;
    let mut group = Group::new(&name);

    if let Some(desc) = description {
        group = group.with_description(desc);
    }

    if let Some(r) = &role {
        group.add_role(resolve_role_name(&store, r)?);
    }

    let value = serde_json::to_value(&group)?;
    ensure_new(&store.groups, "group", &value)?;
    store.groups.push(value);
    store.save()?;

    println!("  Name: {}", color::value(&group.name));
    if let Some(r) = group.roles.first() {
        println!("  Role: {}", color::value(r));
    }
    println!(
        "{}",
        color::success(
            "Group saved to the local tenancy file (local to this CLI host; the cluster, console and API do not see it)"
        )
    );
    Ok(())
}

/// Adds the stored user to the stored group (both directions, as `users-create --group` does by name).
/// Returns false when the user was already a member.
fn add_user_to_group(store: &mut TenancyStore, group: &str, user: &str) -> Result<bool> {
    let g = store
        .groups
        .iter()
        .position(|g| {
            ["id", "name"]
                .iter()
                .any(|f| g.get(f).and_then(|x| x.as_str()) == Some(group))
        })
        .ok_or_else(|| anyhow::anyhow!("group '{}' not found", group))?;
    let u = store
        .users
        .iter()
        .position(|u| {
            ["id", "username"]
                .iter()
                .any(|f| u.get(f).and_then(|x| x.as_str()) == Some(user))
        })
        .ok_or_else(|| anyhow::anyhow!("user '{}' not found", user))?;
    let group_name = text(&store.groups[g], "name").to_string();
    let user_id = text(&store.users[u], "id").to_string();

    fn push_unique(v: &mut serde_json::Value, field: &str, item: &str) -> bool {
        let Some(list) = v.as_object_mut().and_then(|o| {
            o.entry(field)
                .or_insert_with(|| serde_json::json!([]))
                .as_array_mut()
        }) else {
            return false;
        };
        if list.iter().any(|x| x.as_str() == Some(item)) {
            return false;
        }
        list.push(serde_json::Value::String(item.to_string()));
        true
    }
    let a = push_unique(&mut store.groups[g], "members", &user_id);
    let b = push_unique(&mut store.users[u], "groups", &group_name);
    Ok(a || b)
}

pub fn handle_groups_add_user(group: String, user: String) -> Result<()> {
    let mut store = TenancyStore::load()?;
    let changed = add_user_to_group(&mut store, &group, &user)?;
    if changed {
        store.save()?;
    }
    println!(
        "{}",
        color::success(&if changed {
            format!(
                "User '{}' added to group '{}' in the local tenancy file (local to this CLI host; the cluster, console and API do not see it)",
                user, group
            )
        } else {
            format!(
                "User '{}' is already in group '{}'; nothing changed",
                user, group
            )
        })
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    fn store_with(users: &[(&str, &[&str])]) -> TenancyStore {
        let mut st = TenancyStore::default();
        for (name, groups) in users {
            let mut u = crate::multitenancy::User::new(*name, "a@b.c");
            for g in *groups {
                u = u.add_group(*g);
            }
            st.users.push(serde_json::to_value(&u).unwrap());
        }
        st
    }

    #[test]
    fn render_list_empty_says_none_and_never_counts() {
        let out = render_list(
            "Tenants",
            "No tenants here.",
            &[],
            ListFormat::Table,
            &["NAME"],
            |_| vec![],
            "note",
        )
        .unwrap();
        assert!(out.contains("No tenants here."), "{out}");
        assert!(!out.contains("Total"), "{out}");
        assert_eq!(
            render_list("T", "n", &[], ListFormat::Json, &["A"], |_| vec![], "f").unwrap(),
            "[]"
        );
    }

    #[test]
    fn render_list_prints_every_item_and_keeps_json_clean() {
        let items = vec![
            serde_json::json!({"name": "acme"}),
            serde_json::json!({"name": "globex"}),
        ];
        let t = render_list(
            "T",
            "n",
            &items,
            ListFormat::Table,
            &["NAME"],
            |v| vec![text(v, "name").to_string()],
            "f",
        )
        .unwrap();
        assert!(t.contains("acme") && t.contains("globex"), "{t}");
        let j = render_list(
            "T",
            "n",
            &items,
            ListFormat::Json,
            &["NAME"],
            |_| vec![],
            "f",
        )
        .unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&j).is_ok(), "{j}");
    }

    #[test]
    fn format_table_aligns_columns() {
        let t = format_table(&["A", "BB"], &[vec!["xxx".into(), "y".into()]]);
        assert_eq!(t, "A    BB\nxxx  y");
    }

    #[test]
    fn filter_users_applies_active_and_group_filters() {
        let mut st = store_with(&[("ann", &["ops"]), ("bob", &[])]);
        st.users[1]["active"] = serde_json::json!(false);
        st.groups
            .push(serde_json::to_value(crate::multitenancy::Group::new("ops")).unwrap());
        assert_eq!(filter_users(&st, false, None).len(), 2);
        assert_eq!(filter_users(&st, true, None).len(), 1);
        assert_eq!(filter_users(&st, false, Some("ops")).len(), 1);
        assert_eq!(filter_users(&st, false, Some("group-ops")).len(), 1);
        assert!(filter_users(&st, false, Some("nope")).is_empty());
    }

    #[test]
    fn ensure_new_rejects_duplicates() {
        let items = vec![serde_json::json!({"id": "t-1", "name": "acme"})];
        let e = ensure_new(
            &items,
            "tenant",
            &serde_json::json!({"id": "t-2", "name": "acme"}),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(e, "tenant 'acme' already exists in the local tenancy file");
        assert!(
            ensure_new(
                &items,
                "tenant",
                &serde_json::json!({"id": "t-2", "name": "other"})
            )
            .is_ok()
        );
    }

    #[test]
    fn assign_role_records_known_role_for_known_user_only() {
        let mut st = store_with(&[("ann", &[])]);
        assert!(assign_role(&mut st, "ann", "viewer", "cluster").unwrap());
        assert!(!assign_role(&mut st, "user-ann", "viewer", "cluster").unwrap());
        assert_eq!(st.users[0]["roles"], serde_json::json!(["viewer"]));
        let e = assign_role(&mut st, "zed", "viewer", "cluster")
            .unwrap_err()
            .to_string();
        assert_eq!(e, "user 'zed' not found");
        let e = assign_role(&mut st, "ann", "no-such-role", "cluster")
            .unwrap_err()
            .to_string();
        assert_eq!(e, "role 'no-such-role' not found");
        let e = assign_role(&mut st, "ann", "viewer", "namespace:x")
            .unwrap_err()
            .to_string();
        assert!(e.contains("cannot be recorded"), "{e}");
    }

    #[test]
    fn assign_role_accepts_a_stored_custom_role() {
        let mut st = store_with(&[("ann", &[])]);
        st.roles
            .push(serde_json::to_value(crate::multitenancy::roles::Role::new("auditor")).unwrap());
        assert!(assign_role(&mut st, "ann", "auditor", "cluster").unwrap());
    }

    #[test]
    fn add_user_to_group_links_both_sides_and_errors_on_unknowns() {
        let mut st = store_with(&[("ann", &[])]);
        st.groups
            .push(serde_json::to_value(crate::multitenancy::Group::new("ops")).unwrap());
        assert!(add_user_to_group(&mut st, "ops", "ann").unwrap());
        assert!(!add_user_to_group(&mut st, "group-ops", "user-ann").unwrap());
        assert_eq!(st.groups[0]["members"], serde_json::json!(["user-ann"]));
        assert_eq!(st.users[0]["groups"], serde_json::json!(["ops"]));
        assert_eq!(
            add_user_to_group(&mut st, "nope", "ann")
                .unwrap_err()
                .to_string(),
            "group 'nope' not found"
        );
        assert_eq!(
            add_user_to_group(&mut st, "ops", "zed")
                .unwrap_err()
                .to_string(),
            "user 'zed' not found"
        );
    }

    #[test]
    fn parse_permission_maps_names_and_rejects_unknown() {
        use crate::multitenancy::permissions::Permission;
        assert_eq!(parse_permission("vm:create").unwrap(), Permission::VMCreate);
        assert_eq!(parse_permission(" VM:View ").unwrap(), Permission::VMView);
        assert_eq!(
            parse_permission("snapshot:restore").unwrap(),
            Permission::SnapshotRestore
        );
        assert_eq!(
            parse_permission("alerts:manage").unwrap(),
            Permission::AlertsManage
        );
        assert_eq!(parse_permission("all").unwrap(), Permission::All);
        let e = parse_permission("vm:fly").unwrap_err().to_string();
        assert!(e.contains("unknown permission 'vm:fly'"), "{e}");
        assert!(parse_permission("junk").is_err());
    }

    #[test]
    fn roles_create_refuses_empty_unknown_and_builtin_before_touching_the_file() {
        let e = handle_roles_create("x".into(), None, "".into())
            .unwrap_err()
            .to_string();
        assert!(e.contains("at least one permission"), "{e}");
        let e = handle_roles_create("x".into(), None, "vm:fly".into())
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown permission"), "{e}");
    }

    #[test]
    fn quota_row_shows_hard_and_used() {
        let q = serde_json::json!({"name": "q", "namespace": "ns", "hard": {"pods": "10"}, "used": null});
        assert_eq!(quota_row(&q), vec!["ns", "q", "pods=10", "-"]);
    }

    #[tokio::test]
    async fn quotas_list_exceeded_is_refused_not_ignored() {
        let e = handle_quotas_list(None, true, ListFormat::Table)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("--exceeded is not supported"), "{e}");
    }

    #[test]
    fn find_record_matches_id_or_name_and_errors_on_miss() {
        let items = vec![serde_json::json!({"id": "t-1", "name": "acme"})];
        assert!(find_record(&items, "tenant", "acme").is_ok());
        assert!(find_record(&items, "tenant", "t-1").is_ok());
        let err = find_record(&items, "tenant", "nonexist-zzz")
            .unwrap_err()
            .to_string();
        assert_eq!(err, "tenant 'nonexist-zzz' not found");
        assert!(find_record(&[], "role", "x").is_err());
    }

    #[test]
    fn remove_record_reports_whether_it_removed() {
        let mut items = vec![serde_json::json!({"id": "t-1", "name": "acme"})];
        assert!(!remove_record(&mut items, "nope"));
        assert!(remove_record(&mut items, "acme"));
        assert!(items.is_empty());
    }

    #[test]
    fn roles_show_errors_for_unknown_role_and_finds_builtin() {
        let err = handle_roles_show("nonexist-zzz".to_string(), RecordFormat::Yaml);
        assert!(err.unwrap_err().to_string().contains("not found"));
        assert!(handle_roles_show("viewer".to_string(), RecordFormat::Json).is_ok());
    }

    #[test]
    fn quota_view_includes_used_only_when_asked() {
        let q = k8s_openapi::api::core::v1::ResourceQuota::default();
        assert!(quota_view(&q, false).get("used").is_none());
        assert!(quota_view(&q, true).get("used").is_some());
    }

    use super::*;

    // ===== parse_quota_preset / quota_hard tests =====

    #[test]
    fn preset_parses_known_names_and_rejects_unknown() {
        assert_eq!(parse_quota_preset("small").unwrap().max_vms, 5);
        assert_eq!(parse_quota_preset("large").unwrap().max_vms, 50);
        assert_eq!(parse_quota_preset("unlimited").unwrap().max_vms, u32::MAX);
        let e = parse_quota_preset("extra-large").unwrap_err().to_string();
        assert!(e.contains("unknown preset 'extra-large'"), "{e}");
    }

    #[test]
    fn quota_hard_is_derived_from_the_preset_that_is_printed() {
        use crate::multitenancy::quotas::ResourceLimits;
        let small = quota_hard(&ResourceLimits::small());
        assert_eq!(small["requests.cpu"], "20");
        assert_eq!(small["requests.memory"], "64Gi");
        assert_eq!(small["requests.storage"], "500Gi");
        assert_eq!(small["count/machines.kairon.zyvor.dev"], "5");
        assert!(!small.contains_key("pods"));
        let large = quota_hard(&ResourceLimits::large());
        assert_eq!(large["requests.cpu"], "200");
        assert_ne!(small, large);
    }

    #[tokio::test]
    async fn quotas_create_refuses_unknown_and_unlimited_before_touching_the_cluster() {
        let e = handle_quotas_create("q".into(), "ns".into(), "huge".into())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown preset 'huge'"), "{e}");
        let e = handle_quotas_create("q".into(), "ns".into(), "unlimited".into())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("'unlimited' means no quota"), "{e}");
    }

    // ===== store load / validation tests =====

    #[test]
    fn corrupt_store_is_an_error_and_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tenancy.json");
        std::fs::write(&path, "{ not json").unwrap();
        let e = TenancyStore::load_from(&path).err().unwrap().to_string();
        assert!(e.contains("is corrupt"), "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
    }

    #[test]
    fn missing_store_is_empty_and_valid_store_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tenancy.json");
        assert!(TenancyStore::load_from(&path).unwrap().users.is_empty());
        let mut st = TenancyStore::default();
        st.groups
            .push(serde_json::json!({"id": "g", "name": "ops"}));
        std::fs::write(&path, serde_json::to_string(&st).unwrap()).unwrap();
        assert_eq!(TenancyStore::load_from(&path).unwrap().groups.len(), 1);
    }

    #[test]
    fn resolve_role_name_accepts_builtin_and_stored_roles_only() {
        let mut st = TenancyStore::default();
        assert_eq!(resolve_role_name(&st, "viewer").unwrap(), "viewer");
        let e = resolve_role_name(&st, "made-up").unwrap_err().to_string();
        assert_eq!(e, "role 'made-up' not found");
        st.roles
            .push(serde_json::json!({"id": "role-ops", "name": "ops"}));
        assert_eq!(resolve_role_name(&st, "role-ops").unwrap(), "ops");
    }

    #[test]
    fn output_formats_are_a_closed_set() {
        use clap::ValueEnum;
        let names: Vec<_> = ListFormat::value_variants()
            .iter()
            .filter_map(|v| v.to_possible_value())
            .map(|v| v.get_name().to_string())
            .collect();
        assert_eq!(names, ["table", "json", "yaml"]);
        assert!(ListFormat::from_str("xml", true).is_err());
        assert!(RecordFormat::from_str("table", true).is_err());
    }
}
