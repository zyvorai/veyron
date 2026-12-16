// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron migrate-local-state`: uploads what older versions kept in `~/.local/share/veyron`
//! (`tenancy.json`, `automation_rules.json`, `backup_schedules.json`) to the cluster, then renames
//! each file to `<name>.migrated-<time>`. Nothing is deleted: whatever the server cannot hold
//! (accounts without passwords, custom roles, rules with actions) is listed and stays in the
//! renamed file. A file whose upload had a failure is left where it is.

use super::state_cli::{actor, connect};
use crate::api::handlers::tenants::{CreateTenantRequest, TenantError, create_tenant_core};
use crate::api::state_records::{self as store, Kind, StateError, legacy_name};
use crate::tui::colors::cli as color;
use anyhow::Result;
use serde_json::Value;
use std::path::{Path, PathBuf};

const FILES: [&str; 3] = [
    "tenancy.json",
    "automation_rules.json",
    "backup_schedules.json",
];

/// One thing found in a local file and what to do with it.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Tenant {
        name: String,
        req: Box<CreateTenantRequestView>,
    },
    Group {
        name: String,
        spec: Value,
        members: Vec<String>,
    },
    Rule {
        name: String,
        spec: Value,
    },
    /// Cannot be held by the server; stays in the renamed file.
    Kept {
        kind: &'static str,
        name: String,
        reason: String,
    },
}

/// The tenant fields the migration fills in (the request itself is not `PartialEq`).
#[derive(Debug, Clone, PartialEq)]
pub struct CreateTenantRequestView {
    pub id: String,
    pub owner: String,
    pub email: String,
    pub description: String,
}

impl CreateTenantRequestView {
    fn into_request(self) -> CreateTenantRequest {
        CreateTenantRequest {
            id: self.id.clone(),
            display_name: self.id,
            owner_email: self.email,
            owner: self.owner,
            description: self.description,
            billing_tags: Default::default(),
            cpu_quota: "20".into(),
            memory_quota: "64Gi".into(),
            max_vms: 50,
            gpu_quota: 0,
            // The local tenants never touched the cluster: do not create namespaces or quotas now.
            bootstrap_namespace: false,
        }
    }
}

fn list<'a>(doc: &'a Value, field: &str) -> &'a [Value] {
    doc.get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn s<'a>(v: &'a Value, field: &str) -> &'a str {
    v.get(field).and_then(Value::as_str).unwrap_or("")
}

/// What `tenancy.json` holds, as work for the server.
pub fn plan_tenancy(doc: &Value) -> Vec<Item> {
    let mut out = Vec::new();
    for t in list(doc, "tenants") {
        match legacy_name(t) {
            Some(id) if id.len() <= 56 => out.push(Item::Tenant {
                name: id.clone(),
                req: Box::new(CreateTenantRequestView {
                    id,
                    owner: s(t, "owner_id").to_string(),
                    email: s(t, "contact_email").to_string(),
                    description: s(t, "description").to_string(),
                }),
            }),
            _ => out.push(Item::Kept {
                kind: "tenant",
                name: s(t, "name").to_string(),
                reason: "its name cannot become a tenant id".into(),
            }),
        }
    }
    for u in list(doc, "users") {
        out.push(Item::Kept {
            kind: "user",
            name: s(u, "username").to_string(),
            reason: "console accounts need a password, which the local file never had; create it with `users-create`".into(),
        });
    }
    for r in list(doc, "roles") {
        out.push(Item::Kept {
            kind: "role",
            name: s(r, "name").to_string(),
            reason: "the server has no custom roles (only readonly, write, admin)".into(),
        });
    }
    for g in list(doc, "groups") {
        let Some(name) = legacy_name(g) else {
            out.push(Item::Kept {
                kind: "group",
                name: s(g, "name").to_string(),
                reason: "its name cannot become an object name".into(),
            });
            continue;
        };
        // Members were stored by user id; the server holds usernames.
        let members: Vec<String> = list(g, "members")
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|id| {
                list(doc, "users")
                    .iter()
                    .find(|u| s(u, "id") == id)
                    .map(|u| s(u, "username").to_string())
            })
            .collect();
        let role = g
            .get("roles")
            .and_then(Value::as_array)
            .and_then(|r| r.first())
            .and_then(Value::as_str)
            .map(str::to_lowercase)
            .filter(|r| store::ROLES.contains(&r.as_str()));
        out.push(Item::Group {
            spec: store::group_spec(Some(s(g, "description").to_string()), role)
                .unwrap_or_default(),
            name,
            members,
        });
    }
    out
}

