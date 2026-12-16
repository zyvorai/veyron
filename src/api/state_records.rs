// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Server-side records for groups, automation rules and workflows.
//!
//! Each record is one ConfigMap in `veyron-system` (label `veyron.io/type=<kind>`, data key
//! `record.json`), the same way tenants and webhooks are kept. The API handlers
//! (`api/handlers/state_api.rs`) and the CLI commands both call these functions, so the console
//! and the CLI see one set of records. Nothing here is kept on the CLI host.
//!
//! Automation rules and workflows are stored definitions only: nothing in this build evaluates a
//! rule's trigger or runs a workflow step. [`ENGINE`] says so and the API and CLI repeat it.

use k8s_openapi::api::core::v1::ConfigMap;
use kube::api::{Api, DeleteParams, ListParams, PostParams};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Namespace that holds every record (the one tenants use).
pub const STATE_NS: &str = "veyron-system";
const TYPE_LABEL: &str = "veyron.io/type";
const DATA_KEY: &str = "record.json";

/// What the automation engine is. Shown on every rule and workflow, in the API and the CLI.
pub const ENGINE: &str = "plan-only";
/// The sentence that goes with [`ENGINE`].
pub const ENGINE_NOTE: &str = "Definitions are stored and shown, but this build has no executor: no trigger is evaluated and no step is run.";

/// The three roles the server enforces (`ApiRole`): API keys, console accounts and OIDC all map to these.
pub const ROLES: [&str; 3] = ["readonly", "write", "admin"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Group,
    AutomationRule,
    Workflow,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Group => "group",
            Kind::AutomationRule => "automation-rule",
            Kind::Workflow => "workflow",
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Kind::Group => "group",
            Kind::AutomationRule => "automation rule",
            Kind::Workflow => "workflow",
        }
    }

    pub fn from_label(l: &str) -> Option<Kind> {
        [Kind::Group, Kind::AutomationRule, Kind::Workflow]
            .into_iter()
            .find(|k| k.label() == l)
    }
}

#[derive(Debug)]
pub enum StateError {
    Invalid(String),
    Exists(String),
    NotFound(String),
    Kube(String),
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateError::Invalid(m)
            | StateError::Exists(m)
            | StateError::NotFound(m)
            | StateError::Kube(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for StateError {}

fn kube_err(what: &str, e: kube::Error) -> StateError {
    StateError::Kube(format!("{what}: {e}"))
}

/// One stored record. `spec` is the kind's own document (see [`GroupSpec`] and the automation types).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub name: String,
    pub spec: Value,
    pub created_at: String,
    #[serde(default)]
    pub created_by: String,
}

/// A name that is safe as part of an object name: lowercase letters, digits and '-', at most 50.
pub fn validate_name(kind: Kind, name: &str) -> Result<(), StateError> {
    let ok = !name.is_empty()
        && name.len() <= 50
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(StateError::Invalid(format!(
            "invalid {} name '{name}': use 1 to 50 lowercase letters, digits and '-', not starting or ending with '-'",
            kind.noun()
        )))
    }
}

pub fn cm_name(kind: Kind, name: &str) -> String {
    format!("{}-{}", kind.label(), name)
}

pub fn build_configmap(kind: Kind, record: &Record) -> ConfigMap {
    ConfigMap {
        metadata: kube::api::ObjectMeta {
            name: Some(cm_name(kind, &record.name)),
            namespace: Some(STATE_NS.to_string()),
            labels: Some(BTreeMap::from([
                (TYPE_LABEL.to_string(), kind.label().to_string()),
                (
                    "app.kubernetes.io/managed-by".to_string(),
                    "veyron".to_string(),
                ),
            ])),
            ..Default::default()
        },
        data: Some(BTreeMap::from([(
            DATA_KEY.to_string(),
            serde_json::to_string_pretty(record).unwrap_or_default(),
        )])),
        ..Default::default()
    }
}

pub fn parse_configmap(cm: &ConfigMap) -> Option<Record> {
    serde_json::from_str(cm.data.as_ref()?.get(DATA_KEY)?).ok()
}

