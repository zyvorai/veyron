// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron machineset-list`, `machineset-get`, `machineset-scale`: Kairon `MachineSet` from the
//! command line. Like the other commands these talk to the Kubernetes API with the kubeconfig;
//! they need neither the HTTP API nor a login.

use anyhow::{Result, anyhow, bail};
use kube::api::{Api, ApiResource, DynamicObject, ListParams, Patch, PatchParams};
use kube::core::GroupVersionKind;
use serde_json::{Value, json};

use crate::tui::colors::cli as color;

/// Largest replica count accepted in one call; a typo should not ask for a thousand VMs.
/// Shared with the HTTP API so both entry points agree.
pub const MAX_REPLICAS: u64 = 200;

/// A replica count worth sending: no larger than [`MAX_REPLICAS`] (unsigned, so never negative).
pub fn check_replicas(n: u64) -> Result<u64, String> {
    if n > MAX_REPLICAS {
        return Err(format!(
            "replicas must be between 0 and {MAX_REPLICAS} (asked for {n})"
        ));
    }
    Ok(n)
}

fn resource() -> ApiResource {
    ApiResource::from_gvk_with_plural(
        &GroupVersionKind::gvk("kairon.zyvor.dev", "v1", "MachineSet"),
        "machinesets",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Table,
    Json,
    Yaml,
}

fn parse_format(s: &str) -> Result<Format> {
    match s {
        "table" => Ok(Format::Table),
        "json" => Ok(Format::Json),
        "yaml" => Ok(Format::Yaml),
        other => bail!("Invalid output format '{other}' (use table, json or yaml)"),
    }
}

/// The summary shape shared with the HTTP API (`name`, `namespace`, `replicas`, ...).
fn view(o: &DynamicObject) -> Value {
    let spec = o.data.get("spec");
    let st = o.data.get("status");
    json!({
        "name": o.metadata.name,
        "namespace": o.metadata.namespace,
        "replicas": spec.and_then(|s| s.get("replicas")),
        "ready": st.and_then(|s| s.get("readyReplicas")),
        "updated": st.and_then(|s| s.get("updatedReplicas")),
        "strategy": spec.and_then(|s| s.get("strategy")),
        "paused": spec.and_then(|s| s.get("paused")).and_then(Value::as_bool).unwrap_or(false),
        "message": st.and_then(|s| s.get("message")),
        "created": o.metadata.creation_timestamp.as_ref().map(|t| t.0.to_rfc3339()),
    })
}

fn cell(v: &Value, key: &str) -> String {
    match v.get(key) {
        None | Some(Value::Null) => "-".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Table text (header plus one row per set) for already shaped views.
fn render_table(items: &[Value], with_namespace: bool) -> String {
    let mut out = String::new();
    if with_namespace {
        out.push_str(&format!("{:<18} ", "NAMESPACE"));
    }
    out.push_str(&format!(
        "{:<24} {:<9} {:<6} {:<8} {:<14} {}\n",
        "NAME", "REPLICAS", "READY", "UPDATED", "STRATEGY", "PAUSED"
    ));
    for v in items {
        if with_namespace {
            out.push_str(&format!("{:<18} ", cell(v, "namespace")));
        }
        out.push_str(&format!(
            "{:<24} {:<9} {:<6} {:<8} {:<14} {}\n",
            cell(v, "name"),
            cell(v, "replicas"),
            cell(v, "ready"),
            cell(v, "updated"),
            cell(v, "strategy"),
            if v.get("paused").and_then(Value::as_bool).unwrap_or(false) {
                "yes"
            } else {
                "no"
            }
        ));
    }
    out
}

fn render(value: &Value, format: Format) -> Result<String> {
    Ok(match format {
        Format::Json => serde_json::to_string_pretty(value)?,
        Format::Yaml => serde_yml::to_string(value)?,
        Format::Table => unreachable!("tables are rendered by the caller"),
    })
}

fn map_err(e: kube::Error, what: &str) -> anyhow::Error {
    match e {
        kube::Error::Api(ae) if ae.code == 404 => {
            anyhow!("{what} not found (is the MachineSet CRD installed?)")
        }
        e => anyhow!("Failed to query {what}: {e}"),
    }
}

pub async fn handle_machineset_list(
    all_namespaces: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    let format = parse_format(&output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<DynamicObject> = if all_namespaces {
        Api::all_with(client, &resource())
    } else {
        Api::namespaced_with(client, namespace, &resource())
    };
    let list = api
        .list(&ListParams::default())
        .await
        .map_err(|e| map_err(e, "MachineSets"))?;
    let items: Vec<Value> = list.items.iter().map(view).collect();
    if format == Format::Table {
        if items.is_empty() {
            println!("{}", color::muted("No machine sets found"));
        } else {
            print!("{}", render_table(&items, all_namespaces));
        }
    } else {
        println!("{}", render(&json!({ "items": items }), format)?);
    }
    Ok(())
}

pub async fn handle_machineset_get(name: String, output: String, namespace: &str) -> Result<()> {
    let format = parse_format(&output)?;
    let client = crate::kube::get_client().await?;
    let api: Api<DynamicObject> = Api::namespaced_with(client, namespace, &resource());
    let obj = api
        .get(&name)
        .await
        .map_err(|e| map_err(e, &format!("MachineSet {namespace}/{name}")))?;
    let v = view(&obj);
    if format == Format::Table {
        print!("{}", render_table(std::slice::from_ref(&v), false));
        if let Some(m) = v.get("message").and_then(Value::as_str) {
            println!("Message: {m}");
        }
    } else {
        println!("{}", render(&v, format)?);
    }
    Ok(())
}

/// What a scale request amounts to, decided without touching the cluster.
#[derive(Debug, PartialEq, Eq)]
enum ScalePlan {
    /// Already at the requested count.
    NoChange,
    Up,
    /// Removes machines and their disks, so it needs `--yes` or an answer to a prompt.
    Down {
        removed: u64,
    },
}

fn plan_scale(current: u64, target: u64) -> ScalePlan {
    match target.cmp(&current) {
        std::cmp::Ordering::Equal => ScalePlan::NoChange,
        std::cmp::Ordering::Greater => ScalePlan::Up,
        std::cmp::Ordering::Less => ScalePlan::Down {
            removed: current - target,
        },
    }
}

pub async fn handle_machineset_scale(
    name: String,
    replicas: u64,
    yes: bool,
    dry_run: bool,
    output: String,
    namespace: &str,
) -> Result<()> {
    let format = parse_format(&output)?;
    let replicas = check_replicas(replicas).map_err(|m| anyhow!(m))?;
    let client = crate::kube::get_client().await?;
    let api: Api<DynamicObject> = Api::namespaced_with(client, namespace, &resource());
    let obj = api
        .get(&name)
        .await
        .map_err(|e| map_err(e, &format!("MachineSet {namespace}/{name}")))?;
    let current = obj
        .data
        .get("spec")
        .and_then(|s| s.get("replicas"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let plan = plan_scale(current, replicas);

    if dry_run {
        println!(
            "# Dry run - would scale MachineSet {namespace}/{name} from {current} to {replicas} replicas; nothing changed"
        );
        return Ok(());
    }
    if plan == ScalePlan::NoChange {
        println!("MachineSet {namespace}/{name} already has {replicas} replicas");
        return Ok(());
    }
    if let ScalePlan::Down { removed } = plan
        && !yes
        && !super::confirm(&format!(
            "Scale MachineSet '{name}' down from {current} to {replicas}? This deletes {removed} machine(s) and their disks."
        ))?
    {
        println!("Cancelled");
        return Ok(());
    }

    let patched = api
        .patch(
            &name,
            &PatchParams::default(),
            &Patch::Merge(json!({"spec": {"replicas": replicas}})),
        )
        .await
        .map_err(|e| map_err(e, &format!("MachineSet {namespace}/{name}")))?;
    if format == Format::Table {
        println!("MachineSet {namespace}/{name} scaled from {current} to {replicas} replicas");
    } else {
        println!("{}", render(&view(&patched), format)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn set(spec: Value, status: Value) -> DynamicObject {
        serde_json::from_value(json!({
            "apiVersion": "kairon.zyvor.dev/v1", "kind": "MachineSet",
            "metadata": {"name": "web", "namespace": "default", "creationTimestamp": "2026-12-14T10:00:00Z"},
            "spec": spec, "status": status,
        }))
        .unwrap()
    }

    #[test]
    fn replica_bound_is_0_to_200() {
        assert_eq!(check_replicas(0), Ok(0));
        assert_eq!(check_replicas(200), Ok(200));
        assert!(
            check_replicas(201)
                .unwrap_err()
                .contains("between 0 and 200")
        );
    }

    #[test]
    fn formats_are_validated() {
        assert_eq!(parse_format("table").unwrap(), Format::Table);
        assert_eq!(parse_format("json").unwrap(), Format::Json);
        assert_eq!(parse_format("yaml").unwrap(), Format::Yaml);
        assert!(parse_format("xml").unwrap_err().to_string().contains("xml"));
    }

    #[test]
    fn scale_plan_flags_only_scale_down() {
        assert_eq!(plan_scale(3, 3), ScalePlan::NoChange);
        assert_eq!(plan_scale(3, 5), ScalePlan::Up);
        assert_eq!(plan_scale(5, 2), ScalePlan::Down { removed: 3 });
        assert_eq!(plan_scale(1, 0), ScalePlan::Down { removed: 1 });
    }

    #[test]
    fn table_shows_dashes_for_missing_status() {
        let items = vec![
            view(&set(
                json!({"replicas": 3, "strategy": "RollingUpdate"}),
                json!({"readyReplicas": 2, "updatedReplicas": 3}),
            )),
            view(&set(json!({"replicas": 1, "paused": true}), Value::Null)),
        ];
        let t = render_table(&items, false);
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].starts_with("NAME"));
        assert!(lines[1].contains("web") && lines[1].contains("RollingUpdate"));
        assert!(lines[1].trim_end().ends_with("no"));
        assert!(lines[2].contains('-') && lines[2].trim_end().ends_with("yes"));
        assert!(render_table(&items, true).starts_with("NAMESPACE"));
    }

    #[test]
    fn json_and_yaml_wrap_items() {
        let v = json!({"items": [view(&set(json!({"replicas": 2}), Value::Null))]});
        let j = render(&v, Format::Json).unwrap();
        assert!(j.contains("\"replicas\": 2"));
        assert!(render(&v, Format::Yaml).unwrap().contains("replicas: 2"));
    }

    fn sub_help(name: &str) -> String {
        let name = name.to_string();
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let mut cmd = crate::cli::Cli::command();
                cmd.find_subcommand_mut(&name)
                    .unwrap_or_else(|| panic!("no {name} subcommand"))
                    .render_long_help()
                    .to_string()
            })
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn help_text_names_the_flags() {
        let h = sub_help("machineset-scale");
        assert!(h.contains("--replicas") && h.contains("--yes") && h.contains("--dry-run"));
        assert!(sub_help("machineset-list").contains("--all-namespaces"));
        assert!(sub_help("machineset-get").contains("NAME"));
    }
}