/// What `automation_rules.json` holds, as work for the server.
pub fn plan_rules(doc: &Value) -> Vec<Item> {
    list(doc, "rules")
        .iter()
        .map(|r| {
            let keep = |reason: &str| Item::Kept {
                kind: "automation rule",
                name: s(r, "name").to_string(),
                reason: reason.into(),
            };
            let Some(name) = legacy_name(r) else {
                return keep("its name cannot become an object name");
            };
            let has = |f: &str| {
                r.get(f)
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
            };
            if has("actions") || has("conditions") {
                return keep("it has actions or conditions, which the server does not store");
            }
            match serde_json::from_value::<crate::automation::Trigger>(
                r.get("trigger").cloned().unwrap_or(Value::Null),
            ) {
                Ok(trigger) => Item::Rule {
                    name,
                    spec: store::rule_spec(
                        Some(s(r, "description").to_string()),
                        &trigger,
                        r.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    ),
                },
                Err(_) => keep("its trigger is not one the server stores"),
            }
        })
        .collect()
}

fn read_json(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid JSON ({e}); nothing was changed",
            path.display()
        )
    })
}

/// `<name>.migrated-<stamp>` next to the original.
pub fn migrated_name(path: &Path, stamp: &str) -> PathBuf {
    let mut n = path.file_name().unwrap_or_default().to_os_string();
    n.push(format!(".migrated-{stamp}"));
    path.with_file_name(n)
}

#[derive(Default)]
struct Report {
    lines: Vec<String>,
    failed: usize,
}

impl Report {
    fn add(&mut self, status: &str, kind: &str, name: &str, note: &str) {
        let tail = if note.is_empty() {
            String::new()
        } else {
            format!(" ({note})")
        };
        self.lines
            .push(format!("  {status:<14} {kind}: {name}{tail}"));
    }
}

async fn upload(items: Vec<Item>, namespace: &str, report: &mut Report) -> Result<()> {
    let (kc, home) = connect().await?;
    for item in items {
        match item {
            Item::Tenant { name, req } => {
                match create_tenant_core(kc.client(), req.into_request()).await {
                    Ok(_) => report.add(
                        "migrated",
                        "tenant",
                        &name,
                        "record only: no namespace or quota was created",
                    ),
                    Err(TenantError::Conflict(_)) => {
                        report.add("already there", "tenant", &name, "")
                    }
                    Err(e) => {
                        report.failed += 1;
                        report.add("FAILED", "tenant", &name, &e.to_string());
                    }
                }
            }
            Item::Group {
                name,
                spec,
                members,
            } => {
                match store::create(&home, Kind::Group, &name, spec, &actor()).await {
                    Ok(_) => report.add("migrated", "group", &name, ""),
                    Err(StateError::Exists(_)) => report.add("already there", "group", &name, ""),
                    Err(e) => {
                        report.failed += 1;
                        report.add("FAILED", "group", &name, &e.to_string());
                        continue;
                    }
                }
                for m in members {
                    // Members are accounts; one that does not exist on the server is reported, not invented.
                    match store::add_user_to_group(&kc, namespace, &name, &m).await {
                        Ok(_) => {}
                        Err(StateError::NotFound(_)) => report.add(
                            "kept",
                            "group member",
                            &format!("{name}/{m}"),
                            "no console account of that name",
                        ),
                        Err(e) => {
                            report.failed += 1;
                            report.add(
                                "FAILED",
                                "group member",
                                &format!("{name}/{m}"),
                                &e.to_string(),
                            );
                        }
                    }
                }
            }
            Item::Rule { name, spec } => {
                match store::create(&home, Kind::AutomationRule, &name, spec, &actor()).await {
                    Ok(_) => report.add(
                        "migrated",
                        "automation rule",
                        &name,
                        "plan-only: nothing executes it",
                    ),
                    Err(StateError::Exists(_)) => {
                        report.add("already there", "automation rule", &name, "")
                    }
                    Err(e) => {
                        report.failed += 1;
                        report.add("FAILED", "automation rule", &name, &e.to_string());
                    }
                }
            }
            Item::Kept { kind, name, reason } => report.add("kept", kind, &name, &reason),
        }
    }
    Ok(())
}