fn api(client: &kube::Client) -> Api<ConfigMap> {
    Api::namespaced(client.clone(), STATE_NS)
}

pub async fn list(client: &kube::Client, kind: Kind) -> Result<Vec<Record>, StateError> {
    let lp = ListParams::default().labels(&format!("{TYPE_LABEL}={}", kind.label()));
    let mut rows: Vec<Record> = api(client)
        .list(&lp)
        .await
        .map_err(|e| kube_err(&format!("could not list {}s", kind.noun()), e))?
        .items
        .iter()
        .filter_map(parse_configmap)
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rows)
}

pub async fn get(client: &kube::Client, kind: Kind, name: &str) -> Result<Record, StateError> {
    let missing = || StateError::NotFound(format!("{} '{name}' not found", kind.noun()));
    if validate_name(kind, name).is_err() {
        return Err(missing());
    }
    match api(client).get_opt(&cm_name(kind, name)).await {
        Ok(Some(cm)) => parse_configmap(&cm).ok_or_else(|| {
            StateError::Kube(format!("{} '{name}' is stored but unreadable", kind.noun()))
        }),
        Ok(None) => Err(missing()),
        Err(e) => Err(kube_err(&format!("could not read {}", kind.noun()), e)),
    }
}

/// Stores a new record. A second record with the same name is refused, never overwritten.
pub async fn create(
    client: &kube::Client,
    kind: Kind,
    name: &str,
    spec: Value,
    actor: &str,
) -> Result<Record, StateError> {
    validate_name(kind, name)?;
    let record = Record {
        name: name.to_string(),
        spec,
        created_at: chrono::Utc::now().to_rfc3339(),
        created_by: actor.to_string(),
    };
    match api(client)
        .create(&PostParams::default(), &build_configmap(kind, &record))
        .await
    {
        Ok(_) => Ok(record),
        Err(kube::Error::Api(e)) if e.code == 409 => Err(StateError::Exists(format!(
            "{} '{name}' already exists",
            kind.noun()
        ))),
        Err(e) => Err(kube_err(&format!("could not create {}", kind.noun()), e)),
    }
}

/// Reads a record, lets `change` edit its spec, writes it back. The write carries the
/// resourceVersion that was read, so a concurrent edit makes it fail instead of being lost.
pub async fn modify(
    client: &kube::Client,
    kind: Kind,
    name: &str,
    change: impl FnOnce(&mut Value) -> Result<(), StateError>,
) -> Result<Record, StateError> {
    get(client, kind, name).await?;
    let a = api(client);
    let cm_name = cm_name(kind, name);
    let mut cm = a
        .get(&cm_name)
        .await
        .map_err(|e| kube_err(&format!("could not read {}", kind.noun()), e))?;
    let mut record = parse_configmap(&cm)
        .ok_or_else(|| StateError::Kube(format!("{} '{name}' is unreadable", kind.noun())))?;
    change(&mut record.spec)?;
    cm.data = build_configmap(kind, &record).data;
    a.replace(&cm_name, &PostParams::default(), &cm)
        .await
        .map_err(|e| match e {
            kube::Error::Api(ref ae) if ae.code == 409 => StateError::Kube(format!(
                "{} '{name}' was changed by someone else; try again",
                kind.noun()
            )),
            e => kube_err(&format!("could not update {}", kind.noun()), e),
        })?;
    Ok(record)
}

pub async fn delete(client: &kube::Client, kind: Kind, name: &str) -> Result<(), StateError> {
    get(client, kind, name).await?;
    match api(client)
        .delete(&cm_name(kind, name), &DeleteParams::default())
        .await
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(e)) if e.code == 404 => Err(StateError::NotFound(format!(
            "{} '{name}' not found",
            kind.noun()
        ))),
        Err(e) => Err(kube_err(&format!("could not delete {}", kind.noun()), e)),
    }
}

// ---------- groups ----------

/// A group: a named list of console users. `role` is recorded for people and tooling but is not
/// applied to authorization: the server's role comes from the user account, API key or OIDC claim.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct GroupSpec {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub members: Vec<String>,
}

