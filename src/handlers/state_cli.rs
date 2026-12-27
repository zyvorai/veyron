// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `tenants-*`, `users-*`, `roles-*`, `groups-*`, `automation-*`, `workflow-*` and `quotas-delete`.
//!
//! These commands keep nothing on the CLI host. They read and write the same cluster objects the
//! API serves (tenant ConfigMaps, the `veyron-users` Secret, group, rule and workflow ConfigMaps),
//! so what the CLI creates shows up in the console and the other way round. Like `api-key-*` and
//! `webhook-*`, they reach the cluster through the kubeconfig, not over HTTP.

use super::multitenancy::{count, print_record, render_list, text};
use crate::api::handlers::state_api::{
    CreateRuleRequest, CreateWorkflowRequest, builtin_roles, new_rule_spec, new_workflow_spec,
    not_executed,
};
use crate::api::handlers::tenants::{CreateTenantRequest, TenantRecord};
use crate::api::state_records::{self as store, ENGINE, ENGINE_NOTE, Kind};
use crate::cli::{ListFormat, RecordFormat};
use crate::kube::KubeClient;
use crate::tui::colors::cli as color;
use anyhow::{Context, Result};
use serde_json::{Value, json};

/// Printed under every listing of stored rules and workflows, and after create.
const PLAN_ONLY: &str = "Plan-only: stored on the server and shown in the console, but this build has no executor. No trigger is evaluated and no step is run.";

pub(crate) fn actor() -> String {
    format!(
        "cli:{}",
        std::env::var("USER").unwrap_or_else(|_| "unknown".into())
    )
}

/// The cluster client for accounts and records (the home cluster, like the API).
pub(crate) async fn connect() -> Result<(KubeClient, kube::Client)> {
    let kc = KubeClient::new().await.context("connect to cluster")?;
    let home = kc.home_or_self().await.client();
    Ok((kc, home))
}

fn confirmed(yes: bool, prompt: &str) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if super::confirm(prompt)? {
        Ok(true)
    } else {
        println!("{}", color::muted("Cancelled"));
        Ok(false)
    }
}

fn values<T: serde::Serialize>(rows: &[T]) -> Vec<Value> {
    rows.iter()
        .map(|r| serde_json::to_value(r).unwrap_or_default())
        .collect()
}

fn words(v: &Value, field: &str) -> String {
    let list: Vec<&str> = v
        .get(field)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if list.is_empty() {
        "-".into()
    } else {
        list.join(",")
    }
}

// ---------- tenants ----------