pub async fn handle_migrate_local_state(dry_run: bool, namespace: &str) -> Result<()> {
    let dir = crate::utils::data_dir()?;
    let found: Vec<PathBuf> = FILES
        .iter()
        .map(|f| dir.join(f))
        .filter(|p| p.exists())
        .collect();
    if found.is_empty() {
        println!(
            "No local state files in {}. Nothing to migrate.",
            dir.display()
        );
        return Ok(());
    }

    let mut report = Report::default();
    let mut work = Vec::new();
    for path in &found {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        match name {
            "tenancy.json" => work.extend(plan_tenancy(&read_json(path)?)),
            "automation_rules.json" => work.extend(plan_rules(&read_json(path)?)),
            _ => work.push(Item::Kept {
                kind: "backup schedules file",
                name: name.to_string(),
                reason: "no command writes it any more; real schedules are `backup-schedule-create` objects".into(),
            }),
        }
    }
    println!("{}", color::header("Local state to migrate"));
    for p in &found {
        println!("  {}", p.display());
    }
    println!();

    if dry_run {
        for item in &work {
            match item {
                Item::Tenant { name, .. } => report.add("would upload", "tenant", name, ""),
                Item::Group { name, .. } => report.add("would upload", "group", name, ""),
                Item::Rule { name, .. } => report.add("would upload", "automation rule", name, ""),
                Item::Kept { kind, name, reason } => report.add("would keep", kind, name, reason),
            }
        }
        println!("{}", report.lines.join("\n"));
        println!("\nDry run: nothing was uploaded or renamed.");
        return Ok(());
    }

    upload(work, namespace, &mut report).await?;
    println!("{}", report.lines.join("\n"));
    println!();
    if report.failed > 0 {
        anyhow::bail!(
            "{} item(s) failed to upload; the local files were left as they are. Fix the cause and run the command again (items already uploaded are skipped)",
            report.failed
        );
    }
    let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S").to_string();
    for p in &found {
        let to = migrated_name(p, &stamp);
        std::fs::rename(p, &to)
            .map_err(|e| anyhow::anyhow!("uploaded, but could not rename {}: {e}", p.display()))?;
        println!("  renamed {} -> {}", p.display(), to.display());
    }
    println!(
        "{}",
        color::success(
            "Local state uploaded; the renamed files keep everything that was not uploaded"
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tenancy() -> Value {
        json!({
            "tenants": [{"id": "tenant-acme", "name": "Acme Corp", "owner_id": "alice", "contact_email": "a@acme.io", "description": "d"}],
            "users": [{"id": "u1", "username": "alice"}, {"id": "u2", "username": "bob"}],
            "roles": [{"name": "auditor"}],
            "groups": [{"name": "Ops Team", "description": "g", "members": ["u1", "ghost"], "roles": ["Write"]}],
        })
    }

    #[test]
    fn tenancy_items_are_uploaded_or_kept_with_a_reason() {
        let plan = plan_tenancy(&tenancy());
        assert!(plan.iter().any(|i| matches!(i, Item::Tenant { name, req } if name == "acme-corp" && req.owner == "alice" && req.email == "a@acme.io")));
        let kept: Vec<_> = plan
            .iter()
            .filter_map(|i| match i {
                Item::Kept { kind, reason, .. } => Some((*kind, reason.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(kept.iter().filter(|(k, _)| *k == "user").count(), 2);
        assert!(
            kept.iter()
                .any(|(k, r)| *k == "role" && r.contains("no custom roles"))
        );
        assert!(
            kept.iter()
                .any(|(k, r)| *k == "user" && r.contains("password"))
        );
    }

    #[test]
    fn group_members_map_from_user_ids_to_usernames_and_roles_to_the_server_roles() {
        let plan = plan_tenancy(&tenancy());
        let Some(Item::Group {
            name,
            spec,
            members,
        }) = plan
            .iter()
            .find(|i| matches!(i, Item::Group { .. }))
            .cloned()
        else {
            panic!("no group in {plan:?}");
        };
        assert_eq!(name, "ops-team");
        assert_eq!(
            members,
            vec!["alice"],
            "unknown ids are dropped, ids become usernames"
        );
        assert_eq!(spec["role"], "write");
    }

    #[test]
    fn a_tenant_with_an_unusable_name_is_kept_not_dropped() {
        let plan = plan_tenancy(&json!({"tenants": [{"name": "!!!"}]}));
        assert!(
            matches!(&plan[0], Item::Kept { kind: "tenant", .. }),
            "{plan:?}"
        );
    }

    #[test]
    fn rules_with_actions_or_odd_triggers_are_kept() {
        let plan = plan_rules(&json!({"rules": [
            {"name": "plain", "description": "d", "enabled": false, "trigger": "Manual", "actions": [], "conditions": []},
            {"name": "cron", "trigger": {"Schedule": {"cron": "0 3 * * *"}}},
            {"name": "busy", "trigger": "Manual", "actions": [{"x": 1}]},
            {"name": "odd", "trigger": "Nonsense"},
        ]}));
        assert!(
            matches!(&plan[0], Item::Rule { name, spec } if name == "plain" && spec["enabled"] == false)
        );
        assert!(matches!(&plan[1], Item::Rule { name, .. } if name == "cron"));
        assert!(matches!(&plan[2], Item::Kept { reason, .. } if reason.contains("actions")));
        assert!(matches!(&plan[3], Item::Kept { reason, .. } if reason.contains("trigger")));
    }

    #[test]
    fn renamed_files_keep_their_name_and_never_overwrite_the_original_path() {
        let p = Path::new("/home/u/.local/share/veyron/tenancy.json");
        let to = migrated_name(p, "20260101000000");
        assert_eq!(
            to,
            Path::new("/home/u/.local/share/veyron/tenancy.json.migrated-20260101000000")
        );
        assert_ne!(to, p);
    }

    #[test]
    fn corrupt_files_are_an_error_and_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("tenancy.json");
        std::fs::write(&bad, "{nope").unwrap();
        assert!(read_json(&bad).is_err());
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "{nope");
    }
}