pub fn group_spec(description: Option<String>, role: Option<String>) -> Result<Value, StateError> {
    let role = match role.map(|r| r.trim().to_lowercase()) {
        Some(r) if r.is_empty() => None,
        Some(r) if ROLES.contains(&r.as_str()) => Some(r),
        Some(r) => {
            return Err(StateError::Invalid(format!(
                "unknown role '{r}': the server has three roles: {}",
                ROLES.join(", ")
            )));
        }
        None => None,
    };
    Ok(serde_json::to_value(GroupSpec {
        description: description.unwrap_or_default(),
        role,
        members: Vec::new(),
    })
    .unwrap_or_default())
}

fn members_of(spec: &mut Value) -> Result<&mut Vec<Value>, StateError> {
    spec.as_object_mut()
        .map(|o| o.entry("members").or_insert_with(|| json!([])))
        .and_then(Value::as_array_mut)
        .ok_or_else(|| StateError::Kube("group record has a malformed members list".into()))
}

/// Adds `user`; false when already a member.
pub fn add_member(spec: &mut Value, user: &str) -> Result<bool, StateError> {
    let m = members_of(spec)?;
    if m.iter().any(|x| x.as_str() == Some(user)) {
        return Ok(false);
    }
    m.push(json!(user));
    Ok(true)
}

/// Removes `user`; false when not a member.
pub fn remove_member(spec: &mut Value, user: &str) -> Result<bool, StateError> {
    let m = members_of(spec)?;
    let before = m.len();
    m.retain(|x| x.as_str() != Some(user));
    Ok(m.len() != before)
}

/// Adds a console account to a group. The account has to exist (`users_ns` is where accounts live).
/// Returns the group and whether anything changed.
pub async fn add_user_to_group(
    kc: &crate::kube::KubeClient,
    users_ns: &str,
    group: &str,
    user: &str,
) -> Result<(Record, bool), StateError> {
    match kc.get_user(users_ns, user).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return Err(StateError::NotFound(format!(
                "user '{user}' not found: groups hold console accounts (see `veyron users-list`)"
            )));
        }
        Err(e) => return Err(StateError::Kube(format!("could not read users: {e}"))),
    }
    let client = kc.home_or_self().await.client();
    let mut changed = false;
    let rec = modify(&client, Kind::Group, group, |spec| {
        changed = add_member(spec, user)?;
        Ok(())
    })
    .await?;
    Ok((rec, changed))
}

/// Removes a member from a group; the second value is false when they were not in it.
pub async fn remove_user_from_group(
    client: &kube::Client,
    group: &str,
    user: &str,
) -> Result<(Record, bool), StateError> {
    let mut changed = false;
    let rec = modify(client, Kind::Group, group, |spec| {
        changed = remove_member(spec, user)?;
        Ok(())
    })
    .await?;
    Ok((rec, changed))
}

// ---------- automation rules and workflows ----------

/// The stored shape of an automation rule. `engine` and `executed` are fixed by the server.
pub fn rule_spec(
    description: Option<String>,
    trigger: &crate::automation::Trigger,
    enabled: bool,
) -> Value {
    json!({
        "description": description.unwrap_or_default(),
        "trigger": trigger,
        "enabled": enabled,
    })
}

/// The stored shape of a workflow: a copy of one built-in template's steps.
pub fn workflow_spec(
    description: Option<String>,
    template: &str,
    wf: &crate::automation::workflows::Workflow,
) -> Value {
    json!({
        "description": description.unwrap_or_else(|| wf.description.clone()),
        "template": template,
        "steps": wf.steps,
    })
}

/// A record as the API and CLI show it. Rules and workflows carry the engine status.
pub fn view(kind: Kind, r: &Record) -> Value {
    let mut v = json!({
        "name": r.name,
        "created_at": r.created_at,
        "created_by": r.created_by,
    });
    if let (Some(o), Some(spec)) = (v.as_object_mut(), r.spec.as_object()) {
        for (k, x) in spec {
            o.insert(k.clone(), x.clone());
        }
        match kind {
            Kind::Group => {
                o.insert("role_applied".into(), json!(false));
            }
            Kind::AutomationRule | Kind::Workflow => {
                o.insert("engine".into(), json!(ENGINE));
                o.insert("executed".into(), json!(false));
            }
        }
    }
    v
}