pub async fn handle_tenants_list(active_only: bool, output: ListFormat) -> Result<()> {
    let (kc, _) = connect().await?;
    let rows: Vec<TenantRecord> =
        crate::api::handlers::tenants::list_tenants_core(kc.client()).await?;
    let rows: Vec<TenantRecord> = rows
        .into_iter()
        .filter(|t| !active_only || t.status == "active")
        .collect();
    println!(
        "{}",
        render_list(
            "Tenants",
            "No tenants. Create one with `tenants-create`.",
            &values(&rows),
            output,
            &["NAME", "OWNER", "EMAIL", "NAMESPACES", "STATUS"],
            |t| vec![
                text(t, "id").to_string(),
                text(t, "owner").to_string(),
                text(t, "owner_email").to_string(),
                words(t, "namespaces"),
                text(t, "status").to_string(),
            ],
            "Tenants stored in the cluster; the console shows the same list.",
        )?
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_tenants_create(
    name: String,
    owner: String,
    email: String,
    description: Option<String>,
    namespace: Option<String>,
    cpu: String,
    memory: String,
    max_vms: u32,
    no_namespace: bool,
) -> Result<()> {
    if let Some(ns) = namespace {
        anyhow::bail!(
            "--namespace '{ns}' is not supported: a tenant's namespace is always tenant-{name}. \
             Drop the flag (or use --no-namespace to store the tenant without one)"
        );
    }
    let (kc, _) = connect().await?;
    let req = CreateTenantRequest {
        id: name.clone(),
        display_name: name.clone(),
        owner_email: email,
        owner,
        description: description.unwrap_or_default(),
        billing_tags: Default::default(),
        cpu_quota: cpu,
        memory_quota: memory,
        max_vms,
        gpu_quota: 0,
        bootstrap_namespace: !no_namespace,
    };
    let t = crate::api::handlers::tenants::create_tenant_core(kc.client(), req).await?;
    println!("  Name:        {}", color::value(&t.id));
    println!("  Owner:       {}", t.owner);
    println!("  Email:       {}", t.owner_email);
    println!("  Namespaces:  {}", words(&json!(t), "namespaces"));
    println!(
        "  Quota:       {} CPU, {}, {} machines",
        t.cpu_quota, t.memory_quota, t.max_vms
    );
    println!();
    println!(
        "{}",
        color::success(&if t.namespaces.is_empty() {
            "Tenant stored in the cluster (no namespace was created, so no quota is enforced)"
                .to_string()
        } else {
            format!(
                "Tenant stored in the cluster; namespace {} and its ResourceQuota were created",
                t.namespaces.join(", ")
            )
        })
    );
    Ok(())
}

pub async fn handle_tenants_show(tenant: String, output: RecordFormat) -> Result<()> {
    let (kc, _) = connect().await?;
    let t = crate::api::handlers::tenants::get_tenant_core(kc.client(), &tenant).await?;
    print_record(&serde_json::to_value(&t)?, output)
}

pub async fn handle_tenants_delete(tenant: String, yes: bool) -> Result<()> {
    let (kc, _) = connect().await?;
    let t = crate::api::handlers::tenants::get_tenant_core(kc.client(), &tenant).await?;
    let ns = if t.namespaces.is_empty() {
        String::new()
    } else {
        format!(
            " Its namespace ({}) and ResourceQuota are NOT deleted.",
            t.namespaces.join(", ")
        )
    };
    if !confirmed(yes, &format!("Delete tenant '{tenant}'?{ns}"))? {
        return Ok(());
    }
    crate::api::handlers::tenants::delete_tenant_core(kc.client(), &tenant).await?;
    println!(
        "{}",
        color::success(&format!("Tenant '{tenant}' deleted.{ns}"))
    );
    Ok(())
}

// ---------- users (console accounts) ----------

pub async fn handle_users_list(
    active_only: bool,
    group: Option<String>,
    output: ListFormat,
    namespace: &str,
) -> Result<()> {
    let _ = active_only; // every account is active: there is no disabled state
    let (kc, home) = connect().await?;
    let users = kc.list_users(namespace).await?;
    let groups = store::list(&home, Kind::Group).await?;
    let filter: Option<Vec<String>> = match &group {
        Some(g) => Some(
            store::get(&home, Kind::Group, g)
                .await?
                .spec
                .get("members")
                .and_then(Value::as_array)
                .map(|m| {
                    m.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        ),
        None => None,
    };
    let items: Vec<Value> = users
        .into_iter()
        .filter(|u| {
            filter
                .as_ref()
                .is_none_or(|members| members.contains(&u.username))
        })
        .map(|u| {
            let in_groups: Vec<&str> = groups
                .iter()
                .filter(|g| {
                    g.spec["members"]
                        .as_array()
                        .is_some_and(|m| m.iter().any(|x| x.as_str() == Some(&u.username)))
                })
                .map(|g| g.name.as_str())
                .collect();
            json!({
                "username": u.username,
                "role": u.role,
                "display_name": u.display_name,
                "created_at": u.created_at,
                "groups": in_groups,
            })
        })
        .collect();
    let none = if group.is_some() {
        "No users in that group.".to_string()
    } else {
        format!(
            "No console accounts in namespace '{namespace}' (pass --namespace <namespace Veyron runs in>). Create one with `users-create`."
        )
    };
    println!(
        "{}",
        render_list(
            "Users",
            &none,
            &items,
            output,
            &["USERNAME", "ROLE", "NAME", "GROUPS"],
            |u| vec![
                text(u, "username").to_string(),
                text(u, "role").to_string(),
                text(u, "display_name").to_string(),
                words(u, "groups"),
            ],
            "Console accounts (the same ones the console's Users page manages). Passwords are never shown.",
        )?
    );
    Ok(())
}

pub async fn handle_users_create(
    username: String,
    email: Option<String>,
    role: Option<String>,
    group: Option<String>,
    namespace: &str,
) -> Result<()> {
    use crate::kube::user_store;
    let role = role.unwrap_or_else(|| "readonly".into()).to_lowercase();
    if !user_store::validate_username(&username) {
        anyhow::bail!("invalid username '{username}'");
    }
    if !user_store::validate_role(&role) {
        anyhow::bail!(
            "unknown role '{role}': the server has three roles: {}",
            store::ROLES.join(", ")
        );
    }
    let (kc, home) = connect().await?;
    if let Some(g) = &group {
        store::get(&home, Kind::Group, g).await?;
    }
    let password = dialoguer::Password::new()
        .with_prompt(format!("Password for '{username}'"))
        .with_confirmation("Confirm password", "Passwords didn't match")
        .interact()
        .context("read password")?;
    kc.create_user(
        namespace,
        &username,
        &password,
        &role,
        email.as_deref().unwrap_or(""),
    )
    .await?;
    if let Some(g) = &group {
        store::add_user_to_group(&kc, namespace, g, &username).await?;
    }
    println!("  Username: {}", color::value(&username));
    println!("  Role:     {role}");
    if let Some(g) = &group {
        println!("  Group:    {g}");
    }
    println!();
    println!(
        "{}",
        color::success("Console account created in the cluster; it can sign in to the console now")
    );
    Ok(())
}

pub async fn handle_users_assign_role(
    user: String,
    role: String,
    scope: String,
    namespace: &str,
) -> Result<()> {
    if scope != "cluster" {
        anyhow::bail!(
            "scope '{scope}' is not supported: a console account has one role for the whole API. \
             For namespace access create a Kubernetes RoleBinding (kubectl create rolebinding)"
        );
    }
    let (kc, _) = connect().await?;
    let changed = kc
        .set_user_role(namespace, &user, &role.to_lowercase())
        .await?;
    println!(
        "{}",
        color::success(&if changed {
            format!(
                "User '{user}' now has role '{role}'. Their current sessions were ended; they sign in again"
            )
        } else {
            format!("User '{user}' already has role '{role}'; nothing changed")
        })
    );
    Ok(())
}

pub async fn handle_users_delete(user: String, yes: bool, namespace: &str) -> Result<()> {
    let (kc, _) = connect().await?;
    // Fails on a missing user or the last admin before asking anything.
    crate::kube::user_store::users_after_delete(&kc.list_users(namespace).await?, &user)?;
    if !confirmed(
        yes,
        &format!("Delete console account '{user}'? This cannot be undone."),
    )? {
        return Ok(());
    }
    kc.delete_user(namespace, &user).await?;
    println!(
        "{}",
        color::success(&format!("Console account '{user}' deleted"))
    );
    Ok(())
}

// ---------- roles ----------

pub async fn handle_roles_list(builtin: bool, custom: bool, output: ListFormat) -> Result<()> {
    let items: Vec<Value> = if custom && !builtin {
        Vec::new()
    } else {
        builtin_roles().as_array().cloned().unwrap_or_default()
    };
    println!(
        "{}",
        render_list(
            "Roles",
            "There are no custom roles: the server enforces only readonly, write and admin.",
            &items,
            output,
            &["NAME", "KIND", "DESCRIPTION"],
            |r| vec![
                text(r, "name").to_string(),
                "built-in".into(),
                text(r, "description").to_string(),
            ],
            "The three roles the server enforces for API keys, console accounts and OIDC. Custom roles are not supported.",
        )?
    );
    Ok(())
}

pub async fn handle_roles_show(role: String, output: RecordFormat) -> Result<()> {
    let found = builtin_roles()
        .as_array()
        .and_then(|a| a.iter().find(|r| r["name"] == role.to_lowercase()).cloned())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "role '{role}' not found: the server has only {}",
                store::ROLES.join(", ")
            )
        })?;
    print_record(&found, output)
}

pub async fn handle_roles_create(
    name: String,
    description: Option<String>,
    permissions: String,
) -> Result<()> {
    let _ = (description, permissions);
    anyhow::bail!(
        "cannot create role '{name}': the server enforces three roles only (readonly, write, admin) and has no custom roles, \
         so a stored role would grant nothing. Give people one of the three with `users-assign-role`, or an API key with `api-key-create --permissions`"
    )
}

// ---------- groups ----------

pub async fn handle_groups_list(output: ListFormat) -> Result<()> {
    let (_, home) = connect().await?;
    let rows = store::list(&home, Kind::Group).await?;
    let items: Vec<Value> = rows.iter().map(|r| store::view(Kind::Group, r)).collect();
    println!(
        "{}",
        render_list(
            "Groups",
            "No groups. Create one with `groups-create`.",
            &items,
            output,
            &["NAME", "MEMBERS", "ROLE (NOT APPLIED)", "DESCRIPTION"],
            |g| vec![
                text(g, "name").to_string(),
                count(g, "members").to_string(),
                g["role"].as_str().unwrap_or("-").to_string(),
                text(g, "description").to_string(),
            ],
            "Groups of console accounts, stored in the cluster. A group's role is recorded only: access comes from each account's own role.",
        )?
    );
    Ok(())
}

pub async fn handle_groups_create(
    name: String,
    description: Option<String>,
    role: Option<String>,
) -> Result<()> {
    let spec = store::group_spec(description, role)?;
    let (_, home) = connect().await?;
    let rec = store::create(&home, Kind::Group, &name, spec, &actor()).await?;
    println!("  Name: {}", color::value(&rec.name));
    if let Some(r) = rec.spec["role"].as_str() {
        println!("  Role: {r} (recorded; not applied to members' access)");
    }
    println!(
        "{}",
        color::success("Group stored in the cluster; the console shows it")
    );
    Ok(())
}

pub async fn handle_groups_add_user(group: String, user: String, namespace: &str) -> Result<()> {
    let (kc, _) = connect().await?;
    let (_, changed) = store::add_user_to_group(&kc, namespace, &group, &user).await?;
    println!(
        "{}",
        color::success(&if changed {
            format!("User '{user}' added to group '{group}'")
        } else {
            format!("User '{user}' is already in group '{group}'; nothing changed")
        })
    );
    Ok(())
}

pub async fn handle_groups_remove_user(group: String, user: String) -> Result<()> {
    let (_, home) = connect().await?;
    let (_, changed) = store::remove_user_from_group(&home, &group, &user).await?;
    println!(
        "{}",
        color::success(&if changed {
            format!("User '{user}' removed from group '{group}'")
        } else {
            format!("User '{user}' is not in group '{group}'; nothing changed")
        })
    );
    Ok(())
}

pub async fn handle_groups_delete(group: String, yes: bool) -> Result<()> {
    let (_, home) = connect().await?;
    store::get(&home, Kind::Group, &group).await?;
    if !confirmed(
        yes,
        &format!("Delete group '{group}'? Its members' accounts are not touched."),
    )? {
        return Ok(());
    }
    store::delete(&home, Kind::Group, &group).await?;
    println!("{}", color::success(&format!("Group '{group}' deleted")));
    Ok(())
}

// ---------- quotas ----------

pub async fn handle_quotas_delete(quota: String, namespace: String, yes: bool) -> Result<()> {
    use k8s_openapi::api::core::v1::ResourceQuota;
    let client = crate::kube::get_client().await?;
    let api: kube::api::Api<ResourceQuota> = kube::api::Api::namespaced(client, &namespace);
    api.get_opt(&quota)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to read ResourceQuota: {e}"))?
        .ok_or_else(|| anyhow::anyhow!("quota '{quota}' not found in namespace '{namespace}'"))?;
    if !confirmed(
        yes,
        &format!("Delete ResourceQuota '{quota}' in '{namespace}'? Its limits stop applying."),
    )? {
        return Ok(());
    }
    api.delete(&quota, &kube::api::DeleteParams::default())
        .await
        .map_err(|e| anyhow::anyhow!("Failed to delete ResourceQuota: {e}"))?;
    println!(
        "{}",
        color::success(&format!(
            "ResourceQuota '{quota}' deleted from '{namespace}'"
        ))
    );
    Ok(())
}

// ---------- automation rules ----------

fn rule_row(r: &Value) -> Vec<String> {
    let trigger = match &r["trigger"] {
        Value::String(s) => s.clone(),
        Value::Object(o) => o.keys().next().cloned().unwrap_or_default(),
        _ => "-".into(),
    };
    vec![
        text(r, "name").to_string(),
        trigger,
        if r["enabled"].as_bool().unwrap_or(true) {
            "Enabled"
        } else {
            "Disabled"
        }
        .into(),
        ENGINE.into(),
    ]
}

pub async fn handle_automation_list(enabled_only: bool, output: String) -> Result<()> {
    let (_, home) = connect().await?;
    let items: Vec<Value> = store::list(&home, Kind::AutomationRule)
        .await?
        .iter()
        .map(|r| store::view(Kind::AutomationRule, r))
        .filter(|v| !enabled_only || v["enabled"].as_bool().unwrap_or(true))
        .collect();
    print_list(
        "Automation Rules",
        "No automation rules. Create one with `automation-create`.",
        &["NAME", "TRIGGER", "STATUS", "ENGINE"],
        &items,
        &output,
        rule_row,
    )
}

/// `--output table|json|yaml` for the commands that still take it as a string.
fn print_list(
    title: &str,
    none: &str,
    headers: &[&str],
    items: &[Value],
    output: &str,
    row: impl Fn(&Value) -> Vec<String>,
) -> Result<()> {
    let format = match output {
        "json" => ListFormat::Json,
        "yaml" => ListFormat::Yaml,
        "table" => ListFormat::Table,
        other => anyhow::bail!("unknown output format '{other}' (table, yaml, json)"),
    };
    println!(
        "{}",
        render_list(title, none, items, format, headers, row, PLAN_ONLY)?
    );
    Ok(())
}

pub async fn handle_automation_create(
    name: String,
    description: Option<String>,
    trigger: String,
    cron: Option<String>,
    event_type: Option<String>,
    enable: bool,
) -> Result<()> {
    let spec = new_rule_spec(&CreateRuleRequest {
        name: name.clone(),
        description,
        trigger,
        cron,
        event_type,
        enabled: enable,
    })?;
    let (_, home) = connect().await?;
    let rec = store::create(&home, Kind::AutomationRule, &name, spec, &actor()).await?;
    println!("  Name:    {}", color::value(&rec.name));
    println!("  Status:  {}", if enable { "Enabled" } else { "Disabled" });
    println!();
    println!(
        "{}",
        color::success("Automation rule stored in the cluster")
    );
    println!("{}", color::muted(PLAN_ONLY));
    Ok(())
}

pub async fn handle_automation_get(rule: String, output: String) -> Result<()> {
    let (_, home) = connect().await?;
    let rec = store::get(&home, Kind::AutomationRule, &rule).await?;
    let v = store::view(Kind::AutomationRule, &rec);
    if output == "json" {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!("{}", serde_yml::to_string(&v)?);
    }
    eprintln!("{PLAN_ONLY}");
    Ok(())
}

pub async fn handle_automation_run(rule: String) -> Result<()> {
    anyhow::bail!(not_executed("Automation rule", &rule))
}

pub async fn handle_automation_delete(rule: String, yes: bool) -> Result<()> {
    let (_, home) = connect().await?;
    store::get(&home, Kind::AutomationRule, &rule).await?;
    if !confirmed(yes, &format!("Delete automation rule '{rule}'?"))? {
        return Ok(());
    }
    store::delete(&home, Kind::AutomationRule, &rule).await?;
    println!(
        "{}",
        color::success(&format!("Automation rule '{rule}' deleted"))
    );
    Ok(())
}

// ---------- workflows ----------

pub async fn handle_workflow_list(output: String) -> Result<()> {
    let (_, home) = connect().await?;
    let stored: Vec<Value> = store::list(&home, Kind::Workflow)
        .await?
        .iter()
        .map(|r| store::view(Kind::Workflow, r))
        .collect();
    if output == "table" {
        println!("{}", color::header("Workflow templates (built in)"));
        println!("  {}", crate::handlers::automation::BUILTIN_WORKFLOW_KEYS);
        println!();
    }
    print_list(
        "Stored workflows",
        "No stored workflows. Create one from a template with `workflow-create <name> --template <template>`.",
        &["NAME", "TEMPLATE", "STEPS", "ENGINE"],
        &stored,
        &output,
        |w| {
            vec![
                text(w, "name").to_string(),
                text(w, "template").to_string(),
                count(w, "steps").to_string(),
                ENGINE.into(),
            ]
        },
    )
}

pub async fn handle_workflow_create(
    name: String,
    description: Option<String>,
    template: Option<String>,
) -> Result<()> {
    let template = template.ok_or_else(|| {
        anyhow::anyhow!(
            "workflow-create needs --template <{}>: Veyron stores copies of its built-in templates, not free-form workflows",
            crate::handlers::automation::BUILTIN_WORKFLOW_KEYS.replace(", ", "|")
        )
    })?;
    let spec = new_workflow_spec(&CreateWorkflowRequest {
        name: name.clone(),
        description,
        template,
    })?;
    let (_, home) = connect().await?;
    let rec = store::create(&home, Kind::Workflow, &name, spec, &actor()).await?;
    println!("  Name:     {}", color::value(&rec.name));
    println!(
        "  Template: {}",
        rec.spec["template"].as_str().unwrap_or("-")
    );
    println!("  Steps:    {}", count(&rec.spec, "steps"));
    println!();
    println!("{}", color::success("Workflow stored in the cluster"));
    println!("{}", color::muted(PLAN_ONLY));
    Ok(())
}

pub async fn handle_workflow_get(workflow: String, output: String) -> Result<()> {
    let (_, home) = connect().await?;
    let v = match store::get(&home, Kind::Workflow, &workflow).await {
        Ok(rec) => store::view(Kind::Workflow, &rec),
        Err(store::StateError::NotFound(_)) => {
            // Not stored: a built-in template of that name is still shown, labelled as one.
            let wf = crate::handlers::automation::builtin_workflow(&workflow).ok_or_else(|| {
                anyhow::anyhow!(
                    "workflow '{workflow}' not found. Stored workflows: `workflow-list`; templates: {}",
                    crate::handlers::automation::BUILTIN_WORKFLOW_KEYS
                )
            })?;
            let mut v = serde_json::to_value(&wf)?;
            v["template"] = json!(workflow);
            v["stored"] = json!(false);
            v
        }
        Err(e) => return Err(e.into()),
    };
    if output == "json" {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!("{}", serde_yml::to_string(&v)?);
    }
    eprintln!("{PLAN_ONLY}");
    Ok(())
}

pub async fn handle_workflow_run(workflow: String) -> Result<()> {
    anyhow::bail!(not_executed("Workflow", &workflow))
}

pub async fn handle_workflow_delete(workflow: String, yes: bool) -> Result<()> {
    let (_, home) = connect().await?;
    store::get(&home, Kind::Workflow, &workflow).await?;
    if !confirmed(yes, &format!("Delete workflow '{workflow}'?"))? {
        return Ok(());
    }
    store::delete(&home, Kind::Workflow, &workflow).await?;
    println!(
        "{}",
        color::success(&format!("Workflow '{workflow}' deleted"))
    );
    Ok(())
}

pub fn handle_workflow_executions(
    workflow: Option<String>,
    limit: usize,
    output: String,
) -> Result<()> {
    let _ = (workflow, limit, output);
    anyhow::bail!(
        "no workflow execution history exists: Veyron cannot run workflows and records no executions ({ENGINE_NOTE}). \
         For what actually ran, see the console Activity page or `kubectl get events`."
    )
}

pub fn handle_schedule_list(enabled_only: bool, output: String) -> Result<()> {
    let _ = (enabled_only, output);
    anyhow::bail!(
        "Veyron keeps no list of scheduled tasks. Real schedules are the Kubernetes ones: \
         `snapshot-schedules` and `backup-schedules` in the console, or \
         `kubectl get cronjobs,machinesnapshotschedules -A`."
    )
}

pub fn handle_schedule_create(
    name: String,
    rule: String,
    schedule: String,
    enable: bool,
) -> Result<()> {
    let _ = (rule, schedule, enable);
    anyhow::bail!(
        "cannot create scheduled task '{name}': nothing in Veyron runs stored tasks on a schedule, so it would never fire. \
         Use `backup-schedule-create`, the console snapshot/backup/power schedules, or a Kubernetes CronJob."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roles_are_the_three_server_roles_and_custom_roles_are_refused() {
        let e = handle_roles_create("auditor".into(), None, "vm:view".into())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("cannot create role 'auditor'"), "{e}");
        assert!(e.contains("readonly, write, admin"), "{e}");
        let e = handle_roles_show("auditor".into(), RecordFormat::Json)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("not found"), "{e}");
        assert!(
            handle_roles_show("Admin".into(), RecordFormat::Json)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn running_a_rule_or_workflow_fails_and_says_nothing_ran() {
        for e in [
            handle_automation_run("r".into()).await.unwrap_err(),
            handle_workflow_run("w".into()).await.unwrap_err(),
        ] {
            let m = e.to_string();
            assert!(
                m.contains("was not run") && m.contains("Nothing was started"),
                "{m}"
            );
        }
    }

    #[test]
    fn executions_and_schedules_fail_instead_of_pretending() {
        let e = handle_workflow_executions(None, 10, "table".into())
            .unwrap_err()
            .to_string();
        assert!(e.contains("no workflow execution history"), "{e}");
        let e = handle_schedule_list(false, "table".into())
            .unwrap_err()
            .to_string();
        assert!(e.contains("no list of scheduled tasks"), "{e}");
        let e = handle_schedule_create("n".into(), "r".into(), "daily".into(), true)
            .unwrap_err()
            .to_string();
        assert!(e.contains("cannot create scheduled task 'n'"), "{e}");
    }

    #[tokio::test]
    async fn a_tenant_namespace_flag_is_refused_before_the_cluster_is_touched() {
        let e = handle_tenants_create(
            "acme".into(),
            "o".into(),
            "o@x.io".into(),
            None,
            Some("custom".into()),
            "20".into(),
            "64Gi".into(),
            50,
            false,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("tenant-acme"), "{e}");
    }

    #[test]
    fn output_is_a_closed_set() {
        let err = print_list("T", "none", &["A"], &[], "csv", |_| vec![])
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown output format"), "{err}");
        assert!(print_list("T", "none", &["A"], &[], "json", |_| vec![]).is_ok());
    }

    #[test]
    fn rule_rows_name_the_engine() {
        let row = rule_row(
            &json!({"name": "r", "enabled": false, "trigger": {"Schedule": {"cron": "* * * * *"}}}),
        );
        assert_eq!(row, vec!["r", "Schedule", "Disabled", "plan-only"]);
        assert_eq!(
            rule_row(&json!({"name": "r", "trigger": "Manual"}))[2],
            "Enabled"
        );
    }
}