// ---------- local-state migration ----------

/// The server-side name for a record from the old local JSON files (their names were free text):
/// lowercased, anything other than letters and digits turned into '-'. None when nothing is left.
pub fn legacy_name(v: &Value) -> Option<String> {
    let raw = v.get("name").and_then(Value::as_str)?;
    let slug: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    (!slug.is_empty()).then(|| slug.chars().take(50).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked_before_they_become_object_names() {
        for ok in ["ops", "a-1", "x"] {
            assert!(validate_name(Kind::Group, ok).is_ok(), "{ok}");
        }
        for bad in ["", "Ops", "a b", "-a", "a-", "a/b", "a.b", &"x".repeat(51)] {
            assert!(validate_name(Kind::Group, bad).is_err(), "{bad}");
        }
        assert_eq!(
            cm_name(Kind::AutomationRule, "nightly"),
            "automation-rule-nightly"
        );
    }

    #[test]
    fn a_record_survives_its_configmap_and_carries_the_type_label() {
        let rec = Record {
            name: "ops".into(),
            spec: group_spec(Some("d".into()), Some("Write".into())).unwrap(),
            created_at: "t".into(),
            created_by: "cli:me".into(),
        };
        let cm = build_configmap(Kind::Group, &rec);
        assert_eq!(cm.metadata.name.as_deref(), Some("group-ops"));
        assert_eq!(cm.metadata.namespace.as_deref(), Some(STATE_NS));
        assert_eq!(
            cm.metadata.labels.as_ref().unwrap().get(TYPE_LABEL),
            Some(&"group".to_string())
        );
        assert_eq!(parse_configmap(&cm), Some(rec));
        assert_eq!(Kind::from_label("workflow"), Some(Kind::Workflow));
        assert_eq!(Kind::from_label("tenant"), None);
    }

    #[test]
    fn group_roles_are_the_three_server_roles_only() {
        assert!(group_spec(None, Some("superuser".into())).is_err());
        assert!(group_spec(None, Some("ADMIN".into())).is_ok());
        let spec = group_spec(None, None).unwrap();
        assert!(spec["role"].is_null());
    }

    #[test]
    fn membership_is_set_like() {
        let mut spec = group_spec(None, None).unwrap();
        assert!(add_member(&mut spec, "alice").unwrap());
        assert!(!add_member(&mut spec, "alice").unwrap());
        assert!(add_member(&mut spec, "bob").unwrap());
        assert!(remove_member(&mut spec, "alice").unwrap());
        assert!(!remove_member(&mut spec, "alice").unwrap());
        assert_eq!(spec["members"], json!(["bob"]));
        assert!(add_member(&mut json!("not an object"), "x").is_err());
    }

    #[test]
    fn rules_and_workflows_always_say_they_are_not_executed() {
        let rule = Record {
            name: "r".into(),
            spec: rule_spec(None, &crate::automation::Trigger::Manual, true),
            created_at: "t".into(),
            created_by: String::new(),
        };
        let v = view(Kind::AutomationRule, &rule);
        assert_eq!(v["engine"], ENGINE);
        assert_eq!(v["executed"], false);
        assert_eq!(v["enabled"], true);
        let g = view(
            Kind::Group,
            &Record {
                name: "g".into(),
                spec: group_spec(None, Some("admin".into())).unwrap(),
                created_at: "t".into(),
                created_by: String::new(),
            },
        );
        assert_eq!(g["role_applied"], false);
        assert!(g.get("executed").is_none());
    }

    #[test]
    fn legacy_names_become_object_safe_slugs() {
        assert_eq!(
            legacy_name(&json!({"name": "Nightly Backup!"})).as_deref(),
            Some("nightly-backup")
        );
        assert_eq!(legacy_name(&json!({"name": "!!"})), None);
        assert_eq!(legacy_name(&json!({})), None);
    }
}
